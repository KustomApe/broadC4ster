//! Owns the capture sources, render pipeline, overlay and streamer, and applies settings to them.

use crate::capture::audio::AudioMixer;
use crate::capture::bgm::BgmPlayer;
use crate::capture::output::AudioOutput;
use crate::capture::camera::{self, CameraSource};
use crate::capture::mic::{self, MicSource};
use crate::capture::screen::{self, DisplayInfo, ScreenSettings, ScreenSource, WindowChoice, WindowInfo};
use crate::chat::ChatHub;
use crate::config::{BackgroundSource, Platform, Rgba, Secrets, StudioConfig};
use crate::health::{self, Health};
use crate::keycheck::{self, KeyCheck};
use crate::capture::audio::Channel;
use crate::capture::sfx::SoundPlayer;
use crate::chat::ChatMessage;
use crate::config::AlertKind;
use crate::render::overlay::{AlertShow, OverlayRenderer};
use crate::render::{RenderConfig, VideoPipeline};
use crate::streamer::{self, EncodeParams, EncoderKind, SinkId, SinkKind, SinkSpec, SinkState, StatsSample, Streamer, StreamerEvent};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// A destination ready to be started.
pub struct Destination {
    pub label: String,
    pub color: Rgba,
    pub server: String,
    pub spec: SinkSpec,
}

/// What the UI shows about one destination of the session.
pub struct SinkView {
    pub id: SinkId,
    pub label: String,
    pub color: Rgba,
    pub kind: SinkKind,
    pub state: SinkState,
    pub stats: Option<StatsSample>,
    pub error: Option<String>,
    pub ever_live: bool,
    diagnostics: keycheck::Diagnostics,
}

