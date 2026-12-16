//! Audio buffering and mixing. The whole pipeline uses 48 kHz, stereo, interleaved f32.

use crate::config::AudioConfig;
use std::collections::VecDeque;
use std::sync::Mutex;

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u32 = 2;

/// Simple linear resampler for interleaved stereo.
pub fn resample(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || from == 0 {
        return input.to_vec();
    }
    let in_frames = input.len() / 2;
    let out_frames = (in_frames as f64 * to as f64 / from as f64) as usize;
    if in_frames < 2 || out_frames == 0 {
        return Vec::new();
    }
    let step = from as f64 / to as f64;
    let mut out = vec![0.0f32; out_frames * 2];
    for i in 0..out_frames {
        let pos = i as f64 * step;
        let i0 = (pos as usize).min(in_frames - 1);
        let i1 = (i0 + 1).min(in_frames - 1);
        let t = (pos - i0 as f64) as f32;
        out[i * 2] = input[i0 * 2] * (1.0 - t) + input[i1 * 2] * t;
        out[i * 2 + 1] = input[i0 * 2 + 1] * (1.0 - t) + input[i1 * 2 + 1] * t;
    }
    out
}

struct RingInner {
    data: VecDeque<f32>,
    priming: bool,
    peak: f32,
}

/// Jitter buffer for one audio source. Capture callbacks write in large chunks;
/// the mixer reads in small chunks at the output clock rate.
pub struct AudioRing {
    inner: Mutex<RingInner>,
}

const PRIME_FRAMES: usize = 2_400; // 50 ms
const MAX_FRAMES: usize = 9_600; // 200 ms – drop beyond this to bound latency

impl Default for AudioRing {
    fn default() -> Self {
        AudioRing { inner: Mutex::new(RingInner { data: VecDeque::new(), priming: true, peak: 0.0 }) }
    }
}

impl AudioRing {
    pub fn write(&self, samples: &[f32]) {
        let p = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let mut g = self.inner.lock().unwrap();
        g.data.extend(samples.iter().copied());
        if g.data.len() > MAX_FRAMES * 2 {
            let drop = g.data.len() - PRIME_FRAMES * 2;
            g.data.drain(..drop);
        }
        g.peak = (g.peak * 0.8).max(p);
    }

    /// Mixes exactly `out.len() / 2` frames into `out` with `gain`, padding with silence on underflow.
    pub fn read_into(&self, out: &mut [f32], gain: f32) {
        let mut g = self.inner.lock().unwrap();
        let want = out.len();
        if g.priming {
            if g.data.len() >= PRIME_FRAMES * 2 {
                g.priming = false;
            } else {
                return;
            }
        }
        let n = want.min(g.data.len());
        for (o, s) in out.iter_mut().zip(g.data.drain(..n)) {
            *o += s * gain;
        }
        if n < want {
            g.priming = true;
        }
    }

    pub fn take_peak(&self) -> f32 {
        let mut g = self.inner.lock().unwrap();
        let p = g.peak;
        g.peak *= 0.5;
        p
    }

    pub fn reset(&self) {
        let mut g = self.inner.lock().unwrap();
        g.data.clear();
        g.priming = true;
        g.peak = 0.0;
    }
}

#[derive(Default)]
pub struct AudioMixer {
    pub mic: AudioRing,
    pub system: AudioRing,
    gains: Mutex<(f32, f32)>,
}

impl AudioMixer {
    pub fn configure(&self, c: &AudioConfig) {
        let mg = if c.mic_enabled { c.mic_gain as f32 } else { 0.0 };
        let sg = if c.system_audio_enabled { c.system_gain as f32 } else { 0.0 };
        *self.gains.lock().unwrap() = (mg, sg);
    }

    pub fn render(&self, frames: usize) -> Vec<f32> {
        let (mg, sg) = *self.gains.lock().unwrap();
        let mut out = vec![0.0f32; frames * 2];
        self.mic.read_into(&mut out, mg);
        self.system.read_into(&mut out, sg);
        for s in &mut out {
            *s = s.clamp(-1.0, 1.0);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_primes_then_plays() {
        let r = AudioRing::default();
        r.write(&vec![0.5; 1000]);
        let mut out = vec![0.0; 200];
        r.read_into(&mut out, 1.0);
        assert!(out.iter().all(|s| *s == 0.0), "still priming");
        r.write(&vec![0.5; PRIME_FRAMES * 2]);
        r.read_into(&mut out, 2.0);
        assert!(out.iter().all(|s| (*s - 1.0).abs() < 1e-6));
    }

    #[test]
    fn resample_length() {
        let input = vec![0.0f32; 44_100 * 2];
        assert_eq!(resample(&input, 44_100, 48_000).len(), 48_000 * 2);
    }
}
