//! egui front end: preview, control tabs, chat panel and the settings window.

mod actions;
mod chat_panel;
mod controls;
mod health;
pub mod keys;
mod studio;
mod preview;
mod settings;

use crate::chat::ChatHub;
use crate::config::{Action, Platform, Secrets, StudioConfig};
use crate::engine::Engine;
use crate::streamer::{SinkKind, SinkState};
use eframe::egui::{self, Color32, RichText};
use std::time::{Duration, Instant};

pub struct App {
    pub config: StudioConfig,
    pub secrets: Secrets,
    pub engine: Engine,
    pub chat: ChatHub,
    saved_config: StudioConfig,
    saved_secrets: Secrets,
    last_change: Instant,
    preview: preview::Preview,
    show_settings: bool,
    show_health: bool,
    settings_tab: settings::Tab,
    control_tab: controls::Tab,
    chat_view: chat_panel::ChatView,
    bgm_view: controls::BgmView,
    confirm_quit: bool,
    allow_close: bool,
    /// The action (or sound button) whose shortcut is being recorded in settings.
    pub capturing_key: Option<KeyTarget>,
    global_registered: Vec<String>,
    global_ids: Vec<u32>,
    /// Hot keys macOS refused (taken by another app).
    pub global_failed: Vec<String>,
    studio: studio::StudioView,
}

/// What a recorded key combination goes to.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum KeyTarget {
    Action(Action),
    Sound(usize),
}

