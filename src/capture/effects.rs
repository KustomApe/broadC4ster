//! Microphone effect chain. All processing is on interleaved stereo f32 at 48 kHz, runs on
//! whichever thread drives `AudioMixer::render` (serialised there), and never allocates per block.
//!
//! Order: low cut → noise gate → compressor → pitch → robot → radio → echo → reverb → limiter.

use super::audio::SAMPLE_RATE;
use crate::config::VoiceEffectsConfig;
use std::f32::consts::PI;

const FS: f32 = SAMPLE_RATE as f32;

/// One-pole smoothing coefficient for a time constant in seconds.
fn coef(seconds: f32) -> f32 {
    if seconds <= 0.0 { 0.0 } else { (-1.0 / (seconds * FS)).exp() }
}
fn db_to_gain(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}
fn gain_to_db(g: f32) -> f32 {
    20.0 * g.max(1e-9).log10()
}

// MARK: building blocks

/// Power-of-two ring buffer for one channel with fractional reads.
struct DelayLine {
    buf: Vec<f32>,
    mask: usize,
    w: usize,
}

impl DelayLine {
    fn new(capacity: usize) -> Self {
        let size = (capacity + 2).next_power_of_two();
        DelayLine { buf: vec![0.0; size], mask: size - 1, w: 0 }
    }

    #[inline(always)]
    fn write(&mut self, x: f32) {
        self.buf[self.w] = x;
        self.w = (self.w + 1) & self.mask;
    }

    /// The sample written `delay` writes ago (1 = the latest), linearly interpolated.
    #[inline(always)]
    fn read(&self, delay: f32) -> f32 {
        let d = delay as usize;
        let frac = delay - d as f32;
        let a = self.buf[self.w.wrapping_sub(d) & self.mask];
        let b = self.buf[self.w.wrapping_sub(d + 1) & self.mask];
        a + (b - a) * frac
    }

    fn clear(&mut self) {
        self.buf.fill(0.0);
    }
}

#[derive(Clone, Copy)]
enum BiquadKind {
    LowPass,
    HighPass,
}

/// RBJ biquad, transposed direct form II, independent state per channel.
#[derive(Clone, Copy)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: [f32; 2],
    z2: [f32; 2],
}

impl Default for Biquad {
    fn default() -> Self {
        Biquad { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0, z1: [0.0; 2], z2: [0.0; 2] }
    }
}

impl Biquad {
    fn set(&mut self, kind: BiquadKind, hz: f32, q: f32) {
        let w0 = 2.0 * PI * hz.clamp(10.0, FS * 0.45) / FS;
        let (c, alpha) = (w0.cos(), w0.sin() / (2.0 * q));
        let a0 = 1.0 + alpha;
        match kind {
            BiquadKind::LowPass => {
                self.b0 = (1.0 - c) / 2.0 / a0;
                self.b1 = (1.0 - c) / a0;
            }
            BiquadKind::HighPass => {
                self.b0 = (1.0 + c) / 2.0 / a0;
                self.b1 = -(1.0 + c) / a0;
            }
        }
        self.b2 = self.b0;
        self.a1 = -2.0 * c / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    fn reset(&mut self) {
        self.z1 = [0.0; 2];
        self.z2 = [0.0; 2];
    }

    #[inline(always)]
    fn process(&mut self, l: &mut f32, r: &mut f32) {
        for (ch, x) in [l, r].into_iter().enumerate() {
            let y = self.b0 * *x + self.z1[ch];
            self.z1[ch] = self.b1 * *x - self.a1 * y + self.z2[ch];
            self.z2[ch] = self.b2 * *x - self.a2 * y;
            *x = y;
        }
    }
}

/// Fixed-length buffer used by the reverb's comb and allpass filters.
struct FixedBuffer {
    buf: Vec<f32>,
    idx: usize,
}

impl FixedBuffer {
    fn new(n: usize) -> Self {
        FixedBuffer { buf: vec![0.0; n.max(1)], idx: 0 }
    }
    fn clear(&mut self) {
        self.buf.fill(0.0);
        self.idx = 0;
    }
}

/// Freeverb-style reverb (8 lowpass-feedback combs + 4 allpasses per channel).
struct Reverb {
    combs: [Vec<FixedBuffer>; 2],
    comb_store: [[f32; 8]; 2],
    allpasses: [Vec<FixedBuffer>; 2],
    feedback: f32,
    damp: f32,
}

impl Reverb {
    const COMB_TUNING: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
    const ALLPASS_TUNING: [usize; 4] = [556, 441, 341, 225];
    const SPREAD: usize = 23;

