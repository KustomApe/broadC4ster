pub mod compositor;
pub mod overlay;

use crate::capture::LatestFrame;
use crate::config::{BreakConfig, CameraOverlayConfig, LayerConfig, VideoConfig};
use compositor::{CameraFrame, Compositor};
use overlay::OverlayImage;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tiny_skia::{Pixmap, PixmapPaint, Transform};

/// Everything the renderer needs to build a frame.
#[derive(Clone, PartialEq, Default, Debug)]
pub struct RenderConfig {
    pub video: VideoConfig,
    pub camera: CameraOverlayConfig,
    pub layers: Vec<LayerConfig>,
    /// The break screen, while it is on.
    pub break_screen: Option<BreakConfig>,
}

/// Where each layer ended up on the last frame, normalized (x, y, w, h), by layer ID.
pub type LayerRects = Arc<Mutex<HashMap<String, [f32; 4]>>>;

struct Fade {
    from: Arc<Pixmap>,
    start: Instant,
    duration: Duration,
}

/// Renders frames at the output frame rate. The latest frame goes to the preview and the stream writer.
pub struct VideoPipeline {
    config: Arc<Mutex<RenderConfig>>,
    pub latest: Arc<LatestFrame>,
    /// Counts rendered frames so the preview can tell when a new one is ready.
    pub frame_counter: Arc<AtomicU64>,
    pub layer_rects: LayerRects,
    fade: Arc<Mutex<Option<Fade>>>,
}

impl VideoPipeline {
    pub fn start(
        screen: Arc<LatestFrame>,
        camera: Arc<LatestFrame>,
        overlay: Arc<Mutex<Option<Arc<OverlayImage>>>>,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let config = Arc::new(Mutex::new(RenderConfig::default()));
        let latest = Arc::new(LatestFrame::default());
        let frame_counter = Arc::new(AtomicU64::new(0));
        let layer_rects: LayerRects = Arc::default();
        let fade: Arc<Mutex<Option<Fade>>> = Arc::default();
        let (cfg, out, counter, rects_out, fade_in) = (config.clone(), latest.clone(), frame_counter.clone(), layer_rects.clone(), fade.clone());
        std::thread::Builder::new()
            .name("render".into())
            .spawn(move || {
                let mut comp = Compositor::default();
                let mut next = Instant::now();
                let mut rects = HashMap::new();
                loop {
                    let rc = cfg.lock().unwrap().clone();
                    let video = &rc.video;
                    let interval = Duration::from_secs_f64(1.0 / video.fps.max(1) as f64);
                    if let Some(mut pm) = Pixmap::new(video.width.max(2), video.height.max(2)) {
                        let s = screen.get();
                        let c = camera.get_with_cut_out();
                        let o = overlay.lock().unwrap().clone();
                        let frame = c.as_ref().map(|(p, cut_out)| CameraFrame { pixmap: p, cut_out: *cut_out });
                        rects.clear();
                        comp.compose(&mut pm, &rc, s.as_deref(), frame, o.as_deref(), &mut rects);
                        *rects_out.lock().unwrap() = rects.clone();
                        // Cross-fade from the frame shown when the scene changed.
                        let mut f = fade_in.lock().unwrap();
                        if let Some(fd) = f.as_ref() {
                            let p = fd.start.elapsed().as_secs_f32() / fd.duration.as_secs_f32().max(0.001);
                            if p >= 1.0 || fd.from.width() != pm.width() || fd.from.height() != pm.height() {
                                *f = None;
                            } else {
                                let paint = PixmapPaint { opacity: 1.0 - p, ..PixmapPaint::default() };
                                pm.draw_pixmap(0, 0, fd.from.as_ref().as_ref(), &paint, Transform::identity(), None);
                            }
                        }
                        drop(f);
                        out.set(Some(Arc::new(pm)));
                        counter.fetch_add(1, Ordering::Relaxed);
                        wake();
                    }
                    next += interval;
                    let now = Instant::now();
                    if next > now {
                        std::thread::sleep(next - now);
                    } else {
                        // Running behind: skip ahead instead of rendering a burst.
                        next = now;
                    }
                }
            })
            .ok();
        VideoPipeline { config, latest, frame_counter, layer_rects, fade }
    }

    pub fn update(&self, rc: RenderConfig) {
        *self.config.lock().unwrap() = rc;
    }

    /// Fades from the frame on screen now to whatever comes next, over `seconds`.
    pub fn start_fade(&self, seconds: f64) {
        if seconds <= 0.0 {
            return;
        }
        if let Some(from) = self.latest.get() {
            *self.fade.lock().unwrap() = Some(Fade { from, start: Instant::now(), duration: Duration::from_secs_f64(seconds) });
        }
    }
}
