//! Draws chat comments (and the spotlighted comment) into transparent layers.
//! It re-renders only when messages change or while comments are fading.

use super::compositor::rounded_rect;
use crate::chat::ChatMessage;
use crate::config::{CommentOverlayConfig, Rgba};
use cosmic_text::{Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Weight};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tiny_skia::{FillRule, Mask, Paint, Pixmap, Rect, Stroke, Transform};

/// One positioned piece of the overlay (comment column, spotlight card).
pub struct OverlayLayer {
    pub x: i32,
    pub y: i32,
    pub pixmap: Pixmap,
}

#[derive(Default)]
pub struct OverlayImage {
    pub layers: Vec<OverlayLayer>,
}

#[derive(Clone)]
struct State {
    messages: Vec<ChatMessage>,
    spotlight: Option<(ChatMessage, Instant)>,
    config: CommentOverlayConfig,
    canvas: (u32, u32),
    dirty: bool,
}

pub struct OverlayRenderer {
    state: Arc<Mutex<State>>,
    image: Arc<Mutex<Option<Arc<OverlayImage>>>>,
}

const FONT: &str = "Hiragino Sans";

impl OverlayRenderer {
    pub fn start() -> Self {
        let state = Arc::new(Mutex::new(State {
            messages: Vec::new(),
            spotlight: None,
            config: CommentOverlayConfig::default(),
            canvas: (1920, 1080),
            dirty: true,
        }));
        let image = Arc::new(Mutex::new(None));
        let (st, img) = (state.clone(), image.clone());
        std::thread::Builder::new()
            .name("overlay".into())
            .spawn(move || {
                let mut r = Renderer { fonts: FontSystem::new(), cache: SwashCache::new(), had_fading: false };
                loop {
                    std::thread::sleep(Duration::from_millis(100));
                    let now = Instant::now();
                    let snapshot = {
                        let mut s = st.lock().unwrap();
                        if s.spotlight.as_ref().is_some_and(|(_, until)| now >= *until) {
                            s.spotlight = None;
                            s.dirty = true;
                        }
                        if !(s.dirty || r.had_fading || s.spotlight.is_some()) {
                            continue;
                        }
                        s.dirty = false;
                        s.clone()
                    };
                    let out = r.render(&snapshot, now);
                    *img.lock().unwrap() = out.map(Arc::new);
                }
            })
            .ok();
        OverlayRenderer { state, image }
    }

    pub fn image_handle(&self) -> Arc<Mutex<Option<Arc<OverlayImage>>>> {
        self.image.clone()
    }

    pub fn update_messages<'a>(&self, messages: impl DoubleEndedIterator<Item = &'a ChatMessage>) {
        let mut last: Vec<ChatMessage> = messages.rev().take(60).cloned().collect();
        last.reverse();
        let mut s = self.state.lock().unwrap();
        s.messages = last;
        s.dirty = true;
    }

    pub fn update_spotlight(&self, spotlight: Option<(ChatMessage, Instant)>) {
        let mut s = self.state.lock().unwrap();
        let same = match (&s.spotlight, &spotlight) {
            (Some((a, ua)), Some((b, ub))) => a.id == b.id && ua == ub,
            (None, None) => true,
            _ => false,
        };
        if !same {
            s.spotlight = spotlight;
            s.dirty = true;
        }
    }

    pub fn update_config(&self, config: &CommentOverlayConfig, canvas: (u32, u32)) {
        let mut s = self.state.lock().unwrap();
        if s.config != *config || s.canvas != canvas {
            s.config = config.clone();
            s.canvas = canvas;
            s.dirty = true;
        }
    }
}

struct Renderer {
    fonts: FontSystem,
    cache: SwashCache,
    had_fading: bool,
}

fn ccolor(c: Rgba) -> Color {
    let [r, g, b, a] = c.to_u8();
    Color::rgba(r, g, b, a)
}

const YELLOW: Rgba = Rgba::rgb(1.0, 0.8, 0.0);

