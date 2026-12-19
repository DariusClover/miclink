use crate::{Block, SAMPLES};
use nnnoiseless::DenoiseState;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

const _: [(); SAMPLES] = [(); DenoiseState::FRAME_SIZE];
const RAMP: usize = 240;

pub struct AudioControl {
    local_muted: AtomicBool,
    remote_muted: AtomicBool,
    rnnoise_enabled: AtomicBool,
    gain_mdb: AtomicI32,
}

#[derive(Clone, Copy)]
pub struct Settings {
    pub muted: bool,
    pub rnnoise: bool,
    pub gain_mdb: i32,
}

impl AudioControl {
    pub fn new(local_muted: bool, rnnoise_enabled: bool, gain_mdb: i32) -> Self {
        let control = Self {
            local_muted: AtomicBool::new(false),
            remote_muted: AtomicBool::new(false),
            rnnoise_enabled: AtomicBool::new(rnnoise_enabled),
            gain_mdb: AtomicI32::new(0),
        };
        control.set_local_muted(local_muted);
        control.set_gain_mdb(gain_mdb);
        control
    }

    pub fn set_local_muted(&self, muted: bool) {
        self.local_muted.store(muted, Ordering::Relaxed);
    }

    pub fn set_gain_mdb(&self, gain_mdb: i32) {
        self.gain_mdb
            .store(gain_mdb.clamp(-24_000, 18_000), Ordering::Relaxed);
    }

    pub fn set_rnnoise_enabled(&self, enabled: bool) {
        self.rnnoise_enabled.store(enabled, Ordering::Relaxed);
    }

    pub fn set_remote_muted(&self, muted: bool) {
        self.remote_muted.store(muted, Ordering::Relaxed);
    }

    pub fn local_muted(&self) -> bool {
        self.local_muted.load(Ordering::Relaxed)
    }

    pub fn remote_muted(&self) -> bool {
        self.remote_muted.load(Ordering::Relaxed)
    }

    pub fn snapshot(&self) -> Settings {
        Settings {
            muted: self.local_muted() || self.remote_muted(),
            rnnoise: self.rnnoise_enabled.load(Ordering::Relaxed),
            gain_mdb: self.gain_mdb.load(Ordering::Relaxed),
        }
    }
}

/// Owned by the session producer. Never accessed from PipeWire's callback.
pub struct Processor {
    noise: Option<Box<DenoiseState<'static>>>,
    input: [f32; SAMPLES],
    filtered: [f32; SAMPLES],
    output: Block,
    gain_mdb: i32,
    factor: f32,
    level: usize,
    last_output: i16,
    reset_pending: bool,
    #[cfg(test)]
    frames_processed: usize,
    #[cfg(test)]
    creations: usize,
}

impl Processor {
    pub fn new(settings: Settings) -> Self {
        Self {
            noise: settings.rnnoise.then(DenoiseState::new),
            input: [0.0; SAMPLES],
            filtered: [0.0; SAMPLES],
            output: [0; SAMPLES],
            gain_mdb: settings.gain_mdb,
            factor: gain_factor(settings.gain_mdb),
            level: 0,
            last_output: 0,
            reset_pending: false,
            #[cfg(test)]
            frames_processed: 0,
            #[cfg(test)]
            creations: usize::from(settings.rnnoise),
        }
    }

    /// Reset the acoustic history only when valid voice is next published.
    pub fn resume(&mut self) {
        self.reset_pending = true;
    }

    /// Generate a complete, self-contained transition after the last committed sample.
    pub fn silence(&mut self, signal_queued: bool) -> &Block {
        self.output.fill(0);
        if signal_queued {
            for (offset, sample) in self.output.iter_mut().take(RAMP).enumerate() {
                *sample = (f32::from(self.last_output) * (RAMP - offset - 1) as f32 / RAMP as f32)
                    .round() as i16;
            }
        }
        self.level = 0;
        self.last_output = 0;
        &self.output
    }

