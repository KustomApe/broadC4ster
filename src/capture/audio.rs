//! Audio buffering and mixing. The whole pipeline uses 48 kHz, stereo, interleaved f32.

use super::effects::VoiceEffectChain;
use crate::config::{AudioConfig, BgmConfig};
use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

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
    prime_frames: usize,
    max_frames: usize,
}

const PRIME_FRAMES: usize = 2_400; // 50 ms
const MAX_FRAMES: usize = 9_600; // 200 ms – drop beyond this to bound latency

impl Default for AudioRing {
    fn default() -> Self {
        AudioRing::with_limits(PRIME_FRAMES, MAX_FRAMES)
    }
}

impl AudioRing {
    /// Starts playing once `prime_frames` are buffered and drops audio beyond `max_frames`.
    pub fn with_limits(prime_frames: usize, max_frames: usize) -> Self {
        AudioRing {
            inner: Mutex::new(RingInner { data: VecDeque::new(), priming: true, peak: 0.0 }),
            prime_frames,
            max_frames,
        }
    }

    pub fn write(&self, samples: &[f32]) {
        let p = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let mut g = self.inner.lock().unwrap();
        g.data.extend(samples.iter().copied());
        if g.data.len() > self.max_frames * 2 {
            let drop = g.data.len() - self.prime_frames * 2;
            g.data.drain(..drop);
        }
        g.peak = (g.peak * 0.8).max(p);
    }

    /// Frames waiting to be read.
    pub fn buffered_frames(&self) -> usize {
        self.inner.lock().unwrap().data.len() / 2
    }

