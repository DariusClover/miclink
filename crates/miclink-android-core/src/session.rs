use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex,
    },
    thread,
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

// A single worker owns the socket and the stream until both have been dropped.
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
    let mut status = STATUS.lock().unwrap();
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
            let result = super::capture::run(host.trim(), port);
            let mut status = STATUS.lock().unwrap();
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
    *status = (ConnectionState::Connecting, None);
    Ok(())
}

pub(super) fn retrying(error: &std::io::Error) {
    let mut status = STATUS.lock().unwrap();
    if !CANCEL.load(Ordering::Acquire) {
        *status = (ConnectionState::Connecting, Some(error.to_string()));
    }
}

pub(super) fn mark_streaming() {
    let mut status = STATUS.lock().unwrap();
    if status.0 == ConnectionState::Connecting {
        *status = (ConnectionState::Streaming, None);
    }
}

#[uniffi::export]
pub fn stop_stream() {
    let mut status = STATUS.lock().unwrap();
    if matches!(
        status.0,
        ConnectionState::Connecting | ConnectionState::Streaming
    ) {
        status.0 = ConnectionState::Stopping;
        CANCEL.store(true, Ordering::Release);
    }
}

#[uniffi::export]
pub fn get_stats() -> Stats {
    let status = STATUS.lock().unwrap();
    Stats {
        audio_restarts: AUDIO_RESTARTS.load(Ordering::Relaxed),
        tcp_reconnects: TCP_RECONNECTS.load(Ordering::Relaxed),
        packets_sent: PACKETS.load(Ordering::Relaxed),
        overruns: OVERRUNS.load(Ordering::Relaxed),
        connection_state: status.0,
        last_error: status.1.clone(),
    }
}
