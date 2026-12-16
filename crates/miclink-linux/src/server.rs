use super::{
    audio, bluetooth, command_error, command_output, usb, Block, Mode, INTERVAL, PROBE_TIMEOUT,
    SAMPLES,
};
use miclink_proto::{
    jitter::{Insert, Jitter},
    Decoder, Format,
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
    signal::unix::{signal, SignalKind},
    sync::oneshot,
    time,
};

pub async fn run(port: u16, mode: Mode, set_default: bool) -> io::Result<()> {
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let manage_usb = matches!(mode, Mode::Usb);
    let (listener, transport) = if matches!(mode, Mode::Bt) {
        eprintln!("MicLink Virtual Mic · miclink.source · Bluetooth Classic");
        (None, "RFCOMM")
    } else {
        let listener = TcpListener::bind(("127.0.0.1", port)).await?;
        eprintln!("MicLink Virtual Mic · 127.0.0.1:{port}");
        (Some(listener), "TCP")
    };
    let (producer, consumer) = HeapRb::<i16>::new(8 * SAMPLES).split();
    let stats = Arc::new(audio::Shared::default());
    let (published, node) = oneshot::channel();
    let output = audio::Output::new(consumer, stats.clone(), set_default.then_some(published));
    let (quit, commands) = pipewire::channel::channel();
    let (done, stopped) = oneshot::channel();
    let worker = thread::Builder::new()
        .name("miclink-pipewire".into())
        .spawn(move || {
            let result = audio::run(output, commands).map_err(|e| io::Error::other(e.to_string()));
            let _ = done.send(());
            result
        })?;
    let (stop, cancel) = oneshot::channel();
    let monitor = manage_usb.then(|| tokio::spawn(usb::monitor(port, cancel)));
    let mut input = Input {
        producer,
        written: 0,
        stats: &stats,
    };
    let result = tokio::select! {
        r = async {
            match listener {
                Some(tcp) => loop {
                    match tcp.accept().await {
                        Ok((socket, _)) => input.receive(socket).await,
                        Err(e) => {
                            eprintln!("TCP accept: {e}");
                            time::sleep(time::Duration::from_millis(250)).await;
                        }
                    }
                },
                None => bluetooth::listen(&mut input).await,
            }
        } => r,
        _ = interrupt.recv() => Ok(()),
        _ = terminate.recv() => Ok(()),
        _ = report(&stats, transport) => Ok(()),
        r = async {
            let id = node.await.map_err(|_| io::Error::other("PipeWire cerró antes de publicar miclink.source"))?;
            select_default(id).await?;
            eprintln!("Entrada predeterminada: MicLink Virtual Mic");
            std::future::pending().await
        }, if set_default => r,
        _ = stopped => Ok(()),
    };
    let _ = quit.send(());
    if matches!(mode, Mode::Bt) {
        // ProfileHandle schedules UnregisterProfile on the Tokio runtime on drop.
        tokio::task::yield_now().await;
    }
    let _ = stop.send(());
    if let Some(task) = monitor {
        task.await?;
    }
    worker
        .join()
        .map_err(|_| io::Error::other("PipeWire thread panicked"))??;
    eprintln!(
        "PipeWire underruns: {}, missing buffers: {}, sequence gaps: {}, overruns: {}",
        stats.underruns.load(Ordering::Relaxed),
        stats.missing_buffers.load(Ordering::Relaxed),
        stats.gaps.load(Ordering::Relaxed),
        stats.overruns.load(Ordering::Relaxed)
    );
    result
}

async fn select_default(node_id: u32) -> io::Result<()> {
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

async fn report(stats: &audio::Shared, transport: &str) {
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

pub struct Input<'a> {
    producer: HeapProd<i16>,
    written: u64,
    stats: &'a audio::Shared,
}

impl Input<'_> {
    pub async fn receive(&mut self, socket: impl tokio::io::AsyncRead + Unpin) {
        self.stats
            .session_start
            .store(self.written, Ordering::Release);
        self.stats.connected.store(true, Ordering::Relaxed);
        if let Err(err) = session(socket, &mut self.producer, &mut self.written, self.stats).await {
            eprintln!("MicLink session ended: {err}");
        }
        self.disconnect();
    }

    pub fn disconnect(&self) {
        self.stats.connected.store(false, Ordering::Relaxed);
        self.stats
            .session_start
            .store(self.written, Ordering::Release);
    }
}

