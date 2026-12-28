//! "配信の状態" window: bitrate, frame rate, encoding speed, dropped frames and CPU over the
//! last minutes, each destination's sending state, and warnings.

use super::App;
use crate::health::HealthSample;
use crate::streamer::{SinkKind, SinkState};
use eframe::egui::{self, Color32, RichText, Stroke};
use std::time::Instant;

pub fn window(app: &mut App, ctx: &egui::Context) {
    let mut open = app.show_health;
    egui::Window::new("配信の状態").open(&mut open).default_size([620.0, 560.0]).collapsible(false).show(ctx, |ui| {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| body(app, ui));
    });
    app.show_health = open;
}

fn body(app: &mut App, ui: &mut egui::Ui) {
    let e = &app.engine;
    if !e.is_busy() {
        ui.label(RichText::new("配信または録画を始めると、ここに状態が表示されます。").weak());
        if e.health.samples.is_empty() {
            return;
        }
        ui.label(RichText::new("（直前のセッションの記録）").small().weak());
    }

    if e.health.warnings.is_empty() {
        if e.is_busy() {
            ui.label(RichText::new("✔ 問題は見つかっていません").color(Color32::from_rgb(90, 210, 120)));
        }
    } else {
        egui::Frame::new().fill(Color32::from_rgb(80, 55, 20)).corner_radius(6.0).inner_margin(8).show(ui, |ui| {
            ui.set_width(ui.available_width());
            for w in &e.health.warnings {
                ui.add(egui::Label::new(RichText::new(format!("⚠ {w}")).color(Color32::from_rgb(255, 200, 120))).wrap());
            }
        });
    }
    ui.add_space(6.0);

    let samples: Vec<HealthSample> = e.health.samples.iter().copied().collect();
    let last = samples.last().copied().unwrap_or_default();
    let v = &app.config.video;
    egui::Grid::new("health_now").num_columns(4).spacing([18.0, 4.0]).show(ui, |ui| {
        ui.label(RichText::new("ビットレート").weak());
        ui.label(RichText::new(format!("{:.0} kbps", last.bitrate_kbps)).monospace().strong());
        ui.label(RichText::new("設定").weak());
        ui.label(RichText::new(format!("{} + {} kbps", v.bitrate_kbps, v.audio_bitrate_kbps)).monospace());
        ui.end_row();
        ui.label(RichText::new("フレームレート").weak());
        ui.label(RichText::new(format!("{:.1} fps", last.fps)).monospace().strong());
        ui.label(RichText::new("エンコード速度").weak());
        let speed_color = if last.speed > 0.0 && last.speed < 0.95 { Color32::from_rgb(255, 120, 80) } else { Color32::LIGHT_GRAY };
        ui.label(RichText::new(format!("{:.2}x", last.speed)).monospace().strong().color(speed_color));
        ui.end_row();
        ui.label(RichText::new("合成の遅れ").weak());
        ui.label(RichText::new(format!("{:.0} フレーム/秒", last.repeated)).monospace());
        ui.label(RichText::new("フレーム落ち").weak());
        ui.label(RichText::new(format!("{:.0} フレーム/秒", last.late + last.dropped)).monospace());
        ui.end_row();
        ui.label(RichText::new("CPU (アプリ)").weak());
        ui.label(RichText::new(format!("{:.0}%", last.cpu_app)).monospace());
        ui.label(RichText::new("CPU (ffmpeg)").weak());
        ui.label(RichText::new(format!("{:.0}%", last.cpu_ffmpeg)).monospace());
        ui.end_row();
    });
    ui.label(RichText::new(format!("CPU は 1 コア = 100%（この Mac は {} コア）", e.health.cores)).small().weak());
    ui.add_space(8.0);

    let target_kbps = (v.bitrate_kbps + v.audio_bitrate_kbps) as f64;
    chart(ui, "ビットレート (kbps)", &samples, |s| s.bitrate_kbps, Some(target_kbps), Color32::from_rgb(90, 160, 255));
    chart(ui, "フレームレート (fps)", &samples, |s| s.fps, Some(v.fps as f64), Color32::from_rgb(110, 210, 140));
    chart(ui, "エンコード速度 (x)", &samples, |s| s.speed, Some(1.0), Color32::from_rgb(230, 200, 80));
    chart(ui, "重複・落ちたフレーム (/秒)", &samples, |s| s.repeated + s.late + s.dropped, None, Color32::from_rgb(240, 110, 90));
    chart(ui, "CPU (%)", &samples, |s| s.cpu_app + s.cpu_ffmpeg, None, Color32::from_rgb(190, 130, 240));

    ui.add_space(8.0);
    ui.label(RichText::new("配信先").strong());
    let sinks: Vec<_> = app.engine.sinks.iter().map(|s| (s.id, s.label.clone(), s.kind, s.state.clone(), s.stats)).collect();
    if sinks.is_empty() {
        ui.label(RichText::new("（なし）").weak());
    }
    let mut reconnect = None;
    egui::Grid::new("health_sinks").num_columns(5).striped(true).spacing([14.0, 4.0]).show(ui, |ui| {
        for (id, label, kind, state, stats) in sinks {
            ui.label(RichText::new(label).strong());
            let (text, color) = match &state {
                SinkState::Live => ("送信中".to_string(), Color32::from_rgb(90, 210, 120)),
                SinkState::Starting => ("接続中…".to_string(), Color32::from_rgb(230, 200, 60)),
                SinkState::Reconnecting { attempt, max, at } => (
                    format!("再接続待ち {attempt}/{max}（{}秒）", at.saturating_duration_since(Instant::now()).as_secs() + 1),
                    Color32::from_rgb(240, 160, 40),
                ),
                SinkState::Failed => ("失敗".to_string(), Color32::from_rgb(240, 90, 90)),
                SinkState::Stopped => ("停止".to_string(), Color32::GRAY),
            };
            ui.label(RichText::new(text).color(color));
            ui.label(RichText::new(stats.map(|s| format!("{:.0} kbps", s.bitrate_kbps)).unwrap_or_else(|| "-".into())).monospace());
            if kind == SinkKind::Destination {
                let backlog = app.engine.backlog_secs(id, &app.config);
                let c = if backlog > 2.0 { Color32::from_rgb(240, 120, 80) } else { Color32::GRAY };
                ui.label(RichText::new(format!("待ち {backlog:.1} 秒")).monospace().color(c));
                if ui.small_button("再接続").clicked() {
                    reconnect = Some(id);
                }
            } else {
                ui.label(RichText::new("録画").weak());
                ui.label("");
            }
            ui.end_row();
        }
    });
    if let Some(id) = reconnect {
        app.engine.reconnect(id);
    }
}

