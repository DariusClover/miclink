use super::{
    audio, bluetooth, command_error, command_output, usb, Block, Mode, INTERVAL, PROBE_TIMEOUT,
    SAMPLES,
};
use crate::dsp::{AudioControl, Processor, Settings};
use miclink_proto::{
    jitter::{Insert, Jitter},
    Control, Decoder, Frame,
};
use ringbuf::{traits::*, HeapProd, HeapRb};
use std::{
    io,
    path::Path,
    sync::{atomic::Ordering, Arc},
    thread,
    time::Instant,
};
use tokio::{
    io::AsyncReadExt,
    net::TcpListener,
    process::Command,
    sync::{oneshot, watch},
    task::JoinHandle,
    time,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ConnectionState {
    Waiting,
    AwaitControl,
    Connected { remote_muted: bool },
    Error(String),
}

pub struct Source {
    pub stats: Arc<audio::Shared>,
    pub node: oneshot::Receiver<u32>,
    pub stopped: oneshot::Receiver<()>,
    quit: Box<dyn FnOnce() + Send>,
    worker: thread::JoinHandle<io::Result<()>>,
}

impl Source {
    pub fn start(
        control: Arc<AudioControl>,
        state: watch::Sender<ConnectionState>,
        publish_node: bool,
    ) -> io::Result<(Self, Input)> {
        let (producer, consumer) = HeapRb::<i16>::new(8 * SAMPLES).split();
        let stats = Arc::new(audio::Shared::default());
        let (published, node) = oneshot::channel();
        let output = audio::Output::new(consumer, stats.clone(), publish_node.then_some(published));
        let (quit, commands) = pipewire::channel::channel();
        let (done, stopped) = oneshot::channel();
        let worker = thread::Builder::new()
            .name("miclink-pipewire".into())
            .spawn(move || {
                let result =
                    audio::run(output, commands).map_err(|e| io::Error::other(e.to_string()));
                let _ = done.send(());
                result
            })?;
        let input = Input {
            producer,
            written: 0,
            stats: stats.clone(),
            control,
            state,
        };
        let quit = Box::new(move || {
            let _ = quit.send(());
        });
        Ok((
            Self {
                stats,
                node,
                stopped,
                quit,
                worker,
            },
            input,
        ))
    }

    pub async fn shutdown(self) -> io::Result<()> {
        (self.quit)();
        let result = tokio::task::spawn_blocking(move || {
            self.worker
                .join()
                .map_err(|_| io::Error::other("PipeWire thread panicked"))?
        })
        .await?;
        eprintln!(
            "PipeWire underruns: {}, missing buffers: {}, sequence gaps: {}, overruns: {}",
            self.stats.underruns.load(Ordering::Relaxed),
            self.stats.missing_buffers.load(Ordering::Relaxed),
            self.stats.gaps.load(Ordering::Relaxed),
            self.stats.overruns.load(Ordering::Relaxed)
        );
        result
    }

    #[cfg(test)]
    pub fn fake(
        control: Arc<AudioControl>,
        state: watch::Sender<ConnectionState>,
        log: Arc<std::sync::Mutex<Vec<&'static str>>>,
    ) -> (Self, Input, oneshot::Sender<()>) {
        let (producer, _consumer) = HeapRb::<i16>::new(8 * SAMPLES).split();
        let stats = Arc::new(audio::Shared::default());
        let input = Input {
            producer,
            written: 0,
            stats: stats.clone(),
            control,
            state,
        };
        let (published, node) = oneshot::channel();
        published.send(42).unwrap();
        let (done, stopped) = oneshot::channel();
        let (quit_tx, quit_rx) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            quit_rx.recv().map_err(io::Error::other)?;
            log.lock().unwrap().push("source");
            Ok(())
        });
        let quit = Box::new(move || {
            let _ = quit_tx.send(());
        });
        (
            Self {
                stats,
                node,
                stopped,
                quit,
                worker,
            },
            input,
            done,
        )
    }
}

pub enum Cleanup {
    Usb(usb::Tunnel),
    Bluetooth(bluetooth::PendingProfile),
    Unconfirmed(String),
    #[cfg(test)]
    Mock(Box<dyn FnMut() -> io::Result<()> + Send>),
}

