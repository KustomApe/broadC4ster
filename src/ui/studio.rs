//! Control tabs for scenes, overlay layers and the sound board, plus the break screen settings.

use super::controls::{color_button, image_field, slider};
use super::{App, KeyTarget, keys};
use crate::config::{LayerConfig, LayerKind, Rgba, SoundButton};
use eframe::egui::{self, Color32, RichText};

#[derive(Default)]
pub struct StudioView {
    new_scene_name: String,
    selected_layer: Option<String>,
    renaming: Option<String>,
}

impl App {
    pub fn studio_select_layer(&mut self, id: &str) {
        self.studio.selected_layer = Some(id.to_string());
    }

    pub fn selected_layer(&self) -> Option<String> {
        self.studio.selected_layer.clone()
    }
}

fn percent(v: f64) -> String {
    format!("{}%", (v * 100.0).round() as i64)
}

pub fn scenes_tab(app: &mut App, ui: &mut egui::Ui) {
    ui.label(
        RichText::new("今の背景・画面の範囲・カメラ・コメント表示・レイヤーをシーンとして保存し、ワンクリック（⌘1〜⌘9）で切り替えます。")
            .small()
            .weak(),
    );
    ui.add_space(4.0);
    let mut switch = None;
    let mut remove = None;
    let mut update = None;
    let mut swap = None;
    let n = app.config.scenes.len();
    for (i, sc) in app.config.scenes.iter_mut().enumerate() {
        let active = sc.id == app.config.active_scene;
        ui.horizontal(|ui| {
            let key = if i < 9 { format!("⌘{}", i + 1) } else { "  ".into() };
            ui.label(RichText::new(key).monospace().weak());
            if app.studio.renaming.as_deref() == Some(sc.id.as_str()) {
                let r = ui.add(egui::TextEdit::singleline(&mut sc.name).desired_width(160.0));
                if r.lost_focus() {
                    app.studio.renaming = None;
                }
                r.request_focus();
            } else {
                let text = if active { RichText::new(format!("● {}", sc.name)).strong().color(Color32::from_rgb(90, 200, 255)) } else { RichText::new(&sc.name) };
                let b = ui.add(egui::Button::new(text).min_size(egui::vec2(160.0, 22.0)));
                if b.clicked() {
                    switch = Some(i);
                }
                if b.double_clicked() {
                    app.studio.renaming = Some(sc.id.clone());
                }
            }
            if ui.small_button("上書き").on_hover_text("今の状態でこのシーンを更新").clicked() {
                update = Some(i);
            }
            if ui.small_button("名前").clicked() {
                app.studio.renaming = Some(sc.id.clone());
            }
            if i > 0 && ui.small_button("↑").clicked() {
                swap = Some((i, i - 1));
            }
            if i + 1 < n && ui.small_button("↓").clicked() {
                swap = Some((i, i + 1));
            }
            if ui.small_button("削除").clicked() {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = switch {
        app.switch_scene(i);
    }
    if let Some(i) = update {
        let c = app.config.clone();
        app.config.scenes[i].update_from(&c);
        app.config.active_scene = app.config.scenes[i].id.clone();
    }
    if let Some((a, b)) = swap {
        app.config.scenes.swap(a, b);
    }
    if let Some(i) = remove {
        app.config.scenes.remove(i);
    }
    if let Some(active) = app.config.scenes.iter().find(|s| s.id == app.config.active_scene) {
        if !active.matches(&app.config) {
            ui.label(RichText::new(format!("「{}」から変更があります（「上書き」で保存）", active.name)).small().color(Color32::from_rgb(230, 180, 60)));
        }
    }
    ui.horizontal(|ui| {
        let hint = format!("シーン {}", app.config.scenes.len() + 1);
        ui.add(egui::TextEdit::singleline(&mut app.studio.new_scene_name).hint_text(&hint).desired_width(160.0));
        if ui.button("＋ 今の状態をシーンとして保存").clicked() {
            let name = if app.studio.new_scene_name.trim().is_empty() { hint } else { app.studio.new_scene_name.trim().to_string() };
            app.save_scene(&name);
            app.studio.new_scene_name.clear();
        }
    });
    ui.add_space(6.0);
    controls_fade(app, ui);
    ui.separator();
    break_section(app, ui);
}

fn controls_fade(app: &mut App, ui: &mut egui::Ui) {
    super::controls::stepped(ui, "切り替え", &mut app.config.scene_fade, 0.0..=2.0, 0.1, |v| {
        if v <= 0.0 { "すぐ切り替え".into() } else { format!("{v:.1} 秒でフェード") }
    });
}

fn break_section(app: &mut App, ui: &mut egui::Ui) {
    let on = app.engine.break_active;
    ui.horizontal(|ui| {
        ui.label(RichText::new("休憩モード").strong());
        let label = if on { RichText::new("■ 休憩を終える").color(Color32::WHITE) } else { RichText::new("☕ 休憩を始める") };
        let mut b = egui::Button::new(label);
        if on {
            b = b.fill(Color32::from_rgb(160, 110, 30));
        }
        if ui.add(b).on_hover_text(keys::display(&app.config.shortcuts.key(crate::config::Action::ToggleBreak))).clicked() {
            app.engine.toggle_break();
        }
    });
    let b = &mut app.config.break_screen;
    image_field(ui, "休憩画像", &mut b.image_path);
    ui.horizontal(|ui| {
        ui.add_sized([96.0, 18.0], egui::Label::new("文字"));
        ui.add(egui::TextEdit::singleline(&mut b.text).hint_text("休憩中 — すぐに戻ります").desired_width(280.0));
    });
    ui.checkbox(&mut b.mute_mic, "マイクをミュートする");
    ui.checkbox(&mut b.hide_camera, "カメラを隠す");
    ui.checkbox(&mut b.hide_comments, "コメントを隠す");
}

pub fn layers_tab(app: &mut App, ui: &mut egui::Ui) {
    ui.label(RichText::new("ロゴ・お知らせ・時計などを重ねます。プレビュー上でドラッグして移動、右下の角で大きさを変えられます。").small().weak());
    ui.label(RichText::new("文字では {time}（時刻）{date}（日付）{elapsed}（配信の経過時間）が使えます。").small().weak());
    ui.horizontal(|ui| {
        if ui.button("＋ 画像").clicked() {
            if let Some(p) = rfd::FileDialog::new().add_filter("画像", &["png", "jpg", "jpeg", "webp", "gif"]).pick_file() {
                let name = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "画像".into());
                let l = LayerConfig { kind: LayerKind::Image, name, image_path: p.to_string_lossy().into_owned(), x: 0.78, y: 0.04, width: 0.18, ..Default::default() };
                app.studio.selected_layer = Some(l.id.clone());
                app.config.layers.push(l);
            }
        }
        if ui.button("＋ 文字").clicked() {
            let l = LayerConfig { kind: LayerKind::Text, name: "文字".into(), text: "テキスト".into(), x: 0.04, y: 0.04, width: 0.4, ..Default::default() };
            app.studio.selected_layer = Some(l.id.clone());
            app.config.layers.push(l);
        }
        if ui.button("＋ 時計").clicked() {
            let l = LayerConfig { kind: LayerKind::Text, name: "時計".into(), text: "{time}".into(), x: 0.86, y: 0.03, width: 0.12, font_size: 40.0, ..Default::default() };
            app.studio.selected_layer = Some(l.id.clone());
            app.config.layers.push(l);
        }
        if ui.button("＋ テロップ").clicked() {
            let l = LayerConfig {
                kind: LayerKind::Text,
                name: "テロップ".into(),
                text: "お知らせをここに入力".into(),
                x: 0.0,
                y: 0.93,
                width: 1.0,
                scroll: true,
                background: Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.6 },
                ..Default::default()
            };
            app.studio.selected_layer = Some(l.id.clone());
            app.config.layers.push(l);
        }
    });
    ui.add_space(4.0);
    let mut remove = None;
    let mut swap = None;
    let n = app.config.layers.len();
    for (i, l) in app.config.layers.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.checkbox(&mut l.visible, "").on_hover_text("表示");
            let icon = if l.kind == LayerKind::Image { "🖼" } else if l.scroll { "📜" } else { "🔤" };
            let sel = app.studio.selected_layer.as_deref() == Some(l.id.as_str());
            if ui.selectable_label(sel, format!("{icon} {}", l.name)).clicked() {
                app.studio.selected_layer = if sel { None } else { Some(l.id.clone()) };
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("削除").clicked() {
                    remove = Some(i);
                }
                if i + 1 < n && ui.small_button("↓").on_hover_text("後ろへ").clicked() {
                    swap = Some((i, i + 1));
                }
                if i > 0 && ui.small_button("↑").on_hover_text("前へ").clicked() {
                    swap = Some((i, i - 1));
                }
            });
        });
    }
    if let Some((a, b)) = swap {
        app.config.layers.swap(a, b);
    }
    if let Some(i) = remove {
        app.config.layers.remove(i);
    }
    let Some(id) = app.studio.selected_layer.clone() else { return };
    let Some(l) = app.config.layers.iter_mut().find(|l| l.id == id) else { return };
    ui.separator();
    ui.horizontal(|ui| {
        ui.add_sized([96.0, 18.0], egui::Label::new("名前"));
        ui.text_edit_singleline(&mut l.name);
    });
    match l.kind {
        LayerKind::Image => image_field(ui, "画像", &mut l.image_path),
        LayerKind::Text => {
            ui.horizontal(|ui| {
                ui.add_sized([96.0, 18.0], egui::Label::new("文字"));
                ui.add(egui::TextEdit::multiline(&mut l.text).desired_rows(2).desired_width(300.0));
            });
            slider(ui, "文字の大きさ", &mut l.font_size, 12.0..=160.0, |v| format!("{v:.0}pt"));
            ui.horizontal(|ui| {
                ui.add_sized([96.0, 18.0], egui::Label::new("色"));
                color_button(ui, &mut l.text_color);
                ui.label("背景");
                let mut has_bg = l.background.a > 0.0;
                if ui.checkbox(&mut has_bg, "").changed() {
                    l.background.a = if has_bg { 0.6 } else { 0.0 };
                }
                if has_bg {
                    let a = l.background.a;
                    color_button(ui, &mut l.background);
                    l.background.a = a;
                }
                ui.checkbox(&mut l.bold, "太字");
            });
            if l.background.a > 0.0 {
                slider(ui, "背景の濃さ", &mut l.background.a, 0.05..=1.0, percent);
            }
            ui.checkbox(&mut l.scroll, "右から左へ流す（テロップ）");
            if l.scroll {
                slider(ui, "速さ", &mut l.scroll_speed, 20.0..=600.0, |v| format!("{v:.0}px/秒"));
            }
        }
    }
    slider(ui, "幅", &mut l.width, 0.02..=1.0, percent);
    slider(ui, "不透明度", &mut l.opacity, 0.05..=1.0, percent);
    slider(ui, "横の位置", &mut l.x, 0.0..=1.0, percent);
    slider(ui, "縦の位置", &mut l.y, 0.0..=1.0, percent);
}

