//! Test signals and meters for the playback level path.

use std::f32::consts::{PI, TAU};

pub(crate) const RATE: u32 = 48_000;
const BLOCK: usize = RATE as usize / 100;

pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    /// Uniform in [0, 1).
    pub(crate) fn unit(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }

    pub(crate) fn signed(&mut self) -> f32 {
        self.unit() * 2.0 - 1.0
    }
}

pub(crate) fn db(linear: f32) -> f32 {
    20.0 * linear.max(1e-9).log10()
}

pub(crate) fn linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Phrases of voiced syllables (a falling pitch whose harmonics follow a vowel's formants), with
/// fricatives, gaps and pauses over a quiet background, at `active_dbfs` active speech level. Its
/// crest factor is about real speech's.
pub(crate) fn speech(seconds: f32, active_dbfs: f32, seed: u64) -> Vec<f32> {
    const VOWELS: [[f32; 3]; 5] = [
        [730.0, 1_090.0, 2_440.0],
        [270.0, 2_290.0, 3_010.0],
        [300.0, 870.0, 2_240.0],
        [530.0, 1_840.0, 2_480.0],
        [570.0, 840.0, 2_410.0],
    ];
    const GAINS: [f32; 3] = [1.0, 0.6, 0.3];
    const WIDTHS: [f32; 3] = [90.0, 110.0, 170.0];
    let rate = RATE as f32;
    let total = (seconds * rate) as usize;
    let mut out = vec![0.0f32; total];
    let mut rng = Rng::new(seed);
    let base_f0 = 110.0 + 30.0 * rng.unit();
    let mut at = (0.1 * rate) as usize;
    let mut phase = 0.0f32;
    let mut amps = Vec::new();
    while at < total {
        let syllables = 3 + (rng.unit() * 5.0) as usize;
        for syllable in 0..syllables {
            if rng.unit() < 0.4 {
                let len = ((0.05 + 0.04 * rng.unit()) * rate) as usize;
                // A two-pole resonance near 4.5 kHz on white noise.
                let (r, w) = (0.92f32, TAU * 4_500.0 / rate);
                let (mut y1, mut y2) = (0.0f32, 0.0f32);
                for i in 0..len {
                    let y = rng.signed() + 2.0 * r * w.cos() * y1 - r * r * y2;
                    y2 = y1;
                    y1 = y;
                    if let Some(slot) = out.get_mut(at + i) {
                        *slot += 0.02 * y * (PI * i as f32 / len as f32).sin();
                    }
                }
                at += len;
            }
            let len = ((0.14 + 0.12 * rng.unit()) * rate) as usize;
            let vowel = VOWELS[(rng.unit() * VOWELS.len() as f32) as usize % VOWELS.len()];
            let start_f0 = base_f0 * (1.12 - 0.2 * syllable as f32 / syllables as f32);
            let stress = 0.5 + 0.5 * rng.unit();
            let attack = 0.025 * rate;
            let decay = 0.05 * rate;
            let mut f0 = start_f0;
            for i in 0..len {
                if i % 48 == 0 {
                    f0 = start_f0 * (1.0 - 0.06 * i as f32 / len as f32);
                    amps.clear();
                    let mut k = 1;
                    while k as f32 * f0 < 5_000.0 {
                        let f = k as f32 * f0;
                        let formant: f32 = (0..3)
                            .map(|j| GAINS[j] / (1.0 + ((f - vowel[j]) / WIDTHS[j]).powi(2)).sqrt())
                            .sum();
                        amps.push(formant / k as f32);
                        k += 1;
                    }
                }
                phase = (phase + TAU * f0 / rate) % TAU;
                let voiced: f32 = amps
                    .iter()
                    .enumerate()
                    .map(|(k, amp)| amp * ((k + 1) as f32 * phase).sin())
                    .sum();
                let i_f = i as f32;
                let envelope = (i_f / attack)
                    .min(1.0)
                    .min((len as f32 - i_f) / decay)
                    .max(0.0);
                if let Some(slot) = out.get_mut(at + i) {
                    *slot += stress * envelope * envelope * voiced;
                }
            }
            at += len + ((0.02 + 0.04 * rng.unit()) * rate) as usize;
        }
        at += ((0.25 + 0.35 * rng.unit()) * rate) as usize;
    }
    let scale = linear(active_dbfs) / linear(level(&out).active_dbfs);
    // A room's background 45 dB under the voice.
    let background = linear(active_dbfs - 45.0) * 3f32.sqrt();
    out.iter_mut()
        .for_each(|sample| *sample = *sample * scale + rng.signed() * background);
    out
}

/// A sine of `amplitude` at `hz`.
pub(crate) fn sine(seconds: f32, hz: f32, amplitude: f32) -> Vec<f32> {
    (0..(seconds * RATE as f32) as usize)
        .map(|i| amplitude * (TAU * hz * i as f32 / RATE as f32).sin())
        .collect()
}

/// White noise at `rms_dbfs`.
pub(crate) fn noise(seconds: f32, rms_dbfs: f32, seed: u64) -> Vec<f32> {
    let mut rng = Rng::new(seed);
    let scale = linear(rms_dbfs) * 3f32.sqrt();
    (0..(seconds * RATE as f32) as usize)
        .map(|_| rng.signed() * scale)
        .collect()
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Level {
    pub peak_dbfs: f32,
    pub rms_dbfs: f32,
    /// RMS over the 10 ms blocks within 35 dB of the loudest (and above −70 dBFS): speech
    /// without its pauses.
    pub active_dbfs: f32,
}

impl std::fmt::Display for Level {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "peak {:6.2} dBFS  rms {:6.2} dBFS  active {:6.2} dBFS",
            self.peak_dbfs, self.rms_dbfs, self.active_dbfs
        )
    }
}

