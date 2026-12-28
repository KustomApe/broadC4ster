//! Screen and system audio through ScreenCaptureKit, called directly through the objc2 bindings.

use super::audio::{AudioMixer, CHANNELS, SAMPLE_RATE};
use super::{LatestFrame, pixmap_from_bgra};
use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList};
use objc2_core_foundation::{CFArray, CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_media::{CMBlockBuffer, CMSampleBuffer, CMTime, kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment};
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight, CVPixelBufferGetWidth,
    CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelFormatType_32BGRA,
    kCVReturnSuccess,
};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSString};
use objc2_screen_capture_kit::{
    SCContentFilter, SCDisplay, SCFrameStatus, SCRunningApplication, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamFrameInfoStatus, SCStreamOutput, SCStreamOutputType, SCWindow,
};
use std::ptr::{NonNull, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

/// How long to wait for ScreenCaptureKit to answer a request before giving up.
const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq)]
pub struct DisplayInfo {
    pub id: u32,
    pub name: String,
}

pub fn displays() -> Vec<DisplayInfo> {
    let Ok(content) = shareable_content() else { return Vec::new() };
    autoreleasepool(|_| unsafe {
        content
            .0
            .displays()
            .iter()
            .enumerate()
            .map(|(i, d)| DisplayInfo {
                id: d.displayID(),
                name: format!("ディスプレイ {} ({}×{})", i + 1, d.width(), d.height()),
            })
            .collect()
    })
}

/// A window that can be captured.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowInfo {
    pub id: u32,
    pub app: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
}

impl WindowInfo {
    pub fn label(&self) -> String {
        if self.title.is_empty() { self.app.clone() } else { format!("{} — {}", self.app, self.title) }
    }
}

/// Windows on screen in the normal layer, other than this app's, front to back.
pub fn windows() -> Vec<WindowInfo> {
    let Ok(content) = shareable_content() else { return Vec::new() };
    let pid = std::process::id() as i32;
    autoreleasepool(|_| unsafe {
        content
            .0
            .windows()
            .iter()
            .filter(|w| w.isOnScreen() && w.windowLayer() == 0)
            .filter_map(|w| {
                let app = w.owningApplication()?;
                if app.processID() == pid {
                    return None;
                }
                let f = w.frame();
                if f.size.width < 80.0 || f.size.height < 60.0 {
                    return None;
                }
                Some(WindowInfo {
                    id: w.windowID(),
                    app: app.applicationName().to_string(),
                    title: w.title().map(|t| t.to_string()).unwrap_or_default(),
                    width: f.size.width as u32,
                    height: f.size.height as u32,
                })
            })
            .collect()
    })
}

/// Which window to capture. The ID changes when the app restarts, so the app name and title
/// pick the window again then.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct WindowChoice {
    pub id: u32,
    pub app: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScreenSettings {
    pub display_id: u32,
    /// Capture one window instead of the display.
    pub window: Option<WindowChoice>,
    /// Part of the picture to keep, normalized (x, y, w, h).
    pub crop: Option<[f64; 4]>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub show_cursor: bool,
    pub capture_video: bool,
    pub capture_audio: bool,
}

/// Picks a window: by ID, else by app and title, else the app's frontmost window.
fn find_window(list: &[Retained<SCWindow>], want: &WindowChoice) -> Option<Retained<SCWindow>> {
    unsafe {
        let app_of = |w: &SCWindow| w.owningApplication().map(|a| a.applicationName().to_string()).unwrap_or_default();
        let title_of = |w: &SCWindow| w.title().map(|t| t.to_string()).unwrap_or_default();
        list.iter()
            .find(|w| want.id != 0 && w.windowID() == want.id)
            .or_else(|| list.iter().find(|w| !want.app.is_empty() && app_of(w) == want.app && title_of(w) == want.title))
            .or_else(|| list.iter().find(|w| !want.app.is_empty() && app_of(w) == want.app && w.isOnScreen() && w.windowLayer() == 0))
            .cloned()
    }
}

