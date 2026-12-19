use crate::{
    config::{Config, Store, Transport},
    dsp::AudioControl,
    instance,
    server::{self, Cleanup, ConnectionState, Input, Source, TransportExit, TransportTask},
    tray::{Command, MicLinkTray, Snapshot},
    Mode,
};
use ksni::{Handle, TrayMethods};
use std::{future::pending, io, sync::Arc, time::Duration};
use tokio::{
    signal::unix::{signal, Signal, SignalKind},
    sync::{mpsc, watch, Notify},
    time,
};
use tokio_util::sync::CancellationToken;

pub struct Signals {
    interrupt: Signal,
    terminate: Signal,
}

impl Signals {
    pub fn new() -> io::Result<Self> {
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
        })
    }

    async fn wait(&mut self) {
        tokio::select! {
            _ = self.interrupt.recv() => {},
            _ = self.terminate.recv() => {},
        }
    }

    fn bridge(mut self, shutdown: CancellationToken) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            tokio::select! {
                _ = self.wait() => shutdown.cancel(),
                _ = shutdown.cancelled() => {},
            }
        })
    }
}

fn record_error(result: &mut io::Result<()>, error: io::Error) {
    eprintln!("{error}");
    if result.is_ok() {
        *result = Err(error);
    }
}

async fn finish_transport(
    outcome: Result<TransportExit, tokio::task::JoinError>,
    result: &mut io::Result<()>,
) {
    match outcome {
        Ok(mut exit) => {
            if let Some(error) = exit.error.take() {
                record_error(result, error);
            }
            if let Some(mut cleanup) = exit.cleanup {
                if let Err(error) = cleanup.retry().await {
                    record_error(result, error);
                }
            }
        }
        Err(error) => record_error(result, io::Error::other(error)),
    }
}

pub async fn run_headless(
    port: u16,
    mode: Mode,
    set_default: bool,
    control: Arc<AudioControl>,
    mut signals: Signals,
) -> io::Result<()> {
    let (state, _) = watch::channel(ConnectionState::Waiting);
    let (mut source, input) = Source::start(control, state, set_default)?;
    let mut task = TransportTask::start(input, mode, port, true);
    let mut result = Ok(());
    let mut source_stopped = false;
    // Wait for the node before launching the bounded default-source command.
    // Once the command is running, keep its future alive until it reaps the child.
    let mut early_outcome = None;
    let mut early_shutdown = false;
    if set_default {
        tokio::select! {
            outcome = &mut task.task => early_outcome = Some(outcome),
            _ = signals.wait() => early_shutdown = true,
            _ = &mut source.stopped => { source_stopped = true; early_shutdown = true; },
            id = &mut source.node => match id {
                Ok(id) => {
                    result = server::select_default(id).await;
                    if result.is_ok() { eprintln!("Entrada predeterminada: MicLink Virtual Mic"); }
                }
                Err(_) => { source_stopped = true; early_shutdown = true; }
            },
        }
    }
    let outcome = if early_shutdown || early_outcome.is_some() || result.is_err() {
        early_outcome
    } else {
        tokio::select! {
            outcome = &mut task.task => Some(outcome),
            _ = signals.wait() => None,
            _ = &mut source.stopped => {
                source_stopped = true;
                None
            },
            _ = server::report(&source.stats, mode.name()) => None,
        }
    };
    task.cancel.cancel();
    finish_transport(
        match outcome {
            Some(outcome) => outcome,
            None => task.task.await,
        },
        &mut result,
    )
    .await;
    match source.shutdown().await {
        Err(error) => record_error(&mut result, error),
        Ok(()) if source_stopped => record_error(&mut result, io::Error::other("PipeWire terminó")),
        Ok(()) => {}
    }
    result
}

pub async fn run_tray(signals: Signals) -> io::Result<()> {
    let shutdown = CancellationToken::new();
    let listener = signals.bridge(shutdown.clone());
    let result = run_tray_session(shutdown.clone()).await;
    shutdown.cancel();
    listener.await?;
    result
}

