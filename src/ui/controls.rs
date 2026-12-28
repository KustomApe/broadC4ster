//! Bottom control tabs: scene, camera bubble, comment overlay, audio, voice effects, BGM.

use super::App;
use crate::capture::bgm;
use crate::config::{BackgroundSource, BgmRepeat, CameraShape, CaptureTarget, Rgba, SegmentationQuality, VoicePreset};
use eframe::egui::{self, Color32, RichText};

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Scene,
    Scenes,
    Layers,
    Camera,
    Comments,
    Audio,
    Effects,
    Bgm,
    Sounds,
}

/// UI state of the BGM tab.
#[derive(Default)]
pub struct BgmView {
    selection: Option<String>,
    /// Seek position while the slider is dragged.
    scrub: Option<f64>,
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        for (t, label) in [
            (Tab::Scene, "背景"),
            (Tab::Scenes, "シーン切替"),
            (Tab::Layers, "レイヤー"),
            (Tab::Camera, "カメラ（円抜き）"),
            (Tab::Comments, "コメント表示"),
            (Tab::Audio, "音声"),
            (Tab::Effects, "音声エフェクト"),
            (Tab::Bgm, "BGM"),
            (Tab::Sounds, "効果音"),
        ] {
            ui.selectable_value(&mut app.control_tab, t, label);
        }
    });
    ui.separator();
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match app.control_tab {
        Tab::Scene => scene(app, ui),
        Tab::Scenes => super::studio::scenes_tab(app, ui),
        Tab::Layers => super::studio::layers_tab(app, ui),
        Tab::Sounds => super::studio::sounds_tab(app, ui),
        Tab::Camera => camera(app, ui),
        Tab::Comments => comments(app, ui),
        Tab::Audio => audio(app, ui),
        Tab::Effects => effects(app, ui),
        Tab::Bgm => bgm_tab(app, ui),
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

/// The chosen image file, with buttons to pick another or clear it.
pub fn image_field(ui: &mut egui::Ui, title: &str, path: &mut String) {
    ui.horizontal(|ui| {
        ui.add_sized([96.0, 18.0], egui::Label::new(title));
        let name = std::path::Path::new(path.as_str())
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "未選択".into());
        ui.label(if path.is_empty() { RichText::new(name).weak() } else { RichText::new(name) }).on_hover_text(path.as_str());
        if ui.button("選択…").clicked() {
            if let Some(p) = rfd::FileDialog::new().add_filter("画像", &["png", "jpg", "jpeg", "webp"]).pick_file() {
                *path = p.to_string_lossy().into_owned();
            }
        }
        if !path.is_empty() && ui.button("クリア").clicked() {
            path.clear();
        }
    });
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
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut v.capture_target, CaptureTarget::Display, "画面全体");
                        ui.selectable_value(&mut v.capture_target, CaptureTarget::Window, "ウィンドウ");
                    });
                    if v.capture_target == CaptureTarget::Display {
                        let current = app.engine.displays.iter().find(|d| d.id == v.display_id).map(|d| d.name.clone());
                        egui::ComboBox::from_label("ディスプレイ").selected_text(current.unwrap_or_else(|| "メインディスプレイ".into())).show_ui(ui, |ui| {
                            ui.selectable_value(&mut v.display_id, 0, "メインディスプレイ");
                            for d in &app.engine.displays {
                                ui.selectable_value(&mut v.display_id, d.id, &d.name);
                            }
                        });
                    } else {
                        let current = if v.window_app.is_empty() {
                            "未選択".to_string()
                        } else if v.window_title.is_empty() {
                            v.window_app.clone()
                        } else {
                            format!("{} — {}", v.window_app, v.window_title)
                        };
                        let mut refresh = false;
                        ui.horizontal(|ui| {
                            let r = egui::ComboBox::from_id_salt("capture_window")
                                .width(260.0)
                                .selected_text(current)
                                .show_ui(ui, |ui| {
                                    if app.engine.windows.is_empty() {
                                        ui.label(RichText::new("ウィンドウが見つかりません").weak());
                                    }
                                    for w in &app.engine.windows {
                                        let sel = w.id == v.window_id;
                                        let text = format!("{}  ({}×{})", w.label(), w.width, w.height);
                                        if ui.selectable_label(sel, text).clicked() {
                                            v.window_id = w.id;
                                            v.window_app = w.app.clone();
                                            v.window_title = w.title.clone();
                                        }
                                    }
                                });
                            if r.response.clicked() {
                                refresh = true;
                            }
                            if ui.small_button("⟳").on_hover_text("ウィンドウの一覧を更新").clicked() {
                                refresh = true;
                            }
                        });
                        if refresh {
                            app.engine.refresh_windows();
                        }
                        ui.label(RichText::new("ほかのウィンドウが重なっても、選んだウィンドウだけが映ります。").small().weak());
                    }
                    ui.checkbox(&mut v.show_cursor, "マウスカーソルを表示");
                    ui.checkbox(&mut v.crop_enabled, "範囲を切り取る");
                    if v.crop_enabled {
                        slider(ui, "左", &mut v.crop_x, 0.0..=0.95, percent);
                        slider(ui, "上", &mut v.crop_y, 0.0..=0.95, percent);
                        slider(ui, "幅", &mut v.crop_w, 0.05..=1.0, percent);
                        slider(ui, "高さ", &mut v.crop_h, 0.05..=1.0, percent);
                        ui.horizontal(|ui| {
                            for (label, r) in [("左半分", [0.0, 0.0, 0.5, 1.0]), ("右半分", [0.5, 0.0, 0.5, 1.0]), ("中央", [0.125, 0.125, 0.75, 0.75]), ("全体", [0.0, 0.0, 1.0, 1.0])] {
                                if ui.small_button(label).clicked() {
                                    [v.crop_x, v.crop_y, v.crop_w, v.crop_h] = r;
                                }
                            }
                        });
                    }
                }
                BackgroundSource::Image => {
                    image_field(ui, "画像", &mut v.background_image_path);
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

            ui.separator();
            ui.checkbox(&mut cam.remove_background, "人物の背景を透過（背景除去）");
            if cam.remove_background {
                ui.horizontal(|ui| {
                    ui.add_sized([96.0, 18.0], egui::Label::new("精度"));
                    for q in SegmentationQuality::ALL {
                        ui.selectable_value(&mut cam.segmentation_quality, q, q.label());
                    }
                });
                stepped(ui, "境界のぼかし", &mut cam.edge_softness, 0.0..=10.0, 0.5, |v| format!("{v:.1}px"));
                image_field(ui, "背景に挿入", &mut cam.background_image_path);
                ui.label(
                    RichText::new("画像を選ばなければ背景は透明になります。形を「枠なし」にすると人物だけを画面に重ねられます。「高精度」は処理が重く、カクつく場合は「標準」に戻してください。")
                        .small()
                        .weak(),
                );
            }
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
            meter(ui, if a.mic_enabled { mic_level } else { 0.0 });
            if a.effects.enabled {
                ui.label(RichText::new("音声エフェクト: オン（メーターはエフェクト後の音量）").small().weak());
            }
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

fn effects(app: &mut App, ui: &mut egui::Ui) {
    let level = if app.config.audio.mic_enabled { app.engine.mic_level } else { 0.0 };
    let mut monitoring = app.engine.is_monitoring();
    ui.horizontal(|ui| {
        ui.checkbox(&mut app.config.audio.effects.enabled, RichText::new("マイクにエフェクトをかける").strong());
        if ui.checkbox(&mut monitoring, "モニター（ヘッドホンで確認）").changed() {
            app.engine.set_monitoring(monitoring);
        }
        ui.add_space(8.0);
        ui.allocate_ui(egui::vec2(220.0, 12.0), |ui| meter(ui, level));
    });
    let e = &mut app.config.audio.effects;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("プリセット").weak());
        for p in VoicePreset::ALL {
            if ui.button(p.label()).clicked() {
                p.apply(e);
            }
        }
    });
    if monitoring {
        ui.label(RichText::new("スピーカーで聴くとハウリングします。ヘッドホンを使ってください。").small().color(Color32::from_rgb(240, 160, 40)));
    }
    ui.add_space(4.0);
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_max_width(380.0);
            ui.label(RichText::new("音質補正").strong());
            ui.checkbox(&mut e.high_pass_enabled, "ローカット（低い雑音を除去）");
            if e.high_pass_enabled {
                stepped(ui, "周波数", &mut e.high_pass_hz, 40.0..=300.0, 5.0, |v| format!("{}Hz", v as i64));
            }
            ui.checkbox(&mut e.noise_gate_enabled, "ノイズゲート（無音時の雑音を消す）");
            if e.noise_gate_enabled {
                stepped(ui, "しきい値", &mut e.noise_gate_threshold_db, -80.0..=-10.0, 1.0, |v| format!("{}dB", v as i64));
            }
            ui.checkbox(&mut e.compressor_enabled, "コンプレッサー（音量をそろえる）");
            if e.compressor_enabled {
                stepped(ui, "しきい値", &mut e.compressor_threshold_db, -50.0..=0.0, 1.0, |v| format!("{}dB", v as i64));
                stepped(ui, "比率", &mut e.compressor_ratio, 1.0..=12.0, 0.5, |v| format!("{v:.1}:1"));
                stepped(ui, "持ち上げ", &mut e.compressor_makeup_db, 0.0..=20.0, 0.5, |v| format!("+{v:.1}dB"));
            }
            ui.checkbox(&mut e.limiter_enabled, "リミッター（音割れ防止）");
        });
        ui.add_space(24.0);
        ui.vertical(|ui| {
            ui.set_max_width(380.0);
            ui.label(RichText::new("ボイスチェンジャー・空間").strong());
            ui.checkbox(&mut e.pitch_enabled, "ピッチ（声の高さ）");
            if e.pitch_enabled {
                stepped(ui, "半音", &mut e.pitch_semitones, -12.0..=12.0, 1.0, |v| format!("{:+}", v as i64));
            }
            ui.checkbox(&mut e.robot_enabled, "ロボット");
            if e.robot_enabled {
                stepped(ui, "変調", &mut e.robot_hz, 20.0..=200.0, 1.0, |v| format!("{}Hz", v as i64));
            }
            ui.checkbox(&mut e.radio_enabled, "無線・電話");
            ui.checkbox(&mut e.echo_enabled, "エコー");
            if e.echo_enabled {
                stepped(ui, "遅れ", &mut e.echo_delay_ms, 50.0..=1000.0, 10.0, |v| format!("{}ms", v as i64));
                slider(ui, "繰り返し", &mut e.echo_feedback, 0.0..=0.9, percent);
                slider(ui, "量", &mut e.echo_mix, 0.0..=1.0, percent);
            }
            ui.checkbox(&mut e.reverb_enabled, "リバーブ（残響）");
            if e.reverb_enabled {
                slider(ui, "部屋の広さ", &mut e.reverb_room_size, 0.0..=1.0, percent);
                slider(ui, "量", &mut e.reverb_mix, 0.0..=1.0, percent);
            }
        });
    });
    ui.label(
        RichText::new("エフェクトはマイク音量の前にかかり、配信・録画とモニターの両方に反映されます。ピッチ・エコー・リバーブは声が少し遅れて聞こえることがあります。")
            .small()
            .weak(),
    );
}

