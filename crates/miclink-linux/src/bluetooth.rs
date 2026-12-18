use crate::server::{Cleanup, ConnectionState, Input};
use bluer::{
    rfcomm::{Profile, ProfileHandle, ReqError, Role},
    Adapter, Session, Uuid,
};
use futures_util::{pin_mut, StreamExt};
use miclink_proto::MICLINK_UUID;
use std::{future::Future, io, time::Duration};
use tokio::{sync::oneshot, time};
use tokio_util::sync::CancellationToken;

fn profile() -> io::Result<Profile> {
    Ok(Profile {
        uuid: Uuid::parse_str(MICLINK_UUID)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?,
        name: Some("MicLink".into()),
        role: Some(Role::Server),
        channel: Some(0), // BlueZ chooses a free channel and publishes it via SDP.
        require_authentication: Some(true),
        ..Default::default()
    })
}

pub struct PendingProfile {
    session: Session,
    adapter: Adapter,
    uuid: Uuid,
    observed: bool,
}

fn removal_confirmed(observed: &mut bool, present: Option<bool>) -> bool {
    match present {
        Some(true) => {
            *observed = true;
            false
        }
        Some(false) => *observed,
        None => false,
    }
}

impl PendingProfile {
    async fn observe(&mut self) {
        if let Ok(Ok(Some(uuids))) =
            time::timeout(Duration::from_secs(1), self.adapter.uuids()).await
        {
            self.observed |= uuids.contains(&self.uuid);
        }
    }

    pub async fn confirm(&mut self) -> io::Result<()> {
        time::timeout(Duration::from_secs(5), async {
            loop {
                let present = self
                    .adapter
                    .uuids()
                    .await
                    .ok()
                    .flatten()
                    .map(|uuids| uuids.contains(&self.uuid));
                if removal_confirmed(&mut self.observed, present) {
                    return;
                }
                time::sleep(Duration::from_millis(150)).await;
            }
        })
        .await
        .map_err(|_| io::Error::other("No se pudo confirmar la retirada del perfil RFCOMM"))
    }
}

async fn register(cancel: &CancellationToken) -> io::Result<(PendingProfile, ProfileHandle)> {
    let session = Session::new().await?;
    let adapter = session.default_adapter().await?;
    if !adapter.is_powered().await? {
        return Err(io::Error::other("Adaptador Bluetooth apagado"));
    }
    let profile = profile()?;
    let uuid = profile.uuid;
    if cancel.is_cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let requests = session.register_profile(profile).await?;
    let pending = PendingProfile {
        session,
        adapter,
        uuid,
        observed: false,
    };
    Ok((pending, requests))
}

pub async fn listen(
    input: &mut Input,
    cancel: &CancellationToken,
    ready: oneshot::Sender<()>,
    retry_initial: bool,
) -> (Option<io::Error>, Option<Cleanup>) {
    let mut ready = Some(ready);
    while !cancel.is_cancelled() {
        // Finish registration even if cancellation is requested: the handle owns the profile.
        let error = match register(cancel).await {
            Ok((mut pending, mut requests)) => {
                pending.observe().await;
                if let Some(ready) = ready.take() {
                    let _ = ready.send(());
                }
                input.set_state(ConnectionState::Waiting);
                let result =
                    until_cancelled(cancel, serve(input, &mut pending, &mut requests)).await;
                input.disconnect();
                pending.observe().await;
                drop(requests);
                if let Err(error) = pending.confirm().await {
                    return (Some(error), Some(Cleanup::Bluetooth(pending)));
                }
                if cancel.is_cancelled() {
                    return (None, None);
                }
                result
                    .err()
                    .unwrap_or_else(|| io::Error::other("Perfil RFCOMM cerrado"))
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted && cancel.is_cancelled() => {
                return (None, None)
            }
            Err(error) => error,
        };
        if ready.is_some() && !retry_initial {
            return (Some(error), None);
        }
        eprintln!("Bluetooth: {error}. Reintentando en 2 s");
        input.disconnect();
        input.set_state(ConnectionState::Error(error.to_string()));
        tokio::select! {
            _ = cancel.cancelled() => break,
            _ = time::sleep(Duration::from_secs(2)) => {},
        }
    }
    (None, None)
}

async fn until_cancelled(
    cancel: &CancellationToken,
    session: impl Future<Output = io::Result<()>>,
) -> io::Result<()> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Ok(()),
        result = session => result,
    }
}