impl Cleanup {
    pub async fn retry(&mut self) -> io::Result<()> {
        match self {
            Self::Usb(tunnel) => tunnel.remove().await,
            Self::Bluetooth(profile) => profile.confirm().await,
            Self::Unconfirmed(error) => Err(io::Error::other(error.clone())),
            #[cfg(test)]
            Self::Mock(retry) => retry(),
        }
    }
}

pub struct TransportExit {
    pub input: Input,
    pub error: Option<io::Error>,
    pub cleanup: Option<Cleanup>,
}

pub struct TransportTask {
    pub cancel: CancellationToken,
    pub ready: Option<oneshot::Receiver<()>>,
    pub task: JoinHandle<TransportExit>,
}

impl TransportTask {
    pub fn start(mut input: Input, mode: Mode, port: u16, retry_initial: bool) -> Self {
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        let (ready_tx, ready) = oneshot::channel();
        let task = tokio::spawn(async move {
            let (error, cleanup) = if token.is_cancelled() {
                (None, None)
            } else if mode == Mode::Bt {
                bluetooth::listen(&mut input, &token, ready_tx, retry_initial).await
            } else {
                tcp_transport(&mut input, port, mode == Mode::Usb, &token, ready_tx).await
            };
            input.disconnect();
            TransportExit {
                input,
                error,
                cleanup,
            }
        });
        Self {
            cancel,
            ready: Some(ready),
            task,
        }
    }
}

async fn tcp_transport(
    input: &mut Input,
    port: u16,
    manage_usb: bool,
    cancel: &CancellationToken,
    ready: oneshot::Sender<()>,
) -> (Option<io::Error>, Option<Cleanup>) {
    let tcp = match TcpListener::bind(("127.0.0.1", port)).await {
        Ok(tcp) => tcp,
        Err(e) => return (Some(e), None),
    };
    eprintln!("MicLink Virtual Mic · 127.0.0.1:{port}");
    let monitor =
        manage_usb.then(|| tokio::spawn(usb::monitor(port, cancel.clone(), input.state.clone())));
    let _ = ready.send(());
    serve_tcp(input, tcp, cancel).await;
    input.disconnect();
    if let Some(monitor) = monitor {
        match monitor.await {
            Ok((tunnel, Err(e))) => return (Some(e), Some(Cleanup::Usb(tunnel))),
            Err(e) => {
                return (
                    Some(io::Error::other(e.to_string())),
                    Some(Cleanup::Unconfirmed(e.to_string())),
                )
            }
            Ok((_, Ok(()))) => {}
        }
    }
    (None, None)
}

async fn serve_tcp(input: &mut Input, tcp: TcpListener, cancel: &CancellationToken) {
    loop {
        let accepted = tokio::select! {
            _ = cancel.cancelled() => break,
            accepted = tcp.accept() => accepted,
        };
        match accepted {
            Ok((socket, _)) => {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = input.receive(socket) => {},
                }
            }
            Err(e) => {
                eprintln!("TCP accept: {e}");
                input.set_state(ConnectionState::Error(e.to_string()));
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    _ = time::sleep(time::Duration::from_millis(250)) => {},
                }
            }
        }
    }
    input.disconnect();
}

pub async fn select_default(node_id: u32) -> io::Result<()> {
    select_with(node_id, Path::new("pactl"), Path::new("wpctl")).await
}

async fn select_with(node_id: u32, pactl: &Path, wpctl: &Path) -> io::Result<()> {
    let deadline = time::Instant::now() + PROBE_TIMEOUT;
    let mut last_error = None;
    loop {
        let mut cmd = Command::new(pactl);
        cmd.args(["set-default-source", "miclink.source"]);
        match command_output(cmd, deadline).await {
            Ok(output) if output.status.success() => return Ok(()),
            Ok(output) => last_error = Some(command_error(&output)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let mut cmd = Command::new(wpctl);
                cmd.arg("set-default").arg(node_id.to_string());
                let output = command_output(cmd, deadline)
                    .await
                    .map_err(|e| io::Error::new(e.kind(), format!("wpctl: {e}")))?;
                return if output.status.success() {
                    Ok(())
                } else {
                    Err(command_error(&output))
                };
            }
            Err(e) if e.kind() == io::ErrorKind::TimedOut => return Err(last_error.unwrap_or(e)),
            Err(e) => return Err(e),
        }
        time::sleep_until(deadline.min(time::Instant::now() + time::Duration::from_millis(150)))
            .await;
        if time::Instant::now() >= deadline {
            return Err(last_error.unwrap_or_else(|| io::ErrorKind::TimedOut.into()));
        }
    }
}

