use crate::server::Input;
use bluer::{
    rfcomm::{Profile, ReqError, Role},
    Session, Uuid,
};
use futures_util::{pin_mut, StreamExt};
use miclink_proto::MICLINK_UUID;
use std::{io, time::Duration};
use tokio::time;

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

pub async fn listen(input: &mut Input<'_>) -> io::Result<()> {
    loop {
        if let Err(error) = serve(input).await {
            eprintln!("Bluetooth: {error}. Reintentando en 2 s");
        }
        input.disconnect();
        time::sleep(Duration::from_secs(2)).await;
    }
}

async fn serve(input: &mut Input<'_>) -> io::Result<()> {
    let session = Session::new().await?;
    let events = session.events().await?;
    pin_mut!(events);
    let adapter = session.default_adapter().await?;
    if !adapter.is_powered().await? {
        return Err(io::Error::other("Adaptador Bluetooth apagado"));
    }
    let mut requests = session.register_profile(profile()?).await?;
    let mut health = time::interval(Duration::from_secs(3));
    loop {
        eprintln!(
            "RFCOMM · {} · esperando teléfono emparejado · {MICLINK_UUID}",
            adapter.name()
        );
        let request = loop {
            tokio::select! {
                request = requests.next() => break request.ok_or_else(|| io::Error::other("Perfil cerrado"))?,
                // BlueZ announces the adapter again after a daemon restart.
                _ = events.next() => return Err(io::Error::other("Cambio de adaptador BlueZ")),
                _ = health.tick() => if !adapter.is_powered().await? {
                    return Err(io::Error::other("Adaptador Bluetooth apagado"));
                }
            }
        };
        let address = request.device();
        if !adapter.device(address)?.is_paired().await.unwrap_or(false) {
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
}
