//! Draws chat comments (and the spotlighted comment) into transparent layers.
//! It re-renders only when messages change or while comments are fading.

use super::compositor::rounded_rect;
use crate::chat::ChatMessage;
use crate::config::{AlertKind, AlertsConfig, CommentOverlayConfig, LayerConfig, LayerKind, Rgba};
use cosmic_text::{Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Weight};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tiny_skia::{FillRule, Mask, Paint, Pixmap, Rect, Stroke, Transform};

/// A layer that scrolls sideways (a ticker) within `clip_w` pixels.
pub struct Scroll {
    pub clip_w: i32,
    /// Pixels per second.
    pub speed: f32,
    pub background: Option<Rgba>,
}

/// One positioned piece of the overlay (comment column, spotlight card, text layer, alert).
pub struct OverlayLayer {
    pub x: i32,
    pub y: i32,
    pub pixmap: Pixmap,
    pub opacity: f32,
    pub scroll: Option<Scroll>,
}

impl OverlayLayer {
    fn at(x: i32, y: i32, pixmap: Pixmap) -> Self {
        OverlayLayer { x, y, pixmap, opacity: 1.0, scroll: None }
    }
}

#[derive(Default)]
pub struct OverlayImage {
    pub layers: Vec<OverlayLayer>,
    /// Where text layers were drawn, normalized, by layer ID.
    pub rects: Vec<(String, [f32; 4])>,
}

/// An alert on screen: the message, its kind, and when it appeared and goes away.
#[derive(Clone)]
pub struct AlertShow {
    pub message: ChatMessage,
    pub kind: AlertKind,
    pub start: Instant,
    pub until: Instant,
}

