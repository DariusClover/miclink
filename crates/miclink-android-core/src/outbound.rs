//! Sending policy and bounded external transport queue, entirely outside Oboe.
use miclink_proto::{Control, Frame, AUDIO_PAYLOAD_LEN, MAX_FRAME_LEN};
use std::{
    collections::VecDeque,
    io,
    sync::{
        atomic::{AtomicU64, Ordering},
        Condvar, Mutex, MutexGuard, PoisonError,
    },
    time::{Duration, Instant},
};

const CAPACITY: usize = 8;
const KEEPALIVE: Duration = Duration::from_secs(1);
pub const CAPTURE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Desired(u64);

impl Desired {
    pub fn load(word: &AtomicU64) -> Self {
        Self(word.load(Ordering::Acquire))
    }
    pub fn set(word: &AtomicU64, muted: bool) {
        let _ = word.try_update(Ordering::AcqRel, Ordering::Acquire, |old| {
            ((old & 1 != 0) != muted).then(|| (old.wrapping_add(2) & !1) | u64::from(muted))
        });
    }
    pub fn muted(self) -> bool {
        self.0 & 1 != 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Audio(Desired),
    Initial,
    Transition,
    Keepalive,
}

pub struct OutboundFrame {
    kind: Kind,
    bytes: Vec<u8>,
}

impl OutboundFrame {
    fn new(kind: Kind, frame: Frame<'_>) -> io::Result<Self> {
        let mut bytes = Vec::with_capacity(MAX_FRAME_LEN);
        frame.encode(&mut bytes)?;
        Ok(Self { kind, bytes })
    }
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    pub fn stale(&self, desired: Desired) -> bool {
        matches!(self.kind, Kind::Audio(state) if state != desired || desired.muted())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    Accepted,
    Full,
    Closed,
}

struct QueueState {
    frames: VecDeque<OutboundFrame>,
    closed: bool,
}

pub struct OutboundQueue {
    state: Mutex<QueueState>,
    ready: Condvar,
}

impl OutboundQueue {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(QueueState {
                frames: VecDeque::with_capacity(CAPACITY),
                closed: false,
            }),
            ready: Condvar::new(),
        }
    }
    fn lock(&self) -> MutexGuard<'_, QueueState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Purge obsolete PCM, then try once. Controls may displace PCM or a keepalive.
    /// Returns the number of PCM packets discarded as well as the insertion result.
    pub fn push(&self, frame: OutboundFrame, desired: Desired) -> (Sent, usize) {
        let mut state = self.lock();
        if state.closed {
            return (Sent::Closed, 0);
        }
        let before = state.frames.len();
        state.frames.retain(|f| !f.stale(desired));
        let mut discarded = before - state.frames.len();
        if frame.stale(desired) {
            return (Sent::Full, discarded + 1);
        }
        if state.frames.len() == CAPACITY && !matches!(frame.kind, Kind::Audio(_)) {
            if let Some(index) = state
                .frames
                .iter()
                .position(|f| matches!(f.kind, Kind::Audio(_)))
            {
                state.frames.remove(index);
                discarded += 1;
            } else if let Some(index) = state.frames.iter().position(|f| f.kind == Kind::Keepalive)
            {
                state.frames.remove(index);
            }
        }
        if state.frames.len() == CAPACITY {
            return (
                Sent::Full,
                discarded + usize::from(matches!(frame.kind, Kind::Audio(_))),
            );
        }
        state.frames.push_back(frame);
        self.ready.notify_one();
        (Sent::Accepted, discarded)
    }

    pub fn poll(&self, timeout: Duration, desired: &AtomicU64) -> (Option<Vec<u8>>, usize) {
        let start = Instant::now();
        let mut state = self.lock();
        let mut discarded = 0;
        loop {
            if state.closed {
                return (None, discarded);
            }
            while let Some(frame) = state.frames.pop_front() {
                if frame.stale(Desired::load(desired)) {
                    discarded += 1;
                    continue;
                }
                return (Some(frame.bytes), discarded);
            }
            let remaining = timeout.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                return (None, discarded);
            }
            let (next, _) = self
                .ready
                .wait_timeout(state, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            state = next;
            if start.elapsed() >= timeout {
                return (None, discarded);
            }
        }
    }