async fn session(
    mut socket: impl tokio::io::AsyncRead + Unpin,
    producer: &mut HeapProd<i16>,
    written: &mut u64,
    stats: &audio::Shared,
) -> io::Result<()> {
    let mut decoder = Decoder::new(Some(Format::MONO_48K));
    let mut jitter = Jitter::<Block>::default();
    let mut bytes = [0; 4096];
    let mut timer = time::interval(INTERVAL);
    timer.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let mut started = false;
    let mut eof = false;
    let mut last_frame = Instant::now();
    loop {
        tokio::select! {
            n = socket.read(&mut bytes), if !eof => {
                let n = n?;
                if n == 0 { eof = true; }
                else {
                    let received = Instant::now();
                    let input = bytes.get(..n).ok_or(io::ErrorKind::InvalidData)?;
                    decoder.feed(input, |frame| {
                        stats.packets.fetch_add(1, Ordering::Relaxed);
                        let mut block = [0; SAMPLES];
                        for (sample, pair) in block.iter_mut().zip(frame.pcm.as_chunks::<2>().0) {
                            *sample = i16::from_le_bytes(*pair);
                        }
                        // Partial reads and replays must not keep the only session alive.
                        match jitter.insert(frame.seq, block, received) {
                            Insert::Ignored => return,
                            Insert::Overrun => { stats.overruns.fetch_add(1, Ordering::Relaxed); }
                            Insert::Accepted => {}
                        }
                        last_frame = received;
                    })?;
                }
            }
            _ = timer.tick() => {
                if last_frame.elapsed() >= time::Duration::from_secs(3) {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                started |= jitter.ready(Instant::now());
                if started {
                    let block = jitter.tick().unwrap_or_else(|| {
                        stats.gaps.fetch_add(1, Ordering::Relaxed);
                        [0; SAMPLES]
                    });
                    if producer.vacant_len() >= SAMPLES {
                        *written = written.saturating_add(producer.push_slice(&block) as u64);
                    } else {
                        stats.overruns.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
        if eof && jitter.is_empty() {
            return decoder.finish();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miclink_proto::Frame;
    use tokio::io::AsyncWriteExt;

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

    #[tokio::test]
    async fn partial_bytes_do_not_extend_session_timeout() -> io::Result<()> {
        let stats = audio::Shared::default();
        let (mut producer, _consumer) = HeapRb::<i16>::new(8 * SAMPLES).split();
        let (mut writer, socket) = tokio::io::duplex(32);
        let mut written = 0;
        let result = tokio::select! {
            result = session(socket, &mut producer, &mut written, &stats) => result,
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
        assert_eq!(written, 0);
        Ok(())
    }

    #[tokio::test]
    #[expect(
        clippy::unwrap_used,
        clippy::indexing_slicing,
        reason = "fixed test fixture"
    )]
    async fn fragmented_reconnect_resets_decoder_and_sequence() {
        let stats = audio::Shared::default();
        let (producer, mut consumer) = HeapRb::<i16>::new(8 * SAMPLES).split();
        let mut input = Input {
            producer,
            written: 0,
            stats: &stats,
        };
        let mut frame = Vec::new();
        Frame {
            seq: 0,
            timestamp_us: 0,
            format: Format::MONO_48K,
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
        incompatible[4] = 2;
        input.receive(incompatible.as_slice()).await;
        input.receive(&frame[..17]).await;
        assert_eq!(stats.packets.load(Ordering::Relaxed), 0);
        for count in 1..=2 {
            let (mut writer, socket) = tokio::io::duplex(13);
            tokio::join!(
                async {
                    writer.write_all(&frame).await.unwrap();
                    writer.shutdown().await.unwrap();
                },
                input.receive(socket)
            );
            assert!(!stats.connected.load(Ordering::Relaxed));
            assert_eq!(stats.packets.load(Ordering::Relaxed), count);
            assert_eq!(
                stats.session_start.load(Ordering::Acquire),
                count * SAMPLES as u64
            );
            let mut samples = [0; SAMPLES];
            assert_eq!(consumer.pop_slice(&mut samples), SAMPLES);
            assert_eq!(samples, [257; SAMPLES]);
        }
    }
}
