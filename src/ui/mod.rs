//! egui front end: preview, control tabs, chat panel and the settings window.

mod chat_panel;
mod controls;
mod preview;
mod settings;

use crate::chat::ChatHub;
use crate::config::{Platform, Secrets, StudioConfig};
use crate::engine::Engine;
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
    settings_tab: settings::Tab,
    control_tab: controls::Tab,
    chat_view: chat_panel::ChatView,
    bgm_view: controls::BgmView,
    confirm_quit: bool,
    allow_close: bool,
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
        let secrets = Secrets::load();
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
            settings_tab: settings::Tab::Destinations,
            control_tab: controls::Tab::Scene,
            chat_view: chat_panel::ChatView::default(),
            bgm_view: controls::BgmView::default(),
            confirm_quit: false,
            allow_close: false,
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

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let cmd_shift = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        if ctx.input_mut(|i| i.consume_key(cmd_shift, egui::Key::L)) {
            self.engine.toggle_live(&self.config, &self.secrets);
        }
        if ctx.input_mut(|i| i.consume_key(cmd_shift, egui::Key::T)) {
            self.chat.add_test_message();
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Comma)) {
            self.show_settings = !self.show_settings;
        }
        if self.control_tab == controls::Tab::Bgm && ctx.input_mut(|i| i.consume_key(egui::Modifiers::ALT, egui::Key::Space)) {
            self.engine.bgm.toggle();
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let live = self.engine.is_live;
            let (label, fill) = if live { ("■ 配信停止", Color32::from_rgb(200, 40, 40)) } else { ("● 配信開始", Color32::from_rgb(40, 110, 220)) };
            if ui
                .add(egui::Button::new(RichText::new(label).strong().color(Color32::WHITE)).fill(fill).min_size(egui::vec2(110.0, 28.0)))
                .on_hover_text("⇧⌘L")
                .clicked()
            {
                self.engine.toggle_live(&self.config, &self.secrets);
            }
            ui.separator();
            if let Some(since) = self.engine.live_since {
                let t = since.elapsed().as_secs();
                ui.label(
                    RichText::new(format!("● LIVE {:02}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60))
                        .monospace()
                        .strong()
                        .color(Color32::from_rgb(255, 70, 70)),
                );
            }
            for p in Platform::ALL {
                let on = self.config.destinations.get(p).enabled;
                let brand = p.brand_color().egui();
                let (bg, fg) = if on {
                    (brand.gamma_multiply(if live { 0.9 } else { 0.4 }), if p.on_brand_is_dark() { Color32::BLACK } else { Color32::WHITE })
                } else {
                    (Color32::from_gray(50), Color32::GRAY)
                };
                egui::Frame::new().fill(bg).corner_radius(10.0).inner_margin(egui::Margin::symmetric(8, 2)).show(ui, |ui| {
                    ui.label(RichText::new(p.display_name()).small().strong().color(fg));
                })
                .response
                .on_hover_text(if on { "配信先として有効" } else { "無効（設定 → 配信先）" });
            }
            if self.config.recording.enabled {
                ui.label(RichText::new("◉ REC").small().strong().color(Color32::from_rgb(255, 150, 0)));
            }
            if live && !self.engine.stats.is_empty() {
                ui.label(RichText::new(compact_stats(&self.engine.stats)).small().monospace().weak());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("⚙ 設定").on_hover_text("⌘,").clicked() {
                    self.show_settings = !self.show_settings;
                }
                ui.menu_button("配信", |ui| {
                    if ui.button(if live { "配信停止" } else { "配信開始" }).clicked() {
                        self.engine.toggle_live(&self.config, &self.secrets);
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
                    if ui.button("テストコメントを追加 (⇧⌘T)").clicked() {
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

    fn error_banner(&mut self, ui: &mut egui::Ui) {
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
        if ctx.input(|i| i.viewport().close_requested()) && self.engine.is_live && !self.allow_close {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.confirm_quit = true;
        }
        if !self.confirm_quit {
            return;
        }
        egui::Modal::new(egui::Id::unique("broadc4ster.quit")).show(ctx, |ui| {
            ui.heading("配信中です。終了しますか？");
            ui.label("終了すると配信が停止します。");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("配信を停止して終了").clicked() {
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
        self.chat.poll();
        self.shortcuts(&ctx);
        self.engine.tick(&self.config, &self.chat);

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
        self.quit_dialog(&ctx);
        self.persist(false);
        if self.engine.is_live {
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