/// Uses a system font with Japanese glyphs for the whole UI.
fn install_fonts(ctx: &egui::Context) {
    let candidates = [
        "/System/Library/Fonts/ヒラギノ角ゴシック W4.ttc",
        "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/Library/Fonts/Arial Unicode.ttf",
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
    ];
    let mut fonts = egui::FontDefinitions::default();
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert("jp".into(), egui::FontData::from_owned(bytes).into());
            for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts.families.entry(fam).or_default().push("jp".into());
            }
            break;
        }
    }
    ctx.set_fonts(fonts);
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_fonts(&cc.egui_ctx);
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        let ctx = cc.egui_ctx.clone();
        let wake = move || ctx.request_repaint();
        let config = StudioConfig::load();
        let secrets = Secrets::load(&config);
        let mut engine = Engine::new(wake.clone());
        engine.refresh_devices(&config);
        let mut chat = ChatHub::new(wake);
        if config.chat.auto_connect {
            chat.connect(&config.chat, &secrets.youtube_api_key);
        }
        App {
            saved_config: config.clone(),
            saved_secrets: secrets.clone(),
            config,
            secrets,
            engine,
            chat,
            last_change: Instant::now(),
            preview: preview::Preview::default(),
            show_settings: false,
            show_health: false,
            settings_tab: settings::Tab::Destinations,
            control_tab: controls::Tab::Scene,
            chat_view: chat_panel::ChatView::default(),
            bgm_view: controls::BgmView::default(),
            confirm_quit: false,
            allow_close: false,
            capturing_key: None,
            global_registered: Vec::new(),
            global_ids: Vec::new(),
            global_failed: Vec::new(),
            studio: studio::StudioView::default(),
        }
    }

    pub fn oauth_clients(&self) -> crate::chat::oauth::Clients {
        let c = &self.config.chat;
        crate::chat::oauth::Clients {
            twitch_id: c.twitch_client_id.trim().to_string(),
            youtube_id: c.youtube_client_id.trim().to_string(),
            youtube_secret: self.secrets.youtube_client_secret.trim().to_string(),
            kick_id: c.kick_client_id.trim().to_string(),
            kick_secret: self.secrets.kick_client_secret.trim().to_string(),
        }
    }

    pub fn spotlight(&mut self, m: Option<crate::chat::ChatMessage>) {
        self.chat.set_spotlight(m, self.config.comments.spotlight_duration);
    }

    fn persist(&mut self, force: bool) {
        let changed = self.config != self.saved_config || self.secrets != self.saved_secrets;
        if !changed {
            self.last_change = Instant::now();
            return;
        }
        if force || self.last_change.elapsed() > Duration::from_millis(500) {
            if self.config != self.saved_config {
                if let Err(e) = self.config.save() {
                    self.engine.last_error = Some(format!("設定を保存できません: {e}"));
                }
                self.saved_config = self.config.clone();
            }
            if self.secrets != self.saved_secrets {
                self.secrets.save_changes(&self.saved_secrets);
                self.saved_secrets = self.secrets.clone();
            }
        }
    }

    /// Mute buttons for each sound source and the break-mode switch.
    fn audio_toggles(&mut self, ui: &mut egui::Ui) {
        use crate::capture::audio::Channel;
        for (ch, icon, name, action) in [
            (Channel::Mic, "🎤", "マイク", Action::MuteMic),
            (Channel::System, "🔊", "システム音声", Action::MuteSystem),
            (Channel::Bgm, "🎵", "BGM", Action::MuteBgm),
        ] {
            let muted = self.engine.is_muted(ch);
            let text = if muted { RichText::new(format!("{icon}✕")).color(Color32::from_rgb(255, 90, 90)).strong() } else { RichText::new(icon) };
            let key = keys::display(&self.config.shortcuts.key(action));
            let tip = if muted { format!("{name}: ミュート中（クリックで解除） {key}") } else { format!("{name}をミュート {key}") };
            if ui.add(egui::Button::new(text).selected(muted)).on_hover_text(tip).clicked() {
                self.engine.toggle_mute(ch);
            }
        }
        let on = self.engine.break_active;
        let text = if on { RichText::new("☕ 休憩中").color(Color32::WHITE).strong() } else { RichText::new("☕") };
        let mut b = egui::Button::new(text);
        if on {
            b = b.fill(Color32::from_rgb(160, 110, 30));
        }
        let key = keys::display(&self.config.shortcuts.key(Action::ToggleBreak));
        if ui.add(b).on_hover_text(format!("休憩モード（休憩画面・マイクのミュート） {key}")).clicked() {
            self.engine.toggle_break();
        }
    }

    fn scene_picker(&mut self, ui: &mut egui::Ui) {
        if self.config.scenes.is_empty() {
            return;
        }
        let current = self.config.scenes.iter().find(|s| s.id == self.config.active_scene).map(|s| s.name.clone()).unwrap_or_else(|| "シーン".into());
        let mut pick = None;
        egui::ComboBox::from_id_salt("toolbar_scene").selected_text(format!("🎬 {current}")).width(120.0).show_ui(ui, |ui| {
            for (i, s) in self.config.scenes.iter().enumerate() {
                let key = if i < 9 { format!("  ⌘{}", i + 1) } else { String::new() };
                if ui.selectable_label(s.id == self.config.active_scene, format!("{}{key}", s.name)).clicked() {
                    pick = Some(i);
                }
            }
        });
        if let Some(i) = pick {
            self.switch_scene(i);
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let live = self.engine.is_live;
            let (label, fill) = if live { ("■ 配信停止", Color32::from_rgb(200, 40, 40)) } else { ("● 配信開始", Color32::from_rgb(40, 110, 220)) };
            if ui
                .add(egui::Button::new(RichText::new(label).strong().color(Color32::WHITE)).fill(fill).min_size(egui::vec2(110.0, 28.0)))
                .on_hover_text(keys::display(&self.config.shortcuts.key(Action::ToggleLive)))
                .clicked()
            {
                self.engine.toggle_live(&self.config, &self.secrets);
            }
            let recording = self.engine.is_recording();
            let (rlabel, rfill) = if recording { ("■ 録画停止", Color32::from_rgb(200, 110, 20)) } else { ("◉ 録画", Color32::from_gray(60)) };
            if ui
                .add(egui::Button::new(RichText::new(rlabel).strong().color(Color32::WHITE)).fill(rfill).min_size(egui::vec2(84.0, 28.0)))
                .on_hover_text(format!("配信とは別に録画を開始・停止 ({})", keys::display(&self.config.shortcuts.key(Action::ToggleRecording))))
                .clicked()
            {
                self.engine.toggle_recording(&self.config);
            }
            ui.separator();
            if let Some(since) = self.engine.live_since {
                ui.label(RichText::new(format!("● LIVE {}", clock(since.elapsed().as_secs()))).monospace().strong().color(Color32::from_rgb(255, 70, 70)));
            }
            if let Some(r) = &self.engine.recording {
                ui.label(RichText::new(format!("◉ REC {}", clock(r.since.elapsed().as_secs()))).monospace().strong().color(Color32::from_rgb(255, 150, 0)))
                    .on_hover_text(&r.path);
            }
            ui.separator();
            self.audio_toggles(ui);
            self.scene_picker(ui);
            self.destination_badges(ui);
            if self.engine.is_busy() && !self.engine.stats.is_empty() {
                ui.label(RichText::new(compact_stats(&self.engine.stats)).small().monospace().weak());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("⚙ 設定").on_hover_text(keys::display(&self.config.shortcuts.key(Action::OpenSettings))).clicked() {
                    self.show_settings = !self.show_settings;
                }
                let warn = self.engine.health.warnings.len();
                let health_label = if warn > 0 { RichText::new(format!("⚠ 状態 {warn}")).color(Color32::from_rgb(255, 170, 40)) } else { RichText::new("📊 状態") };
                if ui.button(health_label).on_hover_text("ビットレート・フレーム落ち・CPU").clicked() {
                    self.show_health = !self.show_health;
                }
                ui.menu_button("配信", |ui| {
                    if ui.button(if live { "配信停止" } else { "配信開始" }).clicked() {
                        self.engine.toggle_live(&self.config, &self.secrets);
                        ui.close();
                    }
                    if ui.button(if recording { "録画停止" } else { "録画開始" }).clicked() {
                        self.engine.toggle_recording(&self.config);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("チャット接続").clicked() {
                        self.chat.connect(&self.config.chat, &self.secrets.youtube_api_key);
                        ui.close();
                    }
                    if ui.button("チャット切断").clicked() {
                        self.chat.disconnect_all();
                        ui.close();
                    }
                    if ui.button(format!("テストコメントを追加 ({})", self.config.shortcuts.key(Action::TestComment))).clicked() {
                        self.chat.add_test_message();
                        ui.close();
                    }
                    if ui.button("スポットライト解除").clicked() {
                        self.spotlight(None);
                        ui.close();
                    }
                });
            });
        });
    }

    /// One badge per destination: while live, its connection state (click to reconnect).
    fn destination_badges(&mut self, ui: &mut egui::Ui) {
        let badge = |ui: &mut egui::Ui, text: &str, bg: Color32, fg: Color32| {
            egui::Frame::new()
                .fill(bg)
                .corner_radius(10.0)
                .inner_margin(egui::Margin::symmetric(8, 2))
                .show(ui, |ui| ui.label(RichText::new(text).small().strong().color(fg)))
                .response
        };
        if self.engine.is_live {
            let mut reconnect = None;
            for s in self.engine.sinks.iter().filter(|s| s.kind == SinkKind::Destination) {
                let brand = s.color.egui();
                let dark = brand.r() as u32 + brand.g() as u32 + brand.b() as u32 > 450;
                let (text, bg, fg) = match &s.state {
                    SinkState::Live => (s.label.clone(), brand.gamma_multiply(0.9), if dark { Color32::BLACK } else { Color32::WHITE }),
                    SinkState::Starting => (format!("{} 接続中…", s.label), brand.gamma_multiply(0.4), Color32::WHITE),
                    SinkState::Reconnecting { attempt, max, .. } => {
                        (format!("{} 再接続 {attempt}/{max}", s.label), Color32::from_rgb(170, 120, 20), Color32::WHITE)
                    }
                    SinkState::Failed => (format!("{} ✖", s.label), Color32::from_rgb(150, 40, 40), Color32::WHITE),
                    SinkState::Stopped => (s.label.clone(), Color32::from_gray(50), Color32::GRAY),
                };
                let mut tip = match &s.state {
                    SinkState::Live => "送信中".to_string(),
                    SinkState::Starting => "接続中".to_string(),
                    SinkState::Reconnecting { at, .. } => {
                        format!("あと {} 秒で再接続します", at.saturating_duration_since(Instant::now()).as_secs() + 1)
                    }
                    SinkState::Failed => "接続できませんでした".to_string(),
                    SinkState::Stopped => "停止".to_string(),
                };
                if let Some(st) = &s.stats {
                    tip.push_str(&format!("\n{:.0} kbps 送信", st.bitrate_kbps));
                }
                if let Some(e) = &s.error {
                    tip.push_str(&format!("\n\n{e}"));
                }
                tip.push_str("\n\nクリックで今すぐ再接続");
                if badge(ui, &text, bg, fg).interact(egui::Sense::click()).on_hover_text(tip).clicked() {
                    reconnect = Some(s.id);
                }
            }
            if let Some(id) = reconnect {
                self.engine.reconnect(id);
            }
        } else {
            for p in Platform::ALL {
                let on = self.config.destinations.get(p).enabled;
                let (bg, fg) = if on {
                    (p.brand_color().egui().gamma_multiply(0.4), if p.on_brand_is_dark() { Color32::BLACK } else { Color32::WHITE })
                } else {
                    (Color32::from_gray(50), Color32::GRAY)
                };
                badge(ui, p.display_name(), bg, fg).on_hover_text(if on { "配信先として有効" } else { "無効（設定 → 配信先）" });
            }
            for d in &self.config.destinations.custom {
                let (bg, fg) = if d.enabled { (Color32::from_rgb(70, 80, 100), Color32::WHITE) } else { (Color32::from_gray(50), Color32::GRAY) };
                let name = if d.name.trim().is_empty() { "カスタム" } else { d.name.trim() };
                badge(ui, name, bg, fg).on_hover_text(if d.enabled { "カスタム配信先として有効" } else { "無効（設定 → 配信先）" });
            }
        }
    }

    fn error_banner(&mut self, ui: &mut egui::Ui) {
        if let Some(n) = &self.engine.notice {
            let (text, path) = (n.text.clone(), n.path.clone());
            egui::Frame::new().fill(Color32::from_rgb(28, 70, 40)).inner_margin(8).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("✔").color(Color32::from_rgb(120, 230, 140)));
                    ui.label(&text);
                    if let Some(p) = &path {
                        ui.label(RichText::new(p).small().weak());
                        if ui.small_button("Finder で表示").clicked() {
                            let _ = std::process::Command::new("open").args(["-R", p]).spawn();
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                        if ui.small_button("✕").clicked() {
                            self.engine.notice = None;
                        }
                    });
                });
            });
        }
        // Destinations reconnecting or given up on, with a button to try again now.
        let mut reconnect = None;
        let troubled: Vec<_> = self
            .engine
            .sinks
            .iter()
            .filter(|s| s.kind == SinkKind::Destination && (s.error.is_some() || matches!(s.state, SinkState::Reconnecting { .. } | SinkState::Failed)))
            .map(|s| (s.id, s.label.clone(), s.state.clone(), s.error.clone()))
            .collect();
        if !troubled.is_empty() {
            egui::Frame::new().fill(Color32::from_rgb(80, 60, 20)).inner_margin(8).show(ui, |ui| {
                for (id, label, state, error) in &troubled {
                    ui.horizontal(|ui| {
                        let status = match state {
                            SinkState::Reconnecting { attempt, max, at } => format!(
                                "再接続を待っています（{attempt}/{max} 回目、あと {} 秒）",
                                at.saturating_duration_since(Instant::now()).as_secs() + 1
                            ),
                            SinkState::Failed => "接続できませんでした".into(),
                            SinkState::Starting => "接続中…".into(),
                            SinkState::Live => "送信中".into(),
                            SinkState::Stopped => "停止".into(),
                        };
                        ui.label(RichText::new(format!("⚠ {label}: {status}")).strong());
                        if ui.small_button("今すぐ再接続").clicked() {
                            reconnect = Some(*id);
                        }
                    });
                    if let Some(e) = error {
                        ui.add(egui::Label::new(RichText::new(e).small()).wrap().selectable(true));
                    }
                }
                if self.engine.sinks.iter().any(|s| s.kind == SinkKind::Destination && s.state == SinkState::Live) {
                    ui.label(RichText::new("ほかの配信先への送信は続いています").small().weak());
                }
            });
        }
        if let Some(id) = reconnect {
            self.engine.reconnect(id);
        }
        let Some(err) = self.engine.last_error.clone() else { return };
        egui::Frame::new().fill(Color32::from_rgb(90, 30, 30)).inner_margin(8).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("⚠").color(Color32::YELLOW));
                ui.add(egui::Label::new(err).wrap().selectable(true));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    if ui.small_button("✕").clicked() {
                        self.engine.last_error = None;
                    }
                });
            });
        });
    }

    fn quit_dialog(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && self.engine.is_busy() && !self.allow_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_quit = true;
        }
        if !self.confirm_quit {
            return;
        }
        egui::Modal::new(egui::Id::unique("broadc4ster.quit")).show(ctx, |ui| {
            ui.heading(if self.engine.is_live { "配信中です。終了しますか？" } else { "録画中です。終了しますか？" });
            ui.label("終了すると配信と録画が停止します。録画はそこまでの内容が保存されます。");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("停止して終了").clicked() {
                    self.allow_close = true;
                    self.confirm_quit = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                if ui.button("キャンセル").clicked() {
                    self.confirm_quit = false;
                }
            });
        });
    }
}

