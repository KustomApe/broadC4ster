//! Screen and system audio through ScreenCaptureKit.

use super::audio::{AudioMixer, CHANNELS, SAMPLE_RATE};
use super::{LatestFrame, pixmap_from_bgra};
use screencapturekit::cm::SCFrameStatus;
use screencapturekit::cv::CVPixelBufferLockFlags;
use screencapturekit::prelude::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

#[derive(Clone, Debug, PartialEq)]
pub struct DisplayInfo {
    pub id: u32,
    pub name: String,
}

pub fn displays() -> Vec<DisplayInfo> {
    match SCShareableContent::get() {
        Ok(content) => content
            .displays()
            .iter()
            .enumerate()
            .map(|(i, d)| DisplayInfo {
                id: d.display_id(),
                name: format!("ディスプレイ {} ({}×{})", i + 1, d.width(), d.height()),
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScreenSettings {
    pub display_id: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub show_cursor: bool,
    pub capture_video: bool,
    pub capture_audio: bool,
}

struct Handler {
    latest: Arc<LatestFrame>,
    mixer: Arc<AudioMixer>,
    video: Arc<AtomicBool>,
}

impl SCStreamOutputTrait for Handler {
    fn did_output_sample_buffer(&self, sample: CMSampleBuffer, of_type: SCStreamOutputType) {
        match of_type {
            SCStreamOutputType::Screen => {
                if !self.video.load(Ordering::Relaxed) {
                    return;
                }
                if !matches!(sample.frame_status(), Some(SCFrameStatus::Complete)) {
                    return;
                }
                let Some(pb) = sample.pixel_buffer() else { return };
                let Ok(guard) = pb.lock(CVPixelBufferLockFlags::READ_ONLY) else { return };
                let (w, h, stride) = (guard.width(), guard.height(), guard.bytes_per_row());
                // SAFETY: the buffer stays locked while `guard` lives.
                if let Some(slice) = unsafe { guard.as_slice() } {
                    if let Some(pm) = pixmap_from_bgra(slice, w, h, stride) {
                        self.latest.set(Some(Arc::new(pm)));
                    }
                }
            }
            SCStreamOutputType::Audio => {
                if let Some(samples) = stereo_floats(&sample) {
                    self.mixer.system.write(&samples);
                }
            }
            _ => {}
        }
    }
}

/// ScreenCaptureKit delivers Float32 PCM, usually one buffer per channel.
fn stereo_floats(sample: &CMSampleBuffer) -> Option<Vec<f32>> {
    let frames = usize::try_from(sample.num_samples()).ok().filter(|n| *n > 0)?;
    let list = sample.audio_buffer_list().ok()?;
    let as_f32 = |b: &[u8]| -> Vec<f32> {
        b.chunks_exact(4).map(|c| f32::from_ne_bytes([c[0], c[1], c[2], c[3]])).collect()
    };
    let mut out = vec![0.0f32; frames * 2];
    if list.num_buffers() >= 2 {
        let l = as_f32(list.get(0)?.data());
        let r = as_f32(list.get(1)?.data());
        for f in 0..frames {
            out[f * 2] = l.get(f).copied().unwrap_or(0.0);
            out[f * 2 + 1] = r.get(f).copied().unwrap_or(0.0);
        }
    } else {
        let data = as_f32(list.get(0)?.data());
        let ch = (data.len() / frames).max(1);
        for f in 0..frames {
            let l = data.get(f * ch).copied().unwrap_or(0.0);
            out[f * 2] = l;
            out[f * 2 + 1] = if ch > 1 { data.get(f * ch + 1).copied().unwrap_or(l) } else { l };
        }
    }
    Some(out)
}

pub struct ScreenSource {
    pub latest: Arc<LatestFrame>,
    mixer: Arc<AudioMixer>,
    stream: Arc<Mutex<Option<SCStream>>>,
    current: Arc<Mutex<Option<ScreenSettings>>>,
    video: Arc<AtomicBool>,
    errors: mpsc::Sender<String>,
    /// Serializes start/stop work, which blocks on ScreenCaptureKit.
    worker: Arc<Mutex<()>>,
}

impl ScreenSource {
    pub fn new(mixer: Arc<AudioMixer>, errors: mpsc::Sender<String>) -> Self {
        ScreenSource {
            latest: Arc::new(LatestFrame::default()),
            mixer,
            stream: Arc::new(Mutex::new(None)),
            current: Arc::new(Mutex::new(None)),
            video: Arc::new(AtomicBool::new(false)),
            errors,
            worker: Arc::new(Mutex::new(())),
        }
    }

    pub fn current(&self) -> Option<ScreenSettings> {
        self.current.lock().unwrap().clone()
    }

    pub fn start(&self, s: ScreenSettings) {
        *self.current.lock().unwrap() = Some(s.clone());
        let (latest, mixer, stream_slot, current, video, errors, worker) = (
            self.latest.clone(),
            self.mixer.clone(),
            self.stream.clone(),
            self.current.clone(),
            self.video.clone(),
            self.errors.clone(),
            self.worker.clone(),
        );
        std::thread::spawn(move || {
            let _w = worker.lock().unwrap();
            if current.lock().unwrap().as_ref() != Some(&s) {
                return; // superseded by a newer request
            }
            if let Some(old) = stream_slot.lock().unwrap().take() {
                let _ = old.stop_capture();
            }
            latest.set(None);
            match open(&s, latest.clone(), mixer.clone(), video.clone()) {
                Ok(stream) => {
                    mixer.system.reset();
                    *stream_slot.lock().unwrap() = Some(stream);
                }
                Err(e) => {
                    *current.lock().unwrap() = None;
                    let _ = errors.send(format!(
                        "画面キャプチャを開始できません（システム設定 → プライバシーとセキュリティ → 画面収録を確認）: {e}"
                    ));
                }
            }
        });
    }

    pub fn stop(&self) {
        *self.current.lock().unwrap() = None;
        let (stream_slot, latest, worker) = (self.stream.clone(), self.latest.clone(), self.worker.clone());
        std::thread::spawn(move || {
            let _w = worker.lock().unwrap();
            if let Some(old) = stream_slot.lock().unwrap().take() {
                let _ = old.stop_capture();
            }
            latest.set(None);
        });
    }
}

fn open(s: &ScreenSettings, latest: Arc<LatestFrame>, mixer: Arc<AudioMixer>, video: Arc<AtomicBool>) -> Result<SCStream, String> {
    let content = SCShareableContent::get().map_err(|e| e.to_string())?;
    let displays = content.displays();
    let display = displays
        .iter()
        .find(|d| s.display_id != 0 && d.display_id() == s.display_id)
        .or_else(|| displays.first())
        .ok_or("ディスプレイが見つかりません")?;

    // Exclude this app so the preview window does not appear inside the stream (mirror tunnel).
    let pid = std::process::id() as i32;
    let apps = content.applications();
    let me: Vec<&SCRunningApplication> = apps.iter().filter(|a| a.process_id() == pid).collect();
    let filter = SCContentFilter::create()
        .with_display(display)
        .with_excluding_applications(&me, &[])
        .build()
        .map_err(|e| e.to_string())?;

    let (w, h, interval) = if s.capture_video {
        // Capture at a resolution that matches the output aspect-fit size of the display.
        let scale = (s.width as f64 / display.width() as f64).min(s.height as f64 / display.height() as f64);
        let w = (((display.width() as f64 * scale).round() as u32) & !1).max(2);
        let h = (((display.height() as f64 * scale).round() as u32) & !1).max(2);
        (w, h, CMTime::new(1, s.fps.max(1) as i32))
    } else {
        (64, 64, CMTime::new(1, 2))
    };
    let config = SCStreamConfiguration::new()
        .with_width(w)
        .with_height(h)
        .with_minimum_frame_interval(&interval)
        .with_pixel_format(PixelFormat::BGRA)
        .with_queue_depth(5)
        .with_shows_cursor(s.show_cursor)
        .with_captures_audio(s.capture_audio)
        .with_sample_rate(SAMPLE_RATE as i32)
        .with_channel_count(CHANNELS as i32)
        .with_excludes_current_process_audio(true);

    video.store(s.capture_video, Ordering::Relaxed);
    let mut stream = SCStream::new(&filter, &config).map_err(|e| e.to_string())?;
    let handler = || Handler { latest: latest.clone(), mixer: mixer.clone(), video: video.clone() };
    stream.add_output_handler(handler(), SCStreamOutputType::Screen).map_err(|e| e.to_string())?;
    if s.capture_audio {
        stream.add_output_handler(handler(), SCStreamOutputType::Audio).map_err(|e| e.to_string())?;
    }
    stream.start_capture().map_err(|e| e.to_string())?;
    Ok(stream)
}