/// Hands an Objective-C object to another thread. ScreenCaptureKit's objects may be used from
/// any thread; the bindings just do not mark them Send.
struct Sendable<T>(T);
unsafe impl<T> Send for Sendable<T> {}

fn error_text(err: *mut NSError) -> String {
    match unsafe { err.as_ref() } {
        Some(e) => e.localizedDescription().to_string(),
        None => "不明なエラー".into(),
    }
}

/// SCShareableContent.getShareableContent, waited on.
fn shareable_content() -> Result<Sendable<Retained<SCShareableContent>>, String> {
    let (tx, rx) = mpsc::channel();
    let block = RcBlock::new(move |content: *mut SCShareableContent, err: *mut NSError| {
        let result = match unsafe { Retained::retain(content) } {
            Some(c) => Ok(Sendable(c)),
            None => Err(error_text(err)),
        };
        let _ = tx.send(result);
    });
    unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&block) };
    rx.recv_timeout(TIMEOUT).map_err(|_| "画面の一覧を取得できません".to_string())?
}

/// Calls a ScreenCaptureKit method that reports completion with an optional error, and waits.
fn wait_for(call: impl FnOnce(&block2::DynBlock<dyn Fn(*mut NSError)>)) -> Result<(), String> {
    let (tx, rx) = mpsc::channel();
    let block = RcBlock::new(move |err: *mut NSError| {
        let _ = tx.send(if err.is_null() { Ok(()) } else { Err(error_text(err)) });
    });
    call(&block);
    rx.recv_timeout(TIMEOUT).map_err(|_| "ScreenCaptureKit が応答しません".to_string())?
}

struct Handler {
    latest: Arc<LatestFrame>,
    mixer: Arc<AudioMixer>,
    video: Arc<AtomicBool>,
}

impl Handler {
    fn screen(&self, sample: &CMSampleBuffer) {
        if !self.video.load(Ordering::Relaxed) || frame_status(sample) != Some(SCFrameStatus::Complete) {
            return;
        }
        let Some(pb) = (unsafe { sample.image_buffer() }) else { return };
        unsafe {
            if CVPixelBufferLockBaseAddress(&pb, CVPixelBufferLockFlags::ReadOnly) != kCVReturnSuccess {
                return;
            }
            let (w, h, stride) = (CVPixelBufferGetWidth(&pb), CVPixelBufferGetHeight(&pb), CVPixelBufferGetBytesPerRow(&pb));
            let base = CVPixelBufferGetBaseAddress(&pb) as *const u8;
            if !base.is_null() {
                // The buffer stays locked until the unlock below.
                let slice = std::slice::from_raw_parts(base, stride * h);
                if let Some(pm) = pixmap_from_bgra(slice, w, h, stride) {
                    self.latest.set(Some(Arc::new(pm)));
                }
            }
            CVPixelBufferUnlockBaseAddress(&pb, CVPixelBufferLockFlags::ReadOnly);
        }
    }

    fn audio(&self, sample: &CMSampleBuffer) {
        if let Some(samples) = stereo_floats(sample) {
            self.mixer.system.write(&samples);
        }
    }
}

/// The SCFrameStatus attached to a screen sample buffer.
fn frame_status(sample: &CMSampleBuffer) -> Option<SCFrameStatus> {
    let attachments = unsafe { sample.sample_attachments_array(false) }?;
    // CFArray of CFDictionary is toll-free bridged to NSArray of NSDictionary.
    let ptr: *const CFArray = &*attachments;
    let array = unsafe { &*ptr.cast::<NSArray<NSDictionary<NSString, AnyObject>>>() };
    let info = array.firstObject()?;
    let status = info.objectForKey(unsafe { SCStreamFrameInfoStatus })?;
    let number = status.downcast::<NSNumber>().ok()?;
    Some(SCFrameStatus(number.integerValue()))
}