/// Source-over blend of one straight-alpha pixel into premultiplied RGBA.
fn blend(pm: &mut Pixmap, x: i32, y: i32, c: Color, alpha: f32) {
    if x < 0 || y < 0 || x >= pm.width() as i32 || y >= pm.height() as i32 {
        return;
    }
    let a = c.a() as f32 / 255.0 * alpha;
    if a <= 0.0 {
        return;
    }
    let i = (y as usize * pm.width() as usize + x as usize) * 4;
    let d = &mut pm.data_mut()[i..i + 4];
    let inv = 1.0 - a;
    d[0] = (c.r() as f32 * a + d[0] as f32 * inv).round() as u8;
    d[1] = (c.g() as f32 * a + d[1] as f32 * inv).round() as u8;
    d[2] = (c.b() as f32 * a + d[2] as f32 * inv).round() as u8;
    d[3] = (255.0 * a + d[3] as f32 * inv).round() as u8;
}

struct Laid {
    buffer: Buffer,
    height: f32,
    /// Badge box (x0, x1, top, bottom) in text coordinates.
    badge: Option<(f32, f32, f32, f32)>,
}

impl Renderer {
    fn layout(&mut self, m: &ChatMessage, cfg: &CommentOverlayConfig, font_size: f32, width: f32, max_h: Option<f32>, badge: bool) -> Laid {
        let line_h = font_size * 1.3;
        let mut buffer = Buffer::new(&mut self.fonts, Metrics::new(font_size, line_h));
        buffer.set_size(Some(width), max_h);
        let base = Attrs::new().family(Family::Name(FONT));
        let name_m = Metrics::new(font_size * 0.86, line_h);
        let mut name_color = m.author_color.unwrap_or(Rgba::rgb(0.75, 0.85, 1.0));
        if m.is_owner {
            name_color = YELLOW;
        }
        let name = if m.is_moderator { format!("🔧{}", m.author) } else { m.author.clone() };
        let badge_text = format!(" {} ", m.platform.short_label());
        let highlight = m.highlight.as_ref().map(|h| format!("  {h}"));
        let body = format!("\n{}", m.text);

        let mut spans: Vec<(&str, Attrs)> = Vec::new();
        if badge {
            let fg = if m.platform.on_brand_is_dark() { Rgba::rgb(0.0, 0.0, 0.0) } else { Rgba::WHITE };
            spans.push((
                badge_text.as_str(),
                base.clone()
                    .weight(Weight::BLACK)
                    .metrics(Metrics::new(font_size * 0.62, line_h))
                    .color(ccolor(fg))
                    .metadata(1),
            ));
            spans.push((" ", base.clone().metrics(name_m)));
        }
        spans.push((name.as_str(), base.clone().weight(Weight::BOLD).metrics(name_m).color(ccolor(name_color))));
        if let Some(h) = &highlight {
            spans.push((h.as_str(), base.clone().weight(Weight::BOLD).metrics(name_m).color(ccolor(YELLOW))));
        }
        spans.push((body.as_str(), base.clone().weight(Weight::SEMIBOLD).color(ccolor(cfg.text_color))));
        buffer.set_rich_text(spans, &base, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.fonts, false);

        let mut height: f32 = 0.0;
        let mut badge_box = None;
        for (i, run) in buffer.layout_runs().enumerate() {
            height = height.max(run.line_top + run.line_height);
            if i == 0 && badge {
                let gs: Vec<_> = run.glyphs.iter().filter(|g| g.metadata == 1).collect();
                if let (Some(first), Some(last)) = (gs.first(), gs.last()) {
                    let small = font_size * 0.62;
                    badge_box = Some((first.x, last.x + last.w, run.line_y - small * 0.95, run.line_y + small * 0.25));
                }
            }
        }
        Laid { buffer, height: height.ceil(), badge: badge_box }
    }

    fn draw_text(&mut self, pm: &mut Pixmap, laid: &mut Laid, ox: f32, oy: f32, alpha: f32, unit: f32, brand: Rgba) {
        if let Some((x0, x1, t, b)) = laid.badge {
            if let Some(path) = Rect::from_ltrb(ox + x0, oy + t, ox + x1, oy + b).map(tiny_skia::PathBuilder::from_rect) {
                pm.fill_path(&path, &paint(brand.with_alpha(alpha as f64)), FillRule::Winding, Transform::identity(), None);
            }
        }
        // Soft drop shadow, then the text itself.
        let dy = (1.5 * unit).round().max(1.0) as i32;
        let (fonts, cache) = (&mut self.fonts, &mut self.cache);
        laid.buffer.draw(fonts, cache, Color::rgb(255, 255, 255), |x, y, w, h, c| {
            for yy in 0..h as i32 {
                for xx in 0..w as i32 {
                    blend(pm, ox as i32 + x + xx, oy as i32 + y + yy + dy, Color::rgba(0, 0, 0, c.a()), alpha * 0.6);
                }
            }
        });
        laid.buffer.draw(fonts, cache, Color::rgb(255, 255, 255), |x, y, w, h, c| {
            for yy in 0..h as i32 {
                for xx in 0..w as i32 {
                    blend(pm, ox as i32 + x + xx, oy as i32 + y + yy, c, alpha);
                }
            }
        });
    }