async fn run_tray_session(shutdown: CancellationToken) -> io::Result<()> {
    let (store, config) = Store::load().await;
    let gain_mdb = config.gain_mdb()?;
    let (commands, receiver) = mpsc::channel(32);
    let refresh = Arc::new(Notify::new());
    let model = MicLinkTray::new(
        Snapshot {
            mode: config.mode,
            connection: ConnectionState::Waiting,
            local_muted: false,
            rnnoise: config.rnnoise_enabled,
            gain_mdb,
            set_default: config.set_default,
            changing: false,
            closing: false,
        },
        commands,
        shutdown.clone(),
        refresh.clone(),
    );
    let handle = tokio::select! {
        _ = shutdown.cancelled() => return Ok(()),
        result = time::timeout(Duration::from_secs(5), model.spawn()) => {
            match result {
                Ok(Ok(handle)) => handle,
                error => {
                    let detail = match error {
                        Ok(Err(error)) => error.to_string(),
                        Err(error) => error.to_string(),
                        Ok(Ok(_)) => String::new(),
                    };
                    instance::notify("No se detectó bandeja del sistema (StatusNotifierItem)").await;
                    return Err(io::Error::other(detail));
                }
            }
        }
    };
    let control = Arc::new(AudioControl::new(false, config.rnnoise_enabled, gain_mdb));
    let (state_tx, state_rx) = watch::channel(ConnectionState::Waiting);
    let (source, input) = match Source::start(control.clone(), state_tx, true) {
        Ok(source) => source,
        Err(error) => {
            handle.shutdown().await;
            instance::notify(&format!("PipeWire: {error}")).await;
            return Err(error);
        }
    };
    let mut supervisor = Supervisor {
        config,
        store,
        control,
        source,
        input: Some(input),
        active: None,
        mode: None,
        queued: None,
        cleanup: None,
        connection: state_rx,
        handle: TrayHost::Live(handle),
        snapshot: None,
        commands: receiver,
        shutdown,
        refresh,
        node_id: None,
        changing: false,
        closing: false,
        result: Ok(()),
        source_stopped: false,
        start_transport: Box::new(TransportTask::start),
    };
    supervisor.run().await;
    supervisor.close().await
}

enum TrayHost {
    Live(Handle<MicLinkTray>),
    #[cfg(test)]
    Mock(Arc<std::sync::Mutex<Vec<&'static str>>>),
}

impl TrayHost {
    async fn update(&self, snapshot: Snapshot) -> io::Result<bool> {
        match self {
            Self::Live(handle) => {
                let result = time::timeout(
                    Duration::from_secs(2),
                    handle.update(|tray| tray.snapshot = snapshot),
                )
                .await;
                if handle.is_closed() {
                    return Err(io::Error::other("La bandeja terminó"));
                }
                Ok(matches!(result, Ok(Some(()))))
            }
            #[cfg(test)]
            Self::Mock(_) => Ok(true),
        }
    }

    async fn shutdown(self) -> io::Result<()> {
        match self {
            Self::Live(handle) => time::timeout(Duration::from_secs(5), handle.shutdown())
                .await
                .map_err(|_| io::Error::other("Plazo de cierre de la bandeja agotado")),
            #[cfg(test)]
            Self::Mock(log) => {
                log.lock().unwrap().push("tray");
                Ok(())
            }
        }
    }
}

type StartTransport = Box<dyn FnMut(Input, Mode, u16, bool) -> TransportTask + Send>;

struct Supervisor {
    config: Config,
    store: Store,
    control: Arc<AudioControl>,
    source: Source,
    input: Option<Input>,
    active: Option<TransportTask>,
    mode: Option<Transport>,
    queued: Option<Transport>,
    cleanup: Option<Cleanup>,
    connection: watch::Receiver<ConnectionState>,
    handle: TrayHost,
    snapshot: Option<Snapshot>,
    commands: mpsc::Receiver<Command>,
    shutdown: CancellationToken,
    refresh: Arc<Notify>,
    node_id: Option<u32>,
    changing: bool,
    closing: bool,
    result: io::Result<()>,
    source_stopped: bool,
    start_transport: StartTransport,
}

enum TransportEvent {
    Ready(bool),
    Exited(Result<TransportExit, tokio::task::JoinError>),
}

async fn transport_event(active: &mut Option<TransportTask>) -> TransportEvent {
    let Some(active) = active.as_mut() else {
        return pending().await;
    };
    tokio::select! {
        outcome = &mut active.task => TransportEvent::Exited(outcome),
        result = async {
            match active.ready.as_mut() {
                Some(ready) => ready.await.is_ok(),
                None => pending().await,
            }
        } => {
            active.ready = None;
            TransportEvent::Ready(result)
        }
    }
}

impl Supervisor {
    fn current_snapshot(&self) -> Snapshot {
        Snapshot {
            mode: self.mode.unwrap_or(self.config.mode),
            connection: self.connection.borrow().clone(),
            local_muted: self.control.local_muted(),
            rnnoise: self.config.rnnoise_enabled,
            gain_mdb: self.control.snapshot().gain_mdb,
            set_default: self.config.set_default,
            changing: self.changing,
            closing: self.closing,
        }
    }

