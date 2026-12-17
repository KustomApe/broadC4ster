pub mod compositor;
pub mod overlay;

use crate::capture::LatestFrame;
use crate::config::{CameraOverlayConfig, VideoConfig};
use compositor::{CameraFrame, Compositor};
use overlay::OverlayImage;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tiny_skia::Pixmap;

/// Renders frames at the output frame rate. The latest frame goes to the preview and the stream writer.
pub struct VideoPipeline {
    config: Arc<Mutex<(VideoConfig, CameraOverlayConfig)>>,
    pub latest: Arc<LatestFrame>,
    /// Counts rendered frames so the preview can tell when a new one is ready.
    pub frame_counter: Arc<AtomicU64>,
}

impl VideoPipeline {
    pub fn start(
        screen: Arc<LatestFrame>,
        camera: Arc<LatestFrame>,
        overlay: Arc<Mutex<Option<Arc<OverlayImage>>>>,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        let config = Arc::new(Mutex::new((VideoConfig::default(), CameraOverlayConfig::default())));
        let latest = Arc::new(LatestFrame::default());
        let frame_counter = Arc::new(AtomicU64::new(0));
        let (cfg, out, counter) = (config.clone(), latest.clone(), frame_counter.clone());
        std::thread::Builder::new()
            .name("render".into())
            .spawn(move || {
                let mut comp = Compositor::default();
                let mut next = Instant::now();
                loop {
                    let (video, cam) = cfg.lock().unwrap().clone();
                    let interval = Duration::from_secs_f64(1.0 / video.fps.max(1) as f64);
                    if let Some(mut pm) = Pixmap::new(video.width.max(2), video.height.max(2)) {
                        let s = screen.get();
                        let c = camera.get_with_cut_out();
                        let o = overlay.lock().unwrap().clone();
                        let frame = c.as_ref().map(|(p, cut_out)| CameraFrame { pixmap: p, cut_out: *cut_out });
                        comp.compose(&mut pm, &video, &cam, s.as_deref(), frame, o.as_deref());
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
        VideoPipeline { config, latest, frame_counter }
    }

    pub fn update(&self, video: &VideoConfig, camera: &CameraOverlayConfig) {
        *self.config.lock().unwrap() = (video.clone(), camera.clone());
    }
}