#[derive(Clone)]
struct State {
    messages: Vec<ChatMessage>,
    spotlight: Option<(ChatMessage, Instant)>,
    config: CommentOverlayConfig,
    canvas: (u32, u32),
    dirty: bool,
    layers: Vec<LayerConfig>,
    live_since: Option<Instant>,
    /// Break screen text, and whether comments are hidden during the break.
    break_screen: Option<(String, bool)>,
    alert: Option<AlertShow>,
    alerts: AlertsConfig,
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
            layers: Vec::new(),
            live_since: None,
            break_screen: None,
            alert: None,
            alerts: AlertsConfig::default(),
        }));
        let image = Arc::new(Mutex::new(None));
        let (st, img) = (state.clone(), image.clone());
        std::thread::Builder::new()
            .name("overlay".into())
            .spawn(move || {
                let mut r = Renderer { fonts: FontSystem::new(), cache: SwashCache::new(), had_fading: false, animating: false };
                let mut last_second = 0u64;
                loop {
                    // Smooth while something moves; otherwise a few times a second is plenty.
                    std::thread::sleep(Duration::from_millis(if r.animating { 33 } else { 100 }));
                    let now = Instant::now();
                    let second = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                    let snapshot = {
                        let mut s = st.lock().unwrap();
                        if s.spotlight.as_ref().is_some_and(|(_, until)| now >= *until) {
                            s.spotlight = None;
                            s.dirty = true;
                        }
                        if s.alert.as_ref().is_some_and(|a| now >= a.until) {
                            s.alert = None;
                            s.dirty = true;
                        }
                        // Clocks and elapsed time in text layers change every second.
                        let ticking = second != last_second && s.layers.iter().any(|l| l.visible && l.kind == LayerKind::Text && l.text.contains('{'));
                        if !(s.dirty || r.had_fading || s.spotlight.is_some() || s.alert.is_some() || ticking) {
                            continue;
                        }
                        last_second = second;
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

    pub fn update_layers(&self, layers: &[LayerConfig]) {
        let mut s = self.state.lock().unwrap();
        if s.layers != layers {
            s.layers = layers.to_vec();
            s.dirty = true;
        }
    }

    pub fn set_live_since(&self, since: Option<Instant>) {
        let mut s = self.state.lock().unwrap();
        if s.live_since != since {
            s.live_since = since;
            s.dirty = true;
        }
    }

    pub fn set_break(&self, b: Option<(String, bool)>) {
        let mut s = self.state.lock().unwrap();
        if s.break_screen != b {
            s.break_screen = b;
            s.dirty = true;
        }
    }

    pub fn update_alerts(&self, c: &AlertsConfig) {
        let mut s = self.state.lock().unwrap();
        if s.alerts != *c {
            s.alerts = c.clone();
            s.dirty = true;
        }
    }

    pub fn show_alert(&self, a: Option<AlertShow>) {
        let mut s = self.state.lock().unwrap();
        s.alert = a;
        s.dirty = true;
    }

    /// Whether an alert is on screen.
    pub fn alert_showing(&self) -> bool {
        self.state.lock().unwrap().alert.as_ref().is_some_and(|a| Instant::now() < a.until)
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
    /// Something on screen is moving (an alert): render more often.
    animating: bool,
}

/// Replaces {time}, {date} and {elapsed} (time since going live) in a text layer.
pub fn expand_tokens(text: &str, live_since: Option<Instant>) -> String {
    if !text.contains('{') {
        return text.to_string();
    }
    let now = chrono::Local::now();
    let e = live_since.map(|t| t.elapsed().as_secs()).unwrap_or(0);
    text.replace("{time}", &now.format("%H:%M").to_string())
        .replace("{seconds}", &now.format("%H:%M:%S").to_string())
        .replace("{date}", &now.format("%Y/%m/%d").to_string())
        .replace("{elapsed}", &format!("{}:{:02}:{:02}", e / 3600, e / 60 % 60, e % 60))
}

fn alert_color(k: AlertKind) -> Rgba {
    match k {
        AlertKind::SuperChat => Rgba::rgb(1.0, 0.75, 0.1),
        AlertKind::Bits => Rgba::rgb(0.65, 0.45, 1.0),
        AlertKind::Membership => Rgba::rgb(0.2, 0.85, 0.45),
        AlertKind::Gift => Rgba::rgb(1.0, 0.4, 0.6),
        AlertKind::Raid => Rgba::rgb(0.3, 0.7, 1.0),
    }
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

    /// Lays out plain text; `width` None keeps it on one line. Returns the layout and its width.
    fn layout_plain(&mut self, text: &str, size: f32, color: Rgba, bold: bool, width: Option<f32>) -> (Laid, f32) {
        let mut buffer = Buffer::new(&mut self.fonts, Metrics::new(size, size * 1.3));
        buffer.set_size(width, None);
        let attrs = Attrs::new().family(Family::Name(FONT)).weight(if bold { Weight::BOLD } else { Weight::NORMAL }).color(ccolor(color));
        buffer.set_text(text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.fonts, false);
        let (mut height, mut w): (f32, f32) = (0.0, 0.0);
        for run in buffer.layout_runs() {
            height = height.max(run.line_top + run.line_height);
            w = w.max(run.line_w);
        }
        (Laid { buffer, height: height.ceil(), badge: None }, w.ceil())
    }

    fn render_text_layer(&mut self, l: &LayerConfig, live_since: Option<Instant>, w: f32, h: f32) -> Option<(OverlayLayer, [f32; 4])> {
        let unit = h / 1080.0;
        let size = (l.font_size as f32 * unit).max(4.0);
        let pad = (size * 0.35).round();
        let box_w = (w * l.width as f32).max(8.0);
        let text = expand_tokens(&l.text, live_since);
        if text.trim().is_empty() {
            return None;
        }
        let (x, y) = ((w * l.x as f32).round(), (h * l.y as f32).round());
        let opacity = l.opacity.clamp(0.0, 1.0) as f32;
        if l.scroll {
            let line = text.replace('\n', "    ");
            let (mut laid, tw) = self.layout_plain(&line, size, l.text_color, l.bold, None);
            let lh = (laid.height + pad * 2.0).ceil();
            let mut pm = Pixmap::new((tw + pad * 2.0).ceil() as u32, lh as u32)?;
            self.draw_text(&mut pm, &mut laid, pad, pad, 1.0, unit, l.text_color);
            let background = (l.background.a > 0.0).then_some(l.background);
            let layer = OverlayLayer {
                x: x as i32,
                y: y as i32,
                pixmap: pm,
                opacity,
                scroll: Some(Scroll { clip_w: box_w as i32, speed: l.scroll_speed as f32 * unit, background }),
            };
            self.animating = true;
            return Some((layer, [x / w, y / h, box_w / w, lh / h]));
        }
        let (mut laid, tw) = self.layout_plain(&text, size, l.text_color, l.bold, Some(box_w - pad * 2.0));
        let bw = (tw + pad * 2.0).min(box_w).max(1.0);
        let bh = laid.height + pad * 2.0;
        let mut pm = Pixmap::new(bw.ceil() as u32, bh.ceil() as u32)?;
        if l.background.a > 0.0 {
            if let Some(path) = rounded_rect(0.0, 0.0, bw, bh, pad * 0.8) {
                pm.fill_path(&path, &paint(l.background), FillRule::Winding, Transform::identity(), None);
            }
        }
        self.draw_text(&mut pm, &mut laid, pad, pad, 1.0, unit, l.text_color);
        let layer = OverlayLayer { x: x as i32, y: y as i32, pixmap: pm, opacity, scroll: None };
        Some((layer, [x / w, y / h, bw / w, bh / h]))
    }

    fn render_break_text(&mut self, text: &str, w: f32, h: f32) -> Option<OverlayLayer> {
        let unit = h / 1080.0;
        let size = 64.0 * unit;
        let pad = 36.0 * unit;
        let (mut laid, tw) = self.layout_plain(text, size, Rgba::WHITE, true, Some(w * 0.8));
        let (bw, bh) = (tw + pad * 2.0, laid.height + pad * 2.0);
        let mut pm = Pixmap::new(bw.ceil() as u32, bh.ceil() as u32)?;
        if let Some(path) = rounded_rect(0.0, 0.0, bw, bh, 24.0 * unit) {
            pm.fill_path(&path, &paint(Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.55 }), FillRule::Winding, Transform::identity(), None);
        }
        self.draw_text(&mut pm, &mut laid, pad, pad, 1.0, unit * 2.0, Rgba::WHITE);
        Some(OverlayLayer::at(((w - bw) / 2.0) as i32, ((h - bh) / 2.0) as i32, pm))
    }

    fn render_alert(&mut self, a: &AlertShow, c: &AlertsConfig, w: f32, h: f32, now: Instant) -> Option<OverlayLayer> {
        let unit = h / 1080.0;
        let box_w = w * c.width_fraction.clamp(0.2, 1.0) as f32;
        let pad = 26.0 * unit;
        let color = alert_color(a.kind);
        let m = &a.message;
        let title = match &m.highlight {
            Some(hl) => format!("{} {}", a.kind.icon(), hl.trim_start_matches(a.kind.icon()).trim()),
            None => format!("{} {}", a.kind.icon(), a.kind.label()),
        };
        let (mut t1, _) = self.layout_plain(&title, 50.0 * unit, color, true, Some(box_w - pad * 2.0));
        let (mut t2, _) = self.layout_plain(&m.author, 36.0 * unit, Rgba::WHITE, true, Some(box_w - pad * 2.0));
        let body = m.text.trim();
        let mut t3 = (!body.is_empty()).then(|| self.layout_plain(body, 30.0 * unit, Rgba::rgb(0.92, 0.92, 0.92), false, Some(box_w - pad * 2.0)).0);
        let gap = 8.0 * unit;
        let body_h = t3.as_ref().map(|t| t.height.min(h * 0.25) + gap).unwrap_or(0.0);
        let card_h = pad * 2.0 + t1.height + gap + t2.height + body_h;

        // In: slide down and fade in over 0.4 s. Out: fade over the last 0.6 s.
        let shown = now.saturating_duration_since(a.start).as_secs_f32();
        let left = a.until.saturating_duration_since(now).as_secs_f32();
        let appear = (shown / 0.4).clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - appear).powi(3);
        let alpha = ease.min((left / 0.6).clamp(0.0, 1.0));
        self.animating = appear < 1.0 || left < 0.6;
        let border = 5.0 * unit;
        let mut pm = Pixmap::new((box_w + border * 2.0).ceil() as u32, (card_h + border * 2.0).ceil() as u32)?;
        if let Some(path) = rounded_rect(border, border, box_w, card_h, 22.0 * unit) {
            pm.fill_path(&path, &paint(Rgba { r: 0.05, g: 0.05, b: 0.07, a: 0.9 * alpha as f64 }), FillRule::Winding, Transform::identity(), None);
            let stroke = Stroke { width: border, ..Stroke::default() };
            pm.stroke_path(&path, &paint(color.with_alpha(alpha as f64)), &stroke, Transform::identity(), None);
        }
        let mut y = border + pad;
        self.draw_text(&mut pm, &mut t1, border + pad, y, alpha, unit * 2.0, color);
        y += t1.height + gap;
        self.draw_text(&mut pm, &mut t2, border + pad, y, alpha, unit * 1.5, color);
        y += t2.height + gap;
        if let Some(t) = t3.as_mut() {
            self.draw_text(&mut pm, t, border + pad, y, alpha, unit, color);
        }
        let cx = w * c.center_x as f32;
        let cy = h * c.center_y as f32 - (1.0 - ease) * 40.0 * unit;
        let x = (cx - box_w / 2.0 - border).clamp(0.0, (w - box_w - border * 2.0).max(0.0));
        let y = (cy - card_h / 2.0 - border).clamp(0.0, (h - card_h - border * 2.0).max(0.0));
        Some(OverlayLayer::at(x as i32, y as i32, pm))
    }

    fn render(&mut self, s: &State, now: Instant) -> Option<OverlayImage> {
        self.had_fading = false;
        self.animating = false;
        let (w, h) = (s.canvas.0 as f32, s.canvas.1 as f32);
        let mut out = OverlayImage::default();
        for l in s.layers.iter().filter(|l| l.visible && l.kind == LayerKind::Text) {
            if let Some((layer, rect)) = self.render_text_layer(l, s.live_since, w, h) {
                out.layers.push(layer);
                out.rects.push((l.id.clone(), rect));
            }
        }
        let hide_comments = s.break_screen.as_ref().is_some_and(|(_, hide)| *hide);
        if let Some((text, _)) = &s.break_screen {
            if !text.trim().is_empty() {
                if let Some(l) = self.render_break_text(text, w, h) {
                    out.layers.push(l);
                }
            }
        }
        if s.config.enabled && !s.messages.is_empty() && !hide_comments {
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
        if let Some(a) = &s.alert {
            if now < a.until {
                if let Some(l) = self.render_alert(a, &s.alerts, w, h, now) {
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
        Some(OverlayLayer::at(lx as i32, ly as i32, pm))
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
        Some(OverlayLayer::at(((w - box_w) / 2.0 - border) as i32, (h * 0.05 - border) as i32, pm))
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

    #[test]
    fn tokens() {
        let t = expand_tokens("LIVE {elapsed}", Some(Instant::now() - Duration::from_secs(3725)));
        assert_eq!(t, "LIVE 1:02:05");
        assert_eq!(expand_tokens("plain", None), "plain");
    }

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
            layers: vec![
                LayerConfig { kind: LayerKind::Text, text: "配信 {elapsed} — {time}".into(), x: 0.6, y: 0.03, width: 0.35, ..Default::default() },
                LayerConfig { kind: LayerKind::Text, text: "お知らせ: 次回は土曜 21 時から！".into(), scroll: true, x: 0.0, y: 0.92, width: 1.0, ..Default::default() },
            ],
            live_since: Some(Instant::now() - Duration::from_secs(3725)),
            break_screen: None,
            alert: Some(AlertShow {
                message: { let mut m = ChatMessage::new(None, Platform::Youtube, "スパチャ太郎".into(), None, "いつも応援してます！".into()); m.highlight = Some("💴 ¥1,000".into()); m },
                kind: AlertKind::SuperChat,
                start: Instant::now() - Duration::from_secs(1),
                until: Instant::now() + Duration::from_secs(5),
            }),
            alerts: AlertsConfig::default(),
        };
        let mut r = Renderer { fonts: FontSystem::new(), cache: SwashCache::new(), had_fading: false, animating: false };
        let img = r.render(&state, Instant::now()).expect("overlay");
        assert_eq!(img.layers.len(), 5);
        assert_eq!(img.rects.len(), 2);

        let video = crate::config::VideoConfig { background: crate::config::BackgroundSource::Color, ..Default::default() };
        let cam_cfg = crate::config::CameraOverlayConfig::default();
        let mut cam = Pixmap::new(1280, 720).unwrap();
        for (i, px) in cam.data_mut().chunks_exact_mut(4).enumerate() {
            let (x, y) = ((i % 1280) as u8, (i / 1280) as u8);
            px.copy_from_slice(&[x, y, 160, 255]);
        }
        let mut out = Pixmap::new(1920, 1080).unwrap();
        super::super::compositor::Compositor::default().compose(&mut out, &crate::render::RenderConfig { video: video.clone(), camera: cam_cfg.clone(), ..Default::default() }, None, Some(super::super::compositor::CameraFrame { pixmap: &cam, cut_out: false }), Some(&img), &mut std::collections::HashMap::new());
        if let Ok(path) = std::env::var("BROADC4STER_PNG") {
            out.save_png(path).unwrap();
        }
    }
}