    async fn publish(&mut self, force: bool) {
        let snapshot = self.current_snapshot();
        if !force && self.snapshot.as_ref() == Some(&snapshot) {
            return;
        }
        match self.handle.update(snapshot.clone()).await {
            Ok(true) => self.snapshot = Some(snapshot),
            Ok(false) => {}
            Err(error) => {
                self.shutdown.cancel();
                record_error(&mut self.result, error);
            }
        }
    }

    async fn persist(&mut self) {
        if let Err(error) = self.store.save(self.config).await {
            instance::notify(&format!("No se pudo guardar la configuración: {error}")).await;
        }
    }

    fn can_start(&mut self) -> bool {
        match self.source.stopped.try_recv() {
            Ok(()) | Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                self.source_stopped = true;
                self.shutdown.cancel();
                false
            }
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => !self.shutdown.is_cancelled(),
        }
    }

    fn start(&mut self, mode: Transport, retry_initial: bool) {
        if !self.can_start() {
            return;
        }
        if let Some(input) = self.input.take() {
            input.set_state(ConnectionState::Waiting);
            self.mode = Some(mode);
            self.active = Some((self.start_transport)(
                input,
                match mode {
                    Transport::Usb => Mode::Usb,
                    Transport::Bt => Mode::Bt,
                },
                self.config.port,
                retry_initial,
            ));
        }
    }

    async fn run(&mut self) {
        let id = tokio::select! {
            biased;
            _ = self.shutdown.cancelled() => return,
            _ = &mut self.source.stopped => {
                self.source_stopped = true;
                return;
            },
            id = &mut self.source.node => id,
        };
        match id {
            Ok(id) => self.node_id = Some(id),
            Err(_) => {
                self.source_stopped = true;
                return;
            }
        }
        if self.config.set_default {
            if let Err(error) = self.set_default().await {
                instance::notify(&format!("No se pudo seleccionar miclink.source: {error}")).await;
            }
        }
        self.start(self.config.mode, true);
        self.publish(false).await;
        let stats = self.source.stats.clone();
        let report = server::report(&stats, "MicLink");
        tokio::pin!(report);
        loop {
            tokio::select! {
                biased;
                _ = self.shutdown.cancelled() => break,
                _ = &mut self.source.stopped => {
                    self.source_stopped = true;
                    break;
                },
                event = transport_event(&mut self.active) => self.transport(event).await,
                command = self.commands.recv() => {
                    if let Some(command) = command {
                        self.command(command).await;
                    } else {
                        self.shutdown.cancel();
                    }
                },
                _ = self.connection.changed() => {},
                _ = self.refresh.notified() => { self.publish(true).await; },
                _ = &mut report => break,
            }
            self.publish(false).await;
        }
    }

    async fn set_default(&self) -> io::Result<()> {
        let node = self
            .node_id
            .ok_or_else(|| io::Error::other("miclink.source todavía no está disponible"))?;
        server::select_default(node).await
    }