pub async fn report(stats: &audio::Shared, transport: &str) {
    loop {
        time::sleep(time::Duration::from_secs(5)).await;
        let state = if stats.connected.load(Ordering::Relaxed) {
            "conectado"
        } else {
            "esperando"
        };
        eprintln!(
            "{transport} {state} · paquetes {} · underruns {} · huecos {} · desbordamientos {}",
            stats.packets.load(Ordering::Relaxed),
            stats.underruns.load(Ordering::Relaxed),
            stats.gaps.load(Ordering::Relaxed),
            stats.overruns.load(Ordering::Relaxed)
        );
    }
}

pub struct Input {
    producer: HeapProd<i16>,
    written: u64,
    stats: Arc<audio::Shared>,
    control: Arc<AudioControl>,
    state: watch::Sender<ConnectionState>,
}

impl Input {
    #[cfg(test)]
    pub fn test_write(&mut self, sample: i16) -> u64 {
        self.written += self.producer.push_slice(&[sample]) as u64;
        self.written
    }
    pub fn set_state(&self, state: ConnectionState) {
        self.state.send_if_modified(|current| {
            if *current == state {
                return false;
            }
            *current = state;
            true
        });
    }

    pub async fn receive(&mut self, socket: impl tokio::io::AsyncRead + Unpin) {
        self.stats
            .session_start
            .store(self.written, Ordering::Release);
        self.stats.connected.store(true, Ordering::Relaxed);
        self.set_state(ConnectionState::AwaitControl);
        if let Err(err) = session(
            socket,
            &mut self.producer,
            &mut self.written,
            &self.stats,
            &self.control,
            Some(&self.state),
        )
        .await
        {
            eprintln!("MicLink session ended: {err}");
        }
        self.disconnect();
    }

    pub fn disconnect(&self) {
        self.control.set_remote_muted(false);
        self.set_state(ConnectionState::Waiting);
        self.stats.connected.store(false, Ordering::Relaxed);
        self.stats
            .session_start
            .store(self.written, Ordering::Release);
    }
}

/// Per-socket sequence and playout state.
struct Reception {
    jitter: Jitter<Block>,
    remote_muted: Option<bool>,
    next_control: u32,
    started: bool,
    last_activity: Instant,
}

impl Reception {
    fn new(now: Instant) -> Self {
        Self {
            jitter: Jitter::default(),
            remote_muted: None,
            next_control: 0,
            started: false,
            last_activity: now,
        }
    }

    fn receive(&mut self, frame: Frame<'_>, now: Instant, stats: &audio::Shared) -> io::Result<()> {
        match frame {
            Frame::Control {
                seq,
                control: Control::MuteState(muted),
            } => {
                if self.remote_muted.is_none() && seq != 0 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                if seq.wrapping_sub(self.next_control) >= 1 << 31 {
                    return Ok(());
                }
                self.next_control = seq.wrapping_add(1);
                if self.remote_muted != Some(muted) {
                    self.remote_muted = Some(muted);
                    self.jitter = Jitter::default();
                    self.started = false;
                }
            }
            Frame::Audio { seq, pcm, .. } => {
                match self.remote_muted {
                    None => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "Falta MuteState inicial",
                        ))
                    }
                    Some(true) => return Ok(()),
                    Some(false) => {}
                }
                let mut block = [0; SAMPLES];
                for (sample, pair) in block.iter_mut().zip(pcm.as_chunks::<2>().0) {
                    *sample = i16::from_le_bytes(*pair);
                }
                match self.jitter.insert(seq, block, now) {
                    Insert::Ignored => return Ok(()),
                    Insert::Overrun => {
                        stats.overruns.fetch_add(1, Ordering::Relaxed);
                    }
                    Insert::Accepted => {}
                }
            }
        }
        stats.packets.fetch_add(1, Ordering::Relaxed);
        self.last_activity = now;
        Ok(())
    }
}

struct Playout<'a> {
    reception: Reception,
    processor: Processor,
    effective_muted: bool,
    producer: &'a mut HeapProd<i16>,
    written: &'a mut u64,
    stats: &'a audio::Shared,
    control: &'a AudioControl,
}

