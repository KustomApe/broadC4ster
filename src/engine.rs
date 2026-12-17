//! Owns the capture sources, render pipeline, overlay and streamer, and applies settings to them.

use crate::capture::audio::AudioMixer;
use crate::capture::bgm::BgmPlayer;
use crate::capture::output::AudioOutput;
use crate::capture::camera::{self, CameraSource};
use crate::capture::mic::{self, MicSource};
use crate::capture::screen::{self, DisplayInfo, ScreenSettings, ScreenSource};
use crate::chat::ChatHub;
use crate::config::{BackgroundSource, Platform, Secrets, StudioConfig};
use crate::keycheck::{self, KeyCheck};
use crate::render::VideoPipeline;
use crate::render::overlay::OverlayRenderer;
use crate::streamer::{self, Output, Parameters, Streamer, StreamerEvent};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

pub struct Engine {
    pub is_live: bool,
    pub live_since: Option<Instant>,
    pub stats: String,
    pub log_lines: Vec<String>,
    pub last_error: Option<String>,
    pub live_targets: Vec<String>,
    /// Destinations of the current session, used to explain ffmpeg errors.
    diagnostics: keycheck::Diagnostics,
    destination_failures: Vec<String>,
    pub mic_level: f32,
    pub system_level: f32,
    pub bgm_level: f32,
    /// Width / height of the camera picture (for the frameless camera's handle in the preview).
    pub camera_aspect: f32,

    pub cameras: Vec<String>,
    pub microphones: Vec<String>,
    pub displays: Vec<DisplayInfo>,

    pub mixer: Arc<AudioMixer>,
    /// Headphone monitor and locally heard BGM.
    pub output: AudioOutput,
    pub bgm: BgmPlayer,
    pub camera: CameraSource,
    mic: MicSource,
    screen: ScreenSource,
    pub overlay: OverlayRenderer,
    pub pipeline: VideoPipeline,
    streamer: Streamer,
    errors: mpsc::Receiver<String>,
    wake: Arc<dyn Fn() + Send + Sync>,

    applied_visual: Option<StudioConfig>,
    applied_sources: Option<StudioConfig>,
    pending_sources: Option<(StudioConfig, Instant)>,
    overlay_revision: u64,
    overlay_spotlight: Option<(String, Instant)>,
    last_meter: Instant,
}

impl Engine {
    pub fn new(wake: impl Fn() + Send + Sync + Clone + 'static) -> Self {
        let (err_tx, errors) = mpsc::channel();
        let mixer = Arc::new(AudioMixer::default());
        let camera = CameraSource::new(err_tx.clone());
        let mic = MicSource::new(mixer.clone(), err_tx.clone());
        let screen = ScreenSource::new(mixer.clone(), err_tx.clone());
        let output = AudioOutput::new(mixer.clone(), err_tx);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let bgm = BgmPlayer::start(mixer.clone(), output.local.clone(), wake.clone());
        mixer.start_idle_pump();
        let w = wake.clone();
        let wake_fn = move || w();
        let overlay = OverlayRenderer::start();
        let pipeline = VideoPipeline::start(screen.latest.clone(), camera.latest.clone(), overlay.image_handle(), wake_fn);
        Engine {
            is_live: false,
            live_since: None,
            stats: String::new(),
            log_lines: Vec::new(),
            last_error: None,
            live_targets: Vec::new(),
            diagnostics: keycheck::Diagnostics::default(),
            destination_failures: Vec::new(),
            mic_level: 0.0,
            system_level: 0.0,
            bgm_level: 0.0,
            camera_aspect: 16.0 / 9.0,
            cameras: Vec::new(),
            microphones: Vec::new(),
            displays: Vec::new(),
            mixer,
            output,
            bgm,
            camera,
            mic,
            screen,
            overlay,
            pipeline,
            streamer: Streamer::new(),
            errors,
            wake,
            applied_visual: None,
            applied_sources: None,
            pending_sources: None,
            overlay_revision: u64::MAX,
            overlay_spotlight: None,
            last_meter: Instant::now(),
        }
    }

    pub fn refresh_devices(&mut self, config: &StudioConfig) {
        let ffmpeg = streamer::find_ffmpeg(&config.ffmpeg_path);
        self.cameras = camera::cameras(ffmpeg.as_deref()).into_iter().map(|(_, n)| n).collect();
        self.microphones = mic::microphones();
        self.displays = screen::displays();
    }

