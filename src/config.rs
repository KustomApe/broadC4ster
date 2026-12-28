//! Settings model. Saved as JSON in ~/Library/Application Support/BroadC4ster/config.json;
//! stream keys and the YouTube API key live in the login keychain (see `keychain`).

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

// MARK: - Platforms

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Youtube,
    Twitch,
    Kick,
}

impl Platform {
    pub const ALL: [Platform; 3] = [Platform::Youtube, Platform::Twitch, Platform::Kick];

    pub fn key(self) -> &'static str {
        match self {
            Platform::Youtube => "youtube",
            Platform::Twitch => "twitch",
            Platform::Kick => "kick",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Platform::Youtube => "YouTube",
            Platform::Twitch => "Twitch",
            Platform::Kick => "Kick",
        }
    }

    /// Default ingest server. Kick gives every streamer their own URL in the dashboard,
    /// so the value here is only a starting point.
    pub fn default_server(self) -> &'static str {
        match self {
            Platform::Youtube => "rtmp://a.rtmp.youtube.com/live2",
            Platform::Twitch => "rtmp://live.twitch.tv/app",
            Platform::Kick => "rtmps://fa723fc1b171.global-contribute.live-video.net:443/app",
        }
    }

    pub fn key_help(self) -> &'static str {
        match self {
            Platform::Youtube => "YouTube Studio → ライブ配信を開始 → 「ストリームキー」",
            Platform::Twitch => "Twitch クリエイターダッシュボード → 設定 → 配信 → 「プライマリストリームキー」",
            Platform::Kick => "Kick ダッシュボード → 設定 → ストリームキー（「Stream URL」もここからコピー）",
        }
    }

    pub fn brand_color(self) -> Rgba {
        match self {
            Platform::Youtube => Rgba::rgb(1.0, 0.0, 0.0),
            Platform::Twitch => Rgba::rgb(0.57, 0.27, 1.0),
            Platform::Kick => Rgba::rgb(0.33, 0.99, 0.09),
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Platform::Youtube => "YT",
            Platform::Twitch => "TW",
            Platform::Kick => "KK",
        }
    }

    /// Kick's green needs dark text on top of it.
    pub fn on_brand_is_dark(self) -> bool {
        self == Platform::Kick
    }
}

// MARK: - Color

fn one() -> f64 {
    1.0
}

/// sRGB color, components 0...1 (alpha not premultiplied).
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Rgba {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    #[serde(default = "one")]
    pub a: f64,
}

impl Rgba {
    pub const WHITE: Rgba = Rgba { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };

    pub const fn rgb(r: f64, g: f64, b: f64) -> Self {
        Rgba { r, g, b, a: 1.0 }
    }

    /// Parses "#RRGGBB" (Twitch / Kick user colors).
    pub fn from_hex(hex: &str) -> Option<Self> {
        let s = hex.trim().trim_start_matches('#');
        if s.len() != 6 {
            return None;
        }
        let v = u32::from_str_radix(s, 16).ok()?;
        Some(Rgba::rgb(
            ((v >> 16) & 0xFF) as f64 / 255.0,
            ((v >> 8) & 0xFF) as f64 / 255.0,
            (v & 0xFF) as f64 / 255.0,
        ))
    }

    pub fn to_u8(self) -> [u8; 4] {
        let c = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        [c(self.r), c(self.g), c(self.b), c(self.a)]
    }

    pub fn from_u8(rgb: [u8; 3]) -> Self {
        Rgba::rgb(rgb[0] as f64 / 255.0, rgb[1] as f64 / 255.0, rgb[2] as f64 / 255.0)
    }

    pub fn with_alpha(self, a: f64) -> Self {
        Rgba { a, ..self }
    }

    pub fn skia(self) -> tiny_skia::Color {
        tiny_skia::Color::from_rgba(
            self.r.clamp(0.0, 1.0) as f32,
            self.g.clamp(0.0, 1.0) as f32,
            self.b.clamp(0.0, 1.0) as f32,
            self.a.clamp(0.0, 1.0) as f32,
        )
        .unwrap_or(tiny_skia::Color::BLACK)
    }

    pub fn egui(self) -> eframe::egui::Color32 {
        let [r, g, b, a] = self.to_u8();
        eframe::egui::Color32::from_rgba_unmultiplied(r, g, b, a)
    }
}

// MARK: - Config sections

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DestinationConfig {
    pub enabled: bool,
    pub server_url: String,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Destinations {
    pub youtube: DestinationConfig,
    pub twitch: DestinationConfig,
    pub kick: DestinationConfig,
    /// Any other RTMP / RTMPS / SRT server.
    pub custom: Vec<CustomDestination>,
}

impl Default for Destinations {
    fn default() -> Self {
        let d = |p: Platform| DestinationConfig { enabled: false, server_url: p.default_server().into() };
        Destinations { youtube: d(Platform::Youtube), twitch: d(Platform::Twitch), kick: d(Platform::Kick), custom: Vec::new() }
    }
}

/// A user-defined destination. Its stream key lives in the keychain under `streamkey.custom.<id>`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomDestination {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// rtmp://…, rtmps://… or srt://… (SRT carries its stream ID in the URL).
    pub server_url: String,
}

impl Default for CustomDestination {
    fn default() -> Self {
        CustomDestination { id: uuid::Uuid::new_v4().to_string(), name: "カスタム".into(), enabled: true, server_url: String::new() }
    }
}

