//! Merged chat list with connection status, platform filter and spotlight.

use super::App;
use crate::chat::filter::{Verdict, user_entry};
use crate::chat::{ChatMessage, ConnState};
use crate::config::Platform;
use eframe::egui::{self, Color32, RichText};

pub struct ChatView {
    filter: Option<Platform>,
    auto_scroll: bool,
    /// The comment being written.
    draft: String,
    /// Platforms to post to.
    post_to: [bool; 3],
}

impl Default for ChatView {
    fn default() -> Self {
        ChatView { filter: None, auto_scroll: true, draft: String::new(), post_to: [true; 3] }
    }
}

/// The box for posting a comment, shown once an account is signed in.
fn composer(app: &mut App, ui: &mut egui::Ui) {
    let signed: Vec<(usize, Platform)> = Platform::ALL.iter().copied().enumerate().filter(|(_, p)| app.chat.can_post(*p)).collect();
    if signed.is_empty() {
        ui.label(RichText::new("設定 → チャット でログインすると、ここからコメントを投稿できます").small().weak());
        return;
    }
    ui.horizontal(|ui| {
        ui.label(RichText::new("投稿先").small());
        for (i, p) in &signed {
            let name = app.chat.account(*p).token.as_ref().map(|t| t.login.clone()).unwrap_or_default();
            ui.checkbox(&mut app.chat_view.post_to[*i], RichText::new(p.display_name()).small()).on_hover_text(format!("{name} として投稿"));
        }
        if app.chat.sending > 0 {
            ui.spinner();
        }
    });
    let mut send = false;
    ui.horizontal(|ui| {
        let r = ui.add(
            egui::TextEdit::singleline(&mut app.chat_view.draft)
                .hint_text("コメントを入力（Enter で送信）")
                .desired_width(ui.available_width() - 52.0)
                .char_limit(500),
        );
        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            send = true;
            r.request_focus();
        }
        if ui.button("送信").clicked() {
            send = true;
        }
    });
    if send && !app.chat_view.draft.trim().is_empty() {
        let to: Vec<Platform> = signed.iter().filter(|(i, _)| app.chat_view.post_to[*i]).map(|(_, p)| *p).collect();
        if !to.is_empty() {
            let clients = app.oauth_clients();
            let text = std::mem::take(&mut app.chat_view.draft);
            app.chat.post(&to, &text, &app.config.chat, &clients);
        }
    }
    for (p, e) in &app.chat.send_errors {
        ui.label(RichText::new(format!("{}: 送信できませんでした — {e}", p.display_name())).small().color(Color32::from_rgb(240, 90, 90)));
    }
}