    async fn command(&mut self, command: Command) {
        if self.shutdown.is_cancelled() {
            return;
        }
        match command {
            Command::ToggleMute => self.control.set_local_muted(!self.control.local_muted()),
            Command::ToggleNoise => {
                self.config.rnnoise_enabled = !self.config.rnnoise_enabled;
                self.control
                    .set_rnnoise_enabled(self.config.rnnoise_enabled);
                self.persist().await;
            }
            Command::Gain(gain) => {
                self.control.set_gain_mdb(gain);
                let gain_db = self.control.snapshot().gain_mdb as f32 / 1000.0;
                if gain_db != self.config.gain_db {
                    self.config.gain_db = gain_db;
                    self.persist().await;
                }
            }
            Command::ToggleDefault => {
                if self.config.set_default {
                    self.config.set_default = false;
                    self.persist().await;
                } else {
                    match self.set_default().await {
                        Ok(()) => {
                            self.config.set_default = true;
                            self.persist().await;
                        }
                        Err(error) => {
                            instance::notify(&format!(
                                "No se pudo seleccionar miclink.source: {error}"
                            ))
                            .await
                        }
                    }
                }
            }
            Command::Transport(mode) => self.change_mode(mode).await,
        }
    }

    async fn change_mode(&mut self, mode: Transport) {
        if self.changing || (self.active.is_some() && self.mode == Some(mode)) {
            return;
        }
        self.changing = true;
        self.publish(false).await;
        if let Some(active) = &self.active {
            self.queued = Some(mode);
            active.cancel.cancel();
            return;
        }
        if let Some(cleanup) = self.cleanup.as_mut() {
            match cleanup.retry().await {
                Ok(()) => self.cleanup = None,
                Err(error) => {
                    self.changing = false;
                    self.set_error(&error);
                    return;
                }
            }
        }
        self.start(mode, false);
    }

    fn set_error(&self, error: &io::Error) {
        eprintln!("Transporte: {error}");
        if let Some(input) = &self.input {
            input.set_state(ConnectionState::Error(error.to_string()));
        }
    }

    async fn transport(&mut self, event: TransportEvent) {
        match event {
            TransportEvent::Ready(true)
                if self.queued.is_none() && !self.shutdown.is_cancelled() =>
            {
                self.changing = false;
                if let Some(mode) = self.mode {
                    if self.config.mode != mode {
                        self.config.mode = mode;
                        self.persist().await;
                    }
                }
            }
            TransportEvent::Ready(_) => {}
            TransportEvent::Exited(outcome) => {
                self.active = None;
                self.mode = None;
                match outcome {
                    Ok(exit) => {
                        self.input = Some(exit.input);
                        self.cleanup = exit.cleanup;
                        if let Some(error) = exit.error {
                            self.set_error(&error);
                            self.queued = None;
                            self.changing = false;
                        }
                        if self.cleanup.is_none() {
                            if let Some(mode) = self.queued.take() {
                                self.start(mode, false);
                                return;
                            }
                        }
                        self.changing = false;
                    }
                    Err(error) => {
                        record_error(&mut self.result, io::Error::other(error));
                        self.shutdown.cancel();
                    }
                }
            }
        }
    }

    async fn close(mut self) -> io::Result<()> {
        self.shutdown.cancel();
        self.closing = true;
        self.publish(false).await;
        if let Some(active) = self.active.take() {
            active.cancel.cancel();
            finish_transport(active.task.await, &mut self.result).await;
        }
        if let Some(mut cleanup) = self.cleanup.take() {
            if let Err(error) = cleanup.retry().await {
                record_error(&mut self.result, error);
            }
        }
        if let Err(error) = self.store.flush(self.config).await {
            instance::notify(&format!("No se pudo guardar la configuración: {error}")).await;
            record_error(&mut self.result, error);
        }
        if let Err(error) = self.handle.shutdown().await {
            record_error(&mut self.result, error);
        }
        match self.source.shutdown().await {
            Err(error) => record_error(&mut self.result, error),
            Ok(()) if self.source_stopped => {
                record_error(&mut self.result, io::Error::other("PipeWire terminó"))
            }
            Ok(()) => {}
        }
        self.result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::{
            atomic::{AtomicUsize, Ordering},
            Mutex,
        },
    };
    use tokio::sync::oneshot;

