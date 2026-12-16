//! Microphone input through Core Audio (cpal), converted to 48 kHz stereo f32.

use super::audio::{AudioMixer, SAMPLE_RATE, resample};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use std::sync::mpsc;
use std::sync::Arc;

pub fn microphones() -> Vec<String> {
    let host = cpal::default_host();
    host.input_devices()
        .map(|ds| ds.filter_map(|d| device_name(&d)).collect())
        .unwrap_or_default()
}

fn device_name(d: &cpal::Device) -> Option<String> {
    d.description().ok().map(|desc| desc.name().to_string())
}

/// Runs the cpal stream on its own thread (streams are not `Send` on every platform).
pub struct MicSource {
    mixer: Arc<AudioMixer>,
    active: Option<(String, mpsc::Sender<()>)>,
    errors: mpsc::Sender<String>,
}

impl MicSource {
    pub fn new(mixer: Arc<AudioMixer>, errors: mpsc::Sender<String>) -> Self {
        MicSource { mixer, active: None, errors }
    }

    /// Starts (or switches) the microphone. An empty name selects the default input.
    pub fn start(&mut self, device: &str) {
        if self.active.as_ref().is_some_and(|(d, _)| d == device) {
            return;
        }
        self.stop();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let mixer = self.mixer.clone();
        let errors = self.errors.clone();
        let wanted = device.to_string();
        std::thread::Builder::new()
            .name("mic".into())
            .spawn(move || {
                let host = cpal::default_host();
                let dev = if wanted.is_empty() {
                    host.default_input_device()
                } else {
                    host.input_devices()
                        .ok()
                        .and_then(|mut ds| ds.find(|d| device_name(d).as_deref() == Some(wanted.as_str())))
                        .or_else(|| host.default_input_device())
                };
                let Some(dev) = dev else {
                    let _ = errors.send("マイクが見つかりません".into());
                    return;
                };
                match build_stream(&dev, mixer.clone(), errors.clone()) {
                    Ok(stream) => {
                        if let Err(e) = stream.play() {
                            let _ = errors.send(format!("マイクを開けません: {e}"));
                            return;
                        }
                        mixer.mic.reset();
                        let _ = stop_rx.recv();
                        drop(stream);
                        mixer.mic.reset();
                    }
                    Err(e) => {
                        let _ = errors.send(format!("マイクを開けません: {e}"));
                    }
                }
            })
            .ok();
        self.active = Some((device.to_string(), stop_tx));
    }

    pub fn stop(&mut self) {
        if let Some((_, tx)) = self.active.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for MicSource {
    fn drop(&mut self) {
        self.stop();
    }
}

fn build_stream(dev: &cpal::Device, mixer: Arc<AudioMixer>, errors: mpsc::Sender<String>) -> Result<cpal::Stream, String> {
    let supported = dev.default_input_config().map_err(|e| e.to_string())?;
    let channels = supported.channels() as usize;
    let rate = supported.sample_rate();
    let config: cpal::StreamConfig = supported.config();

    fn push(mixer: &AudioMixer, channels: usize, rate: u32, frames: impl Iterator<Item = f32>, len: usize) {
        let n = len / channels.max(1);
        let mut stereo = Vec::with_capacity(n * 2);
        let mut it = frames;
        for _ in 0..n {
            let mut l = 0.0;
            let mut r = 0.0;
            for c in 0..channels {
                let s = it.next().unwrap_or(0.0);
                if c == 0 {
                    l = s;
                    r = s;
                } else if c == 1 {
                    r = s;
                }
            }
            stereo.push(l);
            stereo.push(r);
        }
        if rate == SAMPLE_RATE {
            mixer.mic.write(&stereo);
        } else {
            mixer.mic.write(&resample(&stereo, rate, SAMPLE_RATE));
        }
    }

    let err_fn = move |e: cpal::Error| {
        let _ = errors.send(format!("マイク: {e}"));
    };
    let stream = match supported.sample_format() {
        cpal::SampleFormat::F32 => dev.build_input_stream(
            config,
            move |d: &[f32], _: &_| push(&mixer, channels, rate, d.iter().copied(), d.len()),
            err_fn,
            None,
        ),
        cpal::SampleFormat::I16 => dev.build_input_stream(
            config,
            move |d: &[i16], _: &_| push(&mixer, channels, rate, d.iter().map(|s| *s as f32 / 32768.0), d.len()),
            err_fn,
            None,
        ),
        cpal::SampleFormat::I32 => dev.build_input_stream(
            config,
            move |d: &[i32], _: &_| push(&mixer, channels, rate, d.iter().map(|s| *s as f32 / 2_147_483_648.0), d.len()),
            err_fn,
            None,
        ),
        other => return Err(format!("未対応の音声形式: {other:?}")),
    };
    stream.map_err(|e| e.to_string())
}
