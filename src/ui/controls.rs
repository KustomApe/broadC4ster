//! Bottom control tabs: scene, camera bubble, comment overlay, audio.

use super::App;
use crate::config::{BackgroundSource, CameraShape, Rgba};
use eframe::egui::{self, Color32, RichText};

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Scene,
    Camera,
    Comments,
    Audio,
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        for (t, label) in [(Tab::Scene, "シーン"), (Tab::Camera, "カメラ（円抜き）"), (Tab::Comments, "コメント表示"), (Tab::Audio, "音声")] {
            ui.selectable_value(&mut app.control_tab, t, label);
        }
    });
    ui.separator();
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match app.control_tab {
        Tab::Scene => scene(app, ui),
        Tab::Camera => camera(app, ui),
        Tab::Comments => comments(app, ui),
        Tab::Audio => audio(app, ui),
    });
}

pub fn slider(ui: &mut egui::Ui, title: &str, value: &mut f64, range: std::ops::RangeInclusive<f64>, fmt: impl Fn(f64) -> String) {
    ui.horizontal(|ui| {
        ui.add_sized([96.0, 18.0], egui::Label::new(title));
        ui.spacing_mut().slider_width = 200.0;
        ui.add(egui::Slider::new(value, range).show_value(false));
        ui.label(RichText::new(fmt(*value)).monospace().weak());
    });
}

pub fn stepped(ui: &mut egui::Ui, title: &str, value: &mut f64, range: std::ops::RangeInclusive<f64>, step: f64, fmt: impl Fn(f64) -> String) {
    ui.horizontal(|ui| {
        ui.add_sized([96.0, 18.0], egui::Label::new(title));
        ui.spacing_mut().slider_width = 200.0;
        ui.add(egui::Slider::new(value, range).step_by(step).show_value(false));
        ui.label(RichText::new(fmt(*value)).monospace().weak());
    });
}

fn percent(v: f64) -> String {
    format!("{}%", (v * 100.0).round() as i64)
}

pub fn color_button(ui: &mut egui::Ui, c: &mut Rgba) {
    let [r, g, b, _] = c.to_u8();
    let mut rgb = [r, g, b];
    if ui.color_edit_button_srgb(&mut rgb).changed() {
        *c = Rgba::from_u8(rgb);
    }
}

fn scene(app: &mut App, ui: &mut egui::Ui) {
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_max_width(380.0);
            let v = &mut app.config.video;
            egui::ComboBox::from_label("背景").selected_text(v.background.label()).show_ui(ui, |ui| {
                for b in BackgroundSource::ALL {
                    ui.selectable_value(&mut v.background, b, b.label());
                }
            });
            match v.background {
                BackgroundSource::Screen => {
                    let current = app.engine.displays.iter().find(|d| d.id == v.display_id).map(|d| d.name.clone());
                    egui::ComboBox::from_label("ディスプレイ").selected_text(current.unwrap_or_else(|| "メインディスプレイ".into())).show_ui(ui, |ui| {
                        ui.selectable_value(&mut v.display_id, 0, "メインディスプレイ");
                        for d in &app.engine.displays {
                            ui.selectable_value(&mut v.display_id, d.id, &d.name);
                        }
                    });
                    ui.checkbox(&mut v.show_cursor, "マウスカーソルを表示");
                }
                BackgroundSource::Image => {
                    ui.horizontal(|ui| {
                        let name = std::path::Path::new(&v.background_image_path)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "（未選択）".into());
                        ui.label(name);
                        if ui.button("画像を選択…").clicked() {
                            if let Some(p) = rfd::FileDialog::new().add_filter("画像", &["png", "jpg", "jpeg", "webp"]).pick_file() {
                                v.background_image_path = p.to_string_lossy().into_owned();
                            }
                        }
                    });
                    ui.checkbox(&mut v.background_image_fill, "画面いっぱいに表示（はみ出た部分は切り取り）");
                }
                _ => {}
            }
            ui.horizontal(|ui| {
                ui.label("背景色");
                color_button(ui, &mut v.background_color);
            });
        });
        ui.add_space(24.0);
        ui.vertical(|ui| {
            let v = &app.config.video;
            ui.label(RichText::new("出力").strong());
            ui.label(RichText::new(format!("{}×{} / {}fps / {}kbps", v.width, v.height, v.fps, v.bitrate_kbps)).monospace());
            ui.label(RichText::new("解像度・ビットレートは 設定 → 映像 で変更できます").small().weak());
            if ui.button("デバイスを再検出").clicked() {
                let c = app.config.clone();
                app.engine.refresh_devices(&c);
            }
        });
    });
}

