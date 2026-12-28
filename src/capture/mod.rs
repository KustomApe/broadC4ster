pub mod audio;
pub mod camera;
pub mod effects;
pub mod mic;
pub mod output;
pub mod bgm;
pub mod screen;
pub mod segment;
pub mod sfx;

use std::sync::{Arc, Mutex};
use tiny_skia::Pixmap;

/// Holds the most recent frame of a video source (RGBA, premultiplied). Frames are opaque
/// unless marked as cut out, in which case the background is transparent.
#[derive(Default)]
pub struct LatestFrame {
    frame: Mutex<Option<(Arc<Pixmap>, bool)>>,
}

impl LatestFrame {
    pub fn set(&self, f: Option<Arc<Pixmap>>) {
        *self.frame.lock().unwrap() = f.map(|f| (f, false));
    }
    pub fn set_cut_out(&self, f: Arc<Pixmap>, cut_out: bool) {
        *self.frame.lock().unwrap() = Some((f, cut_out));
    }
    pub fn get(&self) -> Option<Arc<Pixmap>> {
        self.frame.lock().unwrap().as_ref().map(|(f, _)| f.clone())
    }
    /// The frame and whether its background was removed.
    pub fn get_with_cut_out(&self) -> Option<(Arc<Pixmap>, bool)> {
        self.frame.lock().unwrap().clone()
    }
}

/// Builds an opaque Pixmap from BGRA rows (stride may exceed width * 4).
pub fn pixmap_from_bgra(src: &[u8], width: usize, height: usize, stride: usize) -> Option<Pixmap> {
    let mut pm = Pixmap::new(width as u32, height as u32)?;
    let dst = pm.data_mut();
    for y in 0..height {
        let s = src.get(y * stride..y * stride + width * 4)?;
        let d = &mut dst[y * width * 4..(y + 1) * width * 4];
        for (dp, sp) in d.chunks_exact_mut(4).zip(s.chunks_exact(4)) {
            dp[0] = sp[2];
            dp[1] = sp[1];
            dp[2] = sp[0];
            dp[3] = 255;
        }
    }
    Some(pm)
}