pub fn sounds_tab(app: &mut App, ui: &mut egui::Ui) {
    ui.label(RichText::new("ボタンで効果音を鳴らします。配信と、モニター（自分のスピーカー）の両方で鳴ります。").small().weak());
    let sb = &mut app.config.sound_board;
    slider(ui, "配信の音量", &mut sb.volume, 0.0..=2.0, percent);
    slider(ui, "モニター音量", &mut sb.monitor_volume, 0.0..=1.5, percent);
    ui.add_space(4.0);

    // The pad: big buttons, several per row.
    let mut play = None;
    ui.horizontal_wrapped(|ui| {
        for (i, b) in app.config.sound_board.sounds.iter().enumerate() {
            let hk = if b.hotkey.is_empty() { String::new() } else { format!("\n{}", keys::display(&b.hotkey)) };
            let text = RichText::new(format!("{}{hk}", b.name)).strong();
            let enabled = !b.path.is_empty();
            if ui.add_enabled(enabled, egui::Button::new(text).min_size(egui::vec2(110.0, 48.0))).on_hover_text(&b.path).clicked() {
                play = Some(i);
            }
        }
    });
    if let Some(i) = play {
        app.play_sound(i);
    }
    ui.horizontal(|ui| {
        if ui.button("＋ 効果音を追加…").clicked() {
            if let Some(files) = rfd::FileDialog::new().add_filter("音声", &["mp3", "wav", "m4a", "aac", "flac", "ogg", "aiff"]).pick_files() {
                for p in files {
                    let name = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "効果音".into());
                    app.config.sound_board.sounds.push(SoundButton { name, path: p.to_string_lossy().into_owned(), ..Default::default() });
                }
            }
        }
        if app.engine.sounds.is_playing() && ui.button("■ すべて止める").clicked() {
            app.engine.sounds.stop_all();
        }
    });
    ui.separator();
    let mut remove = None;
    let capturing = app.capturing_key;
    let mut capture = None;
    let mut clear_cache = false;
    for (i, b) in app.config.sound_board.sounds.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut b.name).desired_width(110.0));
            ui.spacing_mut().slider_width = 90.0;
            ui.add(egui::Slider::new(&mut b.volume, 0.0..=2.0).show_value(false)).on_hover_text(percent(b.volume));
            let waiting = capturing == Some(KeyTarget::Sound(i));
            let key_label = if waiting { "キーを押す…".to_string() } else { keys::display(&b.hotkey) };
            if ui.button(key_label).on_hover_text("ショートカットを設定（Esc で解除）").clicked() {
                capture = Some(KeyTarget::Sound(i));
            }
            if ui.small_button("ファイル").clicked() {
                if let Some(p) = rfd::FileDialog::new().add_filter("音声", &["mp3", "wav", "m4a", "aac", "flac", "ogg", "aiff"]).pick_file() {
                    b.path = p.to_string_lossy().into_owned();
                    clear_cache = true;
                }
            }
            if ui.small_button("削除").clicked() {
                remove = Some(i);
            }
        });
    }
    if clear_cache {
        app.engine.sounds.clear_cache();
    }
    if let Some(t) = capture {
        app.capturing_key = Some(t);
    }
    if let Some(i) = remove {
        app.config.sound_board.sounds.remove(i);
        app.capturing_key = None;
    }
}

/// Applies a recorded key combination to the action or sound button waiting for it.
pub fn finish_capture(app: &mut App, ctx: &egui::Context) {
    let Some(target) = app.capturing_key else { return };
    let Some(combo) = keys::capture(ctx) else { return };
    match target {
        KeyTarget::Action(a) => app.config.shortcuts.set(a, &combo),
        KeyTarget::Sound(i) => {
            if let Some(b) = app.config.sound_board.sounds.get_mut(i) {
                b.hotkey = combo;
            }
        }
    }
    app.capturing_key = None;
}
