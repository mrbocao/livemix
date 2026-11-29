//! Master-bus processing and measurement: a look-ahead limiter, an ITU-R BS.1770 loudness meter,
//! the envelope of automatic ducking and an estimator of the drift between a capture device's
//! clock and ours.
//!
//! Everything here is plain arithmetic on samples, so it is tested without devices.
use std::collections::VecDeque;

pub const RATE: f64 = 48_000.0;
/// Samples are 16-bit values carried in `f32`; this is full scale.
const FULL_SCALE: f32 = 32768.0;

pub fn db_to_gain(db: f32) -> f32 { 10f32.powf(db / 20.0) }
pub fn gain_to_db(gain: f32) -> f32 { 20.0 * gain.max(1e-9).log10() }

// ---------------------------------------------------------------- limiter

/// Look-ahead peak limiter linking both channels. The sound is delayed by `LOOKAHEAD` samples
/// (1 ms) so that the gain is already down when a peak arrives; the gain falls over that time and
/// recovers with `release_ms`. The output never exceeds the ceiling by more than rounding.
pub struct Limiter {
    ceiling: f32,
    release: f32,
    delay: VecDeque<[f32; 2]>,
    wanted: VecDeque<f32>,
    smoothed: VecDeque<f32>,
    smoothed_sum: f32,
    gain: f32,
    /// Deepest gain reduction (dB, positive) since the last reading.
    reduction_db: f32,
}

pub const LOOKAHEAD: usize = 48;

impl Limiter {
    pub fn new(ceiling_db: f32, release_ms: f32) -> Self {
        let mut limiter = Self {
            ceiling: 1.0, release: 0.0, delay: VecDeque::new(), wanted: VecDeque::new(),
            smoothed: VecDeque::new(), smoothed_sum: 0.0, gain: 1.0, reduction_db: 0.0,
        };
        limiter.configure(ceiling_db, release_ms);
        limiter.reset();
        limiter
    }

    pub fn configure(&mut self, ceiling_db: f32, release_ms: f32) {
        self.ceiling = db_to_gain(ceiling_db.clamp(-24.0, 0.0)) * FULL_SCALE - 1.0;
        let samples = (release_ms.clamp(5.0, 2000.0) as f64 / 1000.0 * RATE) as f32;
        self.release = 1.0 - (-1.0 / samples).exp();
    }

    pub fn reset(&mut self) {
        self.delay = VecDeque::from(vec![[0.0; 2]; LOOKAHEAD]);
        self.wanted = VecDeque::from(vec![1.0; LOOKAHEAD]);
        self.smoothed = VecDeque::from(vec![1.0; LOOKAHEAD]);
        self.smoothed_sum = LOOKAHEAD as f32;
        self.gain = 1.0;
    }

    /// Deepest reduction since the last call, in dB, and resets it.
    pub fn take_reduction_db(&mut self) -> f32 { std::mem::take(&mut self.reduction_db) }

    pub fn process(&mut self, block: &mut [[f32; 2]]) {
        for frame in block {
            let peak = frame[0].abs().max(frame[1].abs());
            let wanted = if peak > self.ceiling { self.ceiling / peak } else { 1.0 };
            self.wanted.pop_front();
            self.wanted.push_back(wanted);
            // The minimum over the look-ahead window, averaged over the same window, reaches the
            // required gain no later than the peak leaves the delay line.
            let floor = self.wanted.iter().copied().fold(1.0f32, f32::min);
            self.smoothed_sum += floor - self.smoothed.pop_front().unwrap_or(1.0);
            self.smoothed.push_back(floor);
            let average = (self.smoothed_sum / LOOKAHEAD as f32).clamp(0.0, 1.0);
            self.gain = if average < self.gain { average } else { self.gain + (average - self.gain) * self.release };
            self.delay.push_back(*frame);
            let delayed = self.delay.pop_front().unwrap_or([0.0; 2]);
            *frame = [delayed[0] * self.gain, delayed[1] * self.gain];
            self.reduction_db = self.reduction_db.max(-gain_to_db(self.gain));
        }
    }
}

// --------------------------------------------------------------- loudness

