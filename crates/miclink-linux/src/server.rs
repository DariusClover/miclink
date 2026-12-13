use super::{audio, Block, ADDRESS, INTERVAL, SAMPLES};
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
    sync::oneshot,
    time,
};

pub async fn run() -> io::Result<()> {
    let listener = TcpListener::bind(ADDRESS).await?;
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
    let result = tokio::select! {
        r = accept(listener, producer, &stats) => r,
        r = tokio::signal::ctrl_c() => r,
        _ = stopped => Ok(()),
    };
    let _ = quit.send(());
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
        if let Err(err) = session(socket, &mut producer, &mut written, stats).await {
            eprintln!("MicLink session ended: {err}");
        }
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
    loop {
        tokio::select! {
            n = socket.read(&mut bytes), if !eof => {
                let n = n?;
                if n == 0 { eof = true; }
                else {
                    let received = Instant::now();
                    decoder.feed(&bytes[..n], |frame| {
                        let mut block = [0; SAMPLES];
                        for (sample, pair) in block.iter_mut().zip(frame.pcm.chunks_exact(2)) {
                            *sample = i16::from_le_bytes([pair[0], pair[1]]);
                        }
                        if jitter.insert(frame.seq, block, received) == Insert::Overrun {
                            stats.overruns.fetch_add(1, Ordering::Relaxed);
                        }
                    })?;
                }
            }
            _ = timer.tick() => {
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