/// ScreenCaptureKit delivers Float32 PCM, usually one buffer per channel.
fn stereo_floats(sample: &CMSampleBuffer) -> Option<Vec<f32>> {
    let frames = usize::try_from(unsafe { sample.num_samples() }).ok().filter(|n| *n > 0)?;
    unsafe {
        let mut needed = 0usize;
        sample.audio_buffer_list_with_retained_block_buffer(&mut needed, null_mut(), 0, None, None, 0, null_mut());
        if needed < size_of::<AudioBufferList>() {
            return None;
        }
        // u64 storage keeps the list aligned for its pointer fields.
        let mut storage = vec![0u64; needed.div_ceil(8)];
        let list = storage.as_mut_ptr().cast::<AudioBufferList>();
        let mut block: *mut CMBlockBuffer = null_mut();
        let status = sample.audio_buffer_list_with_retained_block_buffer(
            null_mut(),
            list,
            needed,
            None,
            None,
            kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment,
            &mut block,
        );
        // Owns the memory the buffers point into until the copy below is done.
        let _block: CFRetained<CMBlockBuffer> = CFRetained::from_raw(NonNull::new(block)?);
        if status != 0 {
            return None;
        }
        let count = (*list).mNumberBuffers as usize;
        let buffers: &[AudioBuffer] = std::slice::from_raw_parts((&raw const (*list).mBuffers).cast(), count);
        let as_f32 = |b: &AudioBuffer| -> &[f32] {
            if b.mData.is_null() {
                &[]
            } else {
                std::slice::from_raw_parts(b.mData.cast::<f32>(), b.mDataByteSize as usize / 4)
            }
        };

        let mut out = vec![0.0f32; frames * 2];
        if count >= 2 {
            let (l, r) = (as_f32(&buffers[0]), as_f32(&buffers[1]));
            for f in 0..frames {
                out[f * 2] = l.get(f).copied().unwrap_or(0.0);
                out[f * 2 + 1] = r.get(f).copied().unwrap_or(0.0);
            }
        } else {
            let data = as_f32(buffers.first()?);
            let ch = (data.len() / frames).max(1);
            for f in 0..frames {
                let l = data.get(f * ch).copied().unwrap_or(0.0);
                out[f * 2] = l;
                out[f * 2 + 1] = if ch > 1 { data.get(f * ch + 1).copied().unwrap_or(l) } else { l };
            }
        }
        Some(out)
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and StreamOutput does not implement Drop.
    #[unsafe(super(NSObject))]
    #[name = "BroadC4sterStreamOutput"]
    #[ivars = Handler]
    struct StreamOutput;

    unsafe impl NSObjectProtocol for StreamOutput {}

    unsafe impl SCStreamOutput for StreamOutput {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn stream_did_output(&self, _stream: &SCStream, sample: &CMSampleBuffer, kind: SCStreamOutputType) {
            autoreleasepool(|_| {
                if kind == SCStreamOutputType::Screen {
                    self.ivars().screen(sample);
                } else if kind == SCStreamOutputType::Audio {
                    self.ivars().audio(sample);
                }
            });
        }
    }
);

impl StreamOutput {
    fn new(handler: Handler) -> Retained<Self> {
        let this = Self::alloc().set_ivars(handler);
        unsafe { msg_send![super(this), init] }
    }
}

/// A running capture: the stream plus the output object and queue it delivers to.
struct Capture {
    stream: Retained<SCStream>,
    _output: Retained<StreamOutput>,
    _queue: dispatch2::DispatchRetained<DispatchQueue>,
}

// ScreenCaptureKit's stream may be stopped from any thread.
unsafe impl Send for Capture {}

impl Capture {
    fn stop(self) {
        let _ = wait_for(|done| unsafe { self.stream.stopCaptureWithCompletionHandler(Some(done)) });
    }
}

pub struct ScreenSource {
    pub latest: Arc<LatestFrame>,
    mixer: Arc<AudioMixer>,
    stream: Arc<Mutex<Option<Capture>>>,
    current: Arc<Mutex<Option<ScreenSettings>>>,
    video: Arc<AtomicBool>,
    errors: mpsc::Sender<String>,
    /// Serializes start/stop work, which blocks on ScreenCaptureKit.
    worker: Arc<Mutex<()>>,
}

impl ScreenSource {
    pub fn new(mixer: Arc<AudioMixer>, errors: mpsc::Sender<String>) -> Self {
        ScreenSource {
            latest: Arc::new(LatestFrame::default()),
            mixer,
            stream: Arc::new(Mutex::new(None)),
            current: Arc::new(Mutex::new(None)),
            video: Arc::new(AtomicBool::new(false)),
            errors,
            worker: Arc::new(Mutex::new(())),
        }
    }

    pub fn current(&self) -> Option<ScreenSettings> {
        self.current.lock().unwrap().clone()
    }

    pub fn start(&self, s: ScreenSettings) {
        *self.current.lock().unwrap() = Some(s.clone());
        let (latest, mixer, stream_slot, current, video, errors, worker) = (
            self.latest.clone(),
            self.mixer.clone(),
            self.stream.clone(),
            self.current.clone(),
            self.video.clone(),
            self.errors.clone(),
            self.worker.clone(),
        );
        std::thread::spawn(move || {
            let _w = worker.lock().unwrap();
            if current.lock().unwrap().as_ref() != Some(&s) {
                return; // superseded by a newer request
            }
            if let Some(old) = stream_slot.lock().unwrap().take() {
                old.stop();
            }
            latest.set(None);
            match autoreleasepool(|_| open(&s, latest.clone(), mixer.clone(), video.clone())) {
                Ok(capture) => {
                    mixer.system.reset();
                    *stream_slot.lock().unwrap() = Some(capture);
                }
                Err(e) => {
                    *current.lock().unwrap() = None;
                    let _ = errors.send(format!(
                        "画面キャプチャを開始できません（システム設定 → プライバシーとセキュリティ → 画面収録を確認）: {e}"
                    ));
                }
            }
        });
    }

    pub fn stop(&self) {
        *self.current.lock().unwrap() = None;
        let (stream_slot, latest, worker) = (self.stream.clone(), self.latest.clone(), self.worker.clone());
        std::thread::spawn(move || {
            let _w = worker.lock().unwrap();
            if let Some(old) = stream_slot.lock().unwrap().take() {
                old.stop();
            }
            latest.set(None);
        });
    }
}

fn open(s: &ScreenSettings, latest: Arc<LatestFrame>, mixer: Arc<AudioMixer>, video: Arc<AtomicBool>) -> Result<Capture, String> {
    let content = shareable_content()?.0;
    unsafe {
        let displays = content.displays();
        let display: Retained<SCDisplay> = displays
            .iter()
            .find(|d| s.display_id != 0 && d.displayID() == s.display_id)
            .or_else(|| displays.firstObject())
            .ok_or("ディスプレイが見つかりません")?;

        // Exclude this app so the preview window does not appear inside the stream (mirror tunnel).
        let pid = std::process::id() as i32;
        let me: Vec<Retained<SCRunningApplication>> =
            content.applications().iter().filter(|a| a.processID() == pid).collect();
        let window = match (&s.window, s.capture_video) {
            (Some(want), true) => {
                let list: Vec<Retained<SCWindow>> = content.windows().iter().collect();
                Some(find_window(&list, want).ok_or_else(|| {
                    let name = if want.title.is_empty() { want.app.clone() } else { format!("{} — {}", want.app, want.title) };
                    format!("キャプチャするウィンドウ「{name}」が見つかりません。アプリが開いているか確認してください")
                })?)
            }
            _ => None,
        };
        let filter = match &window {
            Some(w) => SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), w),
            None => SCContentFilter::initWithDisplay_excludingApplications_exceptingWindows(
                SCContentFilter::alloc(),
                &display,
                &NSArray::from_retained_slice(&me),
                &NSArray::<SCWindow>::new(),
            ),
        };

        // The picture in points: the whole display or window, or the cropped part of it.
        let (fw, fh) = match &window {
            Some(w) => (w.frame().size.width, w.frame().size.height),
            None => (display.width() as f64, display.height() as f64),
        };
        let source = s.crop.map(|[x, y, w, h]| CGRect {
            origin: CGPoint { x: (x * fw).round(), y: (y * fh).round() },
            size: CGSize { width: (w * fw).round().max(2.0), height: (h * fh).round().max(2.0) },
        });
        let (dw, dh) = source.map(|r| (r.size.width, r.size.height)).unwrap_or((fw, fh));
        let (w, h, interval) = if s.capture_video {
            // Capture at a resolution that matches the output aspect-fit size of the picture.
            let scale = (s.width as f64 / dw).min(s.height as f64 / dh);
            let w = (((dw * scale).round() as u32) & !1).max(2);
            let h = (((dh * scale).round() as u32) & !1).max(2);
            (w, h, CMTime::new(1, s.fps.max(1) as i32))
        } else {
            (64, 64, CMTime::new(1, 2))
        };
        let config = SCStreamConfiguration::new();
        config.setWidth(w as usize);
        config.setHeight(h as usize);
        config.setMinimumFrameInterval(interval);
        config.setPixelFormat(kCVPixelFormatType_32BGRA);
        config.setQueueDepth(5);
        config.setShowsCursor(s.show_cursor);
        if let Some(r) = source {
            config.setSourceRect(r);
        }
        config.setCapturesAudio(s.capture_audio);
        config.setSampleRate(SAMPLE_RATE as isize);
        config.setChannelCount(CHANNELS as isize);
        config.setExcludesCurrentProcessAudio(true);

        video.store(s.capture_video, Ordering::Relaxed);
        let stream = SCStream::initWithFilter_configuration_delegate(SCStream::alloc(), &filter, &config, None);
        let output = StreamOutput::new(Handler { latest, mixer, video });
        let queue = DispatchQueue::new("broadc4ster.screen", None);
        let proto = ProtocolObject::from_ref(&*output);
        stream
            .addStreamOutput_type_sampleHandlerQueue_error(proto, SCStreamOutputType::Screen, Some(&queue))
            .map_err(|e| e.localizedDescription().to_string())?;
        if s.capture_audio {
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(proto, SCStreamOutputType::Audio, Some(&queue))
                .map_err(|e| e.localizedDescription().to_string())?;
        }
        wait_for(|done| stream.startCaptureWithCompletionHandler(Some(done)))?;
        Ok(Capture { stream, _output: output, _queue: queue })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs screen recording permission for the terminal running the tests.
    #[test]
    #[ignore]
    fn captures_screen_frames() {
        let list = displays();
        assert!(!list.is_empty(), "no displays (is screen recording allowed?)");
        let (tx, rx) = mpsc::channel();
        let mixer = Arc::new(AudioMixer::default());
        let source = ScreenSource::new(mixer.clone(), tx);
        source.start(ScreenSettings {
            display_id: list[0].id,
            window: None,
            crop: None,
            width: 1280,
            height: 720,
            fps: 30,
            show_cursor: true,
            capture_video: true,
            capture_audio: true,
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while source.latest.get().is_none() && std::time::Instant::now() < deadline {
            if let Ok(e) = rx.try_recv() {
                panic!("{e}");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let frame = source.latest.get().expect("no frame within 10 s");
        assert!(frame.width() <= 1280 && frame.height() <= 720 && frame.width() > 0);
        // System audio arrives even when silent.
        std::thread::sleep(Duration::from_millis(500));
        assert!(mixer.system.buffered_frames() > 0, "no system audio");
        source.stop();
        std::thread::sleep(Duration::from_millis(500));
    }
}