    fn render(&mut self, s: &State, now: Instant) -> Option<OverlayImage> {
        self.had_fading = false;
        let (w, h) = (s.canvas.0 as f32, s.canvas.1 as f32);
        let mut out = OverlayImage::default();
        if s.config.enabled && !s.messages.is_empty() {
            if let Some(l) = self.render_comments(s, w, h, now) {
                out.layers.push(l);
            }
        }
        if let Some((m, until)) = &s.spotlight {
            if now < *until {
                self.had_fading = true;
                if let Some(l) = self.render_spotlight(m, *until, &s.config, w, h, now) {
                    out.layers.push(l);
                }
            }
        }
        if out.layers.is_empty() { None } else { Some(out) }
    }

    fn render_comments(&mut self, s: &State, w: f32, h: f32, now: Instant) -> Option<OverlayLayer> {
        let c = &s.config;
        let unit = h / 1080.0;
        let font_size = c.font_size as f32 * unit;
        let pad = 10.0 * unit;
        let gap = 7.0 * unit;
        let stripe = 5.0 * unit;
        let box_w = w * c.width_fraction as f32;
        let x0 = w * c.origin_x as f32;
        let bottom = h - h * c.bottom_margin as f32;
        let max_h = h * c.max_height_fraction as f32;

        // Layer covers the comment column plus room for the slide-in.
        let lx = (x0 - box_w * 0.15).max(0.0).floor();
        let ly = (bottom - max_h).max(0.0).floor();
        let lw = ((x0 + box_w).min(w) - lx).ceil().max(1.0) as u32;
        let lh = (bottom - ly).ceil().max(1.0) as u32;
        let mut pm = Pixmap::new(lw, lh)?;

        let mut y_bottom = bottom - ly;
        let skip = s.messages.len().saturating_sub(c.max_messages.max(1));
        for m in s.messages[skip..].iter().rev() {
            let age = now.duration_since(m.received_at).as_secs_f64();
            let mut alpha = 1.0f32;
            if c.lifetime > 0.0 {
                if age > c.lifetime {
                    break;
                }
                alpha = ((c.lifetime - age) / 1.5).clamp(0.0, 1.0) as f32;
                if alpha < 1.0 {
                    self.had_fading = true;
                }
            }
            // Slide-in for new comments.
            let appear = (age / 0.25).clamp(0.0, 1.0) as f32;
            if appear < 1.0 {
                self.had_fading = true;
            }
            let a = alpha * appear;
            let text_w = box_w - pad * 2.0 - stripe;
            let mut laid = self.layout(m, c, font_size, text_w, None, c.show_platform_badge);
            let card_h = laid.height + pad * 2.0;
            let top = y_bottom - card_h;
            if top < 0.0 {
                break;
            }
            let dx = (1.0 - appear) * -box_w * 0.15;
            let rx = x0 - lx + dx;
            if let Some(path) = rounded_rect(rx, top, box_w, card_h, 10.0 * unit) {
                pm.fill_path(&path, &paint(Rgba { r: 0.0, g: 0.0, b: 0.0, a: c.background_opacity * a as f64 }), FillRule::Winding, Transform::identity(), None);
                if m.highlight.is_some() {
                    let stroke = Stroke { width: 2.0 * unit, ..Stroke::default() };
                    pm.stroke_path(&path, &paint(YELLOW.with_alpha(0.9 * a as f64)), &stroke, Transform::identity(), None);
                }
                // Platform color stripe, clipped to the card.
                if let (Some(mut mask), Some(rect)) = (Mask::new(pm.width(), pm.height()), Rect::from_xywh(rx, top, stripe, card_h)) {
                    mask.fill_path(&path, FillRule::Winding, true, Transform::identity());
                    pm.fill_rect(rect, &paint(m.platform.brand_color().with_alpha(a as f64)), Transform::identity(), Some(&mask));
                }
            }
            self.draw_text(&mut pm, &mut laid, rx + stripe + pad, top + pad, a, unit, m.platform.brand_color());
            y_bottom = top - gap;
        }
        Some(OverlayLayer { x: lx as i32, y: ly as i32, pixmap: pm })
    }

