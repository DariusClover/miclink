//! Eight 10 ms sequence intervals, owned by a single playout worker.
use std::time::{Duration, Instant};

const WINDOW: usize = 8;

#[derive(Debug, PartialEq, Eq)]
pub enum Insert {
    Accepted,
    Ignored,
    Overrun,
}

pub struct Jitter<T> {
    slots: [Option<T>; WINDOW],
    next: u32,
    first: Option<Instant>,
    span: u32,
}

impl<T> Default for Jitter<T> {
    fn default() -> Self {
        Self {
            slots: std::array::from_fn(|_| None),
            next: 0,
            first: None,
            span: 0,
        }
    }
}

impl<T> Jitter<T> {
    fn slot(&mut self, seq: u32) -> Option<&mut Option<T>> {
        self.slots.get_mut(seq as usize % WINDOW)
    }

    pub fn insert(&mut self, seq: u32, data: T, now: Instant) -> Insert {
        if self.first.is_none() {
            self.next = seq;
            self.first = Some(now);
        }
        let distance = seq.wrapping_sub(self.next);
        if distance >= 1 << 31 {
            return Insert::Ignored;
        }
        let overrun = distance >= WINDOW as u32;
        if overrun {
            let advance = distance - WINDOW as u32 + 1;
            for i in 0..advance.min(WINDOW as u32) {
                if let Some(slot) = self.slot(self.next.wrapping_add(i)) {
                    *slot = None;
                }
            }
            self.next = self.next.wrapping_add(advance);
        }
        self.span = self.span.max(seq.wrapping_sub(self.next) + 1);
        let Some(slot) = self.slot(seq) else {
            return Insert::Ignored;
        };
        if slot.is_some() {
            return Insert::Ignored;
        }
        *slot = Some(data);
        if overrun {
            Insert::Overrun
        } else {
            Insert::Accepted
        }
    }

    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }

    pub fn ready(&self, now: Instant) -> bool {
        self.span >= 3
            || self
                .first
                .is_some_and(|t| now.duration_since(t) >= Duration::from_millis(30))
    }

    /// Call only after prefill, once per local playout interval.
    pub fn tick(&mut self) -> Option<T> {
        let data = self.slot(self.next).and_then(Option::take);
        self.next = self.next.wrapping_add(1);
        data
    }
}