async fn serve(
    input: &mut Input,
    pending: &mut PendingProfile,
    requests: &mut ProfileHandle,
) -> io::Result<()> {
    let events = pending.session.events().await?;
    pin_mut!(events);
    let mut health = time::interval(Duration::from_secs(3));
    loop {
        eprintln!(
            "RFCOMM · {} · esperando teléfono emparejado · {MICLINK_UUID}",
            pending.adapter.name()
        );
        let request = loop {
            tokio::select! {
                request = requests.next() => break request.ok_or_else(|| io::Error::other("Perfil cerrado"))?,
                _ = events.next() => return Err(io::Error::other("Cambio de adaptador BlueZ")),
                _ = health.tick() => {
                    pending.observe().await;
                    if !pending.adapter.is_powered().await? {
                        return Err(io::Error::other("Adaptador Bluetooth apagado"));
                    }
                }
            }
        };
        let address = request.device();
        if !pending
            .adapter
            .device(address)?
            .is_paired()
            .await
            .unwrap_or(false)
        {
            eprintln!("RFCOMM · rechazado {address} sin vínculo");
            request.reject(ReqError::Rejected);
            continue;
        }
        let closed = request.closed();
        let socket = request.accept()?;
        eprintln!("RFCOMM · conectado {address}");
        {
            let receive = input.receive(socket);
            pin_mut!(receive, closed);
            loop {
                tokio::select! {
                    _ = &mut receive => break,
                    _ = &mut closed => break,
                    _ = events.next() => return Err(io::Error::other("Cambio de adaptador BlueZ")),
                    other = requests.next() => match other {
                        Some(other) => other.reject(ReqError::Rejected),
                        None => return Err(io::Error::other("Perfil cerrado")),
                    }
                }
            }
        }
        input.disconnect();
        eprintln!("RFCOMM · desconectado {address}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authenticated_server() -> io::Result<()> {
        let profile = profile()?;
        assert_eq!(profile.uuid.get_version_num(), 4);
        assert_eq!(profile.uuid.to_string(), MICLINK_UUID);
        assert!(matches!(profile.role, Some(Role::Server)));
        assert_eq!(profile.require_authentication, Some(true));
        Ok(())
    }

    #[test]
    fn removal_requires_positive_evidence() {
        let mut observed = false;
        assert!(!removal_confirmed(&mut observed, None));
        assert!(!removal_confirmed(&mut observed, Some(false)));
        assert!(!removal_confirmed(&mut observed, Some(true)));
        assert!(observed);
        // BlueZ restarted, the property was unavailable, then the service was gone.
        assert!(!removal_confirmed(&mut observed, None));
        assert!(removal_confirmed(&mut observed, Some(false)));
    }

    #[tokio::test]
    async fn cancellation_drops_rfcomm_wait_or_partial_session_before_cleanup() -> io::Result<()> {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        struct DropGuard(Arc<AtomicBool>);
        impl Drop for DropGuard {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }
        for connected in [false, true] {
            let cancel = CancellationToken::new();
            let dropped = Arc::new(AtomicBool::new(false));
            let guard = DropGuard(dropped.clone());
            let (entered, ready) = oneshot::channel();
            let (mut phone, mut socket) = tokio::io::duplex(16);
            phone.write_all(b"ML").await?;
            let session = async move {
                let _guard = guard;
                entered.send(()).unwrap();
                if connected {
                    let mut header = [0; 27];
                    socket.read_exact(&mut header).await?;
                } else {
                    std::future::pending::<()>().await;
                }
                Ok(())
            };
            let (result, ()) = time::timeout(Duration::from_secs(1), async {
                tokio::join!(until_cancelled(&cancel, session), async {
                    ready.await.unwrap();
                    cancel.cancel();
                })
            })
            .await?;
            result?;
            assert!(dropped.load(Ordering::SeqCst));
            let mut byte = [0];
            assert_eq!(phone.read(&mut byte).await?, 0);
        }
        Ok(())
    }
}