    fn new() -> Self {
        let scale = FS / 44_100.0;
        let make = |tuning: &[usize], ch: usize| -> Vec<FixedBuffer> {
            tuning.iter().map(|t| FixedBuffer::new(((t + ch * Self::SPREAD) as f32 * scale) as usize)).collect()
        };
        Reverb {
            combs: [make(&Self::COMB_TUNING, 0), make(&Self::COMB_TUNING, 1)],
            comb_store: [[0.0; 8]; 2],
            allpasses: [make(&Self::ALLPASS_TUNING, 0), make(&Self::ALLPASS_TUNING, 1)],
            feedback: 0.84,
            damp: 0.3,
        }
    }

    fn clear(&mut self) {
        self.combs.iter_mut().flatten().for_each(FixedBuffer::clear);
        self.allpasses.iter_mut().flatten().for_each(FixedBuffer::clear);
        self.comb_store = [[0.0; 8]; 2];
    }

    /// Wet signal for one channel.
    #[inline(always)]
    fn wet(&mut self, input: f32, ch: usize) -> f32 {
        let x = input * 0.015;
        let mut out = 0.0;
        let (d1, d2) = (self.damp, 1.0 - self.damp);
        for (i, c) in self.combs[ch].iter_mut().enumerate() {
            let y = c.buf[c.idx];
            let store = &mut self.comb_store[ch][i];
            *store = y * d2 + *store * d1;
            c.buf[c.idx] = x + *store * self.feedback;
            c.idx += 1;
            if c.idx == c.buf.len() {
                c.idx = 0;
            }
            out += y;
        }
        for a in self.allpasses[ch].iter_mut() {
            let b = a.buf[a.idx];
            a.buf[a.idx] = out + b * 0.5;
            a.idx += 1;
            if a.idx == a.buf.len() {
                a.idx = 0;
            }
            out = b - out;
        }
        out * 3.0
    }
}

// MARK: chain

pub struct VoiceEffectChain {
    cfg: VoiceEffectsConfig,
    configured: bool,
    hpf: Biquad,
    gate_env: f32,
    gate_gain: f32,
    gate_hold: usize,
    gate_open: bool,
    gate_atk: f32,
    gate_rel: f32,
    gate_env_rel: f32,
    comp_env: f32,
    comp_atk: f32,
    comp_rel: f32,
    pitch_lines: [DelayLine; 2],
    pitch_phase: f32,
    robot_phase: f32,
    robot_comb: [DelayLine; 2],
    radio_low: Biquad,
    radio_high: Biquad,
    echo_lines: [DelayLine; 2],
    echo_delay: f32,
    echo_damp: [f32; 2],
    reverb: Reverb,
    lim_gain: f32,
    lim_rel: f32,
}

/// ≈43 ms grains.
const PITCH_WINDOW: f32 = 2048.0;

impl Default for VoiceEffectChain {
    fn default() -> Self {
        VoiceEffectChain {
            cfg: VoiceEffectsConfig::default(),
            configured: false,
            hpf: Biquad::default(),
            gate_env: 0.0,
            gate_gain: 0.0,
            gate_hold: 0,
            gate_open: false,
            gate_atk: coef(0.001),
            gate_rel: coef(0.1),
            gate_env_rel: coef(0.03),
            comp_env: 0.0,
            comp_atk: coef(0.005),
            comp_rel: coef(0.12),
            pitch_lines: [DelayLine::new(4096), DelayLine::new(4096)],
            pitch_phase: 0.0,
            robot_phase: 0.0,
            robot_comb: [DelayLine::new(1024), DelayLine::new(1024)],
            radio_low: Biquad::default(),
            radio_high: Biquad::default(),
            echo_lines: [DelayLine::new(64_000), DelayLine::new(64_000)],
            echo_delay: 14_400.0,
            echo_damp: [0.0; 2],
            reverb: Reverb::new(),
            lim_gain: 1.0,
            lim_rel: coef(0.08),
        }
    }
}

impl VoiceEffectChain {
    /// Applies new settings. Call from the rendering thread (the mixer holds the chain under its lock).
    pub fn configure(&mut self, new: &VoiceEffectsConfig) {
        if self.configured && *new == self.cfg {
            return;
        }
        let old = std::mem::replace(&mut self.cfg, new.clone());
        let first = !self.configured;
        self.configured = true;
        self.hpf.set(BiquadKind::HighPass, new.high_pass_hz as f32, 0.7071);
        self.radio_high.set(BiquadKind::HighPass, 500.0, 0.9);
        self.radio_low.set(BiquadKind::LowPass, 3_000.0, 0.9);
        let room = new.reverb_room_size.clamp(0.0, 1.0) as f32;
        self.reverb.feedback = 0.7 + 0.28 * room;
        self.reverb.damp = 0.2 + 0.3 * (1.0 - room);

        // Effects that hold old sound start clean when switched on, so no stale tail plays.
        let was_on = |on: bool| !first && old.enabled && on;
        if !was_on(old.high_pass_enabled) {
            self.hpf.reset();
        }
        if !was_on(old.pitch_enabled) {
            self.pitch_lines.iter_mut().for_each(DelayLine::clear);
        }
        if !was_on(old.robot_enabled) {
            self.robot_comb.iter_mut().for_each(DelayLine::clear);
        }
        if !was_on(old.radio_enabled) {
            self.radio_low.reset();
            self.radio_high.reset();
        }
        if !was_on(old.echo_enabled) {
            self.echo_lines.iter_mut().for_each(DelayLine::clear);
            self.echo_delay = new.echo_delay_ms as f32 / 1000.0 * FS;
            self.echo_damp = [0.0; 2];
        }
        if !was_on(old.reverb_enabled) {
            self.reverb.clear();
        }
        if !was_on(old.noise_gate_enabled) {
            self.gate_gain = 1.0;
            self.gate_open = true;
            self.gate_hold = 0;
        }
    }

