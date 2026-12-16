use pipewire as pw;
use pw::{
    properties::properties,
    spa,
    stream::{Stream, StreamBox, StreamFlags, StreamState},
};
use ringbuf::{traits::Consumer, HeapCons};
use std::{
    cell::RefCell,
    error::Error,
    io,
    rc::Rc,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
};

#[derive(Default)]
pub struct Shared {
    pub connected: AtomicBool,
    pub packets: AtomicU64,
    pub session_start: AtomicU64,
    pub underruns: AtomicU64,
    pub missing_buffers: AtomicU64,
    pub overruns: AtomicU64,
    pub gaps: AtomicU64,
}

pub struct Output {
    published: Option<tokio::sync::oneshot::Sender<u32>>,
    pcm: HeapCons<i16>,
    consumed: u64,
    stats: Arc<Shared>,
}

impl Output {
    pub fn new(
        pcm: HeapCons<i16>,
        stats: Arc<Shared>,
        published: Option<tokio::sync::oneshot::Sender<u32>>,
    ) -> Self {
        Self {
            pcm,
            consumed: 0,
            published,
            stats,
        }
    }

    fn fill(&mut self, out: &mut [u8]) {
        let stale = self
            .stats
            .session_start
            .load(Ordering::Acquire)
            .saturating_sub(self.consumed);
        let skipped = self.pcm.skip(usize::try_from(stale).unwrap_or(usize::MAX));
        self.consumed = self.consumed.saturating_add(skipped as u64);

        // One ring snapshot per quantum. PopIter commits the read cursor on drop.
        let (samples, tail) = out.as_chunks_mut::<2>();
        let mut pcm = self.pcm.pop_iter();
        let count = samples.len().min(pcm.len());
        if count < samples.len() || !tail.is_empty() {
            self.stats.underruns.fetch_add(1, Ordering::Relaxed);
        }
        for dst in samples {
            *dst = pcm.next().unwrap_or_default().to_le_bytes();
        }
        tail.fill(0);
        self.consumed = self.consumed.saturating_add(count as u64);
    }
}

