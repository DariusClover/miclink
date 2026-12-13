use super::{audio, usb, Block, INTERVAL, SAMPLES};
use miclink_proto::{
    jitter::{Insert, Jitter},
    Decoder, Format,
};
use ringbuf::{traits::*, HeapProd, HeapRb};
use std::{
    io,
    sync::{atomic::Ordering, Arc},
    thread,
    time::Instant,
};
use tokio::{
    io::AsyncReadExt,
    net::{TcpListener, TcpStream},
    signal::unix::{signal, SignalKind},
    sync::oneshot,
    time,
};

pub async fn run(port: u16, manage_usb: bool, set_default: bool) -> io::Result<()> {
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    eprintln!("MicLink Virtual Mic · 127.0.0.1:{port}");
    let (producer, consumer) = HeapRb::<i16>::new(8 * SAMPLES).split();
    let stats = Arc::new(audio::Shared::default());
    let output = audio::Output::new(consumer, stats.clone());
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
    let result = tokio::select! {
        r = accept(listener, producer, &stats) => r,
        _ = interrupt.recv() => Ok(()),
        _ = terminate.recv() => Ok(()),
        _ = report(&stats) => Ok(()),
        _ = select_default(), if set_default => Ok(()),
        _ = stopped => Ok(()),
    };
    let _ = quit.send(());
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

async fn select_default() {
    for retry in 0..20 {
        match usb::command("pactl", &["set-default-source", "miclink.source"]).await {
            Ok(_) => {
                eprintln!("Entrada predeterminada: MicLink Virtual Mic");
                break;
            }
            Err(error) if retry == 19 || error.kind() == io::ErrorKind::NotFound => {
                eprintln!("No se pudo seleccionar miclink.source con pactl: {error}");
                break;
            }
            Err(_) => time::sleep(time::Duration::from_millis(250)).await,
        }
    }
    std::future::pending::<()>().await;
}

async fn report(stats: &audio::Shared) {
    loop {
        time::sleep(time::Duration::from_secs(5)).await;
        let state = if stats.connected.load(Ordering::Relaxed) {
            "conectado"
        } else {
            "esperando"
        };
        eprintln!(
            "TCP {state} · paquetes {} · underruns {} · huecos {} · desbordamientos {}",
            stats.packets.load(Ordering::Relaxed),
            stats.underruns.load(Ordering::Relaxed),
            stats.gaps.load(Ordering::Relaxed),
            stats.overruns.load(Ordering::Relaxed)
        );
    }
}

async fn accept(
    listener: TcpListener,
    mut producer: HeapProd<i16>,
    stats: &audio::Shared,
) -> io::Result<()> {
    let mut written = 0u64;
    loop {
        let (socket, _) = listener.accept().await?;
        // Only the RT consumer may advance its read index.
        stats.session_start.store(written, Ordering::Release);
        stats.connected.store(true, Ordering::Relaxed);
        if let Err(err) = session(socket, &mut producer, &mut written, stats).await {
            eprintln!("MicLink session ended: {err}");
        }
        stats.connected.store(false, Ordering::Relaxed);
        stats.session_start.store(written, Ordering::Release);
    }
}

async fn session(
    mut socket: TcpStream,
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
    let mut last_data = Instant::now();
    loop {
        tokio::select! {
            n = socket.read(&mut bytes), if !eof => {
                let n = n?;
                if n == 0 { eof = true; }
                else {
                    let received = Instant::now();
                    last_data = received;
                    decoder.feed(&bytes[..n], |frame| {
                        stats.packets.fetch_add(1, Ordering::Relaxed);
                        let mut block = [0; SAMPLES];
                        for (sample, pair) in block.iter_mut().zip(frame.pcm.as_chunks::<2>().0) {
                            *sample = i16::from_le_bytes(*pair);
                        }
                        if jitter.insert(frame.seq, block, received) == Insert::Overrun {
                            stats.overruns.fetch_add(1, Ordering::Relaxed);
                        }
                    })?;
                }
            }
            _ = timer.tick() => {
                if last_data.elapsed() >= time::Duration::from_secs(3) {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                started |= jitter.ready(Instant::now());
                if started {
                    let block = jitter.tick().unwrap_or_else(|| {
                        stats.gaps.fetch_add(1, Ordering::Relaxed);
                        [0; SAMPLES]
                    });
                    if producer.vacant_len() >= SAMPLES {
                        *written += producer.push_slice(&block) as u64;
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