    pub fn close(&self) {
        let mut state = self.lock();
        state.closed = true;
        state.frames.clear();
        self.ready.notify_all();
    }
}

/// One instance per socket. The external path retains it across AAudio retries.
pub struct Policy {
    committed: Option<Desired>,
    pending: Option<(Desired, Kind)>,
    next_control: u32,
    last_control: Option<Instant>,
}

impl Policy {
    pub fn new() -> Self {
        Self {
            committed: None,
            pending: None,
            next_control: 0,
            last_control: None,
        }
    }

    /// At most one pending control plus the current desired word. A pending mute
    /// cannot be overwritten by a later unmute, even under prolonged saturation.
    pub fn sync(
        &mut self,
        desired: Desired,
        now: Instant,
        mut send: impl FnMut(OutboundFrame) -> io::Result<Sent>,
    ) -> io::Result<Sent> {
        let pending = match self.pending {
            Some((state, Kind::Transition)) if state.muted() => Some((state, Kind::Transition)),
            Some((_, Kind::Initial)) => Some((desired, Kind::Initial)),
            _ if self.committed.is_none() => Some((desired, Kind::Initial)),
            _ if self.committed != Some(desired) => Some((desired, Kind::Transition)),
            _ if desired.muted()
                && self
                    .last_control
                    .is_none_or(|t| now.duration_since(t) >= KEEPALIVE) =>
            {
                Some((desired, Kind::Keepalive))
            }
            _ => None,
        };
        self.pending = pending;
        let Some((state, kind)) = pending else {
            return Ok(Sent::Accepted);
        };
        let wire = OutboundFrame::new(
            kind,
            Frame::Control {
                seq: self.next_control,
                control: Control::MuteState(state.muted()),
            },
        )?;
        let result = send(wire)?;
        if result == Sent::Accepted {
            self.pending = None;
            self.committed = Some(state);
            self.next_control = self.next_control.wrapping_add(1);
            self.last_control = Some(now);
        }
        Ok(result)
    }

    pub fn synchronized(&self, desired: Desired) -> bool {
        self.pending.is_none() && self.committed == Some(desired)
    }

    pub fn audio(
        &self,
        captured: Desired,
        desired: Desired,
        index: u64,
        pcm: &[u8; AUDIO_PAYLOAD_LEN],
        mut send: impl FnMut(OutboundFrame) -> io::Result<Sent>,
    ) -> io::Result<Sent> {
        if !self.synchronized(desired) || desired.muted() || captured != desired {
            return Ok(Sent::Full);
        }
        send(OutboundFrame::new(
            Kind::Audio(captured),
            Frame::Audio {
                seq: index as u32,
                timestamp_us: index.saturating_mul(10_000),
                pcm,
            },
        )?)
    }
}

pub fn capture_timed_out(last_block: Instant, now: Instant) -> bool {
    now.duration_since(last_block) >= CAPTURE_TIMEOUT
}

