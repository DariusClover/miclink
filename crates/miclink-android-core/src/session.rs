use crate::outbound::{Desired, OutboundQueue};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, MutexGuard, PoisonError,
    },
    thread,
    time::Duration,
};

#[derive(Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ConnectionState {
    Idle,
    Connecting,
    Streaming,
    Stopping,
    Disconnected,
}

#[derive(uniffi::Record)]
pub struct Stats {
    pub packets_sent: u64,
    pub audio_restarts: u64,
    pub tcp_reconnects: u64,
    pub overruns: u64,
    pub connection_state: ConnectionState,
    pub last_error: Option<String>,
    pub muted: bool,
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum StartError {
    #[error("El host y el puerto deben ser válidos")]
    InvalidEndpoint,
    #[error("Hay una sesión en curso")]
    AlreadyRunning,
    #[error("No se pudo crear el hilo de captura")]
    WorkerUnavailable,
}

pub(super) enum Transport {
    Tcp(String, u16),
    External(Arc<OutboundQueue>),
}

// These locks protect replaceable values, never raw resources. Keep shutdown
// and cleanup available even if a previous control call unwound under the lock.
fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

type Chunks = Arc<OutboundQueue>;
pub(super) static DESIRED: AtomicU64 = AtomicU64::new(0);

#[uniffi::export]
pub fn set_muted(muted: bool) {
    Desired::set(&DESIRED, muted);
}
static CHUNKS: Mutex<Option<Chunks>> = Mutex::new(None);

#[uniffi::export]
pub fn miclink_uuid() -> String {
    miclink_proto::MICLINK_UUID.to_owned()
}

#[uniffi::export]
pub fn protocol_version() -> u8 {
    miclink_proto::PROTOCOL_VERSION
}

#[uniffi::export]
pub fn start_external_stream() -> Result<(), StartError> {
    let queue = Arc::new(OutboundQueue::new());
    start(Transport::External(queue.clone()), Some(queue))
}

#[uniffi::export]
pub fn poll_encoded_chunk(timeout_ms: u32) -> Option<Vec<u8>> {
    // Never hold the lifecycle lock while waiting for the producer.
    let chunks = lock(&CHUNKS).clone()?;
    let (frame, discarded) = chunks.poll(Duration::from_millis(timeout_ms.into()), &DESIRED);
    if discarded != 0 {
        let active = lock(&CHUNKS);
        if active
            .as_ref()
            .is_some_and(|queue| Arc::ptr_eq(queue, &chunks))
        {
            OVERRUNS.fetch_add(discarded as u64, Ordering::Relaxed);
        }
    }
    frame
}

// Lifecycle transitions are serialized here. The audio callback only sees atomics.
static STATUS: Mutex<(ConnectionState, Option<String>)> = Mutex::new((ConnectionState::Idle, None));
pub(super) static CANCEL: AtomicBool = AtomicBool::new(false);
pub(super) static AUDIO_RESTARTS: AtomicU64 = AtomicU64::new(0);
pub(super) static TCP_RECONNECTS: AtomicU64 = AtomicU64::new(0);
pub(super) static PACKETS: AtomicU64 = AtomicU64::new(0);
pub(super) static OVERRUNS: AtomicU64 = AtomicU64::new(0);

#[uniffi::export]
pub fn start_stream(host: String, port: u16) -> Result<(), StartError> {
    if host.trim().is_empty() || port == 0 {
        return Err(StartError::InvalidEndpoint);
    }
    start(Transport::Tcp(host, port), None)
}

fn start(transport: Transport, chunks: Option<Chunks>) -> Result<(), StartError> {
    let mut status = lock(&STATUS);
    if !matches!(
        status.0,
        ConnectionState::Idle | ConnectionState::Disconnected
    ) {
        return Err(StartError::AlreadyRunning);
    }
    CANCEL.store(false, Ordering::Release);
    AUDIO_RESTARTS.store(0, Ordering::Relaxed);
    TCP_RECONNECTS.store(0, Ordering::Relaxed);
    PACKETS.store(0, Ordering::Relaxed);
    OVERRUNS.store(0, Ordering::Relaxed);
    thread::Builder::new()
        .name("miclink-capture".into())
        .spawn(move || {
            let result = super::capture::run(transport);
            let mut status = lock(&STATUS);
            if let Some(queue) = lock(&CHUNKS).take() {
                queue.close();
            }
            *status = if CANCEL.load(Ordering::Acquire) {
                (ConnectionState::Idle, None)
            } else {
                (
                    ConnectionState::Disconnected,
                    result.err().map(|e| e.to_string()),
                )
            };
        })
        .map_err(|_| StartError::WorkerUnavailable)?;
    *lock(&CHUNKS) = chunks;
    *status = (ConnectionState::Connecting, None);
    Ok(())
}

pub(super) fn retrying(error: &std::io::Error) {
    let mut status = lock(&STATUS);
    if !CANCEL.load(Ordering::Acquire) {
        *status = (ConnectionState::Connecting, Some(error.to_string()));
    }
}

pub(super) fn mark_streaming() {
    let mut status = lock(&STATUS);
    if status.0 == ConnectionState::Connecting {
        *status = (ConnectionState::Streaming, None);
    }
}

#[uniffi::export]
pub fn stop_stream() {
    let mut status = lock(&STATUS);
    if matches!(
        status.0,
        ConnectionState::Connecting | ConnectionState::Streaming
    ) {
        status.0 = ConnectionState::Stopping;
        if let Some(queue) = lock(&CHUNKS).take() {
            queue.close();
        }
        CANCEL.store(true, Ordering::Release);
    }
}

#[uniffi::export]
pub fn get_stats() -> Stats {
    let status = lock(&STATUS);
    Stats {
        audio_restarts: AUDIO_RESTARTS.load(Ordering::Relaxed),
        tcp_reconnects: TCP_RECONNECTS.load(Ordering::Relaxed),
        packets_sent: PACKETS.load(Ordering::Relaxed),
        overruns: OVERRUNS.load(Ordering::Relaxed),
        connection_state: status.0,
        last_error: status.1.clone(),
        muted: Desired::load(&DESIRED).muted(),
    }
}
