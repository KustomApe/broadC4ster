//! Person segmentation with Vision (VNGeneratePersonSegmentationRequest), used to cut the person
//! out of the camera picture.

use crate::config::SegmentationQuality;
use objc2::rc::{Retained, autoreleasepool};
use objc2_core_foundation::CFRetained;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferCreate, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress,
    kCVPixelFormatType_32BGRA, kCVPixelFormatType_OneComponent8, kCVReturnSuccess,
};
use objc2_foundation::NSArray;
use objc2_vision::{
    VNGeneratePersonSegmentationRequest, VNGeneratePersonSegmentationRequestQualityLevel, VNRequest, VNSequenceRequestHandler,
};
use std::ptr::NonNull;
use tiny_skia::Pixmap;

/// A grayscale person mask (255 = person) at Vision's own resolution.
pub struct Mask {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

pub struct Segmenter {
    quality: SegmentationQuality,
    request: Retained<VNGeneratePersonSegmentationRequest>,
    /// The sequence handler smooths the mask across frames.
    handler: Retained<VNSequenceRequestHandler>,
    input: Option<CFRetained<CVPixelBuffer>>,
}

// The Objective-C objects are only used from the thread that owns the segmenter at a time.
unsafe impl Send for Segmenter {}

impl Segmenter {
    pub fn new(quality: SegmentationQuality) -> Self {
        let level = match quality {
            SegmentationQuality::Fast => VNGeneratePersonSegmentationRequestQualityLevel::Fast,
            SegmentationQuality::Balanced => VNGeneratePersonSegmentationRequestQualityLevel::Balanced,
            SegmentationQuality::Accurate => VNGeneratePersonSegmentationRequestQualityLevel::Accurate,
        };
        unsafe {
            let request = VNGeneratePersonSegmentationRequest::new();
            request.setQualityLevel(level);
            request.setOutputPixelFormat(kCVPixelFormatType_OneComponent8);
            Segmenter { quality, request, handler: VNSequenceRequestHandler::new(), input: None }
        }
    }

    pub fn quality(&self) -> SegmentationQuality {
        self.quality
    }

    /// Person mask for an opaque RGBA frame, or None if Vision fails.
    pub fn mask(&mut self, frame: &Pixmap) -> Option<Mask> {
        autoreleasepool(|_| {
            let (w, h) = (frame.width() as usize, frame.height() as usize);
            let input = self.input_buffer(w, h)?;
            unsafe {
                // Copy RGBA into the BGRA buffer.
                if CVPixelBufferLockBaseAddress(&input, CVPixelBufferLockFlags(0)) != kCVReturnSuccess {
                    return None;
                }
                let base = CVPixelBufferGetBaseAddress(&input) as *mut u8;
                let stride = CVPixelBufferGetBytesPerRow(&input);
                if !base.is_null() {
                    let src = frame.data();
                    for y in 0..h {
                        let row = std::slice::from_raw_parts_mut(base.add(y * stride), w * 4);
                        for (d, s) in row.chunks_exact_mut(4).zip(src[y * w * 4..(y + 1) * w * 4].chunks_exact(4)) {
                            d[0] = s[2];
                            d[1] = s[1];
                            d[2] = s[0];
                            d[3] = 255;
                        }
                    }
                }
                CVPixelBufferUnlockBaseAddress(&input, CVPixelBufferLockFlags(0));
                if base.is_null() {
                    return None;
                }

                let req: &VNRequest = &self.request;
                let requests = NSArray::from_slice(&[req]);
                self.handler.performRequests_onCVPixelBuffer_error(&requests, &input).ok()?;
                let results = self.request.results()?;
                let obs = results.firstObject()?;
                let out = obs.pixelBuffer();
                read_mask(&out)
            }
        })
    }

