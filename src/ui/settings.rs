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
    Alerts,
    Video,
    Shortcuts,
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
                for (t, label) in [
                    (Tab::Destinations, "配信先"),
                    (Tab::Chat, "チャット"),
                    (Tab::Alerts, "アラート"),
                    (Tab::Video, "映像"),
                    (Tab::Shortcuts, "ショートカット"),
                    (Tab::Advanced, "詳細"),
                ] {
                    ui.selectable_value(&mut app.settings_tab, t, label);
                }
            });
            ui.separator();
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match app.settings_tab {
                Tab::Destinations => destinations(app, ui),
                Tab::Chat => chat(app, ui),
                Tab::Alerts => alerts(app, ui),
                Tab::Video => video(app, ui),
                Tab::Shortcuts => shortcuts(app, ui),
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
    let live = app.engine.is_live;
    ui.add_enabled_ui(!live, |ui| {
        if live {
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
        custom_destinations(app, ui);
    });
    section(ui, RichText::new("自動再接続"), |ui| {
        let r = &mut app.config.reconnect;
        ui.checkbox(&mut r.enabled, "配信中に切れた配信先へ自動で接続し直す");
        ui.add_enabled_ui(r.enabled, |ui| {
            ui.horizontal(|ui| {
                ui.add_sized([150.0, 18.0], egui::Label::new("最大の試行回数"));
                ui.add(egui::DragValue::new(&mut r.max_attempts).range(1..=50).suffix(" 回"));
            });
        });
        ui.label(
            RichText::new("切れた配信先だけを 2 秒、4 秒、8 秒…（最大 30 秒）の間隔で接続し直します。ほかの配信先と録画は止まりません。一度もつながらなかった配信先は 2 回まで試します。")
                .small()
                .weak(),
        );
    });
    recording(app, ui);
}

fn custom_destinations(app: &mut App, ui: &mut egui::Ui) {
    section(ui, RichText::new("カスタム配信先 (RTMP / RTMPS / SRT)"), |ui| {
        let mut remove = None;
        for (i, d) in app.config.destinations.custom.iter_mut().enumerate() {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.checkbox(&mut d.enabled, "");
                    ui.add(egui::TextEdit::singleline(&mut d.name).hint_text("名前 (例: X, Facebook)").desired_width(200.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("削除").clicked() {
                            remove = Some(i);
                        }
                    });
                });
                field(ui, "サーバーURL", &mut d.server_url, false);
                let key = app.secrets.custom_keys.entry(d.id.clone()).or_default();
                let id = ui.scope_id().with(("custom_key_revealed", &d.id));
                let mut revealed = ui.data(|x| x.get_temp::<bool>(id)).unwrap_or(false);
                ui.horizontal(|ui| {
                    ui.add_sized([150.0, 18.0], egui::Label::new("ストリームキー"));
                    if ui.small_button(if revealed { "隠す" } else { "表示" }).clicked() {
                        revealed = !revealed;
                    }
                    ui.add(egui::TextEdit::singleline(key).password(!revealed).desired_width(f32::INFINITY));
                });
                ui.data_mut(|x| x.insert_temp(id, revealed));
                let (text, color) = match keycheck::check_custom(&d.server_url, key) {
                    KeyCheck::Empty | KeyCheck::Ok => ("✔ 形式は正しそうです".to_string(), Color32::from_rgb(80, 200, 120)),
                    KeyCheck::Warning(m) => (format!("⚠ {m}"), Color32::from_rgb(255, 165, 0)),
                    KeyCheck::Invalid(m) => (format!("✖ {m}"), Color32::from_rgb(255, 90, 90)),
                };
                ui.label(RichText::new(text).small().color(color));
            });
        }
        if let Some(i) = remove {
            let d = app.config.destinations.custom.remove(i);
            app.secrets.custom_keys.remove(&d.id);
        }
        if ui.button("＋ 配信先を追加").clicked() {
            app.config.destinations.custom.push(crate::config::CustomDestination::default());
        }
        ui.label(
            RichText::new("RTMP はサーバーURLの後ろにキーを付けて送ります。SRT は srt://host:port?streamid=… のように URL にすべて含め、キーは空欄にしてください。")
                .small()
                .weak(),
        );
    });
}