    pub fn process(&mut self, samples: &Block, settings: Settings) -> &Block {
        self.release_disabled_noise(settings);
        if settings.muted {
            self.output.fill(0);
            return &self.output;
        }
        if settings.rnnoise && (self.reset_pending || self.noise.is_none()) {
            self.noise = Some(DenoiseState::new());
            #[cfg(test)]
            {
                self.creations += 1;
            }
        }
        self.reset_pending = false;
        if self.gain_mdb != settings.gain_mdb {
            self.gain_mdb = settings.gain_mdb;
            self.factor = gain_factor(self.gain_mdb);
        }
        for (dst, sample) in self.input.iter_mut().zip(samples) {
            *dst = f32::from(*sample);
        }
        let source = if let Some(noise) = &mut self.noise {
            noise.process_frame(&mut self.filtered, &self.input);
            #[cfg(test)]
            {
                self.frames_processed += 1;
            }
            &self.filtered
        } else {
            &self.input
        };
        for (output, sample) in self.output.iter_mut().zip(source) {
            let scaled = sample * self.factor;
            let clipped = if scaled.is_finite() {
                scaled.clamp(-32768.0, 32767.0)
            } else {
                0.0
            };
            self.level = (self.level + 1).min(RAMP);
            *output = (clipped * (self.level as f32 / RAMP as f32)).round() as i16;
            self.last_output = *output;
        }
        &self.output
    }

    pub fn release_disabled_noise(&mut self, settings: Settings) {
        if !settings.rnnoise {
            self.noise = None;
        }
    }

    /// A missing interval must be silent without advancing RNNoise or the rise.
    pub fn gap(&mut self) -> &Block {
        self.output.fill(0);
        self.last_output = 0;
        &self.output
    }
}