impl CustomDestination {
    pub fn keychain_account(&self) -> String {
        format!("streamkey.custom.{}", self.id)
    }

    /// The output URL: the server URL, with the key appended as a path for RTMP.
    pub fn output_url(&self, key: &str) -> String {
        let server = self.server_url.trim();
        let key = key.trim();
        if key.is_empty() || server.to_ascii_lowercase().starts_with("srt://") {
            server.to_string()
        } else {
            format!("{}/{key}", server.trim_end_matches('/'))
        }
    }
}

/// Automatic reconnection of a destination that drops while live.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ReconnectConfig {
    pub enabled: bool,
    pub max_attempts: u32,
}

impl Default for ReconnectConfig {
    fn default() -> Self {
        ReconnectConfig { enabled: true, max_attempts: 10 }
    }
}

impl Default for DestinationConfig {
    fn default() -> Self {
        DestinationConfig { enabled: false, server_url: String::new() }
    }
}

impl Destinations {
    pub fn get(&self, p: Platform) -> &DestinationConfig {
        match p {
            Platform::Youtube => &self.youtube,
            Platform::Twitch => &self.twitch,
            Platform::Kick => &self.kick,
        }
    }
    pub fn get_mut(&mut self, p: Platform) -> &mut DestinationConfig {
        match p {
            Platform::Youtube => &mut self.youtube,
            Platform::Twitch => &mut self.twitch,
            Platform::Kick => &mut self.kick,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackgroundSource {
    Screen,
    Camera,
    Image,
    Color,
}

impl BackgroundSource {
    pub const ALL: [BackgroundSource; 4] =
        [BackgroundSource::Screen, BackgroundSource::Camera, BackgroundSource::Image, BackgroundSource::Color];
    pub fn label(self) -> &'static str {
        match self {
            BackgroundSource::Screen => "画面キャプチャ",
            BackgroundSource::Camera => "カメラ（全画面）",
            BackgroundSource::Image => "画像",
            BackgroundSource::Color => "単色",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CameraShape {
    Circle,
    RoundedRect,
    Square,
    /// No frame: the whole camera picture, so a person cut out by background removal stands free.
    Free,
}

impl CameraShape {
    pub const ALL: [CameraShape; 4] = [CameraShape::Circle, CameraShape::RoundedRect, CameraShape::Square, CameraShape::Free];
    pub fn label(self) -> &'static str {
        match self {
            CameraShape::Circle => "円",
            CameraShape::RoundedRect => "角丸",
            CameraShape::Square => "四角",
            CameraShape::Free => "枠なし",
        }
    }
}

/// Vision person segmentation quality. Higher is sharper but slower.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SegmentationQuality {
    Fast,
    #[default]
    Balanced,
    Accurate,
}

impl SegmentationQuality {
    pub const ALL: [SegmentationQuality; 3] = [SegmentationQuality::Fast, SegmentationQuality::Balanced, SegmentationQuality::Accurate];
    pub fn label(self) -> &'static str {
        match self {
            SegmentationQuality::Fast => "速度優先",
            SegmentationQuality::Balanced => "標準",
            SegmentationQuality::Accurate => "高精度",
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraOverlayConfig {
    pub enabled: bool,
    /// Camera name as ffmpeg's avfoundation lists it; empty selects the first camera.
    pub device: String,
    pub shape: CameraShape,
    /// Bubble size as a fraction of the output height.
    pub size: f64,
    /// Bubble center, normalized; y is measured from the top.
    pub center_x: f64,
    pub center_y: f64,
    /// Crop zoom (1 = the largest centered square).
    pub zoom: f64,
    /// Crop pan within the camera image, -1...1 (y positive = down).
    pub pan_x: f64,
    pub pan_y: f64,
    pub mirror: bool,
    /// Border width in pixels at 1080p (scaled for other resolutions).
    pub border_width: f64,
    pub border_color: Rgba,
    /// Corner radius for the rounded shape, as a fraction of the side (0...0.5).
    pub corner_radius: f64,
    pub shadow: bool,
    /// Cut the person out of the camera picture (Vision person segmentation).
    pub remove_background: bool,
    pub segmentation_quality: SegmentationQuality,
    /// Blur of the cut-out edge in pixels at 1080p.
    pub edge_softness: f64,
    /// Image shown behind the cut-out person; empty leaves the background transparent.
    pub background_image_path: String,
}

impl Default for CameraOverlayConfig {
    fn default() -> Self {
        CameraOverlayConfig {
            enabled: true,
            device: String::new(),
            shape: CameraShape::Circle,
            size: 0.32,
            center_x: 0.87,
            center_y: 0.76,
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            mirror: true,
            border_width: 6.0,
            border_color: Rgba::WHITE,
            corner_radius: 0.18,
            shadow: true,
            remove_background: false,
            segmentation_quality: SegmentationQuality::Balanced,
            edge_softness: 2.0,
            background_image_path: String::new(),
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct CommentOverlayConfig {
    pub enabled: bool,
    pub origin_x: f64,
    pub width_fraction: f64,
    pub bottom_margin: f64,
    pub max_height_fraction: f64,
    /// Font size in points at 1080p.
    pub font_size: f64,
    pub max_messages: usize,
    /// Seconds before a comment fades out; 0 keeps it on screen.
    pub lifetime: f64,
    pub background_opacity: f64,
    pub show_platform_badge: bool,
    pub text_color: Rgba,
    /// Seconds a "spotlight" comment stays on screen.
    pub spotlight_duration: f64,
}

impl Default for CommentOverlayConfig {
    fn default() -> Self {
        CommentOverlayConfig {
            enabled: true,
            origin_x: 0.015,
            width_fraction: 0.30,
            bottom_margin: 0.03,
            max_height_fraction: 0.62,
            font_size: 26.0,
            max_messages: 8,
            lifetime: 45.0,
            background_opacity: 0.55,
            show_platform_badge: true,
            text_color: Rgba::WHITE,
            spotlight_duration: 12.0,
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub audio_bitrate_kbps: u32,
    pub encoder: String,
    pub background: BackgroundSource,
    /// CGDirectDisplayID; 0 = main display.
    pub display_id: u32,
    pub show_cursor: bool,
    pub background_color: Rgba,
    /// Image used when `background == Image`.
    pub background_image_path: String,
    /// true: fill the frame (cropping the image); false: fit the whole image.
    pub background_image_fill: bool,
    /// What the screen capture shows: a whole display or one window.
    pub capture_target: CaptureTarget,
    /// The captured window, found again by app and title when its ID changes (e.g. after a relaunch).
    pub window_id: u32,
    pub window_app: String,
    pub window_title: String,
    /// Show only part of the captured picture (normalized rectangle).
    pub crop_enabled: bool,
    pub crop_x: f64,
    pub crop_y: f64,
    pub crop_w: f64,
    pub crop_h: f64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaptureTarget {
    #[default]
    Display,
    Window,
}

impl VideoConfig {
    /// The crop rectangle, clamped to the picture; None when off or empty.
    pub fn crop_rect(&self) -> Option<[f64; 4]> {
        if !self.crop_enabled {
            return None;
        }
        let x = self.crop_x.clamp(0.0, 0.99);
        let y = self.crop_y.clamp(0.0, 0.99);
        let w = self.crop_w.clamp(0.01, 1.0 - x);
        let h = self.crop_h.clamp(0.01, 1.0 - y);
        Some([x, y, w, h])
    }
}

impl Default for VideoConfig {
    fn default() -> Self {
        VideoConfig {
            width: 1920,
            height: 1080,
            fps: 30,
            bitrate_kbps: 6000,
            audio_bitrate_kbps: 160,
            encoder: "h264_videotoolbox".into(),
            background: BackgroundSource::Screen,
            display_id: 0,
            show_cursor: true,
            background_color: Rgba::rgb(0.08, 0.09, 0.12),
            background_image_path: String::new(),
            background_image_fill: true,
            capture_target: CaptureTarget::Display,
            window_id: 0,
            window_app: String::new(),
            window_title: String::new(),
            crop_enabled: false,
            crop_x: 0.0,
            crop_y: 0.0,
            crop_w: 1.0,
            crop_h: 1.0,
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioConfig {
    pub mic_enabled: bool,
    /// Input device name as Core Audio reports it; empty selects the default input.
    pub mic_device: String,
    pub mic_gain: f64,
    pub system_audio_enabled: bool,
    pub system_gain: f64,
    pub effects: VoiceEffectsConfig,
}

impl Default for AudioConfig {
    fn default() -> Self {
        AudioConfig {
            mic_enabled: true,
            mic_device: String::new(),
            mic_gain: 1.0,
            system_audio_enabled: false,
            system_gain: 0.8,
            effects: VoiceEffectsConfig::default(),
        }
    }
}

/// Effects applied to the microphone before it is mixed.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceEffectsConfig {
    pub enabled: bool,
    // Clean-up
    pub high_pass_enabled: bool,
    pub high_pass_hz: f64,
    pub noise_gate_enabled: bool,
    pub noise_gate_threshold_db: f64,
    pub compressor_enabled: bool,
    pub compressor_threshold_db: f64,
    pub compressor_ratio: f64,
    pub compressor_makeup_db: f64,
    pub limiter_enabled: bool,
    // Voice changer / space
    pub pitch_enabled: bool,
    pub pitch_semitones: f64,
    pub robot_enabled: bool,
    pub robot_hz: f64,
    pub radio_enabled: bool,
    pub echo_enabled: bool,
    pub echo_delay_ms: f64,
    pub echo_feedback: f64,
    pub echo_mix: f64,
    pub reverb_enabled: bool,
    pub reverb_room_size: f64,
    pub reverb_mix: f64,
}

impl Default for VoiceEffectsConfig {
    fn default() -> Self {
        VoiceEffectsConfig {
            enabled: false,
            high_pass_enabled: true,
            high_pass_hz: 90.0,
            noise_gate_enabled: false,
            noise_gate_threshold_db: -45.0,
            compressor_enabled: false,
            compressor_threshold_db: -20.0,
            compressor_ratio: 3.0,
            compressor_makeup_db: 4.0,
            limiter_enabled: true,
            pitch_enabled: false,
            pitch_semitones: 0.0,
            robot_enabled: false,
            robot_hz: 50.0,
            radio_enabled: false,
            echo_enabled: false,
            echo_delay_ms: 280.0,
            echo_feedback: 0.35,
            echo_mix: 0.35,
            reverb_enabled: false,
            reverb_room_size: 0.6,
            reverb_mix: 0.3,
        }
    }
}

/// One-click starting points. They change only the voice-changer / space effects
/// (except `Clean`, which sets up the clean-up stages) and turn the chain on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VoicePreset {
    Clean,
    Natural,
    High,
    Low,
    Robot,
    Radio,
    Echo,
    Hall,
}

impl VoicePreset {
    pub const ALL: [VoicePreset; 8] = [
        VoicePreset::Clean,
        VoicePreset::Natural,
        VoicePreset::High,
        VoicePreset::Low,
        VoicePreset::Robot,
        VoicePreset::Radio,
        VoicePreset::Echo,
        VoicePreset::Hall,
    ];

    pub fn label(self) -> &'static str {
        match self {
            VoicePreset::Clean => "配信向けクリーン",
            VoicePreset::Natural => "地声",
            VoicePreset::High => "高い声",
            VoicePreset::Low => "低い声",
            VoicePreset::Robot => "ロボット",
            VoicePreset::Radio => "無線・電話",
            VoicePreset::Echo => "エコー",
            VoicePreset::Hall => "ホール",
        }
    }

    pub fn apply(self, e: &mut VoiceEffectsConfig) {
        e.enabled = true;
        if self == VoicePreset::Clean {
            e.high_pass_enabled = true;
            e.high_pass_hz = 90.0;
            e.noise_gate_enabled = true;
            e.noise_gate_threshold_db = -45.0;
            e.compressor_enabled = true;
            e.compressor_threshold_db = -20.0;
            e.compressor_ratio = 3.0;
            e.compressor_makeup_db = 4.0;
            e.limiter_enabled = true;
            return;
        }
        e.pitch_enabled = false;
        e.robot_enabled = false;
        e.radio_enabled = false;
        e.echo_enabled = false;
        e.reverb_enabled = false;
        match self {
            VoicePreset::Clean | VoicePreset::Natural => {}
            VoicePreset::High => {
                e.pitch_enabled = true;
                e.pitch_semitones = 5.0;
            }
            VoicePreset::Low => {
                e.pitch_enabled = true;
                e.pitch_semitones = -5.0;
            }
            VoicePreset::Robot => {
                e.robot_enabled = true;
                e.robot_hz = 50.0;
            }
            VoicePreset::Radio => e.radio_enabled = true,
            VoicePreset::Echo => {
                e.echo_enabled = true;
                e.echo_delay_ms = 280.0;
                e.echo_feedback = 0.35;
                e.echo_mix = 0.35;
            }
            VoicePreset::Hall => {
                e.reverb_enabled = true;
                e.reverb_room_size = 0.8;
                e.reverb_mix = 0.35;
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BgmRepeat {
    #[default]
    All,
    One,
    Off,
}

impl BgmRepeat {
    pub const ALL: [BgmRepeat; 3] = [BgmRepeat::All, BgmRepeat::One, BgmRepeat::Off];
    pub fn label(self) -> &'static str {
        match self {
            BgmRepeat::All => "全曲リピート",
            BgmRepeat::One => "1曲リピート",
            BgmRepeat::Off => "リピートなし",
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct BgmConfig {
    /// Audio file paths, in playlist order.
    pub tracks: Vec<String>,
    /// BGM level in the stream.
    pub volume: f64,
    /// BGM level on this Mac's speakers / headphones (not in the stream).
    pub monitor_volume: f64,
    pub repeat_mode: BgmRepeat,
    pub shuffle: bool,
    /// Lower the BGM in the stream while the mic picks up speech.
    pub ducking: bool,
    /// BGM level while ducked, relative to `volume`.
    pub duck_level: f64,
    /// Start playing when going live and stop when the stream ends.
    pub follow_live: bool,
}

impl Default for BgmConfig {
    fn default() -> Self {
        BgmConfig {
            tracks: Vec::new(),
            volume: 0.35,
            monitor_volume: 0.5,
            repeat_mode: BgmRepeat::All,
            shuffle: false,
            ducking: true,
            duck_level: 0.35,
            follow_live: false,
        }
    }
}

/// How YouTube live chat is fetched.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum YouTubeChatMode {
    /// streamList first; fall back to polling if the streaming endpoint can't be used.
    #[default]
    Auto,
    Stream,
    Poll,
}

impl YouTubeChatMode {
    pub const ALL: [YouTubeChatMode; 3] = [YouTubeChatMode::Auto, YouTubeChatMode::Stream, YouTubeChatMode::Poll];
    pub fn label(self) -> &'static str {
        match self {
            YouTubeChatMode::Auto => "自動（streamList 優先）",
            YouTubeChatMode::Stream => "streamList のみ",
            YouTubeChatMode::Poll => "ポーリング（list）",
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatConfig {
    pub youtube_video: String,
    pub youtube_min_poll_seconds: f64,
    pub twitch_channel: String,
    pub kick_channel: String,
    pub kick_chatroom_id: String,
    pub kick_pusher_key: String,
    pub kick_pusher_cluster: String,
    pub auto_connect: bool,
    pub youtube_mode: YouTubeChatMode,
    /// OAuth client IDs for posting to chat (secrets are kept in the keychain).
    pub youtube_client_id: String,
    pub twitch_client_id: String,
    pub kick_client_id: String,
    /// Port of the local redirect URL registered for Kick (http://localhost:PORT/callback).
    pub kick_redirect_port: u16,
}

impl Default for ChatConfig {
    fn default() -> Self {
        ChatConfig {
            youtube_video: String::new(),
            youtube_min_poll_seconds: 5.0,
            twitch_channel: String::new(),
            kick_channel: String::new(),
            kick_chatroom_id: String::new(),
            kick_pusher_key: "34bf7a0ff419a2a775b9".into(),
            kick_pusher_cluster: "us2".into(),
            auto_connect: false,
            youtube_mode: YouTubeChatMode::Auto,
            youtube_client_id: String::new(),
            twitch_client_id: String::new(),
            kick_client_id: String::new(),
            kick_redirect_port: 53682,
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordingConfig {
    /// Start recording whenever the stream starts (and stop with it).
    pub enabled: bool,
    pub folder: String,
    /// Rewrite the finished .mkv as .mp4 (no re-encoding).
    pub remux_mp4: bool,
    /// Keep the .mkv after it has been rewritten as .mp4.
    pub keep_mkv: bool,
    /// Encode the recording separately, with its own bitrate and encoder.
    pub separate_quality: bool,
    pub bitrate_kbps: u32,
    pub encoder: String,
}

impl Default for RecordingConfig {
    fn default() -> Self {
        let folder = dirs::video_dir()
            .or_else(|| dirs::home_dir().map(|h| h.join("Movies")))
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        RecordingConfig {
            enabled: false,
            folder,
            remux_mp4: true,
            keep_mkv: false,
            separate_quality: false,
            bitrate_kbps: 16000,
            encoder: "h264_videotoolbox".into(),
        }
    }
}


// MARK: - Chat filter

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FilterScope {
    /// Hidden in the chat panel and on the stream.
    #[default]
    Everywhere,
    /// Still listed in the chat panel (dimmed), but never shown on the stream.
    OverlayOnly,
}

impl FilterScope {
    pub const ALL: [FilterScope; 2] = [FilterScope::Everywhere, FilterScope::OverlayOnly];
    pub fn label(self) -> &'static str {
        match self {
            FilterScope::Everywhere => "パネルと配信画面の両方で非表示",
            FilterScope::OverlayOnly => "配信画面だけ非表示（パネルには薄く表示）",
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatFilterConfig {
    pub enabled: bool,
    /// Words (or regular expressions when `use_regex`) that hide a comment.
    pub ng_words: Vec<String>,
    /// Hidden users: "name" for any service, or "youtube:name" / "twitch:name" / "kick:name".
    pub ng_users: Vec<String>,
    pub scope: FilterScope,
    /// Comments with links never go on the stream.
    pub hide_urls_on_overlay: bool,
    pub use_regex: bool,
}

impl Default for ChatFilterConfig {
    fn default() -> Self {
        ChatFilterConfig {
            enabled: true,
            ng_words: Vec::new(),
            ng_users: Vec::new(),
            scope: FilterScope::Everywhere,
            hide_urls_on_overlay: false,
            use_regex: false,
        }
    }
}

// MARK: - Alerts

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AlertKind {
    SuperChat,
    Bits,
    Membership,
    Gift,
    Raid,
}

impl AlertKind {
    pub const ALL: [AlertKind; 5] = [AlertKind::SuperChat, AlertKind::Bits, AlertKind::Membership, AlertKind::Gift, AlertKind::Raid];
    pub fn label(self) -> &'static str {
        match self {
            AlertKind::SuperChat => "Super Chat・Super Sticker",
            AlertKind::Bits => "Bits・Kicks",
            AlertKind::Membership => "メンバー加入・サブスク",
            AlertKind::Gift => "ギフト",
            AlertKind::Raid => "レイド・ホスト",
        }
    }
    pub fn icon(self) -> &'static str {
        match self {
            AlertKind::SuperChat => "💴",
            AlertKind::Bits => "💎",
            AlertKind::Membership => "⭐",
            AlertKind::Gift => "🎁",
            AlertKind::Raid => "🚀",
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertKindConfig {
    pub enabled: bool,
    /// Sound played with the alert; empty for none.
    pub sound_path: String,
    pub volume: f64,
}

impl Default for AlertKindConfig {
    fn default() -> Self {
        AlertKindConfig { enabled: true, sound_path: String::new(), volume: 0.8 }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertsConfig {
    pub enabled: bool,
    /// Seconds an alert stays on screen.
    pub duration: f64,
    /// Card center, normalized (y from the top).
    pub center_x: f64,
    pub center_y: f64,
    /// Card width as a fraction of the output width.
    pub width_fraction: f64,
    pub super_chat: AlertKindConfig,
    pub bits: AlertKindConfig,
    pub membership: AlertKindConfig,
    pub gift: AlertKindConfig,
    pub raid: AlertKindConfig,
}

impl Default for AlertsConfig {
    fn default() -> Self {
        AlertsConfig {
            enabled: true,
            duration: 7.0,
            center_x: 0.5,
            center_y: 0.2,
            width_fraction: 0.5,
            super_chat: AlertKindConfig::default(),
            bits: AlertKindConfig::default(),
            membership: AlertKindConfig::default(),
            gift: AlertKindConfig::default(),
            raid: AlertKindConfig::default(),
        }
    }
}

impl AlertsConfig {
    pub fn kind(&self, k: AlertKind) -> &AlertKindConfig {
        match k {
            AlertKind::SuperChat => &self.super_chat,
            AlertKind::Bits => &self.bits,
            AlertKind::Membership => &self.membership,
            AlertKind::Gift => &self.gift,
            AlertKind::Raid => &self.raid,
        }
    }
    pub fn kind_mut(&mut self, k: AlertKind) -> &mut AlertKindConfig {
        match k {
            AlertKind::SuperChat => &mut self.super_chat,
            AlertKind::Bits => &mut self.bits,
            AlertKind::Membership => &mut self.membership,
            AlertKind::Gift => &mut self.gift,
            AlertKind::Raid => &mut self.raid,
        }
    }
}

// MARK: - Overlay layers

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayerKind {
    #[default]
    Image,
    Text,
}

/// An image or a line of text placed on the stream.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LayerConfig {
    pub id: String,
    pub name: String,
    pub kind: LayerKind,
    pub visible: bool,
    /// Top-left corner, normalized.
    pub x: f64,
    pub y: f64,
    /// Width as a fraction of the output width (images keep their aspect ratio; text wraps or scrolls in it).
    pub width: f64,
    pub opacity: f64,
    pub image_path: String,
    /// Text; {time}, {date}, {elapsed} are replaced (clock, date, time since going live).
    pub text: String,
    /// Font size in points at 1080p.
    pub font_size: f64,
    pub text_color: Rgba,
    pub background: Rgba,
    pub bold: bool,
    /// Scroll the text from right to left like a ticker.
    pub scroll: bool,
    /// Pixels per second at 1080p.
    pub scroll_speed: f64,
}

impl Default for LayerConfig {
    fn default() -> Self {
        LayerConfig {
            id: uuid::Uuid::new_v4().to_string(),
            name: "レイヤー".into(),
            kind: LayerKind::Image,
            visible: true,
            x: 0.02,
            y: 0.03,
            width: 0.15,
            opacity: 1.0,
            image_path: String::new(),
            text: String::new(),
            font_size: 32.0,
            text_color: Rgba::WHITE,
            background: Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.5 },
            bold: true,
            scroll: false,
            scroll_speed: 120.0,
        }
    }
}

// MARK: - Scenes

/// A saved layout: background, camera bubble, comment overlay and layers.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Scene {
    pub id: String,
    pub name: String,
    pub background: BackgroundSource,
    pub display_id: u32,
    pub show_cursor: bool,
    pub background_color: Rgba,
    pub background_image_path: String,
    pub background_image_fill: bool,
    pub capture_target: CaptureTarget,
    pub window_id: u32,
    pub window_app: String,
    pub window_title: String,
    pub crop_enabled: bool,
    pub crop_x: f64,
    pub crop_y: f64,
    pub crop_w: f64,
    pub crop_h: f64,
    pub camera: CameraOverlayConfig,
    pub comments: CommentOverlayConfig,
    pub layers: Vec<LayerConfig>,
}

impl Default for Scene {
    fn default() -> Self {
        Scene::capture("シーン", &StudioConfig::default())
    }
}

impl Scene {
    /// A scene holding the current layout.
    pub fn capture(name: &str, c: &StudioConfig) -> Self {
        let v = &c.video;
        Scene {
            id: uuid::Uuid::new_v4().to_string(),
            name: name.to_string(),
            background: v.background,
            display_id: v.display_id,
            show_cursor: v.show_cursor,
            background_color: v.background_color,
            background_image_path: v.background_image_path.clone(),
            background_image_fill: v.background_image_fill,
            capture_target: v.capture_target,
            window_id: v.window_id,
            window_app: v.window_app.clone(),
            window_title: v.window_title.clone(),
            crop_enabled: v.crop_enabled,
            crop_x: v.crop_x,
            crop_y: v.crop_y,
            crop_w: v.crop_w,
            crop_h: v.crop_h,
            camera: c.camera.clone(),
            comments: c.comments.clone(),
            layers: c.layers.clone(),
        }
    }

    /// Updates this scene from the current layout, keeping its ID and name.
    pub fn update_from(&mut self, c: &StudioConfig) {
        let (id, name) = (self.id.clone(), self.name.clone());
        *self = Scene::capture(&name, c);
        self.id = id;
    }

    /// Puts this scene's layout into the working settings.
    pub fn apply_to(&self, c: &mut StudioConfig) {
        let v = &mut c.video;
        v.background = self.background;
        v.display_id = self.display_id;
        v.show_cursor = self.show_cursor;
        v.background_color = self.background_color;
        v.background_image_path = self.background_image_path.clone();
        v.background_image_fill = self.background_image_fill;
        v.capture_target = self.capture_target;
        v.window_id = self.window_id;
        v.window_app = self.window_app.clone();
        v.window_title = self.window_title.clone();
        v.crop_enabled = self.crop_enabled;
        v.crop_x = self.crop_x;
        v.crop_y = self.crop_y;
        v.crop_w = self.crop_w;
        v.crop_h = self.crop_h;
        c.camera = self.camera.clone();
        c.comments = self.comments.clone();
        c.layers = self.layers.clone();
    }

    /// Whether the working settings still match this scene.
    pub fn matches(&self, c: &StudioConfig) -> bool {
        let mut probe = Scene::capture(&self.name, c);
        probe.id = self.id.clone();
        probe == *self
    }
}

// MARK: - Sound board

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundButton {
    pub id: String,
    pub name: String,
    pub path: String,
    pub volume: f64,
    /// Shortcut such as "Cmd+Shift+1"; empty for none.
    pub hotkey: String,
}

impl Default for SoundButton {
    fn default() -> Self {
        SoundButton { id: uuid::Uuid::new_v4().to_string(), name: "効果音".into(), path: String::new(), volume: 0.8, hotkey: String::new() }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SoundBoardConfig {
    pub sounds: Vec<SoundButton>,
    /// Level of all sound effects (and alert sounds) in the stream.
    pub volume: f64,
    /// Level heard on this Mac.
    pub monitor_volume: f64,
}

impl Default for SoundBoardConfig {
    fn default() -> Self {
        SoundBoardConfig { sounds: Vec::new(), volume: 1.0, monitor_volume: 0.6 }
    }
}

// MARK: - Break screen

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct BreakConfig {
    /// Shown full screen during a break; empty uses the background color.
    pub image_path: String,
    pub text: String,
    pub mute_mic: bool,
    pub hide_camera: bool,
    pub hide_comments: bool,
}

impl Default for BreakConfig {
    fn default() -> Self {
        BreakConfig { image_path: String::new(), text: "休憩中 — すぐに戻ります".into(), mute_mic: true, hide_camera: true, hide_comments: false }
    }
}

// MARK: - Shortcuts

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    ToggleLive,
    ToggleRecording,
    TestComment,
    OpenSettings,
    ToggleBgm,
    MuteMic,
    MuteSystem,
    MuteBgm,
    ToggleBreak,
    ClearSpotlight,
    NextScene,
    PreviousScene,
}

impl Action {
    pub const ALL: [Action; 12] = [
        Action::ToggleLive,
        Action::ToggleRecording,
        Action::MuteMic,
        Action::MuteSystem,
        Action::MuteBgm,
        Action::ToggleBreak,
        Action::ToggleBgm,
        Action::NextScene,
        Action::PreviousScene,
        Action::ClearSpotlight,
        Action::TestComment,
        Action::OpenSettings,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Action::ToggleLive => "配信開始・停止",
            Action::ToggleRecording => "録画開始・停止",
            Action::TestComment => "テストコメント",
            Action::OpenSettings => "設定を開く",
            Action::ToggleBgm => "BGM の再生・一時停止",
            Action::MuteMic => "マイクのミュート",
            Action::MuteSystem => "システム音声のミュート",
            Action::MuteBgm => "BGM のミュート",
            Action::ToggleBreak => "休憩モード",
            Action::ClearSpotlight => "スポットライト解除",
            Action::NextScene => "次のシーン",
            Action::PreviousScene => "前のシーン",
        }
    }
    pub fn default_key(self) -> &'static str {
        match self {
            Action::ToggleLive => "Cmd+Shift+L",
            Action::ToggleRecording => "Cmd+Shift+R",
            Action::TestComment => "Cmd+Shift+T",
            Action::OpenSettings => "Cmd+Comma",
            Action::ToggleBgm => "Alt+Space",
            Action::MuteMic => "Cmd+Shift+M",
            Action::MuteSystem => "",
            Action::MuteBgm => "",
            Action::ToggleBreak => "Cmd+Shift+B",
            Action::ClearSpotlight => "",
            Action::NextScene => "Cmd+Alt+Right",
            Action::PreviousScene => "Cmd+Alt+Left",
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ShortcutConfig {
    /// Action → key combination ("Cmd+Shift+L"); a missing action uses its default, "" disables it.
    pub keys: std::collections::BTreeMap<String, String>,
    /// Also react while another app is in front (system-wide hot keys).
    pub global: bool,
}

impl Default for ShortcutConfig {
    fn default() -> Self {
        ShortcutConfig { keys: Default::default(), global: false }
    }
}

impl ShortcutConfig {
    fn name(a: Action) -> String {
        serde_json::to_value(a).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
    }
    pub fn key(&self, a: Action) -> String {
        self.keys.get(&Self::name(a)).cloned().unwrap_or_else(|| a.default_key().to_string())
    }
    pub fn set(&mut self, a: Action, key: &str) {
        if key == a.default_key() {
            self.keys.remove(&Self::name(a));
        } else {
            self.keys.insert(Self::name(a), key.to_string());
        }
    }
}

#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StudioConfig {
    pub destinations: Destinations,
    pub video: VideoConfig,
    pub audio: AudioConfig,
    pub camera: CameraOverlayConfig,
    pub comments: CommentOverlayConfig,
    pub chat: ChatConfig,
    pub recording: RecordingConfig,
    pub bgm: BgmConfig,
    pub ffmpeg_path: String,
    pub reconnect: ReconnectConfig,
    pub layers: Vec<LayerConfig>,
    pub scenes: Vec<Scene>,
    /// ID of the scene last switched to.
    pub active_scene: String,
    /// Cross-fade between scenes, in seconds (0 = cut).
    pub scene_fade: f64,
    pub chat_filter: ChatFilterConfig,
    pub alerts: AlertsConfig,
    pub sound_board: SoundBoardConfig,
    pub break_screen: BreakConfig,
    pub shortcuts: ShortcutConfig,
}

impl StudioConfig {
    pub fn path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("BroadC4ster")
            .join("config.json")
    }

    /// Loads the saved settings; unknown or missing keys fall back to defaults.
    pub fn load() -> Self {
        std::fs::read(Self::path())
            .ok()
            .and_then(|d| serde_json::from_slice(&d).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?)?;
        std::fs::rename(tmp, path)
    }
}

/// Secrets kept in the keychain, mirrored in memory while the app runs.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Secrets {
    pub stream_keys: [String; 3],
    pub youtube_api_key: String,
    /// Keys of custom destinations, by destination ID.
    pub custom_keys: std::collections::BTreeMap<String, String>,
    /// OAuth client secrets (YouTube, Kick); Twitch needs none.
    pub youtube_client_secret: String,
    pub kick_client_secret: String,
}

impl Secrets {
    fn index(p: Platform) -> usize {
        Platform::ALL.iter().position(|q| *q == p).unwrap_or(0)
    }
    pub fn stream_key(&self, p: Platform) -> &str {
        &self.stream_keys[Self::index(p)]
    }
    pub fn stream_key_mut(&mut self, p: Platform) -> &mut String {
        &mut self.stream_keys[Self::index(p)]
    }

    pub fn custom_key(&self, id: &str) -> &str {
        self.custom_keys.get(id).map(String::as_str).unwrap_or("")
    }

    pub fn load(config: &StudioConfig) -> Self {
        let mut s = Secrets::default();
        for p in Platform::ALL {
            *s.stream_key_mut(p) = crate::keychain::get(&format!("streamkey.{}", p.key())).unwrap_or_default();
        }
        s.youtube_api_key = crate::keychain::get("youtube.apikey").unwrap_or_default();
        for d in &config.destinations.custom {
            if let Some(k) = crate::keychain::get(&d.keychain_account()) {
                s.custom_keys.insert(d.id.clone(), k);
            }
        }
        s.youtube_client_secret = crate::keychain::get("oauth.youtube.secret").unwrap_or_default();
        s.kick_client_secret = crate::keychain::get("oauth.kick.secret").unwrap_or_default();
        s
    }

    /// Writes only the entries that differ from `old`.
    pub fn save_changes(&self, old: &Secrets) {
        for p in Platform::ALL {
            if self.stream_key(p) != old.stream_key(p) {
                crate::keychain::set(&format!("streamkey.{}", p.key()), self.stream_key(p));
            }
        }
        if self.youtube_api_key != old.youtube_api_key {
            crate::keychain::set("youtube.apikey", &self.youtube_api_key);
        }
        for (id, key) in &self.custom_keys {
            if old.custom_keys.get(id) != Some(key) {
                crate::keychain::set(&format!("streamkey.custom.{id}"), key);
            }
        }
        for id in old.custom_keys.keys().filter(|id| !self.custom_keys.contains_key(*id)) {
            crate::keychain::set(&format!("streamkey.custom.{id}"), "");
        }
        if self.youtube_client_secret != old.youtube_client_secret {
            crate::keychain::set("oauth.youtube.secret", &self.youtube_client_secret);
        }
        if self.kick_client_secret != old.kick_client_secret {
            crate::keychain::set("oauth.kick.secret", &self.kick_client_secret);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_colors() {
        assert_eq!(Rgba::from_hex("#FF0000"), Some(Rgba::rgb(1.0, 0.0, 0.0)));
        assert_eq!(Rgba::from_hex("zz"), None);
    }

    #[test]
    fn custom_destination_urls() {
        let mut d = CustomDestination { server_url: "rtmp://live.example.com/app/".into(), ..Default::default() };
        assert_eq!(d.output_url(" KEY "), "rtmp://live.example.com/app/KEY");
        assert_eq!(d.output_url(""), "rtmp://live.example.com/app/");
        d.server_url = "srt://host:9000?streamid=abc".into();
        assert_eq!(d.output_url("ignored"), "srt://host:9000?streamid=abc");
    }

    #[test]
    fn scenes_round_trip() {
        let mut c = StudioConfig::default();
        c.video.background = BackgroundSource::Image;
        c.camera.size = 0.5;
        let scene = Scene::capture("A", &c);
        assert!(scene.matches(&c));
        let mut other = StudioConfig::default();
        scene.apply_to(&mut other);
        assert_eq!(other.video.background, BackgroundSource::Image);
        assert_eq!(other.camera.size, 0.5);
        assert!(scene.matches(&other));
        other.camera.size = 0.3;
        assert!(!scene.matches(&other));
    }

    #[test]
    fn shortcut_defaults_and_overrides() {
        let mut s = ShortcutConfig::default();
        assert_eq!(s.key(Action::ToggleLive), "Cmd+Shift+L");
        s.set(Action::ToggleLive, "Cmd+L");
        assert_eq!(s.key(Action::ToggleLive), "Cmd+L");
        s.set(Action::ToggleLive, "Cmd+Shift+L");
        assert!(s.keys.is_empty());
        s.set(Action::MuteMic, "");
        assert_eq!(s.key(Action::MuteMic), "");
    }

    #[test]
    fn crop_is_clamped() {
        let v = VideoConfig { crop_enabled: true, crop_x: 0.5, crop_y: -1.0, crop_w: 0.9, crop_h: 0.0, ..Default::default() };
        assert_eq!(v.crop_rect(), Some([0.5, 0.0, 0.5, 0.01]));
    }

    #[test]
    fn partial_config_uses_defaults() {
        let c: StudioConfig = serde_json::from_str(r#"{"video":{"fps":60}}"#).unwrap();
        assert_eq!(c.video.fps, 60);
        assert_eq!(c.video.width, 1920);
        assert_eq!(c.destinations.twitch.server_url, Platform::Twitch.default_server());
    }
}
