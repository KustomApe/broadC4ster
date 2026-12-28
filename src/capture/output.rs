//! Local playback on the default output device: the processed microphone (headphone monitor)
//! and the BGM at its own "heard locally" volume. Neither is part of the stream mix here.

use super::audio::{AudioMixer, AudioRing, SAMPLE_RATE};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, mpsc};

/// What the output device plays.
pub struct LocalAudio {
    /// BGM as written by the player, before any stream volume.
    pub bgm: AudioRing,
    bgm_volume: AtomicU32,
    monitor_on: AtomicBool,
    /// Sound effects heard locally.
    pub sfx: super::audio::VoiceBank,
    sfx_volume: AtomicU32,
}

impl Default for LocalAudio {
    fn default() -> Self {
        LocalAudio {
            bgm: AudioRing::with_limits(7_200, 24_000),
            bgm_volume: AtomicU32::new(0.5f32.to_bits()),
            monitor_on: AtomicBool::new(false),
            sfx: Default::default(),
            sfx_volume: AtomicU32::new(0.6f32.to_bits()),
        }
    }
}

impl LocalAudio {
    pub fn set_bgm_volume(&self, v: f32) {
        self.bgm_volume.store(v.to_bits(), Ordering::Relaxed);
    }
    pub fn set_sfx_volume(&self, v: f32) {
        self.sfx_volume.store(v.to_bits(), Ordering::Relaxed);
    }
}

/// Runs the cpal output stream on its own thread while something needs to be heard.
pub struct AudioOutput {
    pub local: Arc<LocalAudio>,
    mixer: Arc<AudioMixer>,
    active: Option<mpsc::Sender<()>>,
    errors: mpsc::Sender<String>,
}

impl AudioOutput {
    pub fn new(mixer: Arc<AudioMixer>, errors: mpsc::Sender<String>) -> Self {
        AudioOutput { local: Arc::new(LocalAudio::default()), mixer, active: None, errors }
    }

    pub fn set_monitoring(&mut self, on: bool) {
        self.mixer.set_monitoring(on);
        self.local.monitor_on.store(on, Ordering::SeqCst);
    }

    pub fn is_monitoring(&self) -> bool {
        self.local.monitor_on.load(Ordering::SeqCst)
    }

    /// Opens or closes the device so it runs only while monitoring or BGM is playing.
    pub fn ensure(&mut self, needed: bool) {
        if needed == self.active.is_some() {
            return;
        }
        if !needed {
            if let Some(tx) = self.active.take() {
                let _ = tx.send(());
            }
            return;
        }
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let (local, mixer, errors) = (self.local.clone(), self.mixer.clone(), self.errors.clone());
        std::thread::Builder::new()
            .name("audio-out".into())
            .spawn(move || match build_stream(local.clone(), mixer.clone()) {
                Ok(stream) => {
                    if let Err(e) = stream.play() {
                        let _ = errors.send(format!("音声を再生できません: {e}"));
                        return;
                    }
                    let _ = stop_rx.recv();
                    drop(stream);
                    mixer.monitor.reset();
                    local.bgm.reset();
                    local.sfx.stop_all();
                }
                Err(e) => {
                    let _ = errors.send(format!("音声を再生できません: {e}"));
                }
            })
            .ok();
        self.active = Some(stop_tx);
    }
}

impl Drop for AudioOutput {
    fn drop(&mut self) {
        self.ensure(false);
    }
}

fn build_stream(local: Arc<LocalAudio>, mixer: Arc<AudioMixer>) -> Result<cpal::Stream, String> {
    let host = cpal::default_host();
    let dev = host.default_output_device().ok_or("出力デバイスが見つかりません")?;
    let def = dev.default_output_config().map_err(|e| e.to_string())?;
    let channels = def.channels() as usize;
    let rate = def.sample_rate();
    let config = cpal::StreamConfig { channels: def.channels(), sample_rate: rate, buffer_size: cpal::BufferSize::Default };
    if def.sample_format() != cpal::SampleFormat::F32 {
        return Err(format!("未対応の出力形式です ({:?})", def.sample_format()));
    }
    // The rings hold 48 kHz audio; resample linearly to the device rate.
    let ratio = SAMPLE_RATE as f64 / rate as f64;
    // 48 kHz frames not yet fully used; `pos` is the read position within them.
    let mut buf: Vec<f32> = Vec::new();
    let mut pos = 0.0f64;
    let err = |e: cpal::Error| eprintln!("audio output: {e}");
    dev.build_output_stream(
        config,
        move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
            let frames = out.len() / channels.max(1);
            let have = buf.len() / 2;
            let need = (pos + frames.saturating_sub(1) as f64 * ratio) as usize + 2;
            if need > have {
                let start = buf.len();
                buf.resize(need * 2, 0.0);
                let fresh = &mut buf[start..];
                if local.monitor_on.load(Ordering::Relaxed) {
                    mixer.monitor.read_into(fresh, 1.0);
                }
                local.bgm.read_into(fresh, f32::from_bits(local.bgm_volume.load(Ordering::Relaxed)));
                local.sfx.mix_into(fresh, f32::from_bits(local.sfx_volume.load(Ordering::Relaxed)));
            }
            for f in 0..frames {
                let p = pos + f as f64 * ratio;
                let i = p as usize;
                let t = (p - i as f64) as f32;
                let l = buf[i * 2] * (1.0 - t) + buf[(i + 1) * 2] * t;
                let r = buf[i * 2 + 1] * (1.0 - t) + buf[(i + 1) * 2 + 1] * t;
                let frame = &mut out[f * channels..(f + 1) * channels];
                for (c, s) in frame.iter_mut().enumerate() {
                    *s = (if c % 2 == 0 { l } else { r }).clamp(-1.0, 1.0);
                }
            }
            let end = pos + frames as f64 * ratio;
            let used = (end as usize).min(buf.len() / 2);
            buf.drain(..used * 2);
            pos = end - used as f64;
        },
        err,
        None,
    )
    .map_err(|e| e.to_string())
}