const PRESETS: [(&str, f64, f64); 5] = [("↖", 0.13, 0.22), ("↗", 0.87, 0.22), ("↙", 0.13, 0.76), ("↘", 0.87, 0.76), ("中央", 0.5, 0.5)];

fn camera(app: &mut App, ui: &mut egui::Ui) {
    let cameras = app.engine.cameras.clone();
    let cam = &mut app.config.camera;
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_max_width(380.0);
            ui.checkbox(&mut cam.enabled, "カメラを表示");
            let label = if cam.device.is_empty() { "デフォルト".to_string() } else { cam.device.clone() };
            egui::ComboBox::from_label("カメラ").selected_text(label).show_ui(ui, |ui| {
                ui.selectable_value(&mut cam.device, String::new(), "デフォルト");
                for c in &cameras {
                    ui.selectable_value(&mut cam.device, c.clone(), c);
                }
            });
            ui.horizontal(|ui| {
                ui.label("形");
                for s in CameraShape::ALL {
                    ui.selectable_value(&mut cam.shape, s, s.label());
                }
            });
            if cam.shape == CameraShape::RoundedRect {
                slider(ui, "角の丸み", &mut cam.corner_radius, 0.0..=0.5, percent);
            }
            ui.checkbox(&mut cam.mirror, "左右反転（ミラー）");
            ui.checkbox(&mut cam.shadow, "影をつける");
            ui.horizontal(|ui| {
                ui.add_sized([96.0, 18.0], egui::Label::new("枠線"));
                ui.add(egui::Slider::new(&mut cam.border_width, 0.0..=30.0).step_by(1.0).show_value(false));
                ui.label(RichText::new(format!("{}px", cam.border_width as i64)).monospace().weak());
                color_button(ui, &mut cam.border_color);
            });
        });
        ui.add_space(24.0);
        ui.vertical(|ui| {
            slider(ui, "サイズ", &mut cam.size, 0.08..=0.9, percent);
            slider(ui, "位置 X", &mut cam.center_x, 0.0..=1.0, percent);
            slider(ui, "位置 Y", &mut cam.center_y, 0.0..=1.0, percent);
            slider(ui, "ズーム", &mut cam.zoom, 1.0..=4.0, |v| format!("{v:.1}x"));
            slider(ui, "切り抜き X", &mut cam.pan_x, -1.0..=1.0, |v| format!("{v:+.2}"));
            slider(ui, "切り抜き Y", &mut cam.pan_y, -1.0..=1.0, |v| format!("{v:+.2}"));
            ui.horizontal(|ui| {
                ui.label(RichText::new("配置プリセット").weak());
                for (label, x, y) in PRESETS {
                    if ui.button(label).clicked() {
                        cam.center_x = x;
                        cam.center_y = y;
                    }
                }
            });
            ui.label(RichText::new("ヒント: プレビュー上のカメラをドラッグして移動できます").small().weak());
        });
    });
}