fn recording(app: &mut App, ui: &mut egui::Ui) {
    let busy = app.engine.is_recording();
    section(ui, RichText::new("ローカル録画"), |ui| {
        let r = &mut app.config.recording;
        ui.checkbox(&mut r.enabled, "配信を始めたら録画も始める（配信の停止で録画も停止）");
        ui.label(RichText::new("ツールバーの「◉ 録画」で、配信とは別にいつでも録画を開始・停止できます。").small().weak());
        ui.horizontal(|ui| {
            ui.label(RichText::new(&r.folder).weak());
            if ui.button("フォルダを選択…").clicked() {
                if let Some(p) = rfd::FileDialog::new().set_directory(&r.folder).pick_folder() {
                    r.folder = p.to_string_lossy().into_owned();
                }
            }
            if ui.button("Finder で開く").clicked() {
                let _ = std::process::Command::new("open").arg(&r.folder).spawn();
            }
        });
        ui.checkbox(&mut r.remux_mp4, "録画の終了後に MP4 へ変換する（再エンコードなし、数秒で完了）");
        if r.remux_mp4 {
            ui.checkbox(&mut r.keep_mkv, "変換後も元の .mkv を残す");
        }
        ui.add_enabled_ui(!busy, |ui| {
            ui.checkbox(&mut r.separate_quality, "録画を配信とは別の画質でエンコードする");
            if r.separate_quality {
                ui.horizontal(|ui| {
                    ui.add_sized([150.0, 18.0], egui::Label::new("録画のビットレート"));
                    ui.add(egui::DragValue::new(&mut r.bitrate_kbps).range(2000..=80000).speed(100.0).suffix(" kbps"));
                });
                let enc_label = |e: &str| if e == "libx264" { "x264 (ソフトウェア)" } else { "Apple VideoToolbox (ハードウェア)" };
                egui::ComboBox::from_label("録画のエンコーダ").selected_text(enc_label(&r.encoder)).show_ui(ui, |ui| {
                    ui.selectable_value(&mut r.encoder, "h264_videotoolbox".to_string(), enc_label("h264_videotoolbox"));
                    ui.selectable_value(&mut r.encoder, "libx264".to_string(), enc_label("libx264"));
                });
                ui.label(
                    RichText::new("エンコードを 2 本同時に行うため負荷が上がります。オフのときは配信と同じ映像をそのまま保存します（負荷はほぼ増えません）。")
                        .small()
                        .weak(),
                );
            }
        });
        if busy {
            ui.label(RichText::new("録画中は画質の設定を変更できません").small().color(Color32::YELLOW));
        }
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
    chat_filter(app, ui);
    chat_accounts(app, ui);
}

/// A list edited as one line per entry. Empty lines are kept so typing a new line works.
fn lines_field(ui: &mut egui::Ui, hint: &str, list: &mut Vec<String>) {
    let mut text = list.join("\n");
    if ui.add(egui::TextEdit::multiline(&mut text).hint_text(hint).desired_rows(4).desired_width(f32::INFINITY)).changed() {
        *list = text.split('\n').map(String::from).collect();
        if list.len() == 1 && list[0].is_empty() {
            list.clear();
        }
    }
}

/// Signing in to post comments from the app.
fn chat_accounts(app: &mut App, ui: &mut egui::Ui) {
    section(ui, RichText::new("コメントの投稿（ログイン）"), |ui| {
        ui.label(
            RichText::new("アプリからコメントを投稿するには、各サービスの開発者ページで自分用のアプリを登録し、クライアント ID を入力してログインします。ログイン情報はキーチェーンに保存されます。")
                .small()
                .weak(),
        );
        for p in Platform::ALL {
            ui.add_space(6.0);
            ui.label(RichText::new(p.display_name()).strong());
            let c = &mut app.config.chat;
            match p {
                Platform::Twitch => {
                    field(ui, "クライアント ID", &mut c.twitch_client_id, false);
                    ui.label(RichText::new("dev.twitch.tv/console で「パブリック」クライアントとして登録し、デバイスコードフローを有効にしてください（シークレット不要）。").small().weak());
                }
                Platform::Youtube => {
                    field(ui, "クライアント ID", &mut c.youtube_client_id, false);
                    field(ui, "クライアントシークレット", &mut app.secrets.youtube_client_secret, true);
                    ui.label(RichText::new("Google Cloud Console で OAuth クライアント（種類: デスクトップアプリ）を作成してください。1 回の投稿で API 使用量を 50 ユニット使います。").small().weak());
                }
                Platform::Kick => {
                    field(ui, "クライアント ID", &mut c.kick_client_id, false);
                    field(ui, "クライアントシークレット", &mut app.secrets.kick_client_secret, true);
                    let mut port = c.kick_redirect_port as f64;
                    stepped(ui, "リダイレクトのポート", &mut port, 1024.0..=65535.0, 1.0, |v| format!("{v:.0}"));
                    c.kick_redirect_port = port as u16;
                    ui.label(
                        RichText::new(format!("kick.com の開発者設定でアプリを作り、リダイレクト URL に http://localhost:{}/callback を登録してください。", c.kick_redirect_port))
                            .small()
                            .weak(),
                    );
                }
            }
            let clients = app.oauth_clients();
            let has_id = match p {
                Platform::Twitch => !clients.twitch_id.is_empty(),
                Platform::Youtube => !clients.youtube_id.is_empty(),
                Platform::Kick => !clients.kick_id.is_empty() && !clients.kick_secret.is_empty(),
            };
            let account = app.chat.account(p).clone();
            ui.horizontal(|ui| {
                if let Some(t) = &account.token {
                    let who = if t.login.is_empty() { "ログイン済み".to_string() } else { format!("{} としてログイン中", t.login) };
                    ui.label(RichText::new(format!("✔ {who}")).color(Color32::from_rgb(90, 200, 120)));
                    if ui.button("ログアウト").clicked() {
                        app.chat.sign_out(p);
                    }
                } else if account.pending.is_some() {
                    ui.spinner();
                    if ui.button("キャンセル").clicked() {
                        app.chat.cancel_sign_in(p);
                    }
                } else if ui.add_enabled(has_id, egui::Button::new("ブラウザでログイン")).clicked() {
                    let config = app.config.chat.clone();
                    app.chat.sign_in(p, &config, clients.clone());
                }
            });
            if let Some(msg) = &account.pending {
                ui.label(RichText::new(msg).color(Color32::from_rgb(90, 200, 255)));
            }
            if let Some(e) = &account.error {
                ui.label(RichText::new(e).small().color(Color32::from_rgb(240, 90, 90)));
            }
        }
    });
}

fn chat_filter(app: &mut App, ui: &mut egui::Ui) {
    let errors = app.chat.filter.errors.clone();
    section(ui, RichText::new("コメントのフィルター（NG ワード・NG ユーザー）"), |ui| {
        let f = &mut app.config.chat_filter;
        ui.checkbox(&mut f.enabled, "フィルターを使う");
        ui.add_enabled_ui(f.enabled, |ui| {
            egui::ComboBox::from_label("一致したコメント").selected_text(f.scope.label()).show_ui(ui, |ui| {
                for sc in crate::config::FilterScope::ALL {
                    ui.selectable_value(&mut f.scope, sc, sc.label());
                }
            });
            ui.checkbox(&mut f.hide_urls_on_overlay, "URL を含むコメントは配信画面に出さない");
            ui.label("NG ワード（1 行に 1 つ、大文字・小文字は区別しません）");
            lines_field(ui, "例: 宣伝", &mut f.ng_words);
            ui.checkbox(&mut f.use_regex, "正規表現として扱う");
            for e in &errors {
                ui.label(RichText::new(format!("✖ {e}")).small().color(Color32::from_rgb(255, 90, 90)));
            }
            ui.label("NG ユーザー（1 行に 1 人）");
            lines_field(ui, "例: twitch:someone（サービス名: を省くと全サービス）", &mut f.ng_users);
            ui.label(RichText::new("コメントパネルで右クリック →「〜さんのコメントを非表示」でも追加できます。").small().weak());
        });
    });
}

const RESOLUTIONS: [(&str, u32, u32); 4] = [
    ("1920×1080 (フルHD)", 1920, 1080),
    ("1280×720 (HD)", 1280, 720),
    ("2560×1440 (WQHD)", 2560, 1440),
    ("1080×1920 (縦型/ショート)", 1080, 1920),
];

fn video(app: &mut App, ui: &mut egui::Ui) {
    let live = app.engine.is_busy();
    if live {
        ui.label(RichText::new("配信中・録画中は変更できません").color(Color32::YELLOW));
    }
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

fn alerts(app: &mut App, ui: &mut egui::Ui) {
    use crate::config::AlertKind;
    section(ui, RichText::new("Super Chat・Bits・メンバー・ギフト・レイドのアラート"), |ui| {
        let a = &mut app.config.alerts;
        ui.checkbox(&mut a.enabled, "配信画面にアラートを表示する");
        ui.label(RichText::new("届いた順に 1 件ずつ表示します。NG ユーザー・NG ワードに当たるものは出ません。").small().weak());
        ui.add_enabled_ui(a.enabled, |ui| {
            super::controls::slider(ui, "表示時間", &mut a.duration, 2.0..=20.0, |v| format!("{v:.0} 秒"));
            super::controls::slider(ui, "幅", &mut a.width_fraction, 0.2..=1.0, |v| format!("{:.0}%", v * 100.0));
            super::controls::slider(ui, "横の位置", &mut a.center_x, 0.0..=1.0, |v| format!("{:.0}%", v * 100.0));
            super::controls::slider(ui, "縦の位置", &mut a.center_y, 0.0..=1.0, |v| format!("{:.0}%", v * 100.0));
        });
    });
    let mut test = None;
    for kind in AlertKind::ALL {
        section(ui, RichText::new(format!("{} {}", kind.icon(), kind.label())), |ui| {
            let k = app.config.alerts.kind_mut(kind);
            ui.horizontal(|ui| {
                ui.checkbox(&mut k.enabled, "表示する");
                if ui.button("テスト表示").clicked() {
                    test = Some(kind);
                }
            });
            ui.horizontal(|ui| {
                ui.add_sized([150.0, 18.0], egui::Label::new("効果音"));
                let name = std::path::Path::new(&k.sound_path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "なし".into());
                ui.label(name).on_hover_text(&k.sound_path);
                if ui.small_button("選択…").clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("音声", &["mp3", "wav", "m4a", "aac", "flac", "ogg", "aiff"]).pick_file() {
                        k.sound_path = p.to_string_lossy().into_owned();
                    }
                }
                if !k.sound_path.is_empty() && ui.small_button("なしにする").clicked() {
                    k.sound_path.clear();
                }
            });
            if !k.sound_path.is_empty() {
                super::controls::slider(ui, "音量", &mut k.volume, 0.0..=2.0, |v| format!("{:.0}%", v * 100.0));
            }
        });
    }
    if let Some(kind) = test {
        app.chat.add_test_alert(kind);
    }
}

fn shortcuts(app: &mut App, ui: &mut egui::Ui) {
    use crate::config::Action;
    section(ui, RichText::new("キーボードショートカット"), |ui| {
        ui.label(RichText::new("ボタンを押してから、割り当てたいキーを押します。Esc で割り当てを外します。⌘1〜⌘9 はシーンの切り替えに使います。").small().weak());
        egui::Grid::new("shortcuts").num_columns(3).spacing([12.0, 6.0]).show(ui, |ui| {
            for a in Action::ALL {
                ui.label(a.label());
                let waiting = app.capturing_key == Some(super::KeyTarget::Action(a));
                let key = app.config.shortcuts.key(a);
                let text = if waiting { RichText::new("キーを押す…").color(Color32::from_rgb(90, 200, 255)) } else { RichText::new(super::keys::display(&key)).monospace() };
                if ui.add(egui::Button::new(text).min_size(egui::vec2(120.0, 20.0))).clicked() {
                    app.capturing_key = if waiting { None } else { Some(super::KeyTarget::Action(a)) };
                }
                if key != a.default_key() {
                    if ui.small_button("既定に戻す").on_hover_text(super::keys::display(a.default_key())).clicked() {
                        app.config.shortcuts.set(a, a.default_key());
                    }
                } else {
                    ui.label("");
                }
                ui.end_row();
            }
        });
        // Two actions on one combination: only the first would run.
        let mut seen = std::collections::BTreeMap::new();
        for a in Action::ALL {
            let k = app.config.shortcuts.key(a);
            if k.is_empty() {
                continue;
            }
            if let Some(other) = seen.insert(k.clone(), a) {
                ui.colored_label(Color32::from_rgb(230, 170, 40), format!("⚠ {} が「{}」と「{}」で重なっています", super::keys::display(&k), other.label(), a.label()));
            }
        }
    });
    section(ui, RichText::new("ほかのアプリを使っているときも反応させる"), |ui| {
        ui.checkbox(&mut app.config.shortcuts.global, "システム全体のショートカットにする（ゲーム中などでも配信を操作できます）");
        ui.label(RichText::new("オンにすると、割り当てたキーはほかのアプリでは使えなくなります。効果音のショートカットも対象です。").small().weak());
        if !app.global_failed.is_empty() {
            let list: Vec<String> = app.global_failed.iter().map(|k| super::keys::display(k)).collect();
            ui.colored_label(Color32::from_rgb(230, 170, 40), format!("⚠ 登録できなかったキー（ほかのアプリが使用中など）: {}", list.join(", ")));
        }
    });
}