    /// Called every UI frame: applies setting changes, forwards chat to the overlay, drains events.
    pub fn tick(&mut self, config: &StudioConfig, chat: &ChatHub) {
        // Visual settings apply instantly.
        if self.applied_visual.as_ref() != Some(config) {
            self.pipeline.update(&config.video, &config.camera);
            let shown = config.camera.enabled || config.video.background == BackgroundSource::Camera;
            *self.camera.segmentation.lock().unwrap() = (shown && config.camera.remove_background)
                .then_some((config.camera.segmentation_quality, config.camera.edge_softness));
            self.overlay.update_config(&config.comments, (config.video.width, config.video.height));
            self.mixer.configure(&config.audio);
            self.mixer.configure_bgm(&config.bgm);
            self.bgm.configure(&config.bgm);
            self.applied_visual = Some(config.clone());
        }
        // Device changes are debounced.
        if self.applied_sources.as_ref() != Some(config) {
            match &self.pending_sources {
                Some((c, _)) if c == config => {}
                _ => self.pending_sources = Some((config.clone(), Instant::now())),
            }
        }
        let first = self.applied_sources.is_none();
        if let Some((c, at)) = &self.pending_sources {
            if first || at.elapsed() > Duration::from_millis(400) {
                let c = c.clone();
                self.apply_sources(&c);
                self.applied_sources = Some(c);
                self.pending_sources = None;
            }
        }

        if chat.revision != self.overlay_revision {
            self.overlay.update_messages(chat.messages.iter());
            self.overlay_revision = chat.revision;
        }
        let spot = chat.spotlight.as_ref().map(|(m, u)| (m.id.clone(), *u));
        if spot != self.overlay_spotlight {
            self.overlay.update_spotlight(chat.spotlight.clone());
            self.overlay_spotlight = spot;
        }

        self.update_output();
        while let Ok(e) = self.errors.try_recv() {
            self.last_error = Some(e);
        }
        while let Ok(ev) = self.streamer.events.try_recv() {
            match ev {
                StreamerEvent::Stats(s) => self.stats = s,
                StreamerEvent::Log(s) => {
                    // One destination failed while the others keep streaming: say which one and why.
                    if let Some(msg) = self.diagnostics.feed(&s).filter(|_| self.is_live) {
                        self.report_destination_failure(msg);
                    }
                    self.log_lines.push(s);
                    let excess = self.log_lines.len().saturating_sub(200);
                    self.log_lines.drain(..excess);
                }
                StreamerEvent::Exit(code, tail) => {
                    let was_live = self.is_live;
                    self.is_live = false;
                    self.live_since = None;
                    self.live_targets.clear();
                    if was_live && code != 0 && code != 255 {
                        let mut reasons = std::mem::take(&mut self.destination_failures);
                        for r in self.diagnostics.explain_all(tail.lines()) {
                            if !reasons.contains(&r) {
                                reasons.push(r);
                            }
                        }
                        self.last_error = Some(if reasons.is_empty() {
                            format!("配信が停止しました (ffmpeg 終了コード {code})\n{tail}")
                        } else {
                            format!("配信を開始できませんでした。\n\n{}", reasons.join("\n\n"))
                        });
                    }
                    self.destination_failures.clear();
                }
            }
        }
        if self.last_meter.elapsed() >= Duration::from_millis(100) {
            self.mic_level = self.mixer.take_mic_peak();
            self.system_level = self.mixer.system.take_peak();
            self.bgm_level = self.mixer.bgm.take_peak();
            if let Some(f) = self.camera.latest.get() {
                self.camera_aspect = f.width() as f32 / f.height().max(1) as f32;
            }
            self.last_meter = Instant::now();
        }
    }

    /// Plays the processed microphone to the output device. Not saved: it can feed back through speakers.
    pub fn set_monitoring(&mut self, on: bool) {
        self.output.set_monitoring(on);
        self.update_output();
    }

    pub fn is_monitoring(&self) -> bool {
        self.output.is_monitoring()
    }

    /// The output device runs only while something is to be heard locally.
    fn update_output(&mut self) {
        let needed = self.output.is_monitoring() || self.bgm.is_playing();
        self.output.ensure(needed);
    }