fn comments(app: &mut App, ui: &mut egui::Ui) {
    let mut add_test = false;
    let mut clear = false;
    let c = &mut app.config.comments;
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_max_width(380.0);
            ui.checkbox(&mut c.enabled, "配信画面にコメントを表示");
            ui.checkbox(&mut c.show_platform_badge, "プラットフォームバッジ (YT/TW/KK)");
            stepped(ui, "文字サイズ", &mut c.font_size, 14.0..=60.0, 1.0, |v| format!("{}pt", v as i64));
            slider(ui, "背景の濃さ", &mut c.background_opacity, 0.0..=1.0, percent);
            ui.horizontal(|ui| {
                ui.add_sized([96.0, 18.0], egui::Label::new("最大表示数"));
                ui.add(egui::DragValue::new(&mut c.max_messages).range(1..=30));
            });
            stepped(ui, "表示時間", &mut c.lifetime, 0.0..=180.0, 5.0, |v| if v == 0.0 { "無期限".into() } else { format!("{}秒", v as i64) });
            ui.horizontal(|ui| {
                ui.label("文字色");
                color_button(ui, &mut c.text_color);
            });
        });
        ui.add_space(24.0);
        ui.vertical(|ui| {
            slider(ui, "左端", &mut c.origin_x, 0.0..=0.9, percent);
            slider(ui, "幅", &mut c.width_fraction, 0.1..=0.9, percent);
            slider(ui, "下余白", &mut c.bottom_margin, 0.0..=0.8, percent);
            slider(ui, "最大の高さ", &mut c.max_height_fraction, 0.1..=1.0, percent);
            stepped(ui, "スポットライト", &mut c.spotlight_duration, 3.0..=60.0, 1.0, |v| format!("{}秒", v as i64));
            ui.horizontal(|ui| {
                add_test = ui.button("テストコメントを追加").clicked();
                clear = ui.button("コメントをクリア").clicked();
            });
        });
    });
    if add_test {
        app.chat.add_test_message();
    }
    if clear {
        app.chat.clear();
    }
}

/// Peak amplitude on a -60…0 dB scale, as 0...1.
fn meter(ui: &mut egui::Ui, level: f32) {
    let v = if level > 0.0 { ((20.0 * level.log10() + 60.0) / 60.0).clamp(0.0, 1.0) } else { 0.0 };
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width().min(380.0), 8.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 3.0, Color32::from_gray(60));
    let mut fill = rect;
    fill.set_width(rect.width() * v);
    let color = if v > 0.9 { Color32::from_rgb(230, 60, 60) } else if v > 0.7 { Color32::from_rgb(230, 200, 40) } else { Color32::from_rgb(60, 200, 90) };
    p.rect_filled(fill, 3.0, color);
}

fn audio(app: &mut App, ui: &mut egui::Ui) {
    let mics = app.engine.microphones.clone();
    let (mic_level, sys_level) = (app.engine.mic_level, app.engine.system_level);
    let a = &mut app.config.audio;
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_max_width(380.0);
            ui.checkbox(&mut a.mic_enabled, "マイク");
            let label = if a.mic_device.is_empty() { "デフォルト".to_string() } else { a.mic_device.clone() };
            egui::ComboBox::from_label("デバイス").selected_text(label).show_ui(ui, |ui| {
                ui.selectable_value(&mut a.mic_device, String::new(), "デフォルト");
                for m in &mics {
                    ui.selectable_value(&mut a.mic_device, m.clone(), m);
                }
            });
            slider(ui, "マイク音量", &mut a.mic_gain, 0.0..=3.0, percent);
            meter(ui, if a.mic_enabled { mic_level * a.mic_gain as f32 } else { 0.0 });
        });
        ui.add_space(24.0);
        ui.vertical(|ui| {
            ui.checkbox(&mut a.system_audio_enabled, "システム音声（ゲーム・ブラウザ等のPC音）");
            slider(ui, "PC音量", &mut a.system_gain, 0.0..=3.0, percent);
            meter(ui, if a.system_audio_enabled { sys_level * a.system_gain as f32 } else { 0.0 });
            ui.label(RichText::new("システム音声は画面収録の権限を使って取得します（このアプリ自身の音は含みません）").small().weak());
        });
    });
}