pub fn clock(t: u64) -> String {
    format!("{:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
}

pub fn compact_stats(s: &str) -> String {
    let mut parts = Vec::new();
    for key in ["fps", "bitrate", "speed", "drop"] {
        if let Ok(re) = regex::Regex::new(&format!(r"{key}=\s*[^ ]+")) {
            if let Some(m) = re.find(s) {
                parts.push(m.as_str().replace(' ', ""));
            }
        }
    }
    parts.join("  ")
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.chat.set_filter(&self.config.chat_filter);
        self.chat.poll();
        studio::finish_capture(self, &ctx);
        self.shortcuts(&ctx);
        self.engine.tick(&self.config, &self.chat);
        if self.engine.alert_free() {
            if let Some((m, kind)) = self.chat.pop_alert(&self.config.alerts) {
                self.engine.show_alert(&self.config, m, kind);
            }
        }

        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            self.toolbar(ui);
            ui.add_space(4.0);
        });
        egui::Panel::right("chat").resizable(true).default_size(340.0).min_size(280.0).max_size(520.0).show(ui, |ui| {
            chat_panel::show(self, ui);
        });
        egui::Panel::bottom("controls").resizable(true).default_size(270.0).min_size(200.0).show(ui, |ui| {
            controls::show(self, ui);
        });
        egui::CentralPanel::no_frame().show(ui, |ui| {
            self.error_banner(ui);
            preview::show(self, ui);
        });

        if self.show_settings {
            settings::window(self, &ctx);
        }
        if self.show_health {
            health::window(self, &ctx);
        }
        self.quit_dialog(&ctx);
        self.persist(false);
        if self.engine.is_busy() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    fn on_exit(&mut self) {
        self.persist(true);
        self.chat.disconnect_all();
        self.engine.shutdown();
    }
}