impl<'a> Playout<'a> {
    fn new(
        producer: &'a mut HeapProd<i16>,
        written: &'a mut u64,
        stats: &'a audio::Shared,
        control: &'a AudioControl,
        now: Instant,
    ) -> Self {
        control.set_remote_muted(false);
        Self {
            reception: Reception::new(now),
            processor: Processor::new(control.snapshot()),
            effective_muted: true,
            producer,
            written,
            stats,
            control,
        }
    }

    fn sync(&mut self, settings: Settings, initial: bool) {
        self.processor.release_disabled_noise(settings);
        if self.effective_muted == settings.muted {
            return;
        }
        if settings.muted {
            // Normal publication always reserves this entire transition block.
            if self.producer.vacant_len() >= SAMPLES {
                let block = self.processor.silence(self.producer.occupied_len() != 0);
                *self.written = self
                    .written
                    .saturating_add(self.producer.push_slice(block) as u64);
            }
        } else if !initial {
            self.processor.resume();
        }
        self.effective_muted = settings.muted;
    }

    fn settings(&self) -> Settings {
        let mut settings = self.control.snapshot();
        settings.muted |= self.reception.remote_muted.is_none();
        settings
    }

    fn receive(&mut self, frame: Frame<'_>, now: Instant) -> io::Result<()> {
        let previous = self.reception.remote_muted;
        self.reception.receive(frame, now, self.stats)?;
        let current = self.reception.remote_muted;
        if current != previous {
            if let Some(muted) = current {
                self.control.set_remote_muted(muted);
                eprintln!(
                    "Android · micrófono {}{}",
                    if muted { "silenciado" } else { "activado" },
                    if !muted && self.control.local_muted() {
                        " · silencio local vigente"
                    } else {
                        ""
                    }
                );
            }
        }
        self.sync(self.settings(), previous.is_none());
        Ok(())
    }

    fn replenish_silence(&mut self) {
        if self.producer.occupied_len() < 2 * SAMPLES {
            *self.written = self
                .written
                .saturating_add(self.producer.push_slice(&[0; SAMPLES]) as u64);
        }
    }

