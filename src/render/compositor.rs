//! Builds one output frame from the background, the camera bubble and the comment overlay.
//! All geometry is in output pixels with a top-left origin.

use super::RenderConfig;
use super::overlay::{OverlayImage, OverlayLayer};
use crate::config::{BackgroundSource, CameraOverlayConfig, CameraShape, LayerKind, Rgba, VideoConfig};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;
use tiny_skia::{
    FillRule, FilterQuality, Paint, Path, PathBuilder, Pattern, Pixmap, PixmapPaint, Rect, SpreadMode, Transform,
};

/// Size of the bubble in output pixels: a square, or the camera's aspect for the frameless shape.
pub fn bubble_size(cfg: &CameraOverlayConfig, height: f32, camera_aspect: f32) -> (f32, f32) {
    let d = (height * cfg.size as f32).round().max(8.0);
    if cfg.shape == CameraShape::Free { ((d * camera_aspect.max(0.1)).round(), d) } else { (d, d) }
}

/// Frame of the camera bubble in normalized top-left coordinates (for hit testing in the preview).
/// `camera_aspect` (width / height of the camera picture) matters only for the frameless shape.
pub fn bubble_rect(cfg: &CameraOverlayConfig, video: &VideoConfig, camera_aspect: f32) -> [f32; 4] {
    let (w, h) = (video.width as f32, video.height as f32);
    let (bw, bh) = bubble_size(cfg, h, camera_aspect);
    [cfg.center_x as f32 - bw / w / 2.0, cfg.center_y as f32 - bh / h / 2.0, bw / w, bh / h]
}

/// A filled shape of `side`×`side` with its top-left at (x, y).
pub fn shape_path(kind: CameraShape, x: f32, y: f32, side: f32, radius_fraction: f64) -> Option<Path> {
    match kind {
        CameraShape::Circle => PathBuilder::from_circle(x + side / 2.0, y + side / 2.0, side / 2.0),
        CameraShape::Square | CameraShape::Free => Some(PathBuilder::from_rect(Rect::from_xywh(x, y, side, side)?)),
        CameraShape::RoundedRect => {
            rounded_rect(x, y, side, side, side * radius_fraction.clamp(0.0, 0.5) as f32)
        }
    }
}

pub fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w / 2.0).min(h / 2.0).max(0.0);
    if r <= 0.01 {
        return Some(PathBuilder::from_rect(Rect::from_xywh(x, y, w, h)?));
    }
    let k = 0.552_284_8 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn solid(color: Rgba) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(color.skia());
    p.anti_alias = true;
    p
}

/// Scale + translate that fits (or fills) `w`×`h` into the canvas, optionally mirrored.
fn fit_transform(w: f32, h: f32, cw: f32, ch: f32, fill: bool, mirror: bool) -> Transform {
    let s = if fill { (cw / w).max(ch / h) } else { (cw / w).min(ch / h) };
    let tx = (cw - w * s) / 2.0;
    let ty = (ch - h * s) / 2.0;
    if mirror { Transform::from_row(-s, 0.0, 0.0, s, tx + w * s, ty) } else { Transform::from_row(s, 0.0, 0.0, s, tx, ty) }
}

fn quality_for(t: &Transform) -> FilterQuality {
    if (t.sx - 1.0).abs() < 1e-3 && (t.sy - 1.0).abs() < 1e-3 && t.kx == 0.0 && t.ky == 0.0 {
        FilterQuality::Nearest
    } else {
        FilterQuality::Bilinear
    }
}

#[derive(PartialEq, Clone)]
struct ShadowKey {
    shape: CameraShape,
    side: i32,
    radius: i32,
}