fn process(stream: &Stream, output: &mut Output) {
    let Some(mut buffer) = stream.dequeue_buffer() else {
        output.stats.missing_buffers.fetch_add(1, Ordering::Relaxed);
        return;
    };
    let requested = buffer.requested();
    let Some(data) = buffer.datas_mut().first_mut() else {
        output.stats.missing_buffers.fetch_add(1, Ordering::Relaxed);
        return;
    };
    // libspa's chunk_mut asserts that the metadata pointer is non-null.
    if data.as_raw().chunk.is_null() {
        output.stats.missing_buffers.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let size = if let Some(dst) = data.data() {
        let capacity = dst.len() / 2;
        let frames = if requested == 0 {
            capacity
        } else {
            requested.min(capacity as u64) as usize
        };
        let Some(out) = dst.get_mut(..frames * 2) else {
            output.stats.missing_buffers.fetch_add(1, Ordering::Relaxed);
            return;
        };
        output.fill(out);
        out.len()
    } else {
        output.stats.missing_buffers.fetch_add(1, Ordering::Relaxed);
        0
    };
    let chunk = data.chunk_mut();
    *chunk.offset_mut() = 0;
    *chunk.stride_mut() = 2;
    *chunk.size_mut() = size as u32;
}

pub fn run(mut output: Output, commands: pw::channel::Receiver<()>) -> Result<(), Box<dyn Error>> {
    pw::init();
    let mainloop = Rc::new(pw::main_loop::MainLoopBox::new(None)?);
    let context = pw::context::ContextBox::new(mainloop.loop_(), None)?;
    let core = context.connect(None)?;
    let quit = mainloop.clone();
    let _commands = commands.attach(mainloop.loop_(), move |()| quit.quit());
    let stream = StreamBox::new(
        &core,
        "MicLink Virtual Mic",
        properties! {
            "media.type" => "Audio", "media.category" => "Capture", "media.class" => "Audio/Source",
            "node.name" => "miclink.source", "node.description" => "MicLink Virtual Mic",
            "node.virtual" => "true", "node.always-process" => "true",
        },
    )?;
    let quit = mainloop.clone();
    let failure = Rc::new(RefCell::new(None));
    let core_error = failure.clone();
    let core_loop = mainloop.clone();
    let _core_listener = core
        .add_listener_local()
        .error(move |id, _, code, message| {
            if id == pw::core::PW_ID_CORE {
                *core_error.borrow_mut() = Some(format!("PipeWire core ({code}): {message}"));
                core_loop.quit();
            }
        })
        .register();
    let stream_error = failure.clone();
    let mut published = output.published.take();
    // Register control and RT independently so they never share mutable listener data.
    let _control = stream
        .add_local_listener::<()>()
        .state_changed(move |stream, _, _, state| {
            let msg = match state {
                StreamState::Error(msg) => msg,
                StreamState::Unconnected => "PipeWire disconnected".into(),
                StreamState::Paused | StreamState::Streaming => {
                    let id = stream.node_id();
                    if id != spa::constants::ID_INVALID {
                        if let Some(sender) = published.take() {
                            let _ = sender.send(id);
                        }
                    }
                    return;
                }
                _ => return,
            };
            *stream_error.borrow_mut() = Some(msg);
            quit.quit();
        })
        .register()?;
    let _audio = stream
        .add_local_listener_with_user_data(output)
        .process(process)
        .register()?;
    let mut format = spa::param::audio::AudioInfoRaw::new();
    format.set_format(spa::param::audio::AudioFormat::S16LE);
    format.set_rate(48_000);
    format.set_channels(1);
    let mut positions = [0; spa::param::audio::MAX_CHANNELS];
    let mono = positions
        .first_mut()
        .ok_or_else(|| io::Error::other("no SPA audio channels"))?;
    *mono = spa::sys::SPA_AUDIO_CHANNEL_MONO;
    format.set_position(positions);
    let object = spa::pod::Object {
        type_: spa::sys::SPA_TYPE_OBJECT_Format,
        id: spa::sys::SPA_PARAM_EnumFormat,
        properties: format.into(),
    };
    let bytes = spa::pod::serialize::PodSerializer::serialize(
        io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(object),
    )
    .map_err(|err| io::Error::other(format!("cannot serialize SPA format: {err:?}")))?
    .0
    .into_inner();
    let pod = spa::pod::Pod::from_bytes(&bytes)
        .ok_or_else(|| io::Error::other("invalid SPA format pod"))?;
    stream.connect(
        spa::utils::Direction::Output,
        None,
        StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
        &mut [pod],
    )?;
    mainloop.run();
    let result = failure.borrow_mut().take();
    let disconnected = stream.disconnect();
    if let Some(msg) = result {
        return Err(io::Error::other(msg).into());
    }
    disconnected?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ringbuf::{traits::*, HeapRb};

    #[test]
    fn same_output_resumes_after_silence() {
        let (mut tx, rx) = HeapRb::new(8).split();
        let stats = Arc::new(Shared::default());
        let mut output = Output::new(rx, stats.clone(), None);
        let mut out = [0; 4];
        tx.push_slice(&[12, 34, 56]);
        output.fill(&mut out);
        assert_eq!(out, [12, 0, 34, 0]);
        stats.session_start.store(3, Ordering::Release);
        for _ in 0..10 {
            output.fill(&mut out);
            assert_eq!(out, [0; 4]);
        }
        tx.push_slice(&[78, 90]);
        output.fill(&mut out);
        assert_eq!(out, [78, 0, 90, 0]);
        assert_eq!(stats.underruns.load(Ordering::Relaxed), 10);
    }

    #[test]
    fn reset_and_zero_fill_across_partial_quantum() {
        let (mut tx, rx) = HeapRb::new(8).split();
        let stats = Arc::new(Shared::default());
        let mut output = Output::new(rx, stats.clone(), None);
        tx.push_slice(&[1, 2, 3]);
        stats.session_start.store(3, Ordering::Release);
        tx.push_slice(&[-2, 513]);
        let mut out = [255; 8];
        output.fill(&mut out);
        assert_eq!(out, [254, 255, 1, 2, 0, 0, 0, 0]);
        assert_eq!(stats.underruns.load(Ordering::Relaxed), 1);
    }
}