fn gain_factor(mdb: i32) -> f32 {
    10.0f32.powf(mdb as f32 / 20_000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(rnnoise: bool, gain_mdb: i32) -> Settings {
        Settings {
            muted: false,
            rnnoise,
            gain_mdb,
        }
    }
    fn steady(samples: Block, gain: i32) -> Block {
        let config = settings(false, gain);
        let mut dsp = Processor::new(config);
        dsp.process(&samples, config);
        *dsp.process(&samples, config)
    }
    #[test]
    fn d01_identity() {
        let samples = std::array::from_fn(|i| if i % 2 == 0 { i16::MIN } else { i16::MAX });
        assert_eq!(steady(samples, 0), samples);
    }
    #[test]
    fn d02_saturation() {
        let samples = std::array::from_fn(|i| if i % 2 == 0 { -12000 } else { 12000 });
        assert_eq!(
            steady(samples, 18000),
            std::array::from_fn(|i| if i % 2 == 0 { i16::MIN } else { i16::MAX })
        );
    }
    #[test]
    fn d03_attenuation() {
        assert_eq!(steady([10000; SAMPLES], -24000), [631; SAMPLES]);
    }
    #[test]
    fn d04_i16_scale() {
        let config = settings(false, 0);
        let mut dsp = Processor::new(config);
        let mut samples = [0; SAMPLES];
        for (dst, src) in samples
            .iter_mut()
            .zip([i16::MIN, -16384, 0, 16384, i16::MAX])
        {
            *dst = src;
        }
        dsp.process(&samples, config);
        assert_eq!(
            dsp.input.get(..5),
            Some([-32768.0, -16384.0, 0.0, 16384.0, 32767.0].as_slice())
        );
    }
    #[test]
    fn d05_ramps() {
        let config = settings(false, 0);
        let mut dsp = Processor::new(config);
        let rise = *dsp.process(&[12000; SAMPLES], config);
        assert_eq!(rise.first(), Some(&50));
        assert_eq!(rise.get(239), Some(&12000));
        let fall = *dsp.silence(true);
        for (index, expected) in [(0, 11950), (59, 9000), (119, 6000), (179, 3000), (239, 0)] {
            assert_eq!(fall.get(index), Some(&expected));
        }
        for pair in rise.windows(2) {
            if let [a, b] = pair {
                assert!((0..=51).contains(&(b - a)));
            }
        }
        for pair in fall.windows(2) {
            if let [a, b] = pair {
                assert!((0..=51).contains(&(a - b)));
            }
        }
    }
    #[test]
    fn d06_rapid_changes() {
        let config = settings(false, 0);
        let mut dsp = Processor::new(config);
        dsp.process(&[12000; SAMPLES], config);
        dsp.silence(true);
        assert_eq!(dsp.silence(true), &[0; SAMPLES]);
        dsp.resume();
        assert_eq!(dsp.process(&[12000; SAMPLES], config).first(), Some(&50));
        assert_eq!(dsp.silence(false), &[0; SAMPLES]);
    }
    #[test]
    fn d07_effective_mute_bypasses() {
        for local in [false, true] {
            for remote in [false, true] {
                let control = AudioControl::new(local, true, 0);
                control.set_remote_muted(remote);
                let config = control.snapshot();
                assert_eq!(config.muted, local || remote);
                let mut dsp = Processor::new(config);
                dsp.process(&[1200; SAMPLES], config);
                assert_eq!(dsp.frames_processed, usize::from(!config.muted));
                dsp.resume();
                dsp.process(&[1200; SAMPLES], settings(true, 0));
                assert_eq!(dsp.frames_processed, usize::from(!config.muted) + 1);
            }
        }
    }
    #[test]
    fn d08_finite() {
        let config = settings(true, 0);
        let mut dsp = Processor::new(config);
        dsp.process(&[1000; SAMPLES], config);
        assert_eq!(dsp.filtered.len(), SAMPLES);
        assert!(dsp.filtered.iter().all(|v| v.is_finite()));
    }
    fn voice(frame: usize) -> Block {
        std::array::from_fn(|i| {
            let t = (frame * SAMPLES + i) as f32 * std::f32::consts::TAU * 150.0 / 48000.0;
            (6000.0 * t.sin() + 3000.0 * (2.0 * t).sin() + 1500.0 * (3.0 * t).sin()) as i16
        })
    }
    #[test]
    fn d09_voice_energy() {
        let config = settings(true, 0);
        let mut dsp = Processor::new(config);
        let mut nonzero = false;
        for i in 0..30 {
            let out = dsp.process(&voice(i), config);
            if i > 5 {
                nonzero |= out.iter().any(|s| *s != 0);
            }
        }
        assert!(nonzero);
    }
    #[test]
    fn d10_reset() {
        let config = settings(true, 0);
        let mut dsp = Processor::new(config);
        for i in 0..10 {
            dsp.process(&voice(i), config);
        }
        assert_eq!(dsp.creations, 1);
        dsp.silence(true);
        dsp.resume();
        let after = *dsp.process(&voice(0), config);
        assert_eq!(dsp.creations, 2);
        assert_eq!(&after, Processor::new(config).process(&voice(0), config));
        let mut disabled = Processor::new(settings(false, 0));
        disabled.resume();
        disabled.process(&voice(0), settings(false, 0));
        assert_eq!(disabled.creations, 0);
    }

    #[test]
    fn live_rnnoise_activation_and_disable() {
        let control = AudioControl::new(false, false, 3000);
        let mut processor = Processor::new(control.snapshot());
        processor.process(&voice(0), control.snapshot());
        assert_eq!(processor.creations, 0);
        control.set_rnnoise_enabled(true);
        processor.process(&voice(1), control.snapshot());
        assert_eq!(processor.creations, 1);
        assert_eq!(processor.frames_processed, 1);
        control.set_rnnoise_enabled(false);
        control.set_local_muted(true);
        processor.process(&voice(2), control.snapshot());
        assert!(processor.noise.is_none());
        control.set_rnnoise_enabled(true);
        processor.process(&voice(3), control.snapshot());
        assert_eq!(processor.creations, 1);
        control.set_local_muted(false);
        processor.resume();
        processor.process(&voice(4), control.snapshot());
        assert_eq!(processor.creations, 2);
        assert_eq!(processor.frames_processed, 2);
        assert_eq!(processor.gain_mdb, 3000);
    }
}
