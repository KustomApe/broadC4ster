//! Builds one output frame from the background, the camera bubble and the comment overlay.
//! All geometry is in output pixels with a top-left origin.

use super::overlay::OverlayImage;
use crate::config::{BackgroundSource, CameraOverlayConfig, CameraShape, Rgba, VideoConfig};
use std::sync::Arc;
use tiny_skia::{
    FillRule, FilterQuality, Paint, Path, PathBuilder, Pattern, Pixmap, PixmapPaint, Rect, SpreadMode, Transform,
};

/// Frame of the camera bubble in normalized top-left coordinates (for hit testing in the preview).
pub fn bubble_rect(cfg: &CameraOverlayConfig, video: &VideoConfig) -> [f32; 4] {
    let (w, h) = (video.width as f64, video.height as f64);
    let d = h * cfg.size;
    [
        (cfg.center_x - d / w / 2.0) as f32,
        (cfg.center_y - d / h / 2.0) as f32,
        (d / w) as f32,
        (d / h) as f32,
    ]
}

/// A filled shape of `side`×`side` with its top-left at (x, y).
pub fn shape_path(kind: CameraShape, x: f32, y: f32, side: f32, radius_fraction: f64) -> Option<Path> {
    match kind {
        CameraShape::Circle => PathBuilder::from_circle(x + side / 2.0, y + side / 2.0, side / 2.0),
        CameraShape::Square => Some(PathBuilder::from_rect(Rect::from_xywh(x, y, side, side)?)),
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
}

impl Compositor {
    pub fn compose(
        &mut self,
        out: &mut Pixmap,
        video: &VideoConfig,
        cam: &CameraOverlayConfig,
        screen: Option<&Pixmap>,
        camera: Option<&Pixmap>,
        overlay: Option<&OverlayImage>,
    ) {
        let (cw, ch) = (out.width() as f32, out.height() as f32);
        out.fill(video.background_color.with_alpha(1.0).skia());

        match video.background {
            BackgroundSource::Screen => {
                if let Some(s) = screen {
                    let t = fit_transform(s.width() as f32, s.height() as f32, cw, ch, false, false);
                    draw(out, s, t);
                }
            }
            BackgroundSource::Camera => {
                if let Some(c) = camera {
                    let t = fit_transform(c.width() as f32, c.height() as f32, cw, ch, true, cam.mirror);
                    draw(out, c, t);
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

        if cam.enabled && video.background != BackgroundSource::Camera {
            if let Some(c) = camera {
                self.camera_bubble(out, c, cam);
            }
        }
        if let Some(o) = overlay {
            for layer in &o.layers {
                out.draw_pixmap(layer.x, layer.y, layer.pixmap.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
            }
        }
    }

    fn background_image(&mut self, path: &str) -> Option<Arc<Pixmap>> {
        if path.is_empty() {
            return None;
        }
        if self.bg_image.as_ref().map(|(p, _)| p.as_str()) != Some(path) {
            self.bg_image = Some((path.to_string(), load_image(path).map(Arc::new)));
        }
        self.bg_image.as_ref().and_then(|(_, i)| i.clone())
    }

    fn camera_bubble(&mut self, out: &mut Pixmap, cam: &Pixmap, cfg: &CameraOverlayConfig) {
        let (cw, ch) = (out.width() as f32, out.height() as f32);
        let d = (ch * cfg.size as f32).round().max(8.0);
        let unit = ch / 1080.0;
        let bw = (cfg.border_width as f32 * unit).max(0.0);
        let px = (cw * cfg.center_x as f32 - d / 2.0).round();
        let py = (ch * cfg.center_y as f32 - d / 2.0).round();

        // Drop shadow (cached: blurring is the expensive part).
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

        // Border ring: a slightly larger shape behind the picture.
        if bw > 0.0 {
            if let Some(path) = shape_path(cfg.shape, px - bw, py - bw, d + bw * 2.0, cfg.corner_radius) {
                out.fill_path(&path, &solid(cfg.border_color.with_alpha(1.0)), FillRule::Winding, Transform::identity(), None);
            }
        }

        // Crop a square from the camera (zoom + pan, in mirrored space when mirrored), scaled to d×d.
        let (w, h) = (cam.width() as f32, cam.height() as f32);
        let side = w.min(h) / (cfg.zoom as f32).max(1.0);
        let max_pan_x = (w - side) / 2.0;
        let max_pan_y = (h - side) / 2.0;
        let crop_x = w / 2.0 + cfg.pan_x as f32 * max_pan_x - side / 2.0;
        let crop_y = h / 2.0 + cfg.pan_y as f32 * max_pan_y - side / 2.0;
        let k = d / side;
        let t = if cfg.mirror {
            Transform::from_row(-k, 0.0, 0.0, k, px + (w - crop_x) * k, py - crop_y * k)
        } else {
            Transform::from_row(k, 0.0, 0.0, k, px - crop_x * k, py - crop_y * k)
        };
        let Some(path) = shape_path(cfg.shape, px, py, d, cfg.corner_radius) else { return };
        let paint = Paint {
            shader: Pattern::new(cam.as_ref(), SpreadMode::Pad, FilterQuality::Bilinear, 1.0, t),
            anti_alias: true,
            ..Paint::default()
        };
        out.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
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

fn box_blur(a: &mut [f32], w: usize, h: usize, r: usize) {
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

    #[test]
    fn composes_bubble_over_color() {
        let video = VideoConfig { width: 320, height: 180, background: BackgroundSource::Color, ..Default::default() };
        let cam_cfg = CameraOverlayConfig { center_x: 0.5, center_y: 0.5, border_width: 0.0, shadow: true, ..Default::default() };
        let mut cam = Pixmap::new(64, 48).unwrap();
        cam.fill(tiny_skia::Color::from_rgba8(0, 255, 0, 255));
        let mut out = Pixmap::new(320, 180).unwrap();
        Compositor::default().compose(&mut out, &video, &cam_cfg, None, Some(&cam), None);
        let center = out.pixel(160, 90).unwrap();
        assert_eq!((center.red(), center.green(), center.blue()), (0, 255, 0));
        let corner = out.pixel(0, 0).unwrap();
        assert_eq!(corner.alpha(), 255);
        assert_ne!(corner.green(), 255);
    }
}