fn time(s: f64) -> String {
    let t = s.max(0.0) as i64;
    format!("{}:{:02}", t / 60, t % 60)
}

/// Adds audio files (or the audio files inside folders, sorted by name) to the playlist.
pub fn add_bgm_files(tracks: &mut Vec<String>, paths: &[std::path::PathBuf]) {
    for p in paths {
        if p.is_dir() {
            let mut items: Vec<_> = std::fs::read_dir(p)
                .map(|d| d.filter_map(|e| e.ok().map(|e| e.path())).collect())
                .unwrap_or_default();
            items.sort_by_key(|a| a.file_name().map(|n| n.to_string_lossy().to_lowercase()));
            for f in items.into_iter().filter(|f| bgm::is_audio(f)) {
                let s = f.to_string_lossy().into_owned();
                if !tracks.contains(&s) {
                    tracks.push(s);
                }
            }
        } else if bgm::is_audio(p) {
            let s = p.to_string_lossy().into_owned();
            if !tracks.contains(&s) {
                tracks.push(s);
            }
        }
    }
}

fn bgm_tab(app: &mut App, ui: &mut egui::Ui) {
    let st = app.engine.bgm.status();
    let bgm_level = app.engine.bgm_level;
    // Files dropped on the window while this tab is open go to the playlist.
    let dropped: Vec<std::path::PathBuf> = ui.ctx().input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
    if !dropped.is_empty() {
        add_bgm_files(&mut app.config.bgm.tracks, &dropped);
    }
    let player = &app.engine.bgm;
    let view = &mut app.bgm_view;
    let b = &mut app.config.bgm;

    ui.horizontal_top(|ui| {
        // Playlist
        ui.vertical(|ui| {
            ui.set_width(300.0);
            let mut play: Option<String> = None;
            let mut remove: Option<String> = None;
            let mut move_by: Option<(usize, isize)> = None;
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_min_height(130.0);
                ui.set_width(286.0);
                if b.tracks.is_empty() {
                    ui.label(RichText::new("「追加…」か、音声ファイルをウィンドウへドラッグ").small().weak());
                }
                egui::ScrollArea::vertical().id_salt("bgm_list").max_height(150.0).show(ui, |ui| {
                    for (i, path) in b.tracks.iter().enumerate() {
                        let current = st.current_path.as_deref() == Some(path.as_str());
                        let icon = if current { if st.is_playing { "🔊" } else { "⏸" } } else { "♪" };
                        let selected = view.selection.as_deref() == Some(path.as_str());
                        let text = RichText::new(format!("{icon} {}", bgm::title(path)));
                        let r = ui.add(egui::Button::selectable(selected, if current { text.strong() } else { text })).on_hover_text(path);
                        if r.clicked() {
                            view.selection = Some(path.clone());
                        }
                        if r.double_clicked() {
                            play = Some(path.clone());
                        }
                        r.context_menu(|ui| {
                            if ui.button("再生").clicked() {
                                play = Some(path.clone());
                                ui.close();
                            }
                            if ui.button("上へ").clicked() {
                                move_by = Some((i, -1));
                                ui.close();
                            }
                            if ui.button("下へ").clicked() {
                                move_by = Some((i, 1));
                                ui.close();
                            }
                            if ui.button("リストから削除").clicked() {
                                remove = Some(path.clone());
                                ui.close();
                            }
                        });
                    }
                });
            });
            ui.horizontal(|ui| {
                if ui.button("追加…").clicked() {
                    if let Some(files) = rfd::FileDialog::new().add_filter("音声", &bgm::AUDIO_EXTENSIONS).pick_files() {
                        add_bgm_files(&mut b.tracks, &files);
                    }
                }
                if ui.button("フォルダ…").clicked() {
                    if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                        add_bgm_files(&mut b.tracks, &[dir]);
                    }
                }
                let sel = view.selection.clone().and_then(|s| b.tracks.iter().position(|t| *t == s));
                if ui.add_enabled(sel.is_some(), egui::Button::new("▲")).clicked() {
                    move_by = sel.map(|i| (i, -1));
                }
                if ui.add_enabled(sel.is_some(), egui::Button::new("▼")).clicked() {
                    move_by = sel.map(|i| (i, 1));
                }
                if ui.add_enabled(sel.is_some(), egui::Button::new("削除")).clicked() {
                    remove = view.selection.clone();
                }
                ui.label(RichText::new(format!("{}曲", b.tracks.len())).small().weak());
            });
            if let Some((i, d)) = move_by {
                let j = i as isize + d;
                if j >= 0 && (j as usize) < b.tracks.len() {
                    b.tracks.swap(i, j as usize);
                }
            }
            if let Some(r) = remove {
                b.tracks.retain(|t| *t != r);
                if view.selection.as_deref() == Some(r.as_str()) {
                    view.selection = None;
                }
            }
            if let Some(p) = play {
                player.play(&p);
            }
        });
        ui.add_space(16.0);

        // Transport
        ui.vertical(|ui| {
            ui.set_width(260.0);
            let title = st.current_path.as_deref().map(bgm::title).unwrap_or_else(|| "停止中".into());
            ui.label(RichText::new(title).strong());
            let mut pos = view.scrub.unwrap_or(st.position);
            ui.spacing_mut().slider_width = 250.0;
            let r = ui.add_enabled(
                st.current_path.is_some(),
                egui::Slider::new(&mut pos, 0.0..=st.duration.max(1.0)).show_value(false),
            );
            if r.dragged() || r.changed() {
                view.scrub = Some(pos);
            }
            if r.drag_stopped() || (r.changed() && !r.dragged()) {
                if let Some(s) = view.scrub.take() {
                    player.seek(s);
                }
            }
            ui.horizontal(|ui| {
                ui.label(RichText::new(time(view.scrub.unwrap_or(st.position))).small().monospace().weak());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(time(st.duration)).small().monospace().weak());
                });
            });
            ui.add_enabled_ui(!b.tracks.is_empty(), |ui| {
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("⏮").size(18.0)).clicked() {
                        player.previous();
                    }
                    if ui.button(RichText::new(if st.is_playing { "⏸" } else { "▶" }).size(18.0)).on_hover_text("⌥Space").clicked() {
                        player.toggle();
                    }
                    if ui.button(RichText::new("⏭").size(18.0)).clicked() {
                        player.next();
                    }
                    if ui.button(RichText::new("⏹").size(18.0)).clicked() {
                        player.stop();
                    }
                });
            });
            ui.horizontal(|ui| {
                for m in BgmRepeat::ALL {
                    ui.selectable_value(&mut b.repeat_mode, m, m.label());
                }
            });
            ui.checkbox(&mut b.shuffle, "シャッフル");
            if let Some(err) = &st.last_error {
                ui.label(RichText::new(err).small().color(Color32::from_rgb(240, 90, 90)));
            }
        });
        ui.add_space(16.0);

        // Levels
        ui.vertical(|ui| {
            ui.set_max_width(380.0);
            slider(ui, "配信の音量", &mut b.volume, 0.0..=1.5, percent);
            meter(ui, bgm_level * b.volume as f32);
            slider(ui, "自分に聞こえる音量", &mut b.monitor_volume, 0.0..=1.0, percent);
            ui.checkbox(&mut b.ducking, "話している間は音量を下げる（ダッキング）");
            if b.ducking {
                slider(ui, "下げた時の音量", &mut b.duck_level, 0.0..=1.0, percent);
            }
            ui.checkbox(&mut b.follow_live, "配信の開始・停止に合わせて再生・停止");
            ui.label(
                RichText::new("配信に乗せる音量と、自分のスピーカー/ヘッドホンで聞く音量は別々に調整できます。著作権に注意し、配信で使用が許可された音源を使ってください。")
                    .small()
                    .weak(),
            );
        });
    });
}