    /// Mixes exactly `out.len() / 2` frames into `out` with `gain`, padding with silence on underflow.
    pub fn read_into(&self, out: &mut [f32], gain: f32) {
        let mut g = self.inner.lock().unwrap();
        let want = out.len();
        if g.priming {
            if g.data.len() >= self.prime_frames * 2 {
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

/// One sound being played (a sound effect or an alert sound), 48 kHz stereo.
struct Voice {
    samples: std::sync::Arc<Vec<f32>>,
    pos: usize,
    gain: f32,
}

/// Sounds playing at once, mixed in by whoever reads them (the stream mix or the local output).
#[derive(Default)]
pub struct VoiceBank {
    voices: Mutex<Vec<Voice>>,
}

impl VoiceBank {
    pub fn play(&self, samples: std::sync::Arc<Vec<f32>>, gain: f32) {
        let mut v = self.voices.lock().unwrap();
        // Bound the number of overlapping sounds.
        if v.len() >= 16 {
            v.remove(0);
        }
        v.push(Voice { samples, pos: 0, gain });
    }

    pub fn stop_all(&self) {
        self.voices.lock().unwrap().clear();
    }

    pub fn is_active(&self) -> bool {
        !self.voices.lock().unwrap().is_empty()
    }

    /// Adds the next `out.len() / 2` frames of every sound into `out`.
    pub fn mix_into(&self, out: &mut [f32], master: f32) {
        let mut v = self.voices.lock().unwrap();
        for voice in v.iter_mut() {
            let left = voice.samples.len().saturating_sub(voice.pos);
            let n = left.min(out.len());
            let g = voice.gain * master;
            for (o, s) in out[..n].iter_mut().zip(&voice.samples[voice.pos..voice.pos + n]) {
                *o += s * g;
            }
            voice.pos += n;
        }
        v.retain(|voice| voice.pos < voice.samples.len());
    }
}

/// Which source a mute applies to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Channel {
    Mic,
    System,
    Bgm,
}

#[derive(Clone, Copy)]
struct MixSettings {
    mic_gain: f32,
    system_gain: f32,
    monitor_on: bool,
    bgm_gain: f32,
    ducking: bool,
    duck_level: f32,
    sfx_gain: f32,
    mic_muted: bool,
    system_muted: bool,
    bgm_muted: bool,
    /// The break screen mutes the microphone without touching the user's own mute.
    break_mutes_mic: bool,
}

impl Default for MixSettings {
    fn default() -> Self {
        MixSettings {
            mic_gain: 1.0,
            system_gain: 0.0,
            monitor_on: false,
            bgm_gain: 0.35,
            ducking: true,
            duck_level: 0.35,
            sfx_gain: 1.0,
            mic_muted: false,
            system_muted: false,
            bgm_muted: false,
            break_mutes_mic: false,
        }
    }
}

/// State used only while rendering (one renderer at a time).
struct RenderState {
    effects: VoiceEffectChain,
    duck: f32,
    duck_hold_frames: usize,
    mic_peak: f32,
}

pub struct AudioMixer {
    pub mic: AudioRing,
    pub system: AudioRing,
    /// BGM for the stream. It arrives in larger chunks, so it gets a deeper buffer.
    pub bgm: AudioRing,
    /// Processed microphone (after effects and gain) for the headphone monitor.
    pub monitor: AudioRing,
    /// Sound effects and alert sounds for the stream.
    pub sfx: VoiceBank,
    settings: Mutex<MixSettings>,
    effects_config: Mutex<Option<crate::config::VoiceEffectsConfig>>,
    render: Mutex<RenderState>,
    /// True while the streamer drives `render`; the idle pump drives it otherwise.
    pub stream_active: AtomicBool,
}

impl Default for AudioMixer {
    fn default() -> Self {
        AudioMixer {
            mic: AudioRing::default(),
            system: AudioRing::default(),
            bgm: AudioRing::with_limits(7_200, 24_000),
            monitor: AudioRing::default(),
            sfx: VoiceBank::default(),
            settings: Mutex::new(MixSettings::default()),
            effects_config: Mutex::new(None),
            render: Mutex::new(RenderState { effects: VoiceEffectChain::default(), duck: 1.0, duck_hold_frames: 0, mic_peak: 0.0 }),
            stream_active: AtomicBool::new(false),
        }
    }
}

impl AudioMixer {
    pub fn configure(&self, c: &AudioConfig) {
        {
            let mut s = self.settings.lock().unwrap();
            s.mic_gain = if c.mic_enabled { c.mic_gain as f32 } else { 0.0 };
            s.system_gain = if c.system_audio_enabled { c.system_gain as f32 } else { 0.0 };
        }
        *self.effects_config.lock().unwrap() = Some(c.effects.clone());
    }

    pub fn configure_bgm(&self, c: &BgmConfig) {
        let mut s = self.settings.lock().unwrap();
        s.bgm_gain = c.volume as f32;
        s.ducking = c.ducking;
        s.duck_level = c.duck_level as f32;
    }

    pub fn set_sfx_volume(&self, v: f32) {
        self.settings.lock().unwrap().sfx_gain = v;
    }

    pub fn set_muted(&self, ch: Channel, muted: bool) {
        let mut s = self.settings.lock().unwrap();
        match ch {
            Channel::Mic => s.mic_muted = muted,
            Channel::System => s.system_muted = muted,
            Channel::Bgm => s.bgm_muted = muted,
        }
    }

    pub fn is_muted(&self, ch: Channel) -> bool {
        let s = self.settings.lock().unwrap();
        match ch {
            Channel::Mic => s.mic_muted,
            Channel::System => s.system_muted,
            Channel::Bgm => s.bgm_muted,
        }
    }

    pub fn set_break_mute(&self, on: bool) {
        self.settings.lock().unwrap().break_mutes_mic = on;
    }

    pub fn set_monitoring(&self, on: bool) {
        self.settings.lock().unwrap().monitor_on = on;
        self.monitor.reset();
    }

    /// Peak of the microphone as it goes out (after effects and gain), decaying on each read.
    pub fn take_mic_peak(&self) -> f32 {
        let mut r = self.render.lock().unwrap();
        let p = r.mic_peak;
        r.mic_peak *= 0.5;
        p
    }

    pub fn render(&self, frames: usize) -> Vec<f32> {
        let mut st = self.render.lock().unwrap();
        if let Some(cfg) = self.effects_config.lock().unwrap().take() {
            st.effects.configure(&cfg);
        }
        let s = *self.settings.lock().unwrap();
        let n = frames * 2;
        let mut mic = vec![0.0f32; n];
        self.mic.read_into(&mut mic, 1.0);
        let mut out = vec![0.0f32; n];
        self.system.read_into(&mut out, if s.system_muted { 0.0 } else { s.system_gain });
        let mut music = vec![0.0f32; n];
        self.bgm.read_into(&mut music, if s.bgm_muted { 0.0 } else { 1.0 });
        self.sfx.mix_into(&mut out, s.sfx_gain);

        let mic_on = s.mic_gain > 0.0 && !s.mic_muted && !s.break_mutes_mic;
        let mut peak = 0.0f32;
        if mic_on {
            st.effects.process(&mut mic);
            for x in &mut mic {
                *x *= s.mic_gain;
                peak = peak.max(x.abs());
            }
        } else {
            mic.fill(0.0);
        }
        if s.monitor_on {
            self.monitor.write(&mic);
        }
        st.mic_peak = (st.mic_peak * 0.8).max(peak);

        // Ducking: while the mic carries speech, ease the BGM down to `duck_level`;
        // after 0.6 s of quiet, bring it back up slowly.
        let rate = SAMPLE_RATE as f32;
        let ducking = s.ducking && mic_on;
        if ducking && peak > 0.06 {
            st.duck_hold_frames = (0.6 * rate) as usize;
        } else {
            st.duck_hold_frames = st.duck_hold_frames.saturating_sub(frames);
        }
        let target = if ducking && st.duck_hold_frames > 0 { s.duck_level } else { 1.0 };
        let step = if target < st.duck { 1.0 / (0.08 * rate) } else { 1.0 / (0.8 * rate) };
        let mut d = st.duck;
        for ((o, m), b) in out.chunks_exact_mut(2).zip(mic.chunks_exact(2)).zip(music.chunks_exact(2)) {
            d = if d < target { (d + step).min(target) } else { (d - step).max(target) };
            let g = s.bgm_gain * d;
            o[0] = (o[0] + m[0] + b[0] * g).clamp(-1.0, 1.0);
            o[1] = (o[1] + m[1] + b[1] * g).clamp(-1.0, 1.0);
        }
        st.duck = d;
        out
    }

    /// Drives `render` in real time while the streamer is not, so meters, effects, the monitor and
    /// the BGM keep working off-air and stale microphone audio does not pile up before going live.
    pub fn start_idle_pump(self: &std::sync::Arc<Self>) {
        let mixer = self.clone();
        std::thread::Builder::new()
            .name("audio-idle".into())
            .spawn(move || {
                let mut t0: Option<Instant> = None;
                let mut sent = 0usize;
                loop {
                    std::thread::sleep(Duration::from_millis(10));
                    if mixer.stream_active.load(Ordering::SeqCst) {
                        t0 = None;
                        continue;
                    }
                    let Some(start) = t0 else {
                        t0 = Some(Instant::now());
                        sent = 0;
                        continue;
                    };
                    let mut due = ((start.elapsed().as_secs_f64() * SAMPLE_RATE as f64) as usize).saturating_sub(sent);
                    // After a stall (e.g. sleep) resync instead of rendering a burst.
                    if due > SAMPLE_RATE as usize / 5 {
                        t0 = Some(Instant::now());
                        sent = 0;
                        due = 480;
                    }
                    if due == 0 {
                        continue;
                    }
                    let _ = mixer.render(due);
                    sent += due;
                }
            })
            .ok();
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
    fn ducking_lowers_bgm_while_speaking() {
        let m = AudioMixer::default();
        let mut cfg = AudioConfig::default();
        cfg.effects.enabled = false;
        m.configure(&cfg);
        m.configure_bgm(&BgmConfig { volume: 1.0, ducking: true, duck_level: 0.25, ..Default::default() });
        m.bgm.write(&vec![0.5; 24_000 * 2]);
        m.mic.write(&vec![0.3; 9_000 * 2]);
        let _ = m.render(4_800); // 100 ms of speech: the duck reaches its floor
        m.mic.write(&vec![0.3; 4_800 * 2]);
        let out = m.render(2_400);
        // mic 0.3 + bgm 0.5 * 0.25
        assert!((out[out.len() - 1] - (0.3 + 0.125)).abs() < 0.01, "{}", out[out.len() - 1]);
    }

    #[test]
    fn mutes_and_sound_effects() {
        let m = AudioMixer::default();
        m.configure(&AudioConfig { system_audio_enabled: true, system_gain: 1.0, ..Default::default() });
        m.configure_bgm(&BgmConfig { volume: 1.0, ducking: false, ..Default::default() });
        m.system.write(&vec![0.2; 4_800 * 2]);
        m.set_muted(Channel::System, true);
        let out = m.render(480);
        assert!(out.iter().all(|s| *s == 0.0), "system muted");
        m.set_muted(Channel::System, false);
        m.sfx.play(std::sync::Arc::new(vec![0.5; 100 * 2]), 0.5);
        m.set_sfx_volume(1.0);
        let out = m.render(200);
        assert!((out[0] - 0.45).abs() < 1e-6, "system 0.2 + sfx 0.25: {}", out[0]);
        assert!((out[399] - 0.2).abs() < 1e-6, "sound finished: {}", out[399]);
        assert!(!m.sfx.is_active());
    }

    #[test]
    fn resample_length() {
        let input = vec![0.0f32; 44_100 * 2];
        assert_eq!(resample(&input, 44_100, 48_000).len(), 48_000 * 2);
    }
}