/// A line chart of the last minutes, with an optional dashed reference line (the target).
fn chart(ui: &mut egui::Ui, title: &str, samples: &[HealthSample], f: impl Fn(&HealthSample) -> f64, reference: Option<f64>, color: Color32) {
    ui.label(RichText::new(title).small().weak());
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 56.0), egui::Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 4.0, Color32::from_gray(28));
    let values: Vec<f64> = samples.iter().map(&f).collect();
    let max = values.iter().copied().fold(reference.unwrap_or(0.0) * 1.2, f64::max).max(1e-6);
    let n = values.len().max(2);
    let x = |i: usize| rect.left() + rect.width() * i as f32 / (n - 1) as f32;
    let y = |v: f64| rect.bottom() - 4.0 - (rect.height() - 8.0) * (v / max).clamp(0.0, 1.0) as f32;
    if let Some(r) = reference {
        let yy = y(r);
        let mut xx = rect.left();
        while xx < rect.right() {
            p.line_segment([egui::pos2(xx, yy), egui::pos2((xx + 6.0).min(rect.right()), yy)], Stroke::new(1.0, Color32::from_gray(90)));
            xx += 12.0;
        }
    }
    let points: Vec<egui::Pos2> = values.iter().enumerate().map(|(i, v)| egui::pos2(x(i), y(*v))).collect();
    if points.len() >= 2 {
        p.add(egui::Shape::line(points, Stroke::new(1.5, color)));
    }
    p.text(rect.right_top() + egui::vec2(-4.0, 2.0), egui::Align2::RIGHT_TOP, format!("{max:.0}"), egui::FontId::monospace(9.0), Color32::from_gray(120));
    if let Some(last) = values.last() {
        p.text(rect.left_top() + egui::vec2(4.0, 2.0), egui::Align2::LEFT_TOP, format!("{last:.1}"), egui::FontId::monospace(10.0), color);
    }
}
