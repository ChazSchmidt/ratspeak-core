//! Playback loudness for calls and voice messages, the one stage every speaker shares: a slow
//! speech-level normaliser towards one target, then a look-ahead limiter at −1 dBFS.
//!
//! Senders arrive at different levels (Ratspeak's microphone AGC aims at −17 dBFS, upstream
//! LXST's at about −30), so the normaliser follows the speech level and holds its gain through
//! pauses and noise. The limiter lowers the gain before a peak reaches the ceiling instead of
//! bending samples, so nothing clips and nothing is distorted below it.

use std::collections::VecDeque;

/// Active speech level the normaliser aims for.
pub(super) const TARGET_DBFS: f32 = -15.0;
/// The level a stream is assumed to start at: Ratspeak's microphone AGC target.
const ASSUMED_START_DBFS: f32 = -17.0;
/// The assumption counts as this many blocks of speech, so the first words cannot swing it.
const ASSUMED_START_WEIGHT: f32 = 20.0;
pub(super) const MIN_GAIN_DB: f32 = -6.0;
pub(super) const MAX_GAIN_DB: f32 = 15.0;
/// How far the gain may move in one block.
const MAX_STEP_DB: f32 = 0.3;
const BLOCK_MS: u32 = 10;
/// Speech level time constant once settled.
const SETTLED_MS: f32 = 1_500.0;
/// A block is speech when this far above the noise floor, and above `SPEECH_FLOOR_DBFS`.
const SPEECH_OVER_NOISE_DB: f32 = 12.0;
const SPEECH_FLOOR_DBFS: f32 = -50.0;
/// The noise floor is the quietest block of the last second: speech always pauses within one.
const NOISE_WINDOW_BLOCKS: u64 = 100;

/// −1 dBFS.
pub(super) const CEILING: f32 = 0.891_250_9;
const LOOKAHEAD_US: u32 = 1_500;
const RELEASE_MS: f32 = 60.0;

pub(super) struct PlaybackLevel {
    channels: usize,
    normaliser: Normaliser,
    limiter: Limiter,
}

impl PlaybackLevel {
    pub(super) fn new(sample_rate: u32, channels: usize) -> Self {
        let sample_rate = sample_rate.max(1);
        let channels = channels.max(1);
        Self {
            channels,
            normaliser: Normaliser::new(sample_rate),
            limiter: Limiter::new(sample_rate, channels),
        }
    }

    /// Levels interleaved `samples` in place; they come out `latency_frames` later.
    pub(super) fn process(&mut self, samples: &mut [f32]) {
        for frame in samples.chunks_exact_mut(self.channels) {
            let mut power = 0.0f32;
            for sample in frame.iter_mut() {
                if !sample.is_finite() {
                    *sample = 0.0;
                }
                power += *sample * *sample;
            }
            let gain = self.normaliser.next(power / self.channels as f32);
            frame.iter_mut().for_each(|sample| *sample *= gain);
            self.limiter.process(frame);
        }
    }

    /// The tail still inside the limiter's look-ahead, for a stream that ends.
    pub(super) fn flush(&mut self) -> Vec<f32> {
        let mut tail = vec![0.0; self.limiter.delay * self.channels];
        self.process(&mut tail);
        tail
    }

    #[cfg(test)]
    pub(super) fn gain_db(&self) -> f32 {
        self.normaliser.gain_db
    }

    #[cfg(test)]
    pub(super) fn latency_frames(&self) -> usize {
        self.limiter.delay
    }
}

struct Normaliser {
    block_frames: usize,
    block_power: f32,
    block_count: usize,
    settled: f32,
    block: u64,
    quietest: VecDeque<(u64, f32)>,
    speech_power: f32,
    speech_weight: f32,
    gain_db: f32,
    gain: f32,
    step: f32,
}

impl Normaliser {
    fn new(sample_rate: u32) -> Self {
        let block_frames = (sample_rate * BLOCK_MS / 1_000).max(1) as usize;
        let gain_db = (TARGET_DBFS - ASSUMED_START_DBFS).clamp(MIN_GAIN_DB, MAX_GAIN_DB);
        Self {
            block_frames,
            block_power: 0.0,
            block_count: 0,
            settled: 1.0 - (-(BLOCK_MS as f32) / SETTLED_MS).exp(),
            block: 0,
            quietest: VecDeque::with_capacity(NOISE_WINDOW_BLOCKS as usize),
            speech_power: db_to_power(ASSUMED_START_DBFS),
            speech_weight: ASSUMED_START_WEIGHT,
            gain_db,
            gain: db_to_linear(gain_db),
            step: 0.0,
        }
    }

