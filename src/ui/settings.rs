//! Settings window: destinations, chat, video, advanced (⌘,).

use super::App;
use super::controls::stepped;
use crate::config::Platform;
use crate::keycheck::{self, KeyCheck};
use crate::streamer::find_ffmpeg;
use eframe::egui::{self, Color32, RichText};

#[derive(Clone, Copy, PartialEq)]
pub enum Tab {
    Destinations,
    Chat,
    Video,
    Advanced,
}

pub fn window(app: &mut App, ctx: &egui::Context) {
    let mut open = app.show_settings;
    egui::Window::new("設定")
        .open(&mut open)
        .default_size([640.0, 520.0])
        .collapsible(false)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                for (t, label) in [(Tab::Destinations, "配信先"), (Tab::Chat, "チャット"), (Tab::Video, "映像"), (Tab::Advanced, "詳細")] {
                    ui.selectable_value(&mut app.settings_tab, t, label);
                }
            });
            ui.separator();
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match app.settings_tab {
                Tab::Destinations => destinations(app, ui),
                Tab::Chat => chat(app, ui),
                Tab::Video => video(app, ui),
                Tab::Advanced => advanced(app, ui),
            });
        });
    app.show_settings = open;
}

fn section(ui: &mut egui::Ui, title: RichText, body: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(title.strong());
        ui.add_space(4.0);
        body(ui);
    });
    ui.add_space(6.0);
}

fn field(ui: &mut egui::Ui, label: &str, value: &mut String, password: bool) {
    ui.horizontal(|ui| {
        ui.add_sized([150.0, 18.0], egui::Label::new(label));
        ui.add(egui::TextEdit::singleline(value).password(password).desired_width(f32::INFINITY));
    });
}

/// Stream key input with a show/hide toggle and an immediate format check.
fn stream_key_field(ui: &mut egui::Ui, p: Platform, key: &mut String) {
    let id = ui.scope_id().with(("stream_key_revealed", p.display_name()));
    let mut revealed = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    ui.horizontal(|ui| {
        ui.add_sized([150.0, 18.0], egui::Label::new("ストリームキー"));
        let button = ui.small_button(if revealed { "隠す" } else { "表示" })
            .on_hover_text(if revealed { "キーを隠す" } else { "キーを表示して確認する" });
        if button.clicked() {
            revealed = !revealed;
        }
        let mut edit = egui::TextEdit::singleline(key).password(!revealed).desired_width(f32::INFINITY);
        if revealed {
            edit = edit.font(egui::TextStyle::Monospace);
        }
        ui.add(edit);
    });
    ui.data_mut(|d| d.insert_temp(id, revealed));
    let (text, color) = match keycheck::check(key, p) {
        KeyCheck::Empty => return,
        KeyCheck::Ok => ("✔ キーの形式は正しそうです".to_string(), Color32::from_rgb(80, 200, 120)),
        KeyCheck::Warning(m) => (format!("⚠ {m}"), Color32::from_rgb(255, 165, 0)),
        KeyCheck::Invalid(m) => (format!("✖ {m}"), Color32::from_rgb(255, 90, 90)),
    };
    ui.label(RichText::new(text).small().color(color));
}

fn destinations(app: &mut App, ui: &mut egui::Ui) {
    ui.add_enabled_ui(!app.engine.is_live, |ui| {
        if app.engine.is_live {
            ui.label(RichText::new("配信中は変更できません").color(Color32::YELLOW));
        }
        for p in Platform::ALL {
            section(ui, RichText::new(p.display_name()).color(p.brand_color().egui()), |ui| {
                let d = app.config.destinations.get_mut(p);
                ui.checkbox(&mut d.enabled, format!("{} に配信する", p.display_name()));
                field(ui, "サーバーURL", &mut d.server_url, false);
                stream_key_field(ui, p, app.secrets.stream_key_mut(p));
                ui.horizontal(|ui| {
                    ui.label(RichText::new(p.key_help()).small().weak());
                    if ui.small_button("既定のURLに戻す").clicked() {
                        app.config.destinations.get_mut(p).server_url = p.default_server().into();
                    }
                });
            });
        }
        section(ui, RichText::new("ローカル録画"), |ui| {
            let r = &mut app.config.recording;
            ui.checkbox(&mut r.enabled, "配信と同時に録画する (.mkv)");
            ui.horizontal(|ui| {
                ui.label(RichText::new(&r.folder).weak());
                if ui.button("フォルダを選択…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().set_directory(&r.folder).pick_folder() {
                        r.folder = p.to_string_lossy().into_owned();
                    }
                }
            });
        });
    });
}