    fn tick(&mut self, now: Instant) -> io::Result<()> {
        if now.duration_since(self.reception.last_activity) >= time::Duration::from_secs(3) {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let settings = self.settings();
        self.sync(settings, false);
        if self.reception.remote_muted != Some(false) {
            self.replenish_silence();
            return Ok(());
        }
        self.reception.started |= self.reception.jitter.ready(now);
        if !self.reception.started {
            self.replenish_silence();
            return Ok(());
        }
        let block = self.reception.jitter.tick();
        if block.is_none() {
            self.stats.gaps.fetch_add(1, Ordering::Relaxed);
        }
        if settings.muted {
            self.replenish_silence();
        } else if self.producer.vacant_len() >= 2 * SAMPLES {
            let output = match block {
                Some(block) => self.processor.process(&block, settings),
                None => self.processor.gap(),
            };
            *self.written = self
                .written
                .saturating_add(self.producer.push_slice(output) as u64);
        } else {
            self.stats.overruns.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }
}

async fn session(
    mut socket: impl tokio::io::AsyncRead + Unpin,
    producer: &mut HeapProd<i16>,
    written: &mut u64,
    stats: &audio::Shared,
    control: &AudioControl,
    state: Option<&watch::Sender<ConnectionState>>,
) -> io::Result<()> {
    let mut decoder = Decoder::new();
    let mut playout = Playout::new(producer, written, stats, control, Instant::now());
    let mut bytes = [0; 4096];
    let mut timer = time::interval(INTERVAL);
    timer.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let mut eof = false;
    loop {
        tokio::select! {
            n = socket.read(&mut bytes), if !eof => {
                let n = n?;
                if n == 0 {
                    decoder.finish()?;
                    if playout.reception.jitter.is_empty() { return Ok(()); }
                    eof = true;
                    decoder = Decoder::new();
                } else {
                    let received = Instant::now();
                    let input = bytes.get(..n).ok_or(io::ErrorKind::InvalidData)?;
                    let mut result = Ok(());
                    decoder.feed(input, |frame| {
                        if result.is_ok() {
                            let previous = playout.reception.remote_muted;
                            result = playout.receive(frame, received);
                            if result.is_ok() && previous != playout.reception.remote_muted {
                                if let (Some(state), Some(remote_muted)) = (state, playout.reception.remote_muted) {
                                    state.send_replace(ConnectionState::Connected { remote_muted });
                                }
                            }
                        }
                    })?;
                    result?;
                }
            }
            _ = timer.tick() => playout.tick(Instant::now())?,
        }
        if eof && playout.reception.jitter.is_empty() {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn cancel_tcp_accept_and_partial_read_preserves_producer() -> io::Result<()> {
        use tokio::net::TcpStream;
        let stats = Arc::new(audio::Shared::default());
        let (producer, mut consumer) = HeapRb::<i16>::new(8 * SAMPLES).split();
        let control = Arc::new(AudioControl::new(false, false, 3000));
        let (state, mut changed) = watch::channel(ConnectionState::Waiting);
        let mut input = Input {
            producer,
            written: 0,
            stats: stats.clone(),
            control: control.clone(),
            state,
        };
        assert_eq!(input.test_write(1234), 1);
        for partial in [false, true] {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
            let addr = listener.local_addr()?;
            let stop = CancellationToken::new();
            let serving = serve_tcp(&mut input, listener, &stop);
            let client = async {
                if partial {
                    let mut socket = TcpStream::connect(addr).await?;
                    socket.write_all(b"MLNK").await?;
                    time::timeout(
                        time::Duration::from_secs(2),
                        changed.wait_for(|state| *state == ConnectionState::AwaitControl),
                    )
                    .await?
                    .map_err(io::Error::other)?;
                    assert!(!control.remote_muted());
                    stop.cancel();
                } else {
                    stop.cancel();
                }
                Ok::<_, io::Error>(())
            };
            let (_, result) = time::timeout(time::Duration::from_secs(3), async {
                tokio::join!(serving, client)
            })
            .await?;
            result?;
            assert_eq!(stats.session_start.load(Ordering::Acquire), input.written);
            assert!(!stats.connected.load(Ordering::Relaxed));
            assert!(!control.remote_muted());
            TcpListener::bind(addr).await?;
        }
        assert_eq!(
            consumer.skip(input.written as usize),
            input.written as usize
        );
        assert!(consumer.is_empty());
        let written = input.written;
        assert_eq!(input.test_write(5678), written + 1);
        assert_eq!(consumer.try_pop(), Some(5678));
        Ok(())
    }

    #[tokio::test]
    async fn default_source_retries_and_falls_back_only_for_missing_pactl() -> io::Result<()> {
        use std::{fs, os::unix::fs::PermissionsExt, time::SystemTime};

        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("miclink-default-{}-{stamp}", std::process::id()));
        fs::create_dir(&dir)?;
        let pactl = dir.join("pactl");
        let wpctl = dir.join("wpctl");
        let write_script = |path: &Path, body: &str| -> io::Result<()> {
            fs::write(
                path,
                format!("#!/bin/sh\ncd \"$(dirname \"$0\")\" || exit 1\n{body}\n"),
            )?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        };
        write_script(&wpctl, r#"echo "$*" >> fallback"#)?;
        let check_pactl_args = r#"[ "$*" = "set-default-source miclink.source" ] || exit 1"#;
        write_script(&pactl, check_pactl_args)?;
        select_with(42, &pactl, &wpctl).await?;

        write_script(
            &pactl,
            r#"if [ -f attempted ]; then exit 0; fi
touch attempted
exit 1"#,
        )?;
        select_with(42, &pactl, &wpctl).await?;
        assert!(dir.join("attempted").exists());

        write_script(&pactl, "echo 'source pending' >&2; exit 1")?;
        let error = select_with(42, &pactl, &wpctl).await.unwrap_err();
        assert!(error.to_string().contains("source pending"));

        write_script(&pactl, "echo $$ > pid; exec sleep 30")?;
        let error = time::timeout(
            time::Duration::from_secs(4),
            select_with(42, &pactl, &wpctl),
        )
        .await
        .map_err(io::Error::other)?
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        let pid = fs::read_to_string(dir.join("pid"))?;
        assert!(!Path::new("/proc").join(pid.trim()).exists());
        assert!(!dir.join("fallback").exists());

        fs::remove_file(&pactl)?;
        select_with(42, &pactl, &wpctl).await?;
        assert_eq!(
            fs::read_to_string(dir.join("fallback"))?,
            "set-default 42\n"
        );
        fs::remove_dir_all(dir)
    }

    fn control(seq: u32, muted: bool) -> Frame<'static> {
        Frame::Control {
            seq,
            control: Control::MuteState(muted),
        }
    }

    fn voice(seq: u32, pcm: &[u8]) -> Frame<'_> {
        Frame::Audio {
            seq,
            timestamp_us: u64::from(seq) * 10_000,
            pcm,
        }
    }

    fn fill_voice(playout: &mut Playout<'_>, t: Instant, pcm: &[u8]) -> io::Result<()> {
        for seq in 0..3 {
            playout.receive(voice(seq, pcm), t)?;
        }
        playout.tick(t)
    }

    #[test]
    fn l02_initial_mute() -> io::Result<()> {
        let stats = audio::Shared::default();
        let control_state = AudioControl::new(false, false, 0);
        let (mut tx, mut rx) = HeapRb::new(8 * SAMPLES).split();
        let mut written = 0;
        let t = Instant::now();
        let mut p = Playout::new(&mut tx, &mut written, &stats, &control_state, t);
        assert!(p.receive(voice(0, &[1; SAMPLES * 2]), t).is_err());
        p.receive(control(0, true), t)?;
        p.receive(voice(0, &[1; SAMPLES * 2]), t)?;
        p.tick(t)?;
        let mut samples = [1; SAMPLES];
        assert_eq!(rx.pop_slice(&mut samples), SAMPLES);
        assert_eq!(samples, [0; SAMPLES]);
        Ok(())
    }

    #[test]
    fn l03_tail_without_pcm() -> io::Result<()> {
        let stats = audio::Shared::default();
        let settings = AudioControl::new(false, false, 0);
        let (mut tx, mut rx) = HeapRb::new(8 * SAMPLES).split();
        let mut written = 0;
        let t = Instant::now();
        let mut p = Playout::new(&mut tx, &mut written, &stats, &settings, t);
        p.receive(control(0, false), t)?;
        let pcm = 12000i16.to_le_bytes().repeat(SAMPLES);
        fill_voice(&mut p, t, &pcm)?;
        p.receive(control(1, true), t)?;
        let mut first = [0; SAMPLES];
        let mut tail = [0; SAMPLES];
        assert_eq!(rx.pop_slice(&mut first), SAMPLES);
        assert_eq!(rx.pop_slice(&mut tail), SAMPLES);
        assert_eq!(first.last(), Some(&12000));
        for (i, value) in tail.iter().enumerate() {
            assert_eq!(
                *value,
                (12000.0 * (240usize.saturating_sub(i + 1)) as f32 / 240.0).round() as i16
            );
        }
        p.tick(t)?;
        assert_eq!(rx.pop_slice(&mut first), SAMPLES);
        assert_eq!(first, [0; SAMPLES]);
        Ok(())
    }

    #[test]
    fn l04_keepalives_and_drift() -> io::Result<()> {
        let stats = audio::Shared::default();
        let settings = AudioControl::new(false, false, 0);
        let (mut tx, mut rx) = HeapRb::new(8 * SAMPLES).split();
        let mut written = 0;
        let t = Instant::now();
        let mut p = Playout::new(&mut tx, &mut written, &stats, &settings, t);
        p.receive(control(0, true), t)?;
        for occupied in [959, 960, 961] {
            rx.skip(rx.occupied_len());
            assert_eq!(p.producer.push_slice(&vec![0; occupied]), occupied);
            p.replenish_silence();
            assert_eq!(
                rx.occupied_len(),
                occupied + if occupied < 960 { 480 } else { 0 }
            );
        }
        rx.skip(rx.occupied_len());
        p.replenish_silence();
        p.replenish_silence();
        for tick in 0..60_000u32 {
            let now = t + time::Duration::from_millis(u64::from(tick) * 10);
            if tick % 100 == 0 {
                p.receive(control(1 + tick / 100, true), now)?;
            }
            p.tick(now)?;
            assert!(rx.occupied_len() < 1440);
            let take = if tick % 10 == 0 { 479 } else { 480 };
            assert_eq!(rx.skip(take), take);
        }
        assert_eq!(stats.gaps.load(Ordering::Relaxed), 0);
        assert_eq!(stats.overruns.load(Ordering::Relaxed), 0);
        assert_eq!(stats.packets.load(Ordering::Relaxed), 601);
        Ok(())
    }

    #[test]
    fn l05_replays_timeout() -> io::Result<()> {
        let stats = audio::Shared::default();
        let settings = AudioControl::new(false, false, 0);
        let (mut tx, _rx) = HeapRb::new(8 * SAMPLES).split();
        let mut written = 0;
        let t = Instant::now();
        let mut p = Playout::new(&mut tx, &mut written, &stats, &settings, t);
        p.receive(control(0, true), t)?;
        for seq in [0, u32::MAX, 1 + (1 << 31)] {
            p.receive(control(seq, false), t + time::Duration::from_secs(2))?;
        }
        assert_eq!(
            p.tick(t + time::Duration::from_secs(3)).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        Ok(())
    }

    #[test]
    fn l06_resume_new_prefill() -> io::Result<()> {
        let stats = audio::Shared::default();
        let settings = AudioControl::new(false, false, 0);
        let (mut tx, mut rx) = HeapRb::new(8 * SAMPLES).split();
        let mut written = 0;
        let t = Instant::now();
        let mut p = Playout::new(&mut tx, &mut written, &stats, &settings, t);
        p.receive(control(0, false), t)?;
        fill_voice(&mut p, t, &[1; SAMPLES * 2])?;
        p.receive(control(1, true), t)?;
        rx.skip(rx.occupied_len());
        let now = t + time::Duration::from_secs(1);
        p.receive(control(2, false), now)?;
        let pcm = 12000i16.to_le_bytes().repeat(SAMPLES);
        p.receive(voice(100, &pcm), now)?;
        p.tick(now)?;
        let mut out = [1; SAMPLES];
        assert_eq!(rx.pop_slice(&mut out), SAMPLES);
        assert_eq!(out, [0; SAMPLES]);
        p.receive(voice(101, &pcm), now)?;
        p.receive(voice(102, &pcm), now)?;
        p.tick(now)?;
        assert_eq!(rx.pop_slice(&mut out), SAMPLES);
        assert_eq!(out.first(), Some(&50));
        assert_eq!(out.last(), Some(&12000));
        Ok(())
    }

    #[test]
    fn l07_transition_reserved() -> io::Result<()> {
        let stats = audio::Shared::default();
        let settings = AudioControl::new(false, false, 0);
        let (mut tx, rx) = HeapRb::new(8 * SAMPLES).split();
        let mut written = 0;
        let t = Instant::now();
        let mut p = Playout::new(&mut tx, &mut written, &stats, &settings, t);
        p.receive(control(0, false), t)?;
        for seq in 0..8 {
            p.receive(voice(seq, &[1; SAMPLES * 2]), t)?;
        }
        for _ in 0..8 {
            p.tick(t)?;
        }
        assert_eq!(rx.occupied_len(), 7 * SAMPLES);
        assert_eq!(stats.overruns.load(Ordering::Relaxed), 1);
        p.receive(control(1, true), t)?;
        assert_eq!(rx.occupied_len(), 8 * SAMPLES);
        p.tick(t)?;
        assert_eq!(rx.occupied_len(), 8 * SAMPLES);
        assert_eq!(stats.overruns.load(Ordering::Relaxed), 1);
        Ok(())
    }

    #[test]
    fn l09_mixed_read_order() -> io::Result<()> {
        let stats = audio::Shared::default();
        let settings = AudioControl::new(false, false, 0);
        let (mut tx, mut rx) = HeapRb::new(8 * SAMPLES).split();
        let mut written = 0;
        let t = Instant::now();
        let mut p = Playout::new(&mut tx, &mut written, &stats, &settings, t);
        let mut bytes = Vec::new();
        for frame in [
            control(0, false),
            voice(0, &[1; SAMPLES * 2]),
            control(1, true),
            voice(1, &[2; SAMPLES * 2]),
            control(2, false),
            voice(2, &[3; SAMPLES * 2]),
            control(3, true),
        ] {
            frame.encode(&mut bytes)?;
        }
        let mut result = Ok(());
        Decoder::new().feed(&bytes, |frame| {
            if result.is_ok() {
                result = p.receive(frame, t);
            }
        })?;
        result?;
        p.tick(t)?;
        assert!(p.reception.jitter.is_empty());
        assert_eq!(p.reception.remote_muted, Some(true));
        assert_eq!(stats.packets.load(Ordering::Relaxed), 6);
        assert!(rx.pop_iter().all(|v| v == 0));
        Ok(())
    }

    #[test]
    fn l01_control_sequence_and_resume() -> io::Result<()> {
        let stats = audio::Shared::default();
        let t = Instant::now();
        let mut reception = Reception::new(t);
        let pcm = Frame::Audio {
            seq: 99,
            timestamp_us: 0,
            pcm: &[0; SAMPLES * 2],
        };
        let control = |seq, muted| Frame::Control {
            seq,
            control: Control::MuteState(muted),
        };
        assert!(reception.receive(pcm, t, &stats).is_err());
        reception.receive(control(0, false), t, &stats)?;
        reception.receive(pcm, t, &stats)?;
        assert!(!reception.jitter.is_empty());
        reception.receive(control(1, true), t, &stats)?;
        assert!(reception.jitter.is_empty());
        let next = t + time::Duration::from_secs(1);
        reception.receive(control(1, false), next, &stats)?;
        reception.receive(pcm, next, &stats)?;
        assert_eq!(reception.last_activity, t);
        assert_eq!(reception.remote_muted, Some(true));
        reception.receive(control(2, false), next, &stats)?;
        reception.receive(pcm, next, &stats)?;
        assert_eq!(reception.jitter.tick(), Some([0; SAMPLES]));
        Ok(())
    }

    #[tokio::test]
    async fn partial_bytes_do_not_extend_session_timeout() -> io::Result<()> {
        let stats = audio::Shared::default();
        let (mut producer, _consumer) = HeapRb::<i16>::new(8 * SAMPLES).split();
        let (mut writer, socket) = tokio::io::duplex(32);
        let mut written = 0;
        let control = AudioControl::new(false, false, 0);
        let result = tokio::select! {
            result = session(socket, &mut producer, &mut written, &stats, &control, None) => result,
            _ = async {
                for byte in b"MLNK" {
                    writer.write_all(&[*byte]).await?;
                    time::sleep(time::Duration::from_secs(1)).await;
                }
                Ok::<_, io::Error>(())
            } => return Err(io::Error::other("partial header kept session open")),
        };
        assert_eq!(
            result.err().map(|e| e.kind()),
            Some(io::ErrorKind::TimedOut)
        );
        assert!(written <= (3 * SAMPLES) as u64);
        Ok(())
    }

    #[tokio::test]
    #[expect(
        clippy::unwrap_used,
        clippy::indexing_slicing,
        reason = "fixed test fixture"
    )]
    async fn l08_fragmented_reconnect_resets_decoder_and_sequence() {
        let stats = Arc::new(audio::Shared::default());
        let (producer, mut consumer) = HeapRb::<i16>::new(8 * SAMPLES).split();
        let mut input = Input {
            producer,
            written: 0,
            stats: stats.clone(),
            control: Arc::new(AudioControl::new(false, false, 0)),
            state: watch::channel(ConnectionState::Waiting).0,
        };
        let mut frame = Vec::new();
        Frame::Audio {
            seq: 0,
            timestamp_us: 0,
            pcm: &[1; SAMPLES * 2],
        }
        .encode(&mut frame)
        .unwrap();

        let mut bad = frame.clone();
        bad[23..27].fill(255);
        bad.extend_from_slice(&frame);
        input.receive(bad.as_slice()).await;
        assert!(!stats.connected.load(Ordering::Relaxed));
        let mut incompatible = frame.clone();
        incompatible[4] = 1;
        input.receive(incompatible.as_slice()).await;
        input.receive(&frame[..17]).await;
        assert_eq!(stats.packets.load(Ordering::Relaxed), 0);
        for count in 1..=2 {
            let (mut writer, socket) = tokio::io::duplex(13);
            let mut initial = Vec::new();
            Frame::Control {
                seq: 0,
                control: Control::MuteState(false),
            }
            .encode(&mut initial)
            .unwrap();
            tokio::join!(
                async {
                    writer.write_all(&initial).await.unwrap();
                    writer.write_all(&frame).await.unwrap();
                    writer.shutdown().await.unwrap();
                },
                input.receive(socket)
            );
            assert!(!stats.connected.load(Ordering::Relaxed));
            assert_eq!(stats.packets.load(Ordering::Relaxed), count * 2);
            assert_eq!(stats.session_start.load(Ordering::Acquire), input.written);
            let mut samples = [0; SAMPLES];
            let mut found = false;
            while consumer.pop_slice(&mut samples) == SAMPLES {
                if samples.last() == Some(&257) {
                    found = true;
                }
            }
            assert!(found);
        }
    }
}