#[derive(Default)]
pub struct Compositor {
    shadow: Option<(ShadowKey, Pixmap, f32)>,
    bg_image: Option<(String, Option<Arc<Pixmap>>)>,
    /// Image inserted behind the cut-out person.
    cam_bg_image: Option<(String, Option<Arc<Pixmap>>)>,
    break_image: Option<(String, Option<Arc<Pixmap>>)>,
    /// Images of image layers, by path.
    layer_images: HashMap<String, Option<Arc<Pixmap>>>,
}

/// The camera picture and whether its background has been removed.
pub struct CameraFrame<'a> {
    pub pixmap: &'a Pixmap,
    pub cut_out: bool,
}

impl Compositor {
    pub fn compose(
        &mut self,
        out: &mut Pixmap,
        rc: &RenderConfig,
        screen: Option<&Pixmap>,
        camera: Option<CameraFrame>,
        overlay: Option<&OverlayImage>,
        rects: &mut HashMap<String, [f32; 4]>,
    ) {
        let (video, cam) = (&rc.video, &rc.camera);
        let (cw, ch) = (out.width() as f32, out.height() as f32);
        out.fill(video.background_color.with_alpha(1.0).skia());

        let on_break = rc.break_screen.is_some();
        if let Some(b) = &rc.break_screen {
            if let Some(img) = cached_image(&mut self.break_image, &b.image_path) {
                draw(out, &img, fit_transform(img.width() as f32, img.height() as f32, cw, ch, true, false));
            }
        }
        let background = if on_break { BackgroundSource::Color } else { video.background };
        match background {
            BackgroundSource::Screen => {
                if let Some(s) = screen {
                    let t = fit_transform(s.width() as f32, s.height() as f32, cw, ch, false, false);
                    draw(out, s, t);
                }
            }
            BackgroundSource::Camera => {
                if let Some(c) = &camera {
                    if c.cut_out && cam.remove_background {
                        if let Some(bg) = cached_image(&mut self.cam_bg_image, &cam.background_image_path) {
                            draw(out, &bg, fit_transform(bg.width() as f32, bg.height() as f32, cw, ch, true, false));
                        }
                    }
                    let p = c.pixmap;
                    let t = fit_transform(p.width() as f32, p.height() as f32, cw, ch, true, cam.mirror);
                    draw(out, p, t);
                }
            }
            BackgroundSource::Image => {
                if let Some(img) = self.background_image(&video.background_image_path) {
                    let t = fit_transform(img.width() as f32, img.height() as f32, cw, ch, video.background_image_fill, false);
                    draw(out, &img, t);
                }
            }
            BackgroundSource::Color => {}
        }

        let hide_camera = rc.break_screen.as_ref().is_some_and(|b| b.hide_camera);
        let bubble = cam.enabled && (video.background != BackgroundSource::Camera || on_break) && !hide_camera;
        if bubble {
            if let Some(c) = camera {
                self.camera_bubble(out, c.pixmap, c.cut_out && cam.remove_background, cam);
            }
        }
        // Image layers, then the rendered overlay (text layers, comments, alerts).
        for l in rc.layers.iter().filter(|l| l.visible && l.kind == LayerKind::Image) {
            let Some(img) = self.layer_image(&l.image_path) else { continue };
            let w = (cw * l.width as f32).max(1.0);
            let s = w / img.width() as f32;
            let h = img.height() as f32 * s;
            let (x, y) = (cw * l.x as f32, ch * l.y as f32);
            let t = Transform::from_row(s, 0.0, 0.0, s, x, y);
            let paint = PixmapPaint { opacity: l.opacity.clamp(0.0, 1.0) as f32, quality: FilterQuality::Bilinear, ..PixmapPaint::default() };
            out.draw_pixmap(0, 0, img.as_ref().as_ref(), &paint, t, None);
            rects.insert(l.id.clone(), [x / cw, y / ch, w / cw, h / ch]);
        }
        if let Some(o) = overlay {
            for layer in &o.layers {
                draw_layer(out, layer);
            }
            for (id, r) in &o.rects {
                rects.insert(id.clone(), *r);
            }
        }
    }