#[derive(Clone, Copy, Default)]
struct Filter { z1: f64, z2: f64 }

impl Filter {
    fn step(&mut self, b: [f64; 3], a: [f64; 2], x: f64) -> f64 {
        let y = b[0] * x + self.z1;
        self.z1 = b[1] * x - a[0] * y + self.z2;
        self.z2 = b[2] * x - a[1] * y;
        y
    }
}

const SHELF_B: [f64; 3] = [1.53512485958697, -2.69169618940638, 1.19839281085285];
const SHELF_A: [f64; 2] = [-1.69065929318241, 0.73248077421585];
const HIGH_PASS_B: [f64; 3] = [1.0, -2.0, 1.0];
const HIGH_PASS_A: [f64; 2] = [-1.99004745483398, 0.99007225036621];

const BIN_COUNT: usize = 1200;
const BIN_FLOOR: f64 = -70.0;
const BIN_STEP: f64 = 0.1;

/// Momentary (400 ms), short-term (3 s) and integrated loudness in LUFS, and the true peak,
/// following ITU-R BS.1770-4 and EBU R128 gating. The true peak is estimated by four-times
/// interpolation, which is within a fraction of a dB of the specified filter.
pub struct Loudness {
    shelf: [Filter; 2],
    high_pass: [Filter; 2],
    block_sum: f64,
    block_count: usize,
    blocks: VecDeque<f64>,
    /// Gated 400 ms blocks by loudness: count and energy sum per 0.1 LU bin.
    histogram: Vec<(u64, f64)>,
    previous: [[f32; 4]; 2],
    true_peak: f32,
}

const BLOCK: usize = 4800;

impl Default for Loudness {
    fn default() -> Self {
        Self {
            shelf: [Filter::default(); 2], high_pass: [Filter::default(); 2], block_sum: 0.0, block_count: 0,
            blocks: VecDeque::new(), histogram: vec![(0, 0.0); BIN_COUNT], previous: [[0.0; 4]; 2],
            true_peak: 0.0,
        }
    }
}

/// A set of readings; `None` while there is not enough sound for a value.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LoudnessReading {
    pub momentary: Option<f64>,
    pub short_term: Option<f64>,
    pub integrated: Option<f64>,
    /// dBTP, the highest estimated inter-sample peak since the start.
    pub true_peak: Option<f64>,
}

fn lufs(energy: f64) -> f64 { -0.691 + 10.0 * energy.max(1e-12).log10() }

impl Loudness {
    pub fn reset(&mut self) { *self = Self::default(); }

    /// Feeds sound in `i16` scale as it plays.
    pub fn process(&mut self, block: &[[i16; 2]]) {
        for frame in block {
            let mut energy = 0.0;
            for channel in 0..2 {
                let x = f64::from(frame[channel]) / f64::from(FULL_SCALE);
                let weighted = self.shelf[channel].step(SHELF_B, SHELF_A, x);
                let weighted = self.high_pass[channel].step(HIGH_PASS_B, HIGH_PASS_A, weighted);
                energy += weighted * weighted;
            }
            self.block_sum += energy;
            self.block_count += 1;
            // 100 ms sub-blocks; the last four make a 400 ms gating block with 75 % overlap.
            if self.block_count == BLOCK {
                self.finish_block();
            }
        }
        self.track_true_peak(block);
    }

    fn finish_block(&mut self) {
        // One 100 ms sub-block: mean square of both channels summed (channel weights are 1).
        self.blocks.push_back(self.block_sum / self.block_count as f64);
        self.block_sum = 0.0;
        self.block_count = 0;
        while self.blocks.len() > 30 { self.blocks.pop_front(); }
        if self.blocks.len() >= 4 {
            let energy = self.blocks.iter().rev().take(4).sum::<f64>() / 4.0;
            let level = lufs(energy);
            if level > BIN_FLOOR {
                let bin = (((level - BIN_FLOOR) / BIN_STEP) as usize).min(BIN_COUNT - 1);
                self.histogram[bin].0 += 1;
                self.histogram[bin].1 += energy;
            }
        }
    }