    /// The gain for the next frame, whose mean power per channel is `power`.
    fn next(&mut self, power: f32) -> f32 {
        self.gain += self.step;
        self.block_power += power;
        self.block_count += 1;
        if self.block_count == self.block_frames {
            self.end_block(self.block_power / self.block_frames as f32);
            self.block_power = 0.0;
            self.block_count = 0;
        }
        self.gain
    }

    fn end_block(&mut self, power: f32) {
        let level_db = power_to_db(power);
        push_sliding_min(
            &mut self.quietest,
            self.block,
            level_db,
            NOISE_WINDOW_BLOCKS,
        );
        self.block += 1;
        let noise_db = self.quietest.front().map_or(level_db, |(_, level)| *level);
        let speech = level_db > (noise_db + SPEECH_OVER_NOISE_DB).max(SPEECH_FLOOR_DBFS);
        if speech {
            // A running mean over the first second or so, then a slow average.
            self.speech_weight += 1.0;
            let rate = (1.0 / self.speech_weight).max(self.settled);
            self.speech_power += (power - self.speech_power) * rate;
            let wanted =
                (TARGET_DBFS - power_to_db(self.speech_power)).clamp(MIN_GAIN_DB, MAX_GAIN_DB);
            self.gain_db += (wanted - self.gain_db).clamp(-MAX_STEP_DB, MAX_STEP_DB);
        }
        // Over the next block, linearly, so the gain never jumps.
        self.step = (db_to_linear(self.gain_db) - self.gain) / self.block_frames as f32;
    }
}

/// Brick-wall look-ahead limiter: a sliding minimum of the gain each frame needs, an instant
/// attack and slow release, then a moving average as long as the look-ahead. The audio is delayed
/// by one frame less than the average, so the gain has fully come down by the time a peak plays.
struct Limiter {
    channels: usize,
    window: usize,
    delay: usize,
    release: f32,
    frame: u64,
    minima: VecDeque<(u64, f32)>,
    held: f32,
    average: Vec<f32>,
    average_at: usize,
    average_sum: f64,
    delayed: Vec<f32>,
    delayed_at: usize,
}

impl Limiter {
    fn new(sample_rate: u32, channels: usize) -> Self {
        let window = ((u64::from(sample_rate) * u64::from(LOOKAHEAD_US)).div_ceil(1_000_000)
            as usize)
            .max(2);
        let delay = window - 1;
        Self {
            channels,
            window,
            delay,
            release: 1.0 - (-1_000.0 / (RELEASE_MS * sample_rate as f32)).exp(),
            frame: 0,
            minima: VecDeque::with_capacity(window),
            held: 1.0,
            average: vec![1.0; window],
            average_at: 0,
            average_sum: window as f64,
            delayed: vec![0.0; delay * channels],
            delayed_at: 0,
        }
    }

    fn process(&mut self, frame: &mut [f32]) {
        let peak = frame
            .iter()
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        let needed = if peak > CEILING { CEILING / peak } else { 1.0 };

        push_sliding_min(&mut self.minima, self.frame, needed, self.window as u64);
        self.frame += 1;
        let minimum = self.minima.front().map_or(1.0, |(_, gain)| *gain);
        self.held = minimum.min(self.held + (1.0 - self.held) * self.release);

        self.average_sum += f64::from(self.held) - f64::from(self.average[self.average_at]);
        self.average[self.average_at] = self.held;
        self.average_at = (self.average_at + 1) % self.window;
        let gain = (self.average_sum / self.window as f64) as f32;

        let slot = self.delayed_at * self.channels;
        for (channel, sample) in frame.iter_mut().enumerate() {
            let delayed = std::mem::replace(&mut self.delayed[slot + channel], *sample);
            *sample = delayed * gain;
        }
        self.delayed_at = (self.delayed_at + 1) % self.delay;
    }
}

/// Keeps `window`'s minimum at the front of `minima` once `value` joins it at `at`.
fn push_sliding_min(minima: &mut VecDeque<(u64, f32)>, at: u64, value: f32, window: u64) {
    while minima.back().is_some_and(|(_, kept)| *kept >= value) {
        minima.pop_back();
    }
    minima.push_back((at, value));
    while minima
        .front()
        .is_some_and(|(kept_at, _)| kept_at + window <= at)
    {
        minima.pop_front();
    }
}

fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

fn db_to_power(db: f32) -> f32 {
    10f32.powf(db / 10.0)
}

fn power_to_db(power: f32) -> f32 {
    10.0 * power.max(1e-12).log10()
}

#[cfg(test)]
mod tests {
    use super::super::test_signals::{self as signals, RATE};
    use super::*;

    /// `samples` through a fresh stage in 60 ms chunks, as a call's frames arrive, with the gain
    /// after each chunk.
    fn level(samples: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let mut stage = PlaybackLevel::new(RATE, 1);
        level_with(&mut stage, samples)
    }

    fn level_with(stage: &mut PlaybackLevel, samples: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let mut out = samples.to_vec();
        let mut gains = Vec::new();
        for chunk in out.chunks_mut(2_880) {
            stage.process(chunk);
            gains.push(stage.gain_db());
        }
        (out, gains)
    }

    fn peak(samples: &[f32]) -> f32 {
        samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()))
    }

    /// The ceiling, give or take float rounding; nothing clamps after the limiter.
    const AT_MOST: f32 = CEILING * (1.0 + 1e-6);

    /// Flat tops: samples in runs of three or more at the ceiling, as clipping leaves them.
    fn flat_tops(samples: &[f32]) -> usize {
        samples
            .split(|s| s.abs() < CEILING * (1.0 - 1e-6))
            .filter(|run| run.len() >= 3)
            .map(<[f32]>::len)
            .sum()
    }

    #[test]
    fn every_sender_reaches_the_target_within_the_gain_bounds() {
        for (sender_dbfs, seed) in [(-30.0, 1), (-24.0, 2), (-17.0, 3), (-12.0, 4)] {
            let speech = signals::speech(12.0, sender_dbfs, seed);
            let (out, _) = level(&speech);
            let settled = signals::level(&out[out.len() / 2..]);
            assert!(
                (settled.active_dbfs - TARGET_DBFS).abs() < 1.5,
                "{sender_dbfs} dBFS speech plays at {settled}"
            );
            assert!(peak(&out) <= AT_MOST, "{sender_dbfs} dBFS: {}", peak(&out));
        }
        let (whisper, gains) = level(&signals::speech(12.0, -45.0, 5));
        assert!(gains.iter().all(|gain| *gain <= MAX_GAIN_DB));
        assert!(
            (gains.last().unwrap() - MAX_GAIN_DB).abs() < 0.01,
            "lifted as far as allowed"
        );
        let lifted = signals::level(&whisper[whisper.len() / 2..]).active_dbfs;
        assert!((lifted - (-45.0 + MAX_GAIN_DB)).abs() < 1.5, "{lifted}");
        let (_, gains) = level(&signals::speech(12.0, -3.0, 6));
        assert!(gains.iter().all(|gain| *gain >= MIN_GAIN_DB));
        assert!(
            (gains.last().unwrap() - MIN_GAIN_DB).abs() < 0.01,
            "lowered as far as allowed"
        );
    }

    #[test]
    fn a_full_scale_signal_never_passes_the_ceiling_or_clips() {
        let mut rng = signals::Rng::new(9);
        let mut cases: Vec<(&str, Vec<f32>)> = vec![
            ("sine +6 dB over", signals::sine(2.0, 1_000.0, 2.0)),
            ("100 Hz at full scale", signals::sine(2.0, 100.0, 1.0)),
            ("noise", (0..96_000).map(|_| rng.signed()).collect()),
        ];
        let mut impulses = vec![0.0f32; 96_000];
        impulses.iter_mut().step_by(4_801).for_each(|s| *s = 1.0);
        cases.push(("impulses", impulses));
        cases.push(("hot speech", signals::speech(6.0, -3.0, 10)));
        for (name, input) in cases {
            let (out, _) = level(&input);
            assert!(peak(&out) <= AT_MOST, "{name}: {}", peak(&out));
            assert_eq!(flat_tops(&out), 0, "{name}: flat tops");
        }
        // A square wave stays square, at the ceiling.
        let square: Vec<f32> = (0..96_000)
            .map(|i| if i / 24 % 2 == 0 { 1.0 } else { -1.0 })
            .collect();
        let (out, _) = level(&square);
        assert!(peak(&out) <= AT_MOST);
        let (out, _) = level(&signals::sine(2.0, 1_000.0, 2.0));
        let thd = signals::thd_percent(&out[48_000..], 1_000.0);
        assert!(thd < 0.5, "a limited sine stays a sine: {thd:.2} % THD");
        // Lows too: the gain releases slowly between a low tone's peaks.
        let (out, _) = level(&signals::sine(2.0, 100.0, 1.0));
        let thd = signals::thd_percent(&out[48_000..], 100.0);
        assert!(thd < 1.0, "{thd:.2} % THD at 100 Hz");
    }

    #[test]
    fn the_limiter_glides_into_a_peak() {
        // A quiet tone, then a burst 26 dB louder: the gain comes down over the look-ahead.
        let mut input = signals::sine(1.0, 1_000.0, 0.1);
        input[24_000..28_800].iter_mut().for_each(|s| *s *= 20.0);
        let mut stage = PlaybackLevel::new(RATE, 1);
        let latency = stage.latency_frames();
        let (out, _) = level_with(&mut stage, &input);
        let gains: Vec<(usize, f32)> = input
            .iter()
            .zip(&out[latency..])
            .enumerate()
            .filter(|(_, (x, _))| x.abs() > 0.03)
            .map(|(i, (x, y))| (i, y / x))
            .collect();
        let steepest = gains
            .windows(2)
            .filter(|pair| pair[1].0 == pair[0].0 + 1)
            .map(|pair| (pair[1].1 / pair[0].1 - 1.0).abs())
            .fold(0.0f32, f32::max);
        assert!(steepest < 0.05, "a {steepest} step");
        assert!(peak(&out) <= AT_MOST);
    }

    #[test]
    fn speech_below_the_ceiling_is_not_shaped() {
        let (out, _) = level(&signals::sine(3.0, 1_000.0, signals::linear(-20.0)));
        let thd = signals::thd_percent(&out[96_000..], 1_000.0);
        assert!(thd < 0.05, "{thd:.3} % THD");
        let speech = signals::speech(10.0, -17.0, 11);
        let (out, _) = level(&speech);
        let limited = out.iter().filter(|s| s.abs() > CEILING * 0.98).count();
        assert!(
            limited < out.len() / 1_000,
            "speech at its usual level rarely meets the limiter"
        );
    }

    #[test]
    fn silence_and_noise_hold_the_gain_without_pumping() {
        let mut stage = PlaybackLevel::new(RATE, 1);
        let start = stage.gain_db();
        let (_, gains) = level_with(&mut stage, &signals::noise(4.0, -60.0, 12));
        let (_, more) = level_with(&mut stage, &vec![0.0; 4 * RATE as usize]);
        assert!(
            gains
                .iter()
                .chain(&more)
                .all(|gain| (gain - start).abs() < 1e-6),
            "noise and silence alone never move it"
        );

        let (_, after_speech) = level_with(&mut stage, &signals::speech(8.0, -28.0, 13));
        let held = *after_speech.last().unwrap();
        assert!(held > start + 6.0, "quiet speech lifted it: {held}");
        for pause in [signals::noise(5.0, -60.0, 14), vec![0.0; 5 * RATE as usize]] {
            let (out, gains) = level_with(&mut stage, &pause);
            assert!(
                gains.iter().all(|gain| (gain - held).abs() < 0.05),
                "held through a pause, not raised: {held} → {:?}",
                gains.last()
            );
            if pause.iter().any(|s| *s != 0.0) {
                // Past the look-ahead, which still holds the speech's last moment.
                let latency = stage.latency_frames();
                let raised =
                    signals::level(&out[latency..]).rms_dbfs - signals::level(&pause).rms_dbfs;
                assert!(
                    (raised - held).abs() < 0.5,
                    "noise gets the speech's gain only: {raised}"
                );
            }
        }
    }

    #[test]
    fn steady_noise_louder_than_the_room_barely_moves_the_gain() {
        let mut stage = PlaybackLevel::new(RATE, 1);
        let (_, gains) = level_with(&mut stage, &signals::speech(8.0, -24.0, 17));
        let held = *gains.last().unwrap();
        // A fan or traffic 18 dB under the voice starts and stays: its first second can pass for
        // speech, no more.
        let (_, gains) = level_with(&mut stage, &signals::noise(8.0, -42.0, 18));
        let moved = gains
            .iter()
            .map(|gain| gain - held)
            .fold(0.0f32, |most, d| most.max(d.abs()));
        assert!(moved < 4.0, "{moved} dB");
        let last = gains.len() - 1;
        assert!((gains[last] - gains[last - 50]).abs() < 0.01, "then holds");
    }

    #[test]
    fn the_gain_glides_between_blocks() {
        // A quiet tone keyed on and off reads as speech, so the gain climbs under it.
        let input: Vec<f32> = signals::sine(4.0, 440.0, signals::linear(-36.0))
            .iter()
            .enumerate()
            .map(|(i, s)| if i / 4_800 % 2 == 0 { *s } else { 0.0 })
            .collect();
        let mut stage = PlaybackLevel::new(RATE, 1);
        let latency = stage.latency_frames();
        let start = stage.gain_db();
        let (out, _) = level_with(&mut stage, &input);
        assert!(stage.gain_db() > start + 6.0, "it climbed");
        let gains: Vec<(usize, f32)> = input
            .iter()
            .zip(&out[latency..])
            .enumerate()
            .filter(|(_, (x, _))| x.abs() > 0.004)
            .map(|(i, (x, y))| (i, y / x))
            .collect();
        for pair in gains.windows(2).filter(|pair| pair[1].0 == pair[0].0 + 1) {
            let change = (pair[1].1 / pair[0].1 - 1.0).abs();
            assert!(change < 1e-3, "a {change} step at {}", pair[1].0);
        }
    }

    #[test]
    fn the_gain_moves_slowly() {
        let mut quiet = signals::speech(6.0, -30.0, 15);
        quiet.extend(signals::speech(6.0, -12.0, 16));
        let (_, gains) = level(&quiet);
        let fastest = gains
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max);
        // 60 ms chunks are six blocks.
        assert!(fastest <= 6.0 * MAX_STEP_DB + 1e-3, "{fastest} dB in 60 ms");
    }

    #[test]
    fn a_limited_peak_recovers_and_the_lookahead_is_all_the_latency() {
        let mut stage = PlaybackLevel::new(RATE, 1);
        let latency = stage.latency_frames();
        assert!(latency * 1_000 / RATE as usize <= 2, "{latency} frames");
        let mut input = vec![0.0f32; RATE as usize];
        input[1_000] = 1.0;
        // Quieter than speech, so only the limiter moves for it.
        let tone_at = 1_000 + RATE as usize / 5;
        let amplitude = signals::linear(-55.0);
        for (i, sample) in input.iter_mut().enumerate().skip(tone_at) {
            *sample = amplitude * (std::f32::consts::TAU * 1_000.0 * i as f32 / RATE as f32).sin();
        }
        let (out, _) = level_with(&mut stage, &input);
        let gain = db_to_linear(stage.gain_db());
        let arrived = out.iter().position(|s| s.abs() > 0.0).unwrap();
        assert_eq!(arrived, 1_000 + latency, "only the look-ahead delays it");
        assert!(
            (out[arrived] - CEILING).abs() < 1e-4,
            "the impulse meets the ceiling"
        );
        // 200 ms later the tone plays at the normaliser's gain again.
        let tone = &out[tone_at + latency..tone_at + latency + 4_800];
        let expected = amplitude * gain;
        assert!(
            (peak(tone) - expected).abs() / expected < 0.03,
            "{} vs {expected}",
            peak(tone)
        );
    }

    #[test]
    fn channels_share_one_gain_and_bad_samples_are_silent() {
        let mut stage = PlaybackLevel::new(RATE, 2);
        let mono = signals::sine(1.0, 500.0, 1.0);
        // The louder channel is the right one: its peaks limit both.
        let mut stereo: Vec<f32> = mono.iter().flat_map(|s| [0.5 * *s, *s]).collect();
        stereo[10] = f32::NAN;
        stereo[11] = f32::INFINITY;
        stage.process(&mut stereo);
        for pair in stereo.chunks_exact(2).skip(stage.latency_frames() + 10) {
            assert!((pair[0] - 0.5 * pair[1]).abs() < 1e-6, "{pair:?}");
        }
        assert!(stereo.iter().all(|s| s.is_finite() && s.abs() <= AT_MOST));
    }

    #[test]
    fn a_flush_plays_what_the_lookahead_held() {
        let mut stage = PlaybackLevel::new(RATE, 1);
        // Below the speech floor, so the gain stays where it started.
        let mut input = vec![0.001f32; 960];
        stage.process(&mut input);
        let tail = stage.flush();
        assert_eq!(tail.len(), stage.latency_frames());
        let gain = db_to_linear(stage.gain_db());
        assert!(
            tail.iter().all(|s| (s - 0.001 * gain).abs() < 1e-6),
            "{tail:?}"
        );
    }
}