    fn render_spotlight(&mut self, m: &ChatMessage, until: Instant, c: &CommentOverlayConfig, w: f32, h: f32, now: Instant) -> Option<OverlayLayer> {
        let unit = h / 1080.0;
        let font_size = c.font_size as f32 * unit * 1.6;
        let pad = 22.0 * unit;
        let box_w = w * 0.62;
        let mut laid = self.layout(m, c, font_size, box_w - pad * 2.0, Some(h * 0.4), true);
        let card_h = laid.height.min(h * 0.4) + pad * 2.0;
        let remaining = until.saturating_duration_since(now).as_secs_f64();
        let shown = c.spotlight_duration - remaining;
        let alpha = (remaining / 0.6).min(shown / 0.3).clamp(0.0, 1.0) as f32;

        let border = 4.0 * unit;
        let lw = (box_w + border * 2.0).ceil() as u32;
        let lh = (card_h + border * 2.0).ceil() as u32;
        let mut pm = Pixmap::new(lw, lh)?;
        if let Some(path) = rounded_rect(border, border, box_w, card_h, 18.0 * unit) {
            pm.fill_path(&path, &paint(Rgba { r: 0.06, g: 0.06, b: 0.06, a: 0.88 * alpha as f64 }), FillRule::Winding, Transform::identity(), None);
            let stroke = Stroke { width: border, ..Stroke::default() };
            pm.stroke_path(&path, &paint(m.platform.brand_color().with_alpha(alpha as f64)), &stroke, Transform::identity(), None);
        }
        self.draw_text(&mut pm, &mut laid, border + pad, border + pad, alpha, unit * 1.6, m.platform.brand_color());
        Some(OverlayLayer { x: ((w - box_w) / 2.0 - border) as i32, y: (h * 0.05 - border) as i32, pixmap: pm })
    }
}

fn paint(c: Rgba) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(c.skia());
    p.anti_alias = true;
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Platform;

    /// Renders a sample frame; set BROADC4STER_PNG=/path/out.png to look at it.
    #[test]
    #[ignore = "slow: loads every system font"]
    fn renders_sample_overlay() {
        let mut msgs = Vec::new();
        for (p, a, t) in [
            (Platform::Youtube, "山田たろう", "こんばんは！今日も配信ありがとう 🎉"),
            (Platform::Twitch, "NightOwl_42", "camera circle looks clean 👀 and this line is long enough to wrap onto a second line"),
            (Platform::Kick, "kick_fan", "初見です！よろしくお願いします"),
        ] {
            let mut m = ChatMessage::new(None, p, a.into(), None, t.into());
            m.received_at = Instant::now() - Duration::from_secs(2);
            msgs.push(m);
        }
        msgs[0].highlight = Some("💴 ¥1,000".into());
        let spot = msgs[1].clone();
        let state = State {
            messages: msgs,
            spotlight: Some((spot, Instant::now() + Duration::from_secs(5))),
            config: CommentOverlayConfig::default(),
            canvas: (1920, 1080),
            dirty: true,
        };
        let mut r = Renderer { fonts: FontSystem::new(), cache: SwashCache::new(), had_fading: false };
        let img = r.render(&state, Instant::now()).expect("overlay");
        assert_eq!(img.layers.len(), 2);

        let video = crate::config::VideoConfig { background: crate::config::BackgroundSource::Color, ..Default::default() };
        let cam_cfg = crate::config::CameraOverlayConfig::default();
        let mut cam = Pixmap::new(1280, 720).unwrap();
        for (i, px) in cam.data_mut().chunks_exact_mut(4).enumerate() {
            let (x, y) = ((i % 1280) as u8, (i / 1280) as u8);
            px.copy_from_slice(&[x, y, 160, 255]);
        }
        let mut out = Pixmap::new(1920, 1080).unwrap();
        super::super::compositor::Compositor::default().compose(&mut out, &video, &cam_cfg, None, Some(super::super::compositor::CameraFrame { pixmap: &cam, cut_out: false }), Some(&img));
        if let Ok(path) = std::env::var("BROADC4STER_PNG") {
            out.save_png(path).unwrap();
        }
    }
}