    /// Processes interleaved stereo samples in place.
    pub fn process(&mut self, samples: &mut [f32]) {
        let c = &self.cfg;
        if !c.enabled || samples.is_empty() {
            return;
        }
        let gate_thr = db_to_gain(c.noise_gate_threshold_db as f32);
        let gate_close = gate_thr * 0.5; // 6 dB hysteresis
        let hold_samples = (0.15 * FS) as usize;
        let comp_thr = c.compressor_threshold_db as f32;
        let comp_slope = 1.0 - 1.0 / (c.compressor_ratio as f32).max(1.0);
        let makeup = c.compressor_makeup_db as f32;
        let pitch_ratio = 2f32.powf(c.pitch_semitones as f32 / 12.0);
        let pitch_step = (1.0 - pitch_ratio) / PITCH_WINDOW;
        let robot_inc = c.robot_hz as f32 / FS;
        let echo_target = (c.echo_delay_ms as f32 / 1000.0 * FS).min(60_000.0);
        let echo_fb = c.echo_feedback.clamp(0.0, 0.95) as f32;
        let echo_mix = c.echo_mix as f32;
        let rev_mix = c.reverb_mix as f32;
        let ceiling = db_to_gain(-1.0);
        let c = c.clone();

        for frame in samples.chunks_exact_mut(2) {
            let (mut l, mut r) = (frame[0], frame[1]);

            if c.high_pass_enabled {
                self.hpf.process(&mut l, &mut r);
            }

            if c.noise_gate_enabled {
                let level = l.abs().max(r.abs());
                self.gate_env = if level > self.gate_env {
                    level
                } else {
                    self.gate_env * self.gate_env_rel + level * (1.0 - self.gate_env_rel)
                };
                if self.gate_env >= gate_thr {
                    self.gate_open = true;
                    self.gate_hold = hold_samples;
                } else if self.gate_env < gate_close {
                    if self.gate_hold > 0 {
                        self.gate_hold -= 1;
                    } else {
                        self.gate_open = false;
                    }
                }
                let target = if self.gate_open { 1.0 } else { 0.0 };
                let k = if target > self.gate_gain { self.gate_atk } else { self.gate_rel };
                self.gate_gain = target + (self.gate_gain - target) * k;
                l *= self.gate_gain;
                r *= self.gate_gain;
            }

            if c.compressor_enabled {
                let level = l.abs().max(r.abs());
                let k = if level > self.comp_env { self.comp_atk } else { self.comp_rel };
                self.comp_env = level + (self.comp_env - level) * k;
                let over = gain_to_db(self.comp_env) - comp_thr;
                let g = db_to_gain(if over > 0.0 { -over * comp_slope } else { 0.0 } + makeup);
                l *= g;
                r *= g;
            }

            if c.pitch_enabled && pitch_ratio != 1.0 {
                self.pitch_lines[0].write(l);
                self.pitch_lines[1].write(r);
                let p1 = self.pitch_phase;
                let mut p2 = p1 + 0.5;
                if p2 >= 1.0 {
                    p2 -= 1.0;
                }
                let (s1, s2) = ((PI * p1).sin(), (PI * p2).sin());
                let (g1, g2) = (s1 * s1, s2 * s2); // g1 + g2 == 1
                let (d1, d2) = (1.0 + p1 * PITCH_WINDOW, 1.0 + p2 * PITCH_WINDOW);
                l = self.pitch_lines[0].read(d1) * g1 + self.pitch_lines[0].read(d2) * g2;
                r = self.pitch_lines[1].read(d1) * g1 + self.pitch_lines[1].read(d2) * g2;
                self.pitch_phase += pitch_step;
                if self.pitch_phase >= 1.0 {
                    self.pitch_phase -= 1.0;
                } else if self.pitch_phase < 0.0 {
                    self.pitch_phase += 1.0;
                }
            }

            if c.robot_enabled {
                let m = (2.0 * PI * self.robot_phase).sin();
                self.robot_phase += robot_inc;
                if self.robot_phase >= 1.0 {
                    self.robot_phase -= 1.0;
                }
                // Ring modulation plus a short metallic comb.
                let rl = l * m + self.robot_comb[0].read(360.0) * 0.55;
                let rr = r * m + self.robot_comb[1].read(360.0) * 0.55;
                self.robot_comb[0].write(rl);
                self.robot_comb[1].write(rr);
                l = rl;
                r = rr;
            }

            if c.radio_enabled {
                self.radio_high.process(&mut l, &mut r);
                self.radio_low.process(&mut l, &mut r);
                l = (l * 4.0).tanh() * 0.5;
                r = (r * 4.0).tanh() * 0.5;
            }

            if c.echo_enabled {
                // Glide toward a changed delay time instead of clicking.
                self.echo_delay += (echo_target - self.echo_delay) * 0.0005;
                let el = self.echo_lines[0].read(self.echo_delay);
                let er = self.echo_lines[1].read(self.echo_delay);
                self.echo_damp[0] += (el - self.echo_damp[0]) * 0.35;
                self.echo_damp[1] += (er - self.echo_damp[1]) * 0.35;
                self.echo_lines[0].write(l + self.echo_damp[0] * echo_fb);
                self.echo_lines[1].write(r + self.echo_damp[1] * echo_fb);
                l += el * echo_mix;
                r += er * echo_mix;
            }

            if c.reverb_enabled {
                let mono = (l + r) * 0.5;
                let (wl, wr) = (self.reverb.wet(mono, 0), self.reverb.wet(mono, 1));
                l = l * (1.0 - rev_mix * 0.4) + wl * rev_mix;
                r = r * (1.0 - rev_mix * 0.4) + wr * rev_mix;
            }

            if c.limiter_enabled {
                let peak = l.abs().max(r.abs());
                if peak * self.lim_gain > ceiling {
                    self.lim_gain = ceiling / peak;
                } else {
                    self.lim_gain = 1.0 - (1.0 - self.lim_gain) * self.lim_rel;
                }
                l *= self.lim_gain;
                r *= self.lim_gain;
            }

            frame[0] = l;
            frame[1] = r;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f32, frames: usize, amp: f32) -> Vec<f32> {
        (0..frames).flat_map(|i| {
            let s = (2.0 * PI * hz * i as f32 / FS).sin() * amp;
            [s, s]
        })
        .collect()
    }

    fn peak(s: &[f32]) -> f32 {
        s.iter().fold(0.0f32, |m, x| m.max(x.abs()))
    }

    #[test]
    fn disabled_is_passthrough() {
        let mut fx = VoiceEffectChain::default();
        fx.configure(&VoiceEffectsConfig::default());
        let input = sine(440.0, 4800, 0.5);
        let mut s = input.clone();
        fx.process(&mut s);
        assert_eq!(s, input);
    }

    #[test]
    fn limiter_holds_ceiling_and_output_is_finite() {
        let mut cfg = VoiceEffectsConfig { enabled: true, ..Default::default() };
        for p in crate::config::VoicePreset::ALL {
            p.apply(&mut cfg);
        }
        cfg.compressor_makeup_db = 20.0;
        cfg.echo_enabled = true;
        cfg.reverb_enabled = true;
        cfg.pitch_enabled = true;
        cfg.pitch_semitones = 7.0;
        cfg.robot_enabled = true;
        cfg.limiter_enabled = true;
        let mut fx = VoiceEffectChain::default();
        fx.configure(&cfg);
        let mut s = sine(220.0, 48_000, 0.9);
        fx.process(&mut s);
        assert!(s.iter().all(|x| x.is_finite()));
        assert!(peak(&s[9600..]) <= db_to_gain(-1.0) + 1e-3);
    }

    #[test]
    fn low_cut_removes_rumble() {
        let cfg = VoiceEffectsConfig {
            enabled: true,
            high_pass_enabled: true,
            high_pass_hz: 200.0,
            limiter_enabled: false,
            ..Default::default()
        };
        let mut fx = VoiceEffectChain::default();
        fx.configure(&cfg);
        let mut s = sine(30.0, 48_000, 0.5);
        fx.process(&mut s);
        assert!(peak(&s[24_000..]) < 0.05);
    }

    #[test]
    fn noise_gate_silences_quiet_input() {
        let cfg = VoiceEffectsConfig {
            enabled: true,
            high_pass_enabled: false,
            noise_gate_enabled: true,
            noise_gate_threshold_db: -30.0,
            limiter_enabled: false,
            ..Default::default()
        };
        let mut fx = VoiceEffectChain::default();
        fx.configure(&cfg);
        let mut s = sine(440.0, 48_000, 0.005); // -46 dB
        fx.process(&mut s);
        assert!(peak(&s[24_000..]) < 0.001);
    }
}