impl SinkView {
    fn new(id: SinkId, d: &Destination) -> Self {
        SinkView {
            id,
            label: d.label.clone(),
            color: d.color,
            kind: d.spec.kind,
            state: SinkState::Starting,
            stats: None,
            error: None,
            ever_live: false,
            diagnostics: keycheck::Diagnostics::new(vec![keycheck::Target { label: d.label.clone(), server: d.server.clone() }]),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RecordingTarget {
    Sink(SinkId),
    Encoder,
}

pub struct Recording {
    pub path: String,
    pub since: Instant,
    with_live: bool,
    target: RecordingTarget,
    remux: bool,
    keep_mkv: bool,
    ffmpeg: String,
    stopping: bool,
}

/// A passing message, e.g. that a recording was saved (with its file).
pub struct Notice {
    pub text: String,
    pub path: Option<String>,
}

pub struct Engine {
    pub is_live: bool,
    pub live_since: Option<Instant>,
    pub recording: Option<Recording>,
    pub stats: String,
    pub log_lines: Vec<String>,
    pub last_error: Option<String>,
    pub notice: Option<Notice>,
    pub sinks: Vec<SinkView>,
    pub health: Health,
    session_failures: Vec<String>,
    pub sounds: SoundPlayer,
    /// The break screen is on.
    pub break_active: bool,
    applied_break: bool,
    pub mic_level: f32,
    pub system_level: f32,
    pub bgm_level: f32,
    /// Width / height of the camera picture (for the frameless camera's handle in the preview).
    pub camera_aspect: f32,

    pub cameras: Vec<String>,
    pub microphones: Vec<String>,
    pub displays: Vec<DisplayInfo>,
    pub windows: Vec<WindowInfo>,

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
        let output = AudioOutput::new(mixer.clone(), err_tx.clone());
        let sounds = SoundPlayer::new(mixer.clone(), output.local.clone(), err_tx);
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        let bgm = BgmPlayer::start(mixer.clone(), output.local.clone(), wake.clone());
        mixer.start_idle_pump();
        let w = wake.clone();
        let wake_fn = move || w();
        let overlay = OverlayRenderer::start();
        let pipeline = VideoPipeline::start(screen.latest.clone(), camera.latest.clone(), overlay.image_handle(), wake_fn);
        let streamer = Streamer::new(mixer.clone(), pipeline.latest.clone(), pipeline.frame_counter.clone(), wake.clone());
        Engine {
            is_live: false,
            live_since: None,
            recording: None,
            stats: String::new(),
            log_lines: Vec::new(),
            last_error: None,
            notice: None,
            sinks: Vec::new(),
            health: Health::default(),
            session_failures: Vec::new(),
            sounds,
            break_active: false,
            applied_break: false,
            mic_level: 0.0,
            system_level: 0.0,
            bgm_level: 0.0,
            camera_aspect: 16.0 / 9.0,
            cameras: Vec::new(),
            microphones: Vec::new(),
            displays: Vec::new(),
            windows: Vec::new(),
            mixer,
            output,
            bgm,
            camera,
            mic,
            screen,
            overlay,
            pipeline,
            streamer,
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
        self.windows = screen::windows();
    }

    /// Reloads the list of windows that can be captured.
    pub fn refresh_windows(&mut self) {
        self.windows = screen::windows();
    }

    /// Called every UI frame: applies setting changes, forwards chat to the overlay, drains events.
    pub fn tick(&mut self, config: &StudioConfig, chat: &ChatHub) {
        // Visual settings apply instantly.
        let on_break = self.break_active;
        if self.applied_visual.as_ref() != Some(config) || self.applied_break != on_break {
            self.applied_break = on_break;
            self.pipeline.update(RenderConfig {
                video: config.video.clone(),
                camera: config.camera.clone(),
                layers: config.layers.clone(),
                break_screen: on_break.then(|| config.break_screen.clone()),
            });
            self.overlay.update_layers(&config.layers);
            self.overlay.update_alerts(&config.alerts);
            self.overlay.set_break(on_break.then(|| (config.break_screen.text.clone(), config.break_screen.hide_comments)));
            self.mixer.set_break_mute(on_break && config.break_screen.mute_mic);
            self.mixer.set_sfx_volume(config.sound_board.volume as f32);
            self.output.local.set_sfx_volume(config.sound_board.monitor_volume as f32);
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
            self.overlay.update_messages(chat.messages.iter().filter(|m| chat.filter.on_stream(m)));
            self.overlay_revision = chat.revision;
        }
        let spot = chat.spotlight.as_ref().map(|(m, u)| (m.id.clone(), *u));
        if spot != self.overlay_spotlight {
            self.overlay.update_spotlight(chat.spotlight.clone());
            self.overlay_spotlight = spot;
        }

        self.overlay.set_live_since(self.live_since);
        self.update_output();
        while let Ok(e) = self.errors.try_recv() {
            self.last_error = Some(e);
        }
        while let Ok(ev) = self.streamer.events.try_recv() {
            self.handle_streamer_event(ev);
        }
        self.sample_health(config);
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

    /// Wakes the UI from another thread.
    pub fn waker(&self) -> impl Fn() + Send + 'static {
        let w = self.wake.clone();
        move || w()
    }

    /// Fades the picture into the next one (scene switch).
    pub fn start_fade(&self, seconds: f64) {
        self.pipeline.start_fade(seconds);
    }

    /// Where image and text layers were drawn on the last frame, normalized, by layer ID.
    pub fn layer_rects(&self) -> std::collections::HashMap<String, [f32; 4]> {
        self.pipeline.layer_rects.lock().unwrap().clone()
    }

    pub fn toggle_mute(&mut self, ch: Channel) {
        let m = !self.mixer.is_muted(ch);
        self.mixer.set_muted(ch, m);
    }

    pub fn is_muted(&self, ch: Channel) -> bool {
        self.mixer.is_muted(ch)
    }

    pub fn toggle_break(&mut self) {
        self.break_active = !self.break_active;
    }

    /// Whether a new alert can be shown now.
    pub fn alert_free(&self) -> bool {
        !self.overlay.alert_showing()
    }

    /// Puts an alert on the stream and plays its sound.
    pub fn show_alert(&mut self, c: &StudioConfig, m: ChatMessage, kind: AlertKind) {
        let k = c.alerts.kind(kind);
        let now = Instant::now();
        self.overlay.show_alert(Some(AlertShow { message: m, kind, start: now, until: now + Duration::from_secs_f64(c.alerts.duration.max(1.0)) }));
        if !k.sound_path.is_empty() {
            self.sounds.play(&k.sound_path, k.volume as f32);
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
        let needed = self.output.is_monitoring() || self.bgm.is_playing() || self.sounds.is_playing();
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

        let window = (c.video.capture_target == crate::config::CaptureTarget::Window
            && (c.video.window_id != 0 || !c.video.window_app.is_empty()))
        .then(|| WindowChoice { id: c.video.window_id, app: c.video.window_app.clone(), title: c.video.window_title.clone() });
        let wanted = ScreenSettings {
            display_id: c.video.display_id,
            window,
            crop: c.video.crop_rect(),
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

    // MARK: Live and recording

    pub fn is_busy(&self) -> bool {
        self.streamer.is_busy()
    }

    pub fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    pub fn toggle_live(&mut self, c: &StudioConfig, secrets: &Secrets) {
        if self.is_live { self.stop_live(c) } else { self.start_live(c, secrets) }
    }

    pub fn toggle_recording(&mut self, c: &StudioConfig) {
        if self.is_recording() {
            self.stop_recording();
        } else {
            self.start_recording(c, false);
        }
    }

    fn encode_params(&self, c: &StudioConfig) -> Result<EncodeParams, String> {
        let ffmpeg = streamer::find_ffmpeg(&c.ffmpeg_path).ok_or_else(|| {
            "ffmpeg が見つかりません。ターミナルで `brew install ffmpeg` を実行するか、設定 → 詳細 でパスを指定してください。".to_string()
        })?;
        Ok(EncodeParams { ffmpeg_path: ffmpeg, video: c.video.clone() })
    }

    /// The enabled destinations, checked. Fails on the first destination that certainly cannot work.
    pub fn destination_specs(c: &StudioConfig, secrets: &Secrets) -> Result<Vec<Destination>, String> {
        let attempts = if c.reconnect.enabled { c.reconnect.max_attempts } else { 0 };
        let mut out = Vec::new();
        for p in Platform::ALL {
            let d = c.destinations.get(p);
            if !d.enabled {
                continue;
            }
            let key = secrets.stream_key(p).trim();
            match keycheck::check(key, p) {
                KeyCheck::Empty => return Err(format!("{} のストリームキーが未設定です（設定 → 配信先）", p.display_name())),
                KeyCheck::Invalid(why) => return Err(format!("{} のストリームキーが正しくありません: {why}", p.display_name())),
                KeyCheck::Ok | KeyCheck::Warning(_) => {}
            }
            let server = d.server_url.trim().trim_end_matches('/').to_string();
            out.push(Destination {
                label: p.display_name().into(),
                color: p.brand_color(),
                server: server.clone(),
                spec: SinkSpec {
                    label: p.display_name().into(),
                    url: format!("{server}/{key}"),
                    kind: SinkKind::Destination,
                    max_attempts: attempts,
                    secrets: vec![key.to_string()],
                },
            });
        }
        for d in c.destinations.custom.iter().filter(|d| d.enabled) {
            let key = secrets.custom_key(&d.id).trim();
            let name = if d.name.trim().is_empty() { "カスタム".to_string() } else { d.name.trim().to_string() };
            if let KeyCheck::Invalid(why) = keycheck::check_custom(&d.server_url, key) {
                return Err(format!("{name}: {why}（設定 → 配信先）"));
            }
            let url = d.output_url(key);
            out.push(Destination {
                label: name.clone(),
                color: Rgba::rgb(0.55, 0.6, 0.7),
                server: d.server_url.trim().trim_end_matches('/').to_string(),
                spec: SinkSpec { label: name, url, kind: SinkKind::Destination, max_attempts: attempts, secrets: vec![key.to_string()] },
            });
        }
        Ok(out)
    }

    pub fn start_live(&mut self, c: &StudioConfig, secrets: &Secrets) {
        if self.is_live {
            return;
        }
        self.last_error = None;
        let dests = match Self::destination_specs(c, secrets) {
            Ok(d) => d,
            Err(e) => {
                self.last_error = Some(e);
                return;
            }
        };
        if dests.is_empty() && !c.recording.enabled {
            self.last_error = Some("配信先が1つも有効になっていません（設定 → 配信先）".into());
            return;
        }
        if !dests.is_empty() {
            let params = match self.encode_params(c) {
                Ok(p) => p,
                Err(e) => {
                    self.last_error = Some(e);
                    return;
                }
            };
            if !self.streamer.main_running() {
                self.health.reset();
            }
            if let Err(e) = self.streamer.ensure_main(params) {
                self.last_error = Some(format!("配信を開始できません: {e}"));
                return;
            }
            for d in dests {
                let id = self.streamer.add_sink(d.spec.clone());
                self.sinks.push(SinkView::new(id, &d));
            }
            self.is_live = true;
            self.live_since = Some(Instant::now());
            self.session_failures.clear();
            if c.bgm.follow_live && !self.bgm.is_playing() {
                self.bgm.resume();
            }
        }
        if c.recording.enabled && !self.is_recording() {
            self.start_recording(c, true);
        }
    }

    pub fn stop_live(&mut self, c: &StudioConfig) {
        let ids: Vec<SinkId> = self.sinks.iter().filter(|s| s.kind == SinkKind::Destination).map(|s| s.id).collect();
        for id in ids {
            self.streamer.remove_sink(id);
        }
        self.sinks.retain(|s| s.kind != SinkKind::Destination);
        if self.is_live && c.bgm.follow_live {
            self.bgm.stop();
        }
        self.is_live = false;
        self.live_since = None;
        if self.recording.as_ref().is_some_and(|r| r.with_live) {
            self.stop_recording();
        }
    }

    /// Starts recording. `with_live`: started by going live, so it also stops with the stream.
    pub fn start_recording(&mut self, c: &StudioConfig, with_live: bool) {
        if self.is_recording() {
            return;
        }
        let mut params = match self.encode_params(c) {
            Ok(p) => p,
            Err(e) => {
                self.last_error = Some(e);
                return;
            }
        };
        let r = &c.recording;
        let name = format!("BroadC4ster {}.mkv", chrono::Local::now().format("%Y-%m-%d %H-%M-%S"));
        if let Err(e) = std::fs::create_dir_all(&r.folder) {
            self.last_error = Some(format!("録画フォルダを作成できません: {e}"));
            return;
        }
        let path = std::path::Path::new(&r.folder).join(name).to_string_lossy().into_owned();
        let ffmpeg = params.ffmpeg_path.clone();
        let target = if r.separate_quality {
            params.video.bitrate_kbps = r.bitrate_kbps;
            params.video.encoder = r.encoder.clone();
            if let Err(e) = self.streamer.start_recorder(params, path.clone()) {
                self.last_error = Some(format!("録画を開始できません: {e}"));
                return;
            }
            RecordingTarget::Encoder
        } else {
            if !self.streamer.main_running() {
                self.health.reset();
            }
            if let Err(e) = self.streamer.ensure_main(params) {
                self.last_error = Some(format!("録画を開始できません: {e}"));
                return;
            }
            let spec = SinkSpec { label: "録画".into(), url: path.clone(), kind: SinkKind::Recording, max_attempts: 0, secrets: vec![] };
            let id = self.streamer.add_sink(spec);
            RecordingTarget::Sink(id)
        };
        self.recording = Some(Recording {
            path,
            since: Instant::now(),
            with_live,
            target,
            remux: r.remux_mp4,
            keep_mkv: r.keep_mkv,
            ffmpeg,
            stopping: false,
        });
    }

    pub fn stop_recording(&mut self) {
        let Some(rec) = self.recording.as_mut() else { return };
        if rec.stopping {
            return;
        }
        rec.stopping = true;
        match rec.target {
            RecordingTarget::Sink(id) => self.streamer.remove_sink(id),
            RecordingTarget::Encoder => self.streamer.stop_recorder(),
        }
    }

    /// The recording file is complete: convert it or report it.
    fn finish_recording(&mut self) {
        let Some(rec) = self.recording.take() else { return };
        let exists = std::fs::metadata(&rec.path).map(|m| m.len() > 0).unwrap_or(false);
        if !exists {
            self.last_error = Some("録画ファイルが作成されませんでした（録画フォルダの書き込み権限を確認してください）".into());
            return;
        }
        if rec.remux {
            self.notice = Some(Notice { text: "録画を MP4 に変換しています…".into(), path: None });
            streamer::remux_to_mp4(rec.ffmpeg, rec.path, rec.keep_mkv, self.streamer.events_sender(), self.streamer.wake());
        } else {
            self.notice = Some(Notice { text: "録画を保存しました".into(), path: Some(rec.path) });
        }
    }

    /// Reconnects one destination now.
    pub fn reconnect(&mut self, id: SinkId) {
        if let Some(v) = self.sinks.iter_mut().find(|s| s.id == id) {
            v.error = None;
        }
        self.streamer.reconnect(id);
    }

    fn handle_streamer_event(&mut self, ev: StreamerEvent) {
        match ev {
            StreamerEvent::EncoderStats(kind, line) => {
                if kind == EncoderKind::Main || !self.streamer.main_running() {
                    if let Some(s) = streamer::parse_stats(&line) {
                        self.health.on_stats(s);
                    }
                    self.stats = line;
                }
            }
            StreamerEvent::EncoderLog(kind, line) => {
                let tag = if kind == EncoderKind::Main { "" } else { "[録画] " };
                self.push_log(format!("{tag}{line}"));
            }
            StreamerEvent::EncoderExit(EncoderKind::Main, code, tail) => {
                let had_live = self.is_live;
                let ids: Vec<SinkId> = self.sinks.iter().map(|s| s.id).collect();
                for id in ids {
                    if self.sinks.iter().any(|s| s.id == id && s.kind == SinkKind::Destination) {
                        self.streamer.remove_sink(id);
                    }
                }
                self.sinks.retain(|s| s.kind != SinkKind::Destination);
                self.is_live = false;
                self.live_since = None;
                if code != 0 && code != 255 && (had_live || self.is_recording()) {
                    self.last_error = Some(format!("配信が停止しました (ffmpeg 終了コード {code})\n{tail}"));
                }
            }
            StreamerEvent::EncoderExit(EncoderKind::Recorder, code, tail) => {
                let stopping = self.recording.as_ref().is_some_and(|r| r.stopping);
                if self.recording.as_ref().is_some_and(|r| r.target == RecordingTarget::Encoder) {
                    if !stopping && code != 0 {
                        self.last_error = Some(format!("録画が停止しました (ffmpeg 終了コード {code})\n{tail}"));
                    }
                    self.finish_recording();
                }
            }
            StreamerEvent::SinkState(id, state) => {
                let Some(v) = self.sinks.iter_mut().find(|s| s.id == id) else { return };
                if state == SinkState::Live {
                    v.ever_live = true;
                    v.error = None;
                }
                v.state = state.clone();
                if state == SinkState::Failed && v.kind == SinkKind::Destination {
                    if v.error.is_none() {
                        v.error = Some(format!("{} に接続できませんでした", v.label));
                    }
                    self.check_all_failed();
                }
            }
            StreamerEvent::SinkLog(id, line) => {
                let Some(v) = self.sinks.iter_mut().find(|s| s.id == id) else { return };
                let label = v.label.clone();
                if let Some(msg) = v.diagnostics.feed(&line) {
                    v.error = Some(msg);
                }
                self.push_log(format!("[{label}] {line}"));
            }
            StreamerEvent::SinkStats(id, line) => {
                if let Some(v) = self.sinks.iter_mut().find(|s| s.id == id) {
                    v.stats = streamer::parse_stats(&line);
                }
            }
            StreamerEvent::SinkExit { id, code, tail, overflow, was_live } => {
                if self.recording.as_ref().is_some_and(|r| r.target == RecordingTarget::Sink(id)) {
                    let stopping = self.recording.as_ref().is_some_and(|r| r.stopping);
                    if !stopping && code != 0 {
                        self.last_error = Some(format!("録画が停止しました (ffmpeg 終了コード {code})\n{tail}"));
                    }
                    self.finish_recording();
                    return;
                }
                let Some(v) = self.sinks.iter_mut().find(|s| s.id == id) else { return };
                if overflow {
                    v.error = Some(format!(
                        "{} への送信が追いつかないため接続し直します（回線の上り速度に対してビットレートが高すぎる可能性があります）",
                        v.label
                    ));
                } else if was_live {
                    v.error = Some(v.diagnostics.explain_drop(&v.label, &tail));
                } else if v.error.is_none() {
                    v.error = v.diagnostics.explain_all(tail.lines()).into_iter().next().or_else(|| {
                        tail.lines().last().filter(|_| code != 0).map(|l| format!("{} に接続できませんでした（{l}）", v.label))
                    });
                }
            }
            StreamerEvent::RecordingSaved(path) => {
                self.notice = Some(Notice { text: "録画を保存しました".into(), path: Some(path) });
            }
            StreamerEvent::RecordingError(msg) => {
                self.notice = None;
                self.last_error = Some(msg);
            }
        }
    }

    /// Every destination gave up: end the session and say why.
    fn check_all_failed(&mut self) {
        let dests: Vec<&SinkView> = self.sinks.iter().filter(|s| s.kind == SinkKind::Destination).collect();
        if dests.is_empty() || dests.iter().any(|s| s.state != SinkState::Failed) {
            return;
        }
        let ever = dests.iter().any(|s| s.ever_live);
        let reasons: Vec<String> = dests.iter().filter_map(|s| s.error.clone()).collect();
        let head = if ever { "すべての配信先との接続が切れたため、配信を停止しました。" } else { "配信を開始できませんでした。" };
        self.last_error = Some(format!("{head}\n\n{}", reasons.join("\n\n")));
        let ids: Vec<SinkId> = dests.iter().map(|s| s.id).collect();
        for id in ids {
            self.streamer.remove_sink(id);
        }
        self.sinks.retain(|s| s.kind != SinkKind::Destination);
        self.is_live = false;
        self.live_since = None;
        if self.recording.as_ref().is_some_and(|r| r.with_live) {
            self.stop_recording();
        }
    }

    fn push_log(&mut self, line: String) {
        self.log_lines.push(line);
        let excess = self.log_lines.len().saturating_sub(300);
        self.log_lines.drain(..excess);
    }

    /// Seconds of stream waiting to be sent to a destination.
    pub fn backlog_secs(&self, id: SinkId, c: &StudioConfig) -> f64 {
        let kbps = (c.video.bitrate_kbps + c.video.audio_bitrate_kbps).max(1) as f64;
        self.streamer.backlog(id) as f64 * 8.0 / 1000.0 / kbps
    }

    fn sample_health(&mut self, c: &StudioConfig) {
        if !self.streamer.is_busy() {
            return;
        }
        let kind = if self.streamer.main_running() { EncoderKind::Main } else { EncoderKind::Recorder };
        let counters = self.streamer.counters(kind);
        let pids = self.streamer.pids();
        let loads: Vec<(String, f64)> = self
            .sinks
            .iter()
            .filter(|s| s.kind == SinkKind::Destination && s.state == SinkState::Live)
            .map(|s| (s.label.clone(), self.backlog_secs(s.id, c)))
            .collect();
        let loads: Vec<health::SinkLoad> = loads.iter().map(|(l, b)| health::SinkLoad { label: l, backlog_secs: *b }).collect();
        self.health.tick(counters.as_deref(), &pids, c.video.fps, &loads);
    }

    pub fn shutdown(&mut self) {
        self.bgm.stop();
        self.output.ensure(false);
        let rec = self.recording.take();
        self.streamer.stop_all_and_wait();
        // Convert the recording in the background; ffmpeg finishes it even after the app has quit.
        if let Some(r) = rec.filter(|r| r.remux) {
            let mp4 = std::path::Path::new(&r.path).with_extension("mp4").to_string_lossy().into_owned();
            let script = if r.keep_mkv {
                r#""$0" -hide_banner -loglevel error -nostdin -y -i "$1" -map 0 -c copy -movflags +faststart "$2""#
            } else {
                r#""$0" -hide_banner -loglevel error -nostdin -y -i "$1" -map 0 -c copy -movflags +faststart "$2" && rm -f "$1""#
            };
            let _ = std::process::Command::new("/bin/sh")
                .args(["-c", script, &r.ffmpeg, &r.path, &mp4])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
        }
        self.camera.stop();
        self.mic.stop();
        self.screen.stop();
    }
}
