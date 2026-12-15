use crate::session::{
    mark_streaming, retrying, Transport, AUDIO_RESTARTS, CANCEL, OVERRUNS, PACKETS, TCP_RECONNECTS,
};
use miclink_proto::{Format, Frame};
use oboe::{
    AudioApi, AudioInputCallback, AudioInputStreamSafe, AudioStream, AudioStreamBuilder,
    DataCallbackResult, Mono, PerformanceMode,
};
use ringbuf::{traits::*, HeapProd, HeapRb};
use std::{
    io::{self, Write},
    net::{TcpStream, ToSocketAddrs},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const SAMPLES: usize = 480;

#[derive(Clone, Copy)]
struct Block {
    index: u64,
    samples: [i16; SAMPLES],
}

struct Capture {
    producer: HeapProd<Block>,
    block: Block,
    used: usize,
}

static CAPTURE_FAILED: AtomicBool = AtomicBool::new(false);

impl AudioInputCallback for Capture {
    type FrameType = (i16, Mono);

    fn on_audio_ready(
        &mut self,
        _: &mut dyn AudioInputStreamSafe,
        mut samples: &[i16],
    ) -> DataCallbackResult {
        if CANCEL.load(Ordering::Acquire) {
            return DataCallbackResult::Stop;
        }
        while !samples.is_empty() {
            let Some(dst) = self.block.samples.get_mut(self.used..) else {
                CAPTURE_FAILED.store(true, Ordering::Release);
                return DataCallbackResult::Stop;
            };
            let take = samples.len().min(dst.len());
            let (src, rest) = samples.split_at(take);
            dst.split_at_mut(take).0.copy_from_slice(src);
            self.used += take;
            samples = rest;
            if self.used == SAMPLES {
                if self.producer.try_push(self.block).is_err() {
                    OVERRUNS.fetch_add(1, Ordering::Relaxed);
                }
                self.used = 0;
                self.block.index += 1;
            }
        }
        DataCallbackResult::Continue
    }

    fn on_error_after_close(&mut self, _: &mut dyn AudioInputStreamSafe, _: oboe::Error) {
        CAPTURE_FAILED.store(true, Ordering::Release);
    }
}

fn connect(host: &str, port: u16) -> io::Result<TcpStream> {
    let mut error = io::Error::other("Host sin dirección TCP");
    for address in (host, port).to_socket_addrs()? {
        if CANCEL.load(Ordering::Acquire) {
            break;
        }
        match TcpStream::connect_timeout(&address, Duration::from_millis(500)) {
            Ok(socket) => return Ok(socket),
            Err(e) => error = e,
        }
    }
    Err(error)
}

pub(super) fn run(transport: Transport) -> io::Result<()> {
    let mut delay_ms = 200;
    let mut connected = false;
    let mut origin = None;
    let mut captured = false;
    while !CANCEL.load(Ordering::Acquire) {
        let before = PACKETS.load(Ordering::Relaxed);
        match attempt(&transport, &mut connected, &mut captured, &mut origin) {
            Ok(()) => break,
            Err(error) => retrying(&error),
        }
        if PACKETS.load(Ordering::Relaxed) != before {
            delay_ms = 200;
        }
        for _ in 0..delay_ms / 20 {
            if CANCEL.load(Ordering::Acquire) {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(20));
        }
        delay_ms = (delay_ms * 2).min(2000);
    }
    Ok(())
}

fn attempt(
    transport: &Transport,
    connected: &mut bool,
    captured: &mut bool,
    origin: &mut Option<Instant>,
) -> io::Result<()> {
    let mut socket = match transport {
        Transport::Tcp(host, port) => {
            let socket = connect(host.trim(), *port)?;
            if *connected {
                TCP_RECONNECTS.fetch_add(1, Ordering::Relaxed);
            }
            *connected = true;
            socket.set_nodelay(true)?;
            socket.set_write_timeout(Some(Duration::from_millis(500)))?;
            // Only TCP opens a new transport session on AAudio restart.
            *origin = None;
            Some(socket)
        }
        Transport::External(_) => None,
    };
    if CANCEL.load(Ordering::Acquire) {
        return Ok(());
    }
    let (producer, mut consumer) = HeapRb::<Block>::new(8).split();
    CAPTURE_FAILED.store(false, Ordering::Release);
    let callback = Capture {
        producer,
        block: Block {
            // Linux keeps ticking during external AAudio retries. Account for
            // the silent intervals so resumed blocks are not permanently late.
            index: origin.map_or(0, |start| (start.elapsed().as_millis() / 10) as u64),
            samples: [0; SAMPLES],
        },
        used: 0,
    };
    let mut stream = AudioStreamBuilder::default()
        .set_input()
        .set_mono()
        .set_i16()
        .set_audio_api(AudioApi::AAudio)
        .set_sample_rate(48_000)
        .set_performance_mode(PerformanceMode::LowLatency)
        .set_callback(callback)
        .open_stream()
        .map_err(|e| io::Error::other(format!("AAudio open: {e:?}")))?;
    stream
        .start()
        .map_err(|e| io::Error::other(format!("AAudio start: {e:?}")))?;
    origin.get_or_insert_with(Instant::now);
    if *captured {
        AUDIO_RESTARTS.fetch_add(1, Ordering::Relaxed);
    }
    *captured = true;
    mark_streaming();
    let mut last_block = Instant::now();
    let mut wire = Vec::with_capacity(27 + SAMPLES * 2);
    while !CANCEL.load(Ordering::Acquire) {
        if CAPTURE_FAILED.load(Ordering::Acquire) {
            return Err(io::Error::other("Captura AAudio desconectada"));
        }
        let Some(block) = consumer.try_pop() else {
            // Some routes stop delivering callbacks without reporting an error.
            if last_block.elapsed() >= Duration::from_secs(2) {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "AAudio sin muestras",
                ));
            }
            thread::sleep(Duration::from_millis(2));
            continue;
        };
        last_block = Instant::now();
        let mut pcm = [0; SAMPLES * 2];
        for (dst, sample) in pcm.as_chunks_mut::<2>().0.iter_mut().zip(block.samples) {
            *dst = sample.to_le_bytes();
        }
        wire.clear();
        Frame {
            seq: block.index as u32,
            timestamp_us: block.index * 10_000,
            format: Format::MONO_48K,
            pcm: &pcm,
        }
        .encode(&mut wire)?;
        if let Some(socket) = &mut socket {
            socket.write_all(&wire)?;
        } else if let Transport::External(tx) = transport {
            match tx.try_send(wire.clone()) {
                Ok(()) => (),
                Err(std::sync::mpsc::TrySendError::Full(_)) => {
                    OVERRUNS.fetch_add(1, Ordering::Relaxed);
                }
                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => return Ok(()),
            }
        }
        PACKETS.fetch_add(1, Ordering::Relaxed);
    }
    Ok(())
}