    fn layer_image(&mut self, path: &str) -> Option<Arc<Pixmap>> {
        if path.is_empty() {
            return None;
        }
        if !self.layer_images.contains_key(path) {
            if self.layer_images.len() > 32 {
                self.layer_images.clear();
            }
            self.layer_images.insert(path.to_string(), load_image(path).map(Arc::new));
        }
        self.layer_images.get(path).cloned().flatten()
    }

    fn background_image(&mut self, path: &str) -> Option<Arc<Pixmap>> {
        cached_image(&mut self.bg_image, path)
    }

    fn camera_bubble(&mut self, out: &mut Pixmap, cam: &Pixmap, cut_out: bool, cfg: &CameraOverlayConfig) {
        let (cw, ch) = (out.width() as f32, out.height() as f32);
        let (w, h) = (cam.width() as f32, cam.height() as f32);
        let free = cfg.shape == CameraShape::Free;
        let (bw_px, bh_px) = bubble_size(cfg, ch, w / h.max(1.0));
        let d = bh_px;
        let unit = ch / 1080.0;
        let bw = (cfg.border_width as f32 * unit).max(0.0);
        let px = (cw * cfg.center_x as f32 - bw_px / 2.0).round();
        let py = (ch * cfg.center_y as f32 - bh_px / 2.0).round();

        // Crop from the camera (zoom + pan, in mirrored space when mirrored): a square, or the
        // whole frame's aspect when frameless.
        let zoom = (cfg.zoom as f32).max(1.0);
        let crop_w = if free { w } else { w.min(h) } / zoom;
        let crop_h = if free { h } else { w.min(h) } / zoom;
        let crop_x = w / 2.0 + cfg.pan_x as f32 * (w - crop_w) / 2.0 - crop_w / 2.0;
        let crop_y = h / 2.0 + cfg.pan_y as f32 * (h - crop_h) / 2.0 - crop_h / 2.0;
        let (kx, ky) = (bw_px / crop_w, bh_px / crop_h);
        let cam_t = |ox: f32, oy: f32| {
            if cfg.mirror {
                Transform::from_row(-kx, 0.0, 0.0, ky, ox + (w - crop_x) * kx, oy - crop_y * ky)
            } else {
                Transform::from_row(kx, 0.0, 0.0, ky, ox - crop_x * kx, oy - crop_y * ky)
            }
        };

        // Image inserted behind the cut-out person.
        let insert = if cut_out { cached_image(&mut self.cam_bg_image, &cfg.background_image_path) } else { None };
        let see_through = cut_out && insert.is_none();

        if !free && !see_through {
            // Opaque bubble in a fixed shape: cached shadow, ring, then the picture.
            if cfg.shadow {
                let s = d + bw * 2.0;
                let key = ShadowKey { shape: cfg.shape, side: s as i32, radius: (cfg.corner_radius * 1000.0) as i32 };
                if self.shadow.as_ref().map(|(k, _, _)| k) != Some(&key) {
                    self.shadow = make_shadow(cfg.shape, s, cfg.corner_radius, d * 0.03).map(|(p, m)| (key.clone(), p, m));
                }
                if let Some((_, pm, margin)) = &self.shadow {
                    out.draw_pixmap(
                        (px - bw - margin).round() as i32,
                        (py - bw + d * 0.025 - margin).round() as i32,
                        pm.as_ref(),
                        &PixmapPaint::default(),
                        Transform::identity(),
                        None,
                    );
                }
            }
            if bw > 0.0 {
                if let Some(path) = shape_path(cfg.shape, px - bw, py - bw, d + bw * 2.0, cfg.corner_radius) {
                    out.fill_path(&path, &solid(cfg.border_color.with_alpha(1.0)), FillRule::Winding, Transform::identity(), None);
                }
            }
            let Some(path) = shape_path(cfg.shape, px, py, d, cfg.corner_radius) else { return };
            if let Some(bg) = &insert {
                let t = fit_transform(bg.width() as f32, bg.height() as f32, bw_px, bh_px, true, false).post_translate(px, py);
                fill_with(out, &path, bg, t);
            }
            fill_with(out, &path, cam, cam_t(px, py));
            return;
        }

        // Frameless, or see-through: draw the picture on its own layer so the outline and
        // shadow can follow its alpha (the person when cut out).
        let margin = (bw + d * 0.03 * 3.0 + d * 0.025).ceil() + 2.0;
        let (lw, lh) = ((bw_px + margin * 2.0) as u32, (bh_px + margin * 2.0) as u32);
        let Some(mut pic) = Pixmap::new(lw, lh) else { return };
        let (ox, oy) = (margin, margin);
        let clip = if free {
            Rect::from_xywh(ox, oy, bw_px, bh_px).map(PathBuilder::from_rect)
        } else {
            shape_path(cfg.shape, ox, oy, d, cfg.corner_radius)
        };
        let Some(clip) = clip else { return };
        if let Some(bg) = &insert {
            let t = fit_transform(bg.width() as f32, bg.height() as f32, bw_px, bh_px, true, false).post_translate(ox, oy);
            fill_with(&mut pic, &clip, bg, t);
        }
        fill_with(&mut pic, &clip, cam, cam_t(ox, oy));

        let alpha: Vec<f32> = pic.data().chunks_exact(4).map(|p| p[3] as f32).collect();
        let (lw_u, lh_u) = (lw as usize, lh as usize);
        let mut layer = Pixmap::new(lw, lh).unwrap_or_else(|| pic.clone());

        // Drop shadow of the outline.
        if cfg.shadow {
            let grow = if free { bw } else { 0.0 };
            let mut a = alpha.clone();
            if grow >= 0.5 {
                dilate(&mut a, lw_u, lh_u, grow.round() as usize);
            }
            let sigma = d * 0.03;
            let r = ((sigma * sigma * 12.0 / 3.0 + 1.0).sqrt() / 2.0).round().max(1.0) as usize;
            for _ in 0..3 {
                box_blur(&mut a, lw_u, lh_u, r);
            }
            let dy = (d * 0.025).round() as usize;
            let data = layer.data_mut();
            for y in dy..lh_u {
                for x in 0..lw_u {
                    let v = (a[(y - dy) * lw_u + x] * 0.55).round().clamp(0.0, 255.0) as u8;
                    data[(y * lw_u + x) * 4 + 3] = v;
                }
            }
        }

        // Outline in the border color.
        if bw > 0.0 {
            if free {
                let mut a = alpha.clone();
                dilate(&mut a, lw_u, lh_u, bw.round() as usize);
                let [r, g, b, _] = cfg.border_color.to_u8();
                let mut ring = Pixmap::new(lw, lh).unwrap_or_else(|| pic.clone());
                for (p, v) in ring.data_mut().chunks_exact_mut(4).zip(&a) {
                    let av = v.round().clamp(0.0, 255.0) as u16;
                    p[0] = ((r as u16 * av + 127) / 255) as u8;
                    p[1] = ((g as u16 * av + 127) / 255) as u8;
                    p[2] = ((b as u16 * av + 127) / 255) as u8;
                    p[3] = av as u8;
                }
                layer.draw_pixmap(0, 0, ring.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            } else {
                // The inside is transparent, so draw only the ring itself.
                let mut pb = PathBuilder::new();
                if let Some(outer) = shape_path(cfg.shape, ox - bw, oy - bw, d + bw * 2.0, cfg.corner_radius) {
                    pb.push_path(&outer);
                }
                if let Some(inner) = shape_path(cfg.shape, ox, oy, d, cfg.corner_radius) {
                    pb.push_path(&inner);
                }
                if let Some(ring) = pb.finish() {
                    layer.fill_path(&ring, &solid(cfg.border_color.with_alpha(1.0)), FillRule::EvenOdd, Transform::identity(), None);
                }
            }
        }
        layer.draw_pixmap(0, 0, pic.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        out.draw_pixmap((px - ox) as i32, (py - oy) as i32, layer.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
    }
}

/// Clock for scrolling layers, shared by every frame.
fn epoch() -> Instant {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *START.get_or_init(Instant::now)
}

/// Draws one overlay layer: at its place, or (a ticker) scrolled within its clip width.
fn draw_layer(out: &mut Pixmap, layer: &OverlayLayer) {
    let paint = PixmapPaint { opacity: layer.opacity, ..PixmapPaint::default() };
    let Some(sc) = &layer.scroll else {
        out.draw_pixmap(layer.x, layer.y, layer.pixmap.as_ref(), &paint, Transform::identity(), None);
        return;
    };
    let (clip_w, h) = (sc.clip_w.max(1) as u32, layer.pixmap.height());
    let Some(mut clip) = Pixmap::new(clip_w, h) else { return };
    if let Some(bg) = sc.background {
        clip.fill(bg.skia());
    }
    let pw = layer.pixmap.width() as f32;
    // The text enters from the right edge and leaves on the left, then comes round again.
    let period = pw + clip_w as f32;
    let shift = (epoch().elapsed().as_secs_f32() * sc.speed).rem_euclid(period);
    let x = clip_w as f32 - shift;
    for dx in [x, x + period] {
        if dx < clip_w as f32 && dx + pw > 0.0 {
            clip.draw_pixmap(dx.round() as i32, 0, layer.pixmap.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        }
    }
    out.draw_pixmap(layer.x, layer.y, clip.as_ref(), &paint, Transform::identity(), None);
}

fn cached_image(slot: &mut Option<(String, Option<Arc<Pixmap>>)>, path: &str) -> Option<Arc<Pixmap>> {
    if path.is_empty() {
        return None;
    }
    if slot.as_ref().map(|(p, _)| p.as_str()) != Some(path) {
        *slot = Some((path.to_string(), load_image(path).map(Arc::new)));
    }
    slot.as_ref().and_then(|(_, i)| i.clone())
}

/// Fills `path` with `src` placed by `t`.
fn fill_with(out: &mut Pixmap, path: &Path, src: &Pixmap, t: Transform) {
    let paint = Paint {
        shader: Pattern::new(src.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, 1.0, t),
        anti_alias: true,
        ..Paint::default()
    };
    out.fill_path(path, &paint, FillRule::Winding, Transform::identity(), None);
}

/// Grows the alpha outward by `r` pixels (separable max filter).
fn dilate(a: &mut [f32], w: usize, h: usize, r: usize) {
    if r == 0 {
        return;
    }
    let mut tmp = vec![0.0f32; a.len()];
    for y in 0..h {
        let row = &a[y * w..(y + 1) * w];
        for x in 0..w {
            let (lo, hi) = (x.saturating_sub(r), (x + r).min(w - 1));
            tmp[y * w + x] = row[lo..=hi].iter().fold(0.0f32, |m, v| m.max(*v));
        }
    }
    for x in 0..w {
        for y in 0..h {
            let (lo, hi) = (y.saturating_sub(r), (y + r).min(h - 1));
            a[y * w + x] = (lo..=hi).fold(0.0f32, |m, yy| m.max(tmp[yy * w + x]));
        }
    }
}

fn draw(out: &mut Pixmap, src: &Pixmap, t: Transform) {
    let paint = PixmapPaint { quality: quality_for(&t), ..PixmapPaint::default() };
    out.draw_pixmap(0, 0, src.as_ref(), &paint, t, None);
}

pub fn load_image(path: &str) -> Option<Pixmap> {
    let img = image::open(path).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    let mut pm = Pixmap::new(w, h)?;
    for (d, s) in pm.data_mut().chunks_exact_mut(4).zip(img.as_raw().chunks_exact(4)) {
        let a = s[3] as u16;
        d[0] = ((s[0] as u16 * a + 127) / 255) as u8;
        d[1] = ((s[1] as u16 * a + 127) / 255) as u8;
        d[2] = ((s[2] as u16 * a + 127) / 255) as u8;
        d[3] = s[3];
    }
    Some(pm)
}

/// A blurred black shape (55% opacity), with a margin around it for the blur. Returns (pixmap, margin).
fn make_shadow(shape: CameraShape, side: f32, radius: f64, sigma: f32) -> Option<(Pixmap, f32)> {
    let margin = (sigma * 3.0).ceil().max(1.0);
    let size = (side + margin * 2.0).ceil() as u32;
    let mut pm = Pixmap::new(size, size)?;
    let path = shape_path(shape, margin, margin, side, radius)?;
    pm.fill_path(&path, &solid(Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.55 }), FillRule::Winding, Transform::identity(), None);
    // Three box blurs approximate a gaussian. Only alpha matters: the color is black.
    let mut alpha: Vec<f32> = pm.data().chunks_exact(4).map(|p| p[3] as f32).collect();
    let r = ((sigma * sigma * 12.0 / 3.0 + 1.0).sqrt() / 2.0).round().max(1.0) as usize;
    for _ in 0..3 {
        box_blur(&mut alpha, size as usize, size as usize, r);
    }
    for (p, a) in pm.data_mut().chunks_exact_mut(4).zip(alpha) {
        p[0] = 0;
        p[1] = 0;
        p[2] = 0;
        p[3] = a.round().clamp(0.0, 255.0) as u8;
    }
    Some((pm, margin))
}

pub fn box_blur(a: &mut [f32], w: usize, h: usize, r: usize) {
    let mut tmp = vec![0.0f32; a.len()];
    let div = (2 * r + 1) as f32;
    for y in 0..h {
        let row = &a[y * w..(y + 1) * w];
        let mut sum: f32 = (0..=r).map(|i| row[i.min(w - 1)]).sum::<f32>() + row[0] * r as f32;
        for x in 0..w {
            tmp[y * w + x] = sum / div;
            let add = row[(x + r + 1).min(w - 1)];
            let sub = row[x.saturating_sub(r)];
            sum += add - sub;
        }
    }
    for x in 0..w {
        let col = |y: usize| tmp[y.min(h - 1) * w + x];
        let mut sum: f32 = (0..=r).map(col).sum::<f32>() + col(0) * r as f32;
        for y in 0..h {
            a[y * w + x] = sum / div;
            sum += col(y + r + 1) - col(y.saturating_sub(r));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes a sheet of camera modes to $BROADC4STER_PNG for a visual check.
    #[test]
    #[ignore]
    fn camera_modes_png() {
        let Ok(path) = std::env::var("BROADC4STER_PNG") else { return };
        // A blob-shaped "person" (head + shoulders) on a transparent background.
        let (w, h) = (320u32, 180u32);
        let mut cam = Pixmap::new(w, h).unwrap();
        for y in 0..h {
            for x in 0..w {
                let (fx, fy) = (x as f32, y as f32);
                let head = ((fx - 160.0) / 40.0).powi(2) + ((fy - 70.0) / 48.0).powi(2) < 1.0;
                let body = ((fx - 160.0) / 95.0).powi(2) + ((fy - 200.0) / 85.0).powi(2) < 1.0;
                if head || body {
                    let i = ((y * w + x) * 4) as usize;
                    cam.data_mut()[i..i + 4].copy_from_slice(&[230, 170, 120, 255]);
                }
            }
        }
        let mut video = VideoConfig { width: 1280, height: 720, background: BackgroundSource::Color, ..Default::default() };
        video.background_color = Rgba::rgb(0.2, 0.35, 0.55);
        let mut sheet = Pixmap::new(1280, 720).unwrap();
        sheet.fill(video.background_color.skia());
        let mut comp = Compositor::default();
        let cases = [
            (CameraShape::Free, 0.2, 0.3, true),
            (CameraShape::Circle, 0.55, 0.3, true),
            (CameraShape::RoundedRect, 0.85, 0.3, true),
            (CameraShape::Free, 0.2, 0.78, false),
            (CameraShape::Circle, 0.55, 0.78, false),
        ];
        for (shape, cx, cy, cut) in cases {
            let cfg = CameraOverlayConfig {
                shape,
                center_x: cx,
                center_y: cy,
                size: 0.35,
                remove_background: true,
                ..Default::default()
            };
            comp.camera_bubble(&mut sheet, &cam, cut, &cfg);
        }
        sheet.save_png(path).unwrap();
    }

    #[test]
    fn frameless_cut_out_follows_the_person() {
        let video = VideoConfig { width: 320, height: 180, background: BackgroundSource::Color, ..Default::default() };
        let cam_cfg = CameraOverlayConfig {
            center_x: 0.5,
            center_y: 0.5,
            size: 0.8,
            shape: CameraShape::Free,
            mirror: false,
            border_width: 30.0, // 5 px at 180p
            border_color: Rgba::rgb(1.0, 0.0, 0.0),
            shadow: true,
            remove_background: true,
            ..Default::default()
        };
        // Camera picture: left half opaque green "person", right half transparent.
        let mut cam = Pixmap::new(64, 36).unwrap();
        for (i, p) in cam.data_mut().chunks_exact_mut(4).enumerate() {
            if i % 64 < 32 {
                p.copy_from_slice(&[0, 255, 0, 255]);
            }
        }
        let mut out = Pixmap::new(320, 180).unwrap();
        let bg = video.background_color.with_alpha(1.0).skia().to_color_u8();
        Compositor::default().compose(&mut out, &crate::render::RenderConfig { video: video.clone(), camera: cam_cfg.clone(), ..Default::default() }, None, Some(CameraFrame { pixmap: &cam, cut_out: true }), None, &mut std::collections::HashMap::new());
        // Inside the person: green. Right of it: the background shows through (not black, not green).
        let person = out.pixel(110, 90).unwrap();
        assert_eq!((person.red(), person.green()), (0, 255));
        let right = out.pixel(250, 60).unwrap();
        assert_eq!((right.red(), right.green(), right.blue()), (bg.red(), bg.green(), bg.blue()));
        // Just right of the person's edge (x = 160): the red outline.
        let edge = out.pixel(162, 90).unwrap();
        assert!(edge.red() > 200 && edge.green() < 60, "{edge:?}");
    }

    #[test]
    fn composes_bubble_over_color() {
        let video = VideoConfig { width: 320, height: 180, background: BackgroundSource::Color, ..Default::default() };
        let cam_cfg = CameraOverlayConfig { center_x: 0.5, center_y: 0.5, border_width: 0.0, shadow: true, ..Default::default() };
        let mut cam = Pixmap::new(64, 48).unwrap();
        cam.fill(tiny_skia::Color::from_rgba8(0, 255, 0, 255));
        let mut out = Pixmap::new(320, 180).unwrap();
        Compositor::default().compose(&mut out, &crate::render::RenderConfig { video: video.clone(), camera: cam_cfg.clone(), ..Default::default() }, None, Some(CameraFrame { pixmap: &cam, cut_out: false }), None, &mut std::collections::HashMap::new());
        let center = out.pixel(160, 90).unwrap();
        assert_eq!((center.red(), center.green(), center.blue()), (0, 255, 0));
        let corner = out.pixel(0, 0).unwrap();
        assert_eq!(corner.alpha(), 255);
        assert_ne!(corner.green(), 255);
    }
}