    fn input_buffer(&mut self, w: usize, h: usize) -> Option<CFRetained<CVPixelBuffer>> {
        if let Some(b) = &self.input {
            if CVPixelBufferGetWidth(b) == w && CVPixelBufferGetHeight(b) == h {
                return Some(b.clone());
            }
        }
        let mut out: *mut CVPixelBuffer = std::ptr::null_mut();
        let status = unsafe { CVPixelBufferCreate(None, w, h, kCVPixelFormatType_32BGRA, None, NonNull::from(&mut out)) };
        if status != kCVReturnSuccess {
            return None;
        }
        let buf = unsafe { CFRetained::from_raw(NonNull::new(out)?) };
        self.input = Some(buf.clone());
        Some(buf)
    }
}

/// Vision may reuse its output buffer, so the mask is copied out.
unsafe fn read_mask(buf: &CVPixelBuffer) -> Option<Mask> {
    unsafe {
        if CVPixelBufferLockBaseAddress(buf, CVPixelBufferLockFlags::ReadOnly) != kCVReturnSuccess {
            return None;
        }
        let (w, h) = (CVPixelBufferGetWidth(buf), CVPixelBufferGetHeight(buf));
        let stride = CVPixelBufferGetBytesPerRow(buf);
        let base = CVPixelBufferGetBaseAddress(buf) as *const u8;
        let mask = if base.is_null() || w == 0 || h == 0 {
            None
        } else {
            let mut data = Vec::with_capacity(w * h);
            for y in 0..h {
                data.extend_from_slice(std::slice::from_raw_parts(base.add(y * stride), w));
            }
            Some(Mask { width: w, height: h, data })
        };
        CVPixelBufferUnlockBaseAddress(buf, CVPixelBufferLockFlags::ReadOnly);
        mask
    }
}

/// Makes the background of `frame` transparent using `mask`, softening the edge by
/// `softness` pixels at 1080p. The result is premultiplied RGBA.
pub fn apply_mask(frame: &mut Pixmap, mask: &Mask, softness: f64) {
    let (w, h) = (frame.width() as usize, frame.height() as usize);
    if w == 0 || h == 0 || mask.width == 0 || mask.height == 0 {
        return;
    }
    // Blur at the mask's resolution (cheap); upscaling adds a little more smoothing.
    let mut alpha: Vec<f32> = mask.data.iter().map(|v| *v as f32).collect();
    let sigma = softness * h as f64 / 1080.0 * mask.height as f64 / h as f64;
    if sigma > 0.05 {
        let r = ((sigma * sigma * 12.0 / 3.0 + 1.0).sqrt() / 2.0).round().max(1.0) as usize;
        for _ in 0..3 {
            crate::render::compositor::box_blur(&mut alpha, mask.width, mask.height, r);
        }
    }
    let sx = mask.width as f32 / w as f32;
    let sy = mask.height as f32 / h as f32;
    let (mw, mh) = (mask.width, mask.height);
    let data = frame.data_mut();
    for y in 0..h {
        let fy = ((y as f32 + 0.5) * sy - 0.5).clamp(0.0, (mh - 1) as f32);
        let y0 = fy as usize;
        let y1 = (y0 + 1).min(mh - 1);
        let ty = fy - y0 as f32;
        for x in 0..w {
            let fx = ((x as f32 + 0.5) * sx - 0.5).clamp(0.0, (mw - 1) as f32);
            let x0 = fx as usize;
            let x1 = (x0 + 1).min(mw - 1);
            let tx = fx - x0 as f32;
            let top = alpha[y0 * mw + x0] * (1.0 - tx) + alpha[y0 * mw + x1] * tx;
            let bottom = alpha[y1 * mw + x0] * (1.0 - tx) + alpha[y1 * mw + x1] * tx;
            let a = (top * (1.0 - ty) + bottom * ty).clamp(0.0, 255.0) / 255.0;
            let p = &mut data[(y * w + x) * 4..(y * w + x) * 4 + 4];
            p[0] = (p[0] as f32 * a + 0.5) as u8;
            p[1] = (p[1] as f32 * a + 0.5) as u8;
            p[2] = (p[2] as f32 * a + 0.5) as u8;
            p[3] = (p[3] as f32 * a + 0.5) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_makes_background_transparent() {
        let mut pm = Pixmap::new(8, 4).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(200, 100, 50, 255));
        // Left half person, right half background.
        let data = (0..2 * 4).map(|i| if i % 4 < 2 { 255 } else { 0 }).collect();
        let mask = Mask { width: 4, height: 2, data };
        apply_mask(&mut pm, &mask, 0.0);
        let left = pm.pixel(0, 0).unwrap();
        let right = pm.pixel(7, 3).unwrap();
        assert_eq!((left.alpha(), left.red()), (255, 200));
        assert_eq!(right.alpha(), 0);
    }

    /// Runs Vision on a synthetic frame. Needs macOS 12+; run with --ignored.
    #[test]
    #[ignore]
    fn vision_runs() {
        let mut pm = Pixmap::new(640, 360).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(30, 60, 90, 255));
        let mut s = Segmenter::new(SegmentationQuality::Balanced);
        let m = s.mask(&pm).expect("vision mask");
        assert!(m.width > 0 && m.height > 0);
        assert_eq!(m.data.len(), m.width * m.height);
    }
}