    fn apply_sources(&mut self, c: &StudioConfig) {
        let need_camera = c.camera.enabled || c.video.background == BackgroundSource::Camera;
        if need_camera {
            self.camera.start(&c.camera.device, streamer::find_ffmpeg(&c.ffmpeg_path));
        } else {
            self.camera.stop();
        }

        if c.audio.mic_enabled {
            self.mic.start(&c.audio.mic_device);
        } else {
            self.mic.stop();
        }

        let wanted = ScreenSettings {
            display_id: c.video.display_id,
            width: c.video.width,
            height: c.video.height,
            fps: c.video.fps,
            show_cursor: c.video.show_cursor,
            capture_video: c.video.background == BackgroundSource::Screen,
            capture_audio: c.audio.system_audio_enabled,
        };
        let need_screen = wanted.capture_video || wanted.capture_audio;
        let current = self.screen.current();
        if need_screen && current.as_ref() != Some(&wanted) {
            self.screen.start(wanted);
        } else if !need_screen && current.is_some() {
            self.screen.stop();
        }
    }

    // MARK: Live

    pub fn toggle_live(&mut self, c: &StudioConfig, secrets: &Secrets) {
        if self.is_live { self.stop_live(c) } else { self.start_live(c, secrets) }
    }

    pub fn start_live(&mut self, c: &StudioConfig, secrets: &Secrets) {
        self.last_error = None;
        let Some(ffmpeg) = streamer::find_ffmpeg(&c.ffmpeg_path) else {
            self.last_error = Some("ffmpeg が見つかりません。ターミナルで `brew install ffmpeg` を実行するか、設定 → 詳細 でパスを指定してください。".into());
            return;
        };
        let mut outputs = Vec::new();
        let mut keys = Vec::new();
        let mut targets = Vec::new();
        for p in Platform::ALL {
            let d = c.destinations.get(p);
            if !d.enabled {
                continue;
            }
            let key = secrets.stream_key(p).trim();
            match keycheck::check(key, p) {
                KeyCheck::Empty => {
                    self.last_error = Some(format!("{} のストリームキーが未設定です（設定 → 配信先）", p.display_name()));
                    return;
                }
                KeyCheck::Invalid(why) => {
                    self.last_error = Some(format!("{} のストリームキーが正しくありません: {why}", p.display_name()));
                    return;
                }
                KeyCheck::Ok | KeyCheck::Warning(_) => {}
            }
            let server = d.server_url.trim().trim_end_matches('/');
            outputs.push(Output { label: p.display_name().into(), url: format!("{server}/{key}"), format: "flv".into() });
            targets.push(keycheck::Target { label: p.display_name().into(), server: server.to_string() });
            keys.push(key.to_string());
        }
        if c.recording.enabled {
            let name = format!("BroadC4ster {}.mkv", chrono::Local::now().format("%Y-%m-%d %H-%M-%S"));
            let _ = std::fs::create_dir_all(&c.recording.folder);
            let path = std::path::Path::new(&c.recording.folder).join(name);
            outputs.push(Output { label: "録画".into(), url: path.to_string_lossy().into_owned(), format: "matroska".into() });
        }
        if outputs.is_empty() {
            self.last_error = Some("配信先が1つも有効になっていません（設定 → 配信先）".into());
            return;
        }
        let labels = outputs.iter().map(|o| o.label.clone()).collect();
        let params = Parameters { ffmpeg_path: ffmpeg, video: c.video.clone(), outputs, secrets: keys };
        self.diagnostics = keycheck::Diagnostics::new(targets);
        self.destination_failures.clear();
        match self.streamer.start(params, self.pipeline.latest.clone(), self.mixer.clone(), self.wake.clone()) {
            Ok(()) => {
                self.is_live = true;
                self.live_since = Some(Instant::now());
                self.live_targets = labels;
                if c.bgm.follow_live && !self.bgm.is_playing() {
                    self.bgm.resume();
                }
                self.stats.clear();
                self.log_lines.clear();
            }
            Err(e) => self.last_error = Some(format!("配信を開始できません: {e}")),
        }
    }

    fn report_destination_failure(&mut self, msg: String) {
        if self.destination_failures.contains(&msg) {
            return;
        }
        self.destination_failures.push(msg);
        let mut text = self.destination_failures.join("\n\n");
        if self.live_targets.len() > 1 {
            text.push_str("\n\n（ほかの配信先への送信は続いています）");
        }
        self.last_error = Some(text);
    }

    pub fn stop_live(&mut self, c: &StudioConfig) {
        self.streamer.stop();
        if c.bgm.follow_live {
            self.bgm.stop();
        }
        self.is_live = false;
        self.live_since = None;
        self.live_targets.clear();
    }

    pub fn shutdown(&mut self) {
        self.bgm.stop();
        self.output.ensure(false);
        self.streamer.stop_and_wait();
        self.camera.stop();
        self.mic.stop();
        self.screen.stop();
    }
}