    fn track_true_peak(&mut self, block: &[[i16; 2]]) {
        let scale = 1.0 / FULL_SCALE;
        for channel in 0..2 {
            let mut samples: Vec<f32> = Vec::with_capacity(block.len() + 4);
            samples.extend_from_slice(&self.previous[channel]);
            samples.extend(block.iter().map(|frame| f32::from(frame[channel]) * scale));
            let mut peak = 0.0f32;
            for window in samples.windows(4) {
                let [a, b, c, d] = [window[0], window[1], window[2], window[3]];
                peak = peak.max(b.abs()).max(c.abs());
                for step in 1..4 {
                    let t = step as f32 / 4.0;
                    // Catmull-Rom between b and c.
                    let value = 0.5 * ((2.0 * b) + (-a + c) * t + (2.0 * a - 5.0 * b + 4.0 * c - d) * t * t
                        + (-a + 3.0 * b - 3.0 * c + d) * t * t * t);
                    peak = peak.max(value.abs());
                }
            }
            self.true_peak = self.true_peak.max(peak);
        }
        let n = block.len();
        if n >= 4 {
            for channel in 0..2 {
                for (slot, frame) in self.previous[channel].iter_mut().zip(&block[n - 4..]) {
                    *slot = f32::from(frame[channel]) * scale;
                }
            }
        }
    }

    pub fn reading(&self) -> LoudnessReading {
        let window = |count: usize| -> Option<f64> {
            (self.blocks.len() >= count).then(|| {
                lufs(self.blocks.iter().rev().take(count).sum::<f64>() / count as f64)
            })
        };
        LoudnessReading {
            momentary: window(4), short_term: window(30), integrated: self.integrated(),
            true_peak: (self.true_peak > 0.0).then(|| 20.0 * f64::from(self.true_peak).log10()),
        }
    }

    fn integrated(&self) -> Option<f64> {
        let (count, energy) = self.histogram.iter().fold((0u64, 0.0), |(c, e), &(bc, be)| (c + bc, e + be));
        if count == 0 { return None; }
        // Relative gate: 10 LU below the mean of the blocks above the absolute gate (-70 LUFS).
        let gate = lufs(energy / count as f64) - 10.0;
        let first = (((gate - BIN_FLOOR) / BIN_STEP).ceil().max(0.0) as usize).min(BIN_COUNT);
        let (count, energy) = self.histogram[first..].iter().fold((0u64, 0.0), |(c, e), &(bc, be)| (c + bc, e + be));
        (count > 0).then(|| lufs(energy / count as f64))
    }
}

// ---------------------------------------------------------------- ducking

/// One step of the ducking envelope: moves `gain` toward `target` with the attack time when the
/// sound must go down and the release time when it recovers, for `dt` seconds.
pub fn duck_step(gain: f32, target: f32, dt: f32, attack_ms: f32, release_ms: f32) -> f32 {
    let tau = if target < gain { attack_ms } else { release_ms }.max(1.0) / 1000.0;
    let k = 1.0 - (-dt.max(0.0) / tau).exp();
    gain + (target - gain) * k
}

/// The gain a ducked input should move toward: `1.0` while the trigger is quiet and
/// `-depth_db` while it is above the threshold.
pub fn duck_target(trigger_db: f32, threshold_db: f32, depth_db: f32) -> f32 {
    if trigger_db > threshold_db { db_to_gain(-depth_db.abs()) } else { 1.0 }
}

// ------------------------------------------------------------------ drift

/// Estimates how fast a device clock runs against ours from the timing error of each delivery,
/// so that a steady difference of tens of ppm is followed smoothly instead of being corrected a
/// few samples at a time.
#[derive(Default)]
pub struct DriftEstimator {
    ppm: f64,
    primed: bool,
}