    type Log = Arc<Mutex<Vec<&'static str>>>;

    struct Harness {
        supervisor: Supervisor,
        commands: mpsc::Sender<Command>,
        shutdown: CancellationToken,
        pipewire_stopped: oneshot::Sender<()>,
        log: Log,
        config_path: PathBuf,
        _directory: TempDir,
    }

    impl Harness {
        fn new(fail_first_cleanup: bool) -> io::Result<Self> {
            let directory = TempDir::new()?;
            let config_path = directory.path().join("config.toml");
            let config = Config::default();
            let control = Arc::new(AudioControl::new(false, false, 0));
            let (state_tx, connection) = watch::channel(ConnectionState::Waiting);
            let log = Arc::new(Mutex::new(Vec::new()));
            let (source, input, pipewire_stopped) =
                Source::fake(control.clone(), state_tx, log.clone());
            let (commands, receiver) = mpsc::channel(32);
            let shutdown = CancellationToken::new();
            let count = Arc::new(AtomicUsize::new(0));
            let active_count = Arc::new(AtomicUsize::new(0));
            let factory_log = log.clone();
            let factory_control = control.clone();
            let start_transport: StartTransport = Box::new(move |mut input, mode, _, _| {
                let count = count.clone();
                let active_count = active_count.clone();
                let log = factory_log.clone();
                let control = factory_control.clone();
                let cancel = CancellationToken::new();
                let token = cancel.clone();
                let (ready_tx, ready) = oneshot::channel();
                let task = tokio::spawn(async move {
                    assert_eq!(active_count.fetch_add(1, Ordering::SeqCst), 0);
                    let number = count.fetch_add(1, Ordering::SeqCst);
                    assert_eq!(input.test_write(42), (number + 1) as u64);
                    assert!(!control.remote_muted());
                    log.lock().unwrap().push(if mode == Mode::Usb {
                        "start-usb"
                    } else {
                        "start-bt"
                    });
                    let _ = ready_tx.send(());
                    if mode == Mode::Bt {
                        control.set_remote_muted(true);
                        input.set_state(ConnectionState::Connected { remote_muted: true });
                    }
                    token.cancelled().await;
                    input.disconnect();
                    log.lock().unwrap().push("cleanup-begin");
                    time::sleep(Duration::from_millis(80)).await;
                    log.lock().unwrap().push("cleanup-end");
                    assert_eq!(active_count.fetch_sub(1, Ordering::SeqCst), 1);
                    if fail_first_cleanup && number == 0 {
                        let mut retries = 0;
                        let cleanup = Cleanup::Mock(Box::new(move || {
                            log.lock().unwrap().push("cleanup-retry");
                            retries += 1;
                            if retries == 1 {
                                Err(io::Error::other("limpieza todavía no confirmada"))
                            } else {
                                Ok(())
                            }
                        }));
                        TransportExit {
                            input,
                            error: Some(io::Error::other("limpieza no confirmada")),
                            cleanup: Some(cleanup),
                        }
                    } else {
                        TransportExit {
                            input,
                            error: None,
                            cleanup: None,
                        }
                    }
                });
                TransportTask {
                    cancel,
                    ready: Some(ready),
                    task,
                }
            });
            let supervisor = Supervisor {
                config,
                store: Store::for_test(config_path.clone()),
                control,
                source,
                input: Some(input),
                active: None,
                mode: None,
                queued: None,
                cleanup: None,
                connection,
                handle: TrayHost::Mock(log.clone()),
                snapshot: None,
                commands: receiver,
                shutdown: shutdown.clone(),
                refresh: Arc::new(Notify::new()),
                node_id: None,
                changing: false,
                closing: false,
                result: Ok(()),
                source_stopped: false,
                start_transport,
            };
            Ok(Self {
                supervisor,
                commands,
                shutdown,
                pipewire_stopped,
                log,
                config_path,
                _directory: directory,
            })
        }
    }