fn chat(app: &mut App, ui: &mut egui::Ui) {
    let c = &mut app.config.chat;
    section(ui, RichText::new("YouTube"), |ui| {
        field(ui, "Data API キー", &mut app.secrets.youtube_api_key, true);
        field(ui, "配信の URL または 動画ID", &mut c.youtube_video, false);
        ui.horizontal(|ui| {
            ui.label("取得方法");
            egui::ComboBox::from_id_salt("yt_mode").selected_text(c.youtube_mode.label()).show_ui(ui, |ui| {
                for m in crate::config::YouTubeChatMode::ALL {
                    ui.selectable_value(&mut c.youtube_mode, m, m.label());
                }
            });
        });
        stepped(ui, "最小間隔", &mut c.youtube_min_poll_seconds, 2.0..=30.0, 1.0, |v| format!("{}秒", v as i64));
        ui.horizontal(|ui| {
            ui.label("本日の使用量");
            ui.label(RichText::new(format!("{} / 10,000 ユニット", app.chat.youtube_units_today)).monospace());
        });
        ui.label(
            RichText::new("Google Cloud Console で YouTube Data API v3 を有効化して APIキーを作成してください（無料）。streamList はコメントがほぼリアルタイムで届き、1日の無料枠で約5.5時間、ポーリング（5秒間隔）は約2.8時間使えます。使用量は太平洋時間 0 時（日本時間 17 時）にリセットされます。")
                .small()
                .weak(),
        );
    });
    section(ui, RichText::new("Twitch"), |ui| {
        field(ui, "チャンネル名", &mut c.twitch_channel, false);
        ui.label(RichText::new("ログイン不要（匿名で読み取り専用接続）").small().weak());
    });
    section(ui, RichText::new("Kick"), |ui| {
        field(ui, "チャンネル名 (kick.com/○○)", &mut c.kick_channel, false);
        field(ui, "チャットルームID（自動取得できない場合）", &mut c.kick_chatroom_id, false);
        ui.add(
            egui::Label::new(
                RichText::new("自動取得がブロックされる場合は、ブラウザで https://kick.com/api/v2/channels/チャンネル名 を開き \"chatroom\":{\"id\": の数字を入力してください。")
                    .small()
                    .weak(),
            )
            .selectable(true),
        );
        egui::CollapsingHeader::new("Pusher 接続設定（通常は変更不要）").show(ui, |ui| {
            field(ui, "App Key", &mut c.kick_pusher_key, false);
            field(ui, "Cluster", &mut c.kick_pusher_cluster, false);
        });
    });
    ui.checkbox(&mut c.auto_connect, "起動時にチャットへ自動接続");
}

const RESOLUTIONS: [(&str, u32, u32); 4] = [
    ("1920×1080 (フルHD)", 1920, 1080),
    ("1280×720 (HD)", 1280, 720),
    ("2560×1440 (WQHD)", 2560, 1440),
    ("1080×1920 (縦型/ショート)", 1080, 1920),
];

fn video(app: &mut App, ui: &mut egui::Ui) {
    let live = app.engine.is_live;
    let v = &mut app.config.video;
    ui.add_enabled_ui(!live, |ui| {
        section(ui, RichText::new("出力"), |ui| {
            let current = RESOLUTIONS.iter().find(|r| r.1 == v.width && r.2 == v.height).map(|r| r.0.to_string());
            egui::ComboBox::from_label("解像度").selected_text(current.unwrap_or_else(|| format!("{}×{}", v.width, v.height))).show_ui(ui, |ui| {
                for (label, w, h) in RESOLUTIONS {
                    if ui.selectable_label(v.width == w && v.height == h, label).clicked() {
                        v.width = w;
                        v.height = h;
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label("フレームレート");
                ui.selectable_value(&mut v.fps, 30, "30 fps");
                ui.selectable_value(&mut v.fps, 60, "60 fps");
            });
        });
        section(ui, RichText::new("エンコード"), |ui| {
            let enc_label = |e: &str| if e == "libx264" { "x264 (ソフトウェア)" } else { "Apple VideoToolbox (ハードウェア・推奨)" };
            egui::ComboBox::from_label("映像エンコーダ").selected_text(enc_label(&v.encoder)).show_ui(ui, |ui| {
                ui.selectable_value(&mut v.encoder, "h264_videotoolbox".to_string(), enc_label("h264_videotoolbox"));
                ui.selectable_value(&mut v.encoder, "libx264".to_string(), enc_label("libx264"));
            });
            ui.horizontal(|ui| {
                ui.label("映像ビットレート");
                ui.add(egui::DragValue::new(&mut v.bitrate_kbps).range(1000..=20000).speed(50.0).suffix(" kbps"));
            });
            egui::ComboBox::from_label("音声ビットレート").selected_text(format!("{} kbps", v.audio_bitrate_kbps)).show_ui(ui, |ui| {
                for b in [96, 128, 160, 192, 256, 320] {
                    ui.selectable_value(&mut v.audio_bitrate_kbps, b, format!("{b} kbps"));
                }
            });
            ui.label(
                RichText::new("目安: Twitch は最大 6000kbps、Kick は 8000kbps 程度、YouTube 1080p60 は 9000〜12000kbps。キーフレーム間隔は 2 秒固定です。")
                    .small()
                    .weak(),
            );
        });
    });
}

fn advanced(app: &mut App, ui: &mut egui::Ui) {
    section(ui, RichText::new("ffmpeg"), |ui| {
        field(ui, "ffmpeg のパス（空欄で自動検出）", &mut app.config.ffmpeg_path, false);
        match find_ffmpeg(&app.config.ffmpeg_path) {
            Some(found) => ui.label(RichText::new(format!("✔ 使用: {found}")).color(Color32::from_rgb(60, 200, 90))),
            None => ui.label(RichText::new("✖ ffmpeg が見つかりません — ターミナルで brew install ffmpeg").color(Color32::from_rgb(230, 60, 60))),
        };
    });
    section(ui, RichText::new("ffmpeg ログ（ストリームキーは伏せ字）"), |ui| {
        egui::ScrollArea::vertical().max_height(200.0).stick_to_bottom(true).show(ui, |ui| {
            let text = if app.engine.log_lines.is_empty() { "（ログなし）".to_string() } else { app.engine.log_lines.join("\n") };
            ui.add(egui::Label::new(RichText::new(text).monospace().size(10.0)).selectable(true));
        });
        if !app.engine.stats.is_empty() {
            ui.label(RichText::new(&app.engine.stats).monospace().size(10.0).weak());
        }
    });
    section(ui, RichText::new("設定ファイル"), |ui| {
        ui.label(RichText::new(crate::config::StudioConfig::path().display().to_string()).monospace().small());
        ui.label(RichText::new("ストリームキーと API キーはキーチェーンに保存されます").small().weak());
    });
}