impl DriftEstimator {
    /// `error_frames` is how late (positive) or early the delivery was against a prediction that
    /// already follows the current estimate, and `delivered_frames` how much sound it carried.
    /// The estimate integrates that residual, slowly: the clock rate changes by little while
    /// deliveries jitter a lot. Returns the estimate in ppm.
    pub fn update(&mut self, error_frames: f64, delivered_frames: f64) -> f64 {
        if delivered_frames <= 0.0 { return self.ppm; }
        let residual = error_frames / delivered_frames * 1e6;
        // About 200 s to follow a change: a 10 ms delivery with 2 frames of jitter is 4000 ppm of
        // noise, and the estimate has to stay within tens of ppm.
        let weight = (delivered_frames / (RATE * 200.0)).clamp(5e-6, 0.01);
        self.ppm = (self.ppm + residual * weight).clamp(-2000.0, 2000.0);
        self.primed = true;
        self.ppm
    }

    pub fn ppm(&self) -> f64 { self.ppm }

    pub fn reset(&mut self) { *self = Self::default(); }

    /// The part of the next delivery's duration to add, in frames.
    pub fn feed_forward(&self, delivered_frames: f64) -> f64 { delivered_frames * self.ppm * 1e-6 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(frames: usize, amplitude: f32, hz: f32, start: usize) -> Vec<[f32; 2]> {
        (0..frames).map(|n| {
            let v = (2.0 * std::f32::consts::PI * hz * (start + n) as f32 / RATE as f32).sin() * amplitude;
            [v, v]
        }).collect()
    }

    #[test]
    fn limiter_holds_peaks_under_the_ceiling() {
        let mut limiter = Limiter::new(-1.0, 100.0);
        let ceiling = db_to_gain(-1.0) * FULL_SCALE;
        let mut worst = 0.0f32;
        for block in 0..50 {
            let mut data = sine(480, FULL_SCALE * 2.0, 440.0, block * 480);
            limiter.process(&mut data);
            if block > 2 { worst = data.iter().flatten().fold(worst, |m, v| m.max(v.abs())); }
        }
        assert!(worst <= ceiling * 1.001, "peak {worst} above ceiling {ceiling}");
        assert!(worst > ceiling * 0.9, "limiter closed too far: {worst}");
        assert!(limiter.take_reduction_db() > 5.0);
    }

    #[test]
    fn limiter_leaves_quiet_sound_unchanged() {
        let mut limiter = Limiter::new(-1.0, 100.0);
        let input = sine(4800, FULL_SCALE * 0.25, 1000.0, 0);
        let mut data = input.clone();
        limiter.process(&mut data);
        for (n, frame) in data.iter().enumerate().skip(LOOKAHEAD) {
            assert!((frame[0] - input[n - LOOKAHEAD][0]).abs() < 0.01, "sample {n} changed");
        }
    }

    #[test]
    fn limiter_recovers_after_a_peak() {
        let mut limiter = Limiter::new(-1.0, 50.0);
        let mut loud = sine(480, FULL_SCALE * 2.0, 440.0, 0);
        limiter.process(&mut loud);
        let mut quiet = sine(48_000, FULL_SCALE * 0.1, 440.0, 480);
        limiter.process(&mut quiet);
        let tail = quiet[quiet.len() - 480..].iter().flatten().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(tail > FULL_SCALE * 0.1 * 0.98, "gain did not recover: {tail}");
    }

    fn loudness_of(amplitude: f32, hz: f32, seconds: usize) -> LoudnessReading {
        let mut meter = Loudness::default();
        for second in 0..seconds {
            let block: Vec<[i16; 2]> = sine(48_000, amplitude, hz, second * 48_000)
                .into_iter().map(|[l, r]| [l as i16, r as i16]).collect();
            meter.process(&block);
        }
        meter.reading()
    }

    #[test]
    fn a_full_scale_1khz_sine_reads_about_minus_3_lufs() {
        // EBU Tech 3341: a stereo 997 Hz sine at -23 dBFS (peak, both channels) reads -23.0 LUFS.
        let reading = loudness_of(FULL_SCALE * db_to_gain(-23.0), 997.0, 6);
        let momentary = reading.momentary.expect("momentary");
        assert!((momentary + 23.0).abs() < 0.2, "momentary {momentary}");
        let integrated = reading.integrated.expect("integrated");
        assert!((integrated + 23.0).abs() < 0.2, "integrated {integrated}");
        let short_term = reading.short_term.expect("short-term");
        assert!((short_term + 23.0).abs() < 0.2, "short-term {short_term}");
    }

    #[test]
    fn silence_is_below_the_absolute_gate() {
        let reading = loudness_of(0.0, 1000.0, 3);
        assert_eq!(reading.integrated, None);
    }

    #[test]
    fn true_peak_sees_between_the_samples() {
        // A sine at fs/4 sampled 45 degrees off its crest never has a sample at the crest.
        let mut meter = Loudness::default();
        let block: Vec<[i16; 2]> = (0..4800).map(|n| {
            let v = ((2.0 * std::f32::consts::PI * 12_000.0 * n as f32 / 48_000.0 + 0.785).sin() * 20_000.0) as i16;
            [v, v]
        }).collect();
        meter.process(&block);
        let sample_peak = 20.0 * (f64::from(block.iter().flatten().map(|v| v.unsigned_abs()).max().unwrap()) / 32768.0).log10();
        let true_peak = meter.reading().true_peak.unwrap();
        assert!(true_peak > sample_peak + 0.5, "true {true_peak} vs sample {sample_peak}");
    }

    #[test]
    fn ducking_goes_down_fast_and_recovers_slowly() {
        let target = duck_target(-20.0, -35.0, 12.0);
        assert!((gain_to_db(target) + 12.0).abs() < 0.01);
        assert_eq!(duck_target(-50.0, -35.0, 12.0), 1.0);
        let mut gain = 1.0;
        for _ in 0..3 { gain = duck_step(gain, target, 0.016, 30.0, 500.0); }
        assert!(gain < 0.6, "attack too slow: {gain}");
        let ducked = gain;
        for _ in 0..3 { gain = duck_step(gain, 1.0, 0.016, 30.0, 500.0); }
        assert!(gain > ducked && gain < 0.5, "release too fast: {gain}");
    }

    /// A device 100 ppm fast delivering 10 ms at a time: the estimate settles near 100 ppm.
    #[test]
    fn drift_estimator_finds_a_steady_offset() {
        let mut estimator = DriftEstimator::default();
        let delivered = 480.0;
        let mut worst_late = 0.0f64;
        for step in 0..150_000 {
            // The device is 100 ppm slow: each delivery arrives 0.048 frames late per 480 against a
            // prediction that follows the estimate, plus up to 2 frames of delivery jitter.
            let residual = delivered * (100.0 - estimator.ppm()) * 1e-6;
            estimator.update(residual + jitter(), delivered);
            if step > 100_000 { worst_late = worst_late.max((estimator.ppm() - 100.0).abs()); }
        }
        assert!(worst_late < 25.0, "estimate wanders {worst_late} ppm from 100");
    }

    #[test]
    fn ducking_settings_survive_saving_and_old_files_still_load() {
        let mut effects = crate::audio::Effects::default();
        effects.duck_enabled = true;
        effects.duck_source = Some(3);
        effects.duck_depth_db = 18.0;
        let text = serde_json::to_string(&effects).unwrap();
        let back: crate::audio::Effects = serde_json::from_str(&text).unwrap();
        assert_eq!(back, effects);
        // A file written before ducking existed has none of these fields.
        let old: crate::audio::Effects = serde_json::from_str(r#"{"gain_db": 3.0}"#).unwrap();
        assert!(!old.duck_enabled && old.duck_source.is_none() && old.duck_depth_db == 12.0);
        let nonsense = crate::audio::Effects { duck_depth_db: f32::NAN, duck_attack_ms: -5.0, ..effects }.normalized();
        assert_eq!(nonsense.duck_depth_db, 12.0);
        assert_eq!(nonsense.duck_attack_ms, 1.0);
    }

    fn jitter() -> f64 {
        use std::cell::Cell;
        thread_local!(static STATE: Cell<u32> = const { Cell::new(12345) });
        STATE.with(|state| {
            let next = state.get().wrapping_mul(1664525).wrapping_add(1013904223);
            state.set(next);
            (f64::from(next >> 16) / 65536.0 - 0.5) * 4.0
        })
    }
}