    async fn wait_log(log: &Log, entry: &str, count: usize) -> io::Result<()> {
        time::timeout(Duration::from_secs(3), async {
            loop {
                if log
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|item| **item == entry)
                    .count()
                    >= count
                {
                    break;
                }
                time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        Ok(())
    }

    async fn wait_mode(path: &Path, mode: &str) -> io::Result<()> {
        time::timeout(Duration::from_secs(3), async {
            loop {
                if fs::read_to_string(path).is_ok_and(|text| {
                    text.contains(&format!("mode = \"{mode}\""))
                        || text.contains(&format!("mode = '{mode}'"))
                }) {
                    break;
                }
                time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await?;
        Ok(())
    }

    async fn supervise(mut supervisor: Supervisor) -> io::Result<()> {
        supervisor.run().await;
        supervisor.close().await
    }

    #[tokio::test]
    async fn switch_both_directions_without_overlapping_producers() -> io::Result<()> {
        let Harness {
            supervisor,
            commands,
            shutdown,
            pipewire_stopped: _keep_open,
            log,
            config_path,
            _directory,
        } = Harness::new(false)?;
        let actions = async {
            wait_log(&log, "start-usb", 1).await?;
            commands
                .send(Command::Transport(Transport::Usb))
                .await
                .unwrap();
            commands
                .send(Command::Transport(Transport::Bt))
                .await
                .unwrap();
            wait_log(&log, "cleanup-begin", 1).await?;
            commands
                .send(Command::Transport(Transport::Usb))
                .await
                .unwrap();
            commands
                .send(Command::Transport(Transport::Bt))
                .await
                .unwrap();
            wait_mode(&config_path, "bt").await?;
            commands.send(Command::ToggleMute).await.unwrap();
            commands.send(Command::Gain(6000)).await.unwrap();
            commands
                .send(Command::Transport(Transport::Usb))
                .await
                .unwrap();
            wait_mode(&config_path, "usb").await?;
            shutdown.cancel();
            Ok::<_, io::Error>(())
        };
        let (result, actions) = time::timeout(Duration::from_secs(10), async {
            tokio::join!(supervise(supervisor), actions)
        })
        .await?;
        actions?;
        result?;
        assert_eq!(
            *log.lock().unwrap(),
            [
                "start-usb",
                "cleanup-begin",
                "cleanup-end",
                "start-bt",
                "cleanup-begin",
                "cleanup-end",
                "start-usb",
                "cleanup-begin",
                "cleanup-end",
                "tray",
                "source",
            ]
        );
        assert!(fs::read_to_string(config_path)?.contains("gain_db = 6.0"));
        Ok(())
    }

    #[tokio::test]
    async fn unconfirmed_cleanup_blocks_until_retry_succeeds() -> io::Result<()> {
        let Harness {
            supervisor,
            commands,
            shutdown,
            pipewire_stopped: _keep_open,
            log,
            config_path,
            _directory,
        } = Harness::new(true)?;
        let actions = async {
            wait_log(&log, "start-usb", 1).await?;
            commands
                .send(Command::Transport(Transport::Bt))
                .await
                .unwrap();
            wait_log(&log, "cleanup-end", 1).await?;
            commands
                .send(Command::Transport(Transport::Bt))
                .await
                .unwrap();
            wait_log(&log, "cleanup-retry", 1).await?;
            assert!(!log.lock().unwrap().contains(&"start-bt"));
            assert!(!config_path.exists());
            commands
                .send(Command::Transport(Transport::Bt))
                .await
                .unwrap();
            wait_mode(&config_path, "bt").await?;
            shutdown.cancel();
            Ok::<_, io::Error>(())
        };
        let (result, actions) = time::timeout(Duration::from_secs(10), async {
            tokio::join!(supervise(supervisor), actions)
        })
        .await?;
        actions?;
        result?;
        assert_eq!(
            *log.lock().unwrap(),
            [
                "start-usb",
                "cleanup-begin",
                "cleanup-end",
                "cleanup-retry",
                "cleanup-retry",
                "start-bt",
                "cleanup-begin",
                "cleanup-end",
                "tray",
                "source",
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn shutdown_and_pipewire_failure_during_switch() -> io::Result<()> {
        for pipewire_failure in [false, true] {
            let Harness {
                supervisor,
                commands,
                shutdown,
                pipewire_stopped,
                log,
                config_path,
                _directory,
            } = Harness::new(false)?;
            let mut pipewire_stopped = Some(pipewire_stopped);
            let actions = async {
                wait_log(&log, "start-usb", 1).await?;
                commands
                    .send(Command::Transport(Transport::Bt))
                    .await
                    .unwrap();
                wait_log(&log, "cleanup-begin", 1).await?;
                if pipewire_failure {
                    pipewire_stopped.take().unwrap().send(()).unwrap();
                } else {
                    shutdown.cancel();
                }
                Ok::<_, io::Error>(())
            };
            let (result, actions) = time::timeout(Duration::from_secs(8), async {
                tokio::join!(supervise(supervisor), actions)
            })
            .await?;
            actions?;
            assert_eq!(result.is_err(), pipewire_failure);
            assert!(!config_path.exists());
            assert_eq!(
                *log.lock().unwrap(),
                [
                    "start-usb",
                    "cleanup-begin",
                    "cleanup-end",
                    "tray",
                    "source"
                ]
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn cleanup_error_still_closes_tray_and_source() -> io::Result<()> {
        let Harness {
            supervisor,
            commands: _keep_commands,
            shutdown,
            pipewire_stopped: _keep_open,
            log,
            config_path: _,
            _directory,
        } = Harness::new(true)?;
        let (result, actions) = time::timeout(Duration::from_secs(8), async {
            tokio::join!(supervise(supervisor), async {
                wait_log(&log, "start-usb", 1).await?;
                shutdown.cancel();
                Ok::<_, io::Error>(())
            })
        })
        .await?;
        actions?;
        assert!(result.is_err());
        assert_eq!(
            *log.lock().unwrap(),
            [
                "start-usb",
                "cleanup-begin",
                "cleanup-end",
                "cleanup-retry",
                "tray",
                "source"
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn child_signal_session() -> io::Result<()> {
        let Some(ready) = std::env::var_os("MICLINK_TEST_SIGNAL_READY") else {
            return Ok(());
        };
        let Harness {
            supervisor,
            commands: _keep_commands,
            shutdown,
            pipewire_stopped: _keep_open,
            log,
            config_path: _,
            _directory,
        } = Harness::new(false)?;
        let bridge = Signals::new()?.bridge(shutdown.clone());
        let (result, actions) = time::timeout(Duration::from_secs(8), async {
            tokio::join!(supervise(supervisor), async {
                wait_log(&log, "start-usb", 1).await?;
                fs::write(ready, "ready")
            })
        })
        .await?;
        shutdown.cancel();
        bridge.await?;
        actions?;
        result?;
        assert_eq!(
            *log.lock().unwrap(),
            [
                "start-usb",
                "cleanup-begin",
                "cleanup-end",
                "tray",
                "source"
            ]
        );
        Ok(())
    }

    #[test]
    fn sigint_and_sigterm_use_the_same_shutdown() -> io::Result<()> {
        use crate::test_support::ChildGuard;
        use rustix::process::{kill_process, Pid, Signal};
        use std::{
            process::{Command as Process, Stdio},
            thread,
            time::Instant,
        };
        for signal in [Signal::INT, Signal::TERM] {
            let dir = TempDir::new()?;
            let ready = dir.path().join("ready");
            let child = Process::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "runtime::tests::child_signal_session",
                    "--nocapture",
                ])
                .env("MICLINK_TEST_SIGNAL_READY", &ready)
                .stdout(Stdio::null())
                .spawn()?;
            let mut child = ChildGuard(child);
            let deadline = Instant::now() + Duration::from_secs(4);
            while !ready.exists() {
                assert!(Instant::now() < deadline && child.0.try_wait()?.is_none());
                thread::sleep(Duration::from_millis(10));
            }
            kill_process(Pid::from_raw(child.0.id() as i32).unwrap(), signal)?;
            let deadline = Instant::now() + Duration::from_secs(4);
            loop {
                if let Some(status) = child.0.try_wait()? {
                    assert!(status.success());
                    break;
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(10));
            }
        }
        Ok(())
    }
}
