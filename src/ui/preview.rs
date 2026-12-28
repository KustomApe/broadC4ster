//! Live preview with the camera bubble and the image/text layers draggable directly on the canvas.

use super::App;
use crate::config::{BackgroundSource, CameraShape};
use crate::render::compositor::bubble_rect;
use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2};
use std::sync::atomic::Ordering;

#[derive(Default)]
pub struct Preview {
    texture: Option<egui::TextureHandle>,
    shown_frame: u64,
    drag_offset: Option<Vec2>,
    /// A layer being moved (ID, pointer offset from its top-left) or resized (ID, true).
    layer_drag: Option<(String, Vec2, bool)>,
}

/// Halves the frame for display when it is large (box filter), to keep uploads cheap.
fn to_color_image(pm: &tiny_skia::Pixmap) -> egui::ColorImage {
    let (w, h) = (pm.width() as usize, pm.height() as usize);
    let src = pm.data();
    if w <= 1280 {
        return egui::ColorImage::from_rgba_premultiplied([w, h], src);
    }
    let (ow, oh) = (w / 2, h / 2);
    let mut out = vec![0u8; ow * oh * 4];
    for y in 0..oh {
        for x in 0..ow {
            let i0 = ((y * 2) * w + x * 2) * 4;
            let i1 = i0 + w * 4;
            let o = (y * ow + x) * 4;
            for c in 0..4 {
                let s = src[i0 + c] as u16 + src[i0 + 4 + c] as u16 + src[i1 + c] as u16 + src[i1 + 4 + c] as u16;
                out[o + c] = (s / 4) as u8;
            }
        }
    }
    egui::ColorImage::from_rgba_premultiplied([ow, oh], &out)
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let avail = ui.available_rect_before_wrap();
    ui.painter().rect_filled(avail, 0.0, Color32::BLACK);

    let counter = app.engine.pipeline.frame_counter.load(Ordering::Relaxed);
    if counter != app.preview.shown_frame {
        if let Some(pm) = app.engine.pipeline.latest.get() {
            let img = to_color_image(&pm);
            match &mut app.preview.texture {
                Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                None => app.preview.texture = Some(ui.ctx().load_texture("preview", img, egui::TextureOptions::LINEAR)),
            }
        }
        app.preview.shown_frame = counter;
    }

    let v = &app.config.video;
    let aspect = v.width as f32 / v.height.max(1) as f32;
    let fit_w = avail.width().min(avail.height() * aspect);
    let fit_h = fit_w / aspect;
    let canvas = Rect::from_center_size(avail.center(), Vec2::new(fit_w, fit_h));
    if let Some(t) = &app.preview.texture {
        ui.painter().image(t.id(), canvas, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
    }

    let response = ui.allocate_rect(avail, egui::Sense::click_and_drag());

    // Layers sit above the camera, so they are picked first (topmost = last drawn).
    let rects = app.engine.layer_rects();
    let to_screen = |r: &[f32; 4]| {
        Rect::from_min_size(Pos2::new(canvas.min.x + r[0] * fit_w, canvas.min.y + r[1] * fit_h), Vec2::new(r[2] * fit_w, r[3] * fit_h))
    };
    let layer_hits: Vec<(String, Rect)> = app
        .config
        .layers
        .iter()
        .rev()
        .filter(|l| l.visible)
        .filter_map(|l| rects.get(&l.id).map(|r| (l.id.clone(), to_screen(r))))
        .collect();
    if response.drag_started() {
        if let Some(p) = response.interact_pointer_pos() {
            if let Some((id, r)) = layer_hits.iter().find(|(_, r)| r.expand(4.0).contains(p)) {
                let grip = Rect::from_center_size(r.right_bottom(), Vec2::splat(18.0));
                app.preview.layer_drag = Some((id.clone(), p - r.min, grip.contains(p)));
                app.studio_select_layer(id);
            }
        }
    }
    if let (Some((id, off, resize)), Some(p)) = (app.preview.layer_drag.clone(), response.interact_pointer_pos()) {
        if response.dragged() {
            if let Some(l) = app.config.layers.iter_mut().find(|l| l.id == id) {
                if resize {
                    let left = canvas.min.x + l.x as f32 * fit_w;
                    l.width = (((p.x - left) / fit_w) as f64).clamp(0.02, 1.0);
                } else {
                    let tl = p - off;
                    l.x = (((tl.x - canvas.min.x) / fit_w) as f64).clamp(-0.5, 1.0);
                    l.y = (((tl.y - canvas.min.y) / fit_h) as f64).clamp(-0.5, 1.0);
                }
            }
        }
    }
    if response.drag_stopped() {
        app.preview.layer_drag = None;
    }
    if response.hovered() || app.preview.layer_drag.is_some() {
        let hover = response.hover_pos();
        let selected = app.selected_layer();
        for (id, r) in &layer_hits {
            let active = app.preview.layer_drag.as_ref().is_some_and(|d| &d.0 == id) || selected.as_deref() == Some(id.as_str());
            let over = hover.is_some_and(|h| r.contains(h));
            if active || over {
                let color = if active { Color32::from_rgb(80, 200, 255) } else { Color32::from_white_alpha(120) };
                ui.painter().rect_stroke(*r, 0.0, Stroke::new(1.5, color), egui::StrokeKind::Outside);
                ui.painter().rect_filled(Rect::from_center_size(r.right_bottom(), Vec2::splat(8.0)), 1.0, color);
            }
        }
        if let Some(h) = hover {
            if let Some((_, r)) = layer_hits.iter().find(|(_, r)| r.expand(4.0).contains(h)) {
                let grip = Rect::from_center_size(r.right_bottom(), Vec2::splat(18.0));
                ui.ctx().set_cursor_icon(if grip.contains(h) { egui::CursorIcon::ResizeHorizontal } else { egui::CursorIcon::Grab });
            }
        }
    }
    if app.preview.layer_drag.is_some() {
        return;
    }

    let cam = app.config.camera.clone();
    let v = &app.config.video;
    let show_handle = cam.enabled && v.background != BackgroundSource::Camera;
    let [rx, ry, rw, rh] = bubble_rect(&cam, v, app.engine.camera_aspect);
    let handle = Rect::from_min_size(
        Pos2::new(canvas.min.x + rx * fit_w, canvas.min.y + ry * fit_h),
        Vec2::new(rw * fit_w, rh * fit_h),
    );

    if show_handle && response.drag_started() {
        if let Some(p) = response.interact_pointer_pos() {
            if handle.expand(8.0).contains(p) {
                app.preview.drag_offset = Some(p - handle.center());
            }
        }
    }
    if let (Some(off), Some(p)) = (app.preview.drag_offset, response.interact_pointer_pos()) {
        if response.dragged() {
            let c = p - off;
            app.config.camera.center_x = (((c.x - canvas.min.x) / fit_w) as f64).clamp(0.0, 1.0);
            app.config.camera.center_y = (((c.y - canvas.min.y) / fit_h) as f64).clamp(0.0, 1.0);
        }
    }
    if response.drag_stopped() {
        app.preview.drag_offset = None;
    }

    let over_layer = response.hover_pos().is_some_and(|h| layer_hits.iter().any(|(_, r)| r.contains(h)));
    if show_handle && !over_layer && (response.hovered() || app.preview.drag_offset.is_some()) {
        let stroke = Stroke::new(2.0, Color32::YELLOW);
        let p = ui.painter();
        match cam.shape {
            CameraShape::Circle => {
                p.circle_stroke(handle.center(), handle.width() / 2.0, stroke);
            }
            shape => {
                let r = if shape == CameraShape::RoundedRect { handle.width() * cam.corner_radius as f32 } else { 0.0 };
                p.rect_stroke(handle, r, stroke, egui::StrokeKind::Inside);
            }
        }
        if response.hovered() && handle.contains(response.hover_pos().unwrap_or_default()) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
    }
}