fn state_color(s: &ConnState) -> Color32 {
    match s {
        ConnState::Connected => Color32::from_rgb(60, 200, 90),
        ConnState::Connecting => Color32::from_rgb(230, 200, 40),
        ConnState::Error(_) => Color32::from_rgb(230, 60, 60),
        ConnState::Disconnected => Color32::GRAY,
    }
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.heading("コメント");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if app.chat.is_any_connected() {
                if ui.button("切断").clicked() {
                    app.chat.disconnect_all();
                }
            } else if ui.add(egui::Button::new(RichText::new("チャット接続").strong()).fill(Color32::from_rgb(40, 110, 220))).clicked() {
                app.chat.connect(&app.config.chat, &app.secrets.youtube_api_key);
            }
        });
    });
    ui.horizontal(|ui| {
        for p in Platform::ALL {
            let st = app.chat.state(p).clone();
            ui.label(RichText::new("●").color(state_color(&st)).small());
            ui.label(RichText::new(p.display_name()).small()).on_hover_text(format!("{}: {}", p.display_name(), st.label()));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.checkbox(&mut app.chat_view.auto_scroll, RichText::new("自動スクロール").small());
        });
    });
    ui.horizontal(|ui| {
        ui.selectable_value(&mut app.chat_view.filter, None, "すべて");
        for p in Platform::ALL {
            ui.selectable_value(&mut app.chat_view.filter, Some(p), p.display_name());
        }
    });
    if let Some(info) = &app.chat.youtube_info {
        ui.label(RichText::new(format!("YouTube: {info}")).small().color(Color32::from_rgb(240, 160, 40)));
    }
    if *app.chat.state(Platform::Youtube) == ConnState::Connected {
        let units = app.chat.youtube_units_today;
        let color = if units > 8_000 { Color32::from_rgb(240, 90, 90) } else { Color32::GRAY };
        ui.label(RichText::new(format!("YouTube API 本日の使用量: {units} / 10,000")).small().color(color));
    }
    for p in Platform::ALL {
        if let ConnState::Error(msg) = app.chat.state(p) {
            ui.label(RichText::new(format!("{}: {msg}", p.display_name())).small().color(Color32::from_rgb(240, 90, 90)));
        }
    }
    ui.separator();

    egui::Panel::bottom("chat_composer").show(ui, |ui| {
        ui.add_space(4.0);
        composer(app, ui);
        ui.add_space(2.0);
    });

    let spotlight = app.chat.spotlight.as_ref().map(|(m, _)| m.clone());
    if let Some(s) = &spotlight {
        egui::Panel::bottom("spotlight_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("★").color(Color32::YELLOW));
                ui.label(RichText::new(format!("スポットライト中: {}", s.author)).small());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button("解除").clicked() {
                        app.spotlight(None);
                    }
                });
            });
        });
    }

    let filter = app.chat_view.filter;
    let visible: Vec<(ChatMessage, Verdict)> = app
        .chat
        .messages
        .iter()
        .filter(|m| filter.is_none_or(|f| m.platform == f))
        .map(|m| (m.clone(), app.chat.filter.judge(m)))
        .filter(|(_, v)| *v != Verdict::Hidden)
        .collect();
    let hidden = app.chat.messages.iter().filter(|m| app.chat.filter.judge(m) == Verdict::Hidden).count();
    if hidden > 0 {
        ui.label(RichText::new(format!("フィルターで {hidden} 件を非表示中")).small().weak());
    }
    let mut clicked: Option<Option<ChatMessage>> = None;
    let mut block_user: Option<String> = None;
    egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(app.chat_view.auto_scroll).show(ui, |ui| {
        for (m, verdict) in &visible {
            let panel_only = *verdict == Verdict::PanelOnly;
            let is_spot = spotlight.as_ref().is_some_and(|s| s.id == m.id);
            let bg = if is_spot {
                Color32::from_rgba_unmultiplied(255, 220, 0, 46)
            } else if m.highlight.is_some() {
                Color32::from_rgba_unmultiplied(255, 140, 0, 26)
            } else {
                Color32::TRANSPARENT
            };
            let resp = egui::Frame::new().fill(bg).corner_radius(6.0).inner_margin(egui::Margin::symmetric(4, 3)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(4.0, 32.0), egui::Sense::hover());
                    ui.painter().rect_filled(rect, 2.0, m.platform.brand_color().egui());
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            if m.is_owner {
                                ui.label(RichText::new("👑").small());
                            }
                            if m.is_moderator {
                                ui.label(RichText::new("🔧").small());
                            }
                            let name_color = m.author_color.map(|c| c.egui()).unwrap_or(Color32::from_rgb(120, 170, 255));
                            ui.label(RichText::new(&m.author).small().strong().color(name_color));
                            if let Some(h) = &m.highlight {
                                ui.label(RichText::new(h).small().strong().color(Color32::from_rgb(255, 150, 0)));
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                ui.label(RichText::new(m.received_wall.format("%H:%M").to_string()).size(9.0).weak());
                            });
                        });
                        if panel_only {
                            ui.add(egui::Label::new(RichText::new(&m.text).weak()).wrap()).on_hover_text("フィルターにより配信画面には表示されません");
                        } else {
                            ui.add(egui::Label::new(&m.text).wrap());
                        }
                    });
                });
            });
            let r = resp.response.interact(egui::Sense::click());
            if r.double_clicked() {
                clicked = Some(Some(m.clone()));
            }
            r.context_menu(|ui| {
                if ui.button("配信画面でスポットライト表示").clicked() {
                    clicked = Some(Some(m.clone()));
                    ui.close();
                }
                if ui.button("コピー").clicked() {
                    ui.ctx().copy_text(format!("{}: {}", m.author, m.text));
                    ui.close();
                }
                ui.separator();
                if ui.button(format!("{} さんのコメントを非表示", m.author)).clicked() {
                    block_user = Some(user_entry(m));
                    ui.close();
                }
            });
        }
    });
    if let Some(m) = clicked {
        app.spotlight(m);
    }
    if let Some(u) = block_user {
        let f = &mut app.config.chat_filter;
        f.enabled = true;
        if !f.ng_users.contains(&u) {
            f.ng_users.push(u);
        }
    }
}