pub(crate) fn level(samples: &[f32]) -> Level {
    let peak = samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
    let power =
        |block: &[f32]| block.iter().map(|s| s * s).sum::<f32>() / block.len().max(1) as f32;
    let blocks: Vec<f32> = samples.chunks(BLOCK).map(power).collect();
    let loudest = blocks.iter().copied().fold(0.0f32, f32::max);
    let floor = (loudest * 10f32.powf(-3.5)).max(1e-7);
    let active: Vec<f32> = blocks.iter().copied().filter(|p| *p >= floor).collect();
    let active_power = active.iter().sum::<f32>() / active.len().max(1) as f32;
    Level {
        peak_dbfs: db(peak),
        rms_dbfs: db(power(samples).sqrt()),
        active_dbfs: db(active_power.sqrt()),
    }
}

/// Total harmonic distortion of a steady sine at `hz`, in percent (harmonics 2 to 10).
pub(crate) fn thd_percent(samples: &[f32], hz: f32) -> f32 {
    let goertzel = |f: f32| {
        let w = TAU * f / RATE as f32;
        let (mut s1, mut s2) = (0.0f64, 0.0f64);
        let coefficient = 2.0 * f64::from(w.cos());
        for sample in samples {
            let s = f64::from(*sample) + coefficient * s1 - s2;
            s2 = s1;
            s1 = s;
        }
        (s1 * s1 + s2 * s2 - coefficient * s1 * s2).max(0.0).sqrt()
    };
    let fundamental = goertzel(hz);
    let harmonics: f64 = (2..=10)
        .map(|k| k as f32 * hz)
        .filter(|f| *f < RATE as f32 / 2.0)
        .map(|f| goertzel(f).powi(2))
        .sum();
    (100.0 * harmonics.sqrt() / fundamental.max(1e-12)) as f32
}

pub(crate) fn to_pcm(samples: &[f32]) -> Vec<i16> {
    samples
        .iter()
        .map(|s| (s.clamp(-1.0, 1.0) * 32_767.0).round() as i16)
        .collect()
}

/// What the iOS window's player hands AVAudioEngine for a device frame (`Float(sample) / 32_768`);
/// Android writes the same i16 to its AudioTrack.
pub(crate) fn from_device_frame(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(2)
        .map(|pair| f32::from(i16::from_le_bytes([pair[0], pair[1]])) / 32_768.0)
        .collect()
}

/// A 16-bit mono 48 kHz WAV file's samples at `active_dbfs` active level.
pub(crate) fn recording(path: &std::path::Path, active_dbfs: f32) -> Vec<f32> {
    let bytes = std::fs::read(path).expect("a WAV file");
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        if &bytes[at..at + 4] == b"data" {
            let data = &bytes[at + 8..(at + 8 + size).min(bytes.len())];
            let mut samples = from_device_frame(data);
            let scale = linear(active_dbfs) / linear(level(&samples).active_dbfs);
            samples.iter_mut().for_each(|sample| *sample *= scale);
            return samples;
        }
        at += 8 + size + size % 2;
    }
    panic!("no data chunk");
}