/// Derive the next interval when reopening AAudio on the same external socket.
pub fn capture_index(origin: Option<Instant>, now: Instant, next_captured: u64) -> u64 {
    next_captured.max(origin.map_or(0, |start| {
        u64::try_from(now.duration_since(start).as_millis() / 10).unwrap_or(u64::MAX)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use miclink_proto::Decoder;
    use std::{sync::Arc, thread};

    fn desired(muted: bool) -> Desired {
        Desired(u64::from(muted))
    }
    fn mute(seq: u32, value: bool) -> Vec<u8> {
        let mut bytes = Vec::new();
        assert!(Frame::Control {
            seq,
            control: Control::MuteState(value)
        }
        .encode(&mut bytes)
        .is_ok());
        bytes
    }
    fn saved(frames: &mut Vec<Vec<u8>>) -> impl FnMut(OutboundFrame) -> io::Result<Sent> + '_ {
        |frame| {
            frames.push(frame.bytes().to_vec());
            Ok(Sent::Accepted)
        }
    }
    fn queue_send(
        queue: &OutboundQueue,
        state: Desired,
    ) -> impl FnMut(OutboundFrame) -> io::Result<Sent> + '_ {
        move |frame| Ok(queue.push(frame, state).0)
    }
    #[test]
    fn a01_initial_and_reconnect() -> io::Result<()> {
        let t = Instant::now();
        for muted in [false, true] {
            let mut p = Policy::new();
            let mut frames = Vec::new();
            let d = desired(muted);
            p.sync(d, t, saved(&mut frames))?;
            p.audio(d, d, 0, &[1; AUDIO_PAYLOAD_LEN], saved(&mut frames))?;
            assert_eq!(frames.first(), Some(&mute(0, muted)));
            assert_eq!(frames.len(), if muted { 1 } else { 2 });
        }
        Ok(())
    }
    #[test]
    fn a02_silence_keepalive_resume() -> io::Result<()> {
        let mut p = Policy::new();
        let mut frames = Vec::new();
        let t = Instant::now();
        let muted = desired(true);
        p.sync(muted, t, saved(&mut frames))?;
        for tick in 1..=300 {
            p.sync(
                muted,
                t + Duration::from_millis(tick * 10),
                saved(&mut frames),
            )?;
        }
        assert_eq!(
            frames,
            (0..4).map(|seq| mute(seq, true)).collect::<Vec<_>>()
        );
        let active = Desired(2);
        p.sync(active, t + Duration::from_secs(4), saved(&mut frames))?;
        p.audio(
            active,
            active,
            400,
            &[0; AUDIO_PAYLOAD_LEN],
            saved(&mut frames),
        )?;
        assert_eq!(frames.get(4), Some(&mute(4, false)));
        assert_eq!(frames.len(), 6);
        Ok(())
    }
    #[test]
    fn a03_saturation_and_pending_control() -> io::Result<()> {
        let q = OutboundQueue::new();
        let t = Instant::now();
        let active = desired(false);
        let mut p = Policy::new();
        p.sync(active, t, queue_send(&q, active))?;
        for i in 0..10 {
            p.audio(
                active,
                active,
                i,
                &[0; AUDIO_PAYLOAD_LEN],
                queue_send(&q, active),
            )?;
        }
        assert_eq!(q.lock().frames.len(), 8);
        let muted = Desired(3);
        p.sync(muted, t, queue_send(&q, muted))?;
        assert_eq!(q.lock().frames.len(), 2);
        for i in 2..8 {
            let d = Desired(i * 2 + u64::from(i % 2 == 0));
            p.sync(d, t, queue_send(&q, d))?;
        }
        assert_eq!(q.lock().frames.len(), 8);
        let pending = Desired(19);
        assert_eq!(p.sync(pending, t, queue_send(&q, pending))?, Sent::Full);
        let next = Desired(20);
        for tick in 0..300 {
            let now = t + Duration::from_millis(tick * 10);
            assert!(!capture_timed_out(now, now));
            assert_eq!(p.sync(next, now, queue_send(&q, next))?, Sent::Full);
            assert_eq!(
                p.audio(
                    next,
                    next,
                    tick,
                    &[0; AUDIO_PAYLOAD_LEN],
                    queue_send(&q, next)
                )?,
                Sent::Full
            );
        }
        let word = AtomicU64::new(next.0);
        for seq in 0..8 {
            assert_eq!(
                q.poll(Duration::ZERO, &word).0,
                Some(mute(seq, seq == 1 || (seq >= 2 && seq % 2 == 0)))
            );
        }
        p.sync(next, t + Duration::from_secs(3), queue_send(&q, next))?;
        assert_eq!(q.poll(Duration::ZERO, &word).0, Some(mute(8, true)));
        p.sync(next, t + Duration::from_secs(3), queue_send(&q, next))?;
        assert_eq!(q.poll(Duration::ZERO, &word).0, Some(mute(9, false)));
        Ok(())
    }
    #[test]
    fn a04_obsolete_generation() -> io::Result<()> {
        let word = AtomicU64::new(0);
        let initial = Desired::load(&word);
        let q = OutboundQueue::new();
        let mut p = Policy::new();
        let t = Instant::now();
        p.sync(initial, t, queue_send(&q, initial))?;
        p.audio(
            initial,
            initial,
            0,
            &[0; AUDIO_PAYLOAD_LEN],
            queue_send(&q, initial),
        )?;
        Desired::set(&word, true);
        Desired::set(&word, false);
        let current = Desired::load(&word);
        assert_ne!(initial, current);
        p.sync(current, t, queue_send(&q, current))?;
        assert_eq!(
            p.audio(
                initial,
                current,
                1,
                &[0; AUDIO_PAYLOAD_LEN],
                queue_send(&q, current)
            )?,
            Sent::Full
        );
        assert_eq!(q.poll(Duration::ZERO, &word).0, Some(mute(0, false)));
        assert_eq!(q.poll(Duration::ZERO, &word).0, Some(mute(1, false)));
        assert_eq!(q.poll(Duration::ZERO, &word).0, None);
        Ok(())
    }
    #[test]
    fn a05_aaudio_restart() -> io::Result<()> {
        let mut p = Policy::new();
        let t = Instant::now();
        let mut frames = Vec::new();
        let d = desired(false);
        p.sync(d, t, saved(&mut frames))?;
        let now = t + Duration::from_secs(2);
        let index = capture_index(Some(t), now, 0);
        assert_eq!(index, 200);
        assert_eq!(capture_index(Some(t), now, 201), 201);
        p.sync(d, now, saved(&mut frames))?;
        p.audio(d, d, index, &[0; AUDIO_PAYLOAD_LEN], saved(&mut frames))?;
        assert_eq!(frames.len(), 2);
        if let Some(frame) = frames.last() {
            Decoder::new().feed(frame, |f| {
                assert!(matches!(
                    f,
                    Frame::Audio {
                        seq: 200,
                        timestamp_us: 2_000_000,
                        ..
                    }
                ));
            })?;
        }
        p.sync(Desired(3), now, saved(&mut frames))?;
        assert_eq!(frames.last(), Some(&mute(1, true)));
        Ok(())
    }
    #[test]
    fn a06_cancel_and_spurious_wakeups() -> io::Result<()> {
        let q = Arc::new(OutboundQueue::new());
        let worker = q.clone();
        let handle = thread::spawn(move || {
            let t = Instant::now();
            assert_eq!(
                worker
                    .poll(Duration::from_millis(150), &AtomicU64::new(0))
                    .0,
                None
            );
            assert!(t.elapsed() >= Duration::from_millis(150));
            assert!(t.elapsed() < Duration::from_secs(1));
        });
        for _ in 0..5 {
            thread::sleep(Duration::from_millis(20));
            q.ready.notify_all();
        }
        handle
            .join()
            .map_err(|_| io::Error::other("poll worker failed"))?;
        let worker = q.clone();
        let handle = thread::spawn(move || {
            let t = Instant::now();
            assert_eq!(
                worker.poll(Duration::from_secs(5), &AtomicU64::new(0)).0,
                None
            );
            assert!(t.elapsed() < Duration::from_secs(1));
        });
        thread::sleep(Duration::from_millis(20));
        q.close();
        handle
            .join()
            .map_err(|_| io::Error::other("cancel worker failed"))?;
        let next = OutboundQueue::new();
        let mut policy = Policy::new();
        let d = desired(false);
        policy.sync(d, Instant::now(), queue_send(&next, d))?;
        assert_eq!(q.poll(Duration::ZERO, &AtomicU64::new(0)).0, None);
        assert_eq!(
            next.poll(Duration::ZERO, &AtomicU64::new(0)).0,
            Some(mute(0, false))
        );
        for index in 0..CAPACITY as u64 {
            policy.audio(d, d, index, &[0; AUDIO_PAYLOAD_LEN], queue_send(&next, d))?;
        }
        assert_eq!(next.lock().frames.len(), CAPACITY);
        next.close();
        assert_eq!(next.poll(Duration::ZERO, &AtomicU64::new(0)).0, None);
        assert_eq!(
            policy.audio(d, d, 8, &[0; AUDIO_PAYLOAD_LEN], queue_send(&next, d))?,
            Sent::Closed
        );
        Ok(())
    }
    #[test]
    fn a07_watchdog() {
        let start = Instant::now();
        let mut last = start;
        for tick in 0..600 {
            let now = start + Duration::from_millis(tick * 10);
            assert!(!capture_timed_out(last, now));
            last = now;
        }
        assert!(capture_timed_out(last, last + CAPTURE_TIMEOUT));
    }
}
