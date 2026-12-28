//! Encoding and sending.
//!
//! One "main" ffmpeg encodes the composed frames and the mixed audio once (VideoToolbox H.264 +
//! AAC) into MPEG-TS on its stdout. A fan-out thread hands that byte stream to one small ffmpeg per
//! destination ("sink"), which only copies it to RTMP / SRT or to a recording file. Because every
//! destination has its own process, one that drops can be reconnected without touching the others.
//!
//! The fan-out keeps the packets since the last keyframe (plus the latest PAT/PMT), so a sink
//! that joins or reconnects mid-stream starts on a keyframe right away.
//!
//! A recording with its own quality settings gets a second encoder that writes the file directly.
//! Audio is rendered once by a single clock thread and handed to every running encoder.
//!
//! Video goes to an encoder on stdin as raw RGBA, audio through a named pipe as f32le. Both writers
//! count frames/samples against the same clock origin, so ffmpeg's timestamps stay in sync.

use crate::capture::LatestFrame;
use crate::capture::audio::{AudioMixer, CHANNELS, SAMPLE_RATE};
use crate::config::VideoConfig;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

pub fn find_ffmpeg(preferred: &str) -> Option<String> {
    let mut candidates = vec![preferred.to_string()];
    if let Ok(prefix) = std::env::var("HOMEBREW_PREFIX") {
        candidates.push(format!("{prefix}/bin/ffmpeg"));
    }
    candidates.extend(["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/usr/bin/ffmpeg"].map(String::from));
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("ffmpeg").to_string_lossy().into_owned());
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            candidates.push(dir.join("ffmpeg").to_string_lossy().into_owned());
        }
    }
    candidates.into_iter().find(|c| !c.is_empty() && is_executable(c))
}

fn is_executable(path: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

// MARK: - ffmpeg arguments

/// Where an encoder writes.
#[derive(Clone, Debug, PartialEq)]
pub enum EncoderOutput {
    /// MPEG-TS on stdout, for the fan-out.
    Pipe,
    /// A Matroska file (a recording with its own quality).
    File(String),
}

pub fn encoder_arguments(fifo: &str, v: &VideoConfig, output: &EncoderOutput) -> Vec<String> {
    let gop = v.fps * 2;
    let mut args: Vec<String> = [
        "-hide_banner", "-loglevel", "warning", "-stats", "-stats_period", "1", "-nostdin",
        "-f", "rawvideo", "-pix_fmt", "rgba",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.extend([
        "-video_size".into(), format!("{}x{}", v.width, v.height),
        "-framerate".into(), v.fps.to_string(), "-i".into(), "pipe:0".into(),
        "-f".into(), "f32le".into(), "-ar".into(), SAMPLE_RATE.to_string(), "-ac".into(), CHANNELS.to_string(),
        "-i".into(), fifo.to_string(),
        "-map".into(), "0:v:0".into(), "-map".into(), "1:a:0".into(),
    ]);
    if v.encoder == "libx264" {
        args.extend(["-c:v", "libx264", "-preset", "veryfast", "-tune", "zerolatency", "-x264-params", "nal-hrd=cbr"].map(String::from));
    } else {
        args.extend(["-c:v", "h264_videotoolbox", "-realtime", "1", "-allow_sw", "1", "-profile:v", "high"].map(String::from));
    }
    args.extend([
        "-pix_fmt".into(), "yuv420p".into(),
        "-b:v".into(), format!("{}k", v.bitrate_kbps), "-maxrate".into(), format!("{}k", v.bitrate_kbps),
        "-bufsize".into(), format!("{}k", v.bitrate_kbps * 2),
        "-g".into(), gop.to_string(), "-keyint_min".into(), gop.to_string(),
        "-force_key_frames".into(), "expr:gte(t,n_forced*2)".into(),
        "-c:a".into(), "aac".into(), "-b:a".into(), format!("{}k", v.audio_bitrate_kbps),
        "-ar".into(), SAMPLE_RATE.to_string(), "-ac".into(), "2".into(),
    ]);
    match output {
        EncoderOutput::Pipe => args.extend(
            [
                "-f", "mpegts", "-mpegts_pmt_start_pid", "4096", "-mpegts_start_pid", "256", "-pat_period", "0.2",
                "-flush_packets", "1", "pipe:1",
            ]
            .map(String::from),
        ),
        EncoderOutput::File(path) => {
            args.extend(["-f".into(), "matroska".into(), "-y".into(), path.clone()]);
        }
    }
    args
}

/// The container a sink writes, from its URL.
pub fn sink_format(url: &str) -> &'static str {
    let lower = url.trim().to_ascii_lowercase();
    if lower.starts_with("srt://") || lower.starts_with("udp://") {
        "mpegts"
    } else if lower.starts_with("rtmp://") || lower.starts_with("rtmps://") {
        "flv"
    } else {
        "matroska"
    }
}

pub fn sink_arguments(spec: &SinkSpec) -> Vec<String> {
    let mut args: Vec<String> = [
        "-hide_banner", "-loglevel", "warning", "-stats", "-stats_period", "1", "-nostdin",
        "-probesize", "5M", "-analyzeduration", "3M",
        "-f", "mpegts", "-i", "pipe:0", "-map", "0:v:0?", "-map", "0:a:0?", "-c", "copy",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let format = sink_format(&spec.url);
    match format {
        "flv" => args.extend(["-f", "flv", "-flvflags", "no_duration_filesize"].map(String::from)),
        "mpegts" => args.extend(["-f", "mpegts"].map(String::from)),
        _ => args.extend(["-f", "matroska", "-y"].map(String::from)),
    }
    args.push(spec.url.clone());
    args
}

// MARK: - Stats

/// One `-stats` line, parsed.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StatsSample {
    pub frame: u64,
    pub fps: f64,
    pub bitrate_kbps: f64,
    pub speed: f64,
    pub drop: u64,
    pub dup: u64,
}

pub fn parse_stats(line: &str) -> Option<StatsSample> {
    fn value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
        let at = line.find(&format!("{key}="))? + key.len() + 1;
        let rest = line[at..].trim_start();
        Some(rest.split_whitespace().next().unwrap_or(""))
    }
    fn number(s: &str) -> Option<f64> {
        let end = s.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).unwrap_or(s.len());
        s[..end].parse().ok()
    }
    if !line.contains("time=") && !line.contains("speed=") {
        return None;
    }
    let mut s = StatsSample::default();
    s.frame = value(line, "frame").and_then(number).unwrap_or(0.0) as u64;
    s.fps = value(line, "fps").and_then(number).unwrap_or(0.0);
    s.bitrate_kbps = value(line, "bitrate").and_then(number).unwrap_or(0.0);
    s.speed = value(line, "speed").and_then(number).unwrap_or(0.0);
    s.drop = value(line, "drop").and_then(number).unwrap_or(0.0) as u64;
    s.dup = value(line, "dup").and_then(number).unwrap_or(0.0) as u64;
    Some(s)
}

/// Counters kept by an encoder's video writer.
#[derive(Default)]
pub struct FrameCounters {
    /// Frames sent with no newer picture from the renderer (the renderer fell behind).
    pub repeated: AtomicU64,
    /// Frames written in a catch-up burst (the encoder or the pipe fell behind).
    pub late: AtomicU64,
    pub sent: AtomicU64,
}

// MARK: - Events

pub type SinkId = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EncoderKind {
    Main,
    Recorder,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SinkState {
    Starting,
    Live,
    /// Waiting before the next attempt.
    Reconnecting { attempt: u32, max: u32, at: Instant },
    /// Gave up (or a recording ended with an error); the engine explains why.
    Failed,
    Stopped,
}

pub enum StreamerEvent {
    EncoderLog(EncoderKind, String),
    EncoderStats(EncoderKind, String),
    /// The encoder exited; the last log lines.
    EncoderExit(EncoderKind, i32, String),
    SinkState(SinkId, SinkState),
    SinkLog(SinkId, String),
    SinkStats(SinkId, String),
    /// One sink process exited: code, last log lines, whether it fell behind, whether it had gone live.
    SinkExit { id: SinkId, code: i32, tail: String, overflow: bool, was_live: bool },
    /// A recording was finished and saved at this path.
    RecordingSaved(String),
    RecordingError(String),
}

// MARK: - Audio distribution

type AudioChunk = Arc<Vec<f32>>;

/// Renders the mix once, in real time, and hands it to every running encoder.
struct AudioDistributor {
    mixer: Arc<AudioMixer>,
    subscribers: Arc<Mutex<(Vec<mpsc::Sender<AudioChunk>>, bool)>>,
}

impl AudioDistributor {
    fn new(mixer: Arc<AudioMixer>) -> Self {
        AudioDistributor { mixer, subscribers: Arc::new(Mutex::new((Vec::new(), false))) }
    }

    fn subscribe(&self) -> mpsc::Receiver<AudioChunk> {
        let (tx, rx) = mpsc::channel();
        let mut g = self.subscribers.lock().unwrap();
        g.0.push(tx);
        if !g.1 {
            g.1 = true;
            let (subs, mixer) = (self.subscribers.clone(), self.mixer.clone());
            mixer.stream_active.store(true, Ordering::SeqCst);
            std::thread::Builder::new()
                .name("audio-clock".into())
                .spawn(move || {
                    let t0 = Instant::now();
                    let mut sent: i64 = 0;
                    let rate = SAMPLE_RATE as f64;
                    loop {
                        std::thread::sleep(Duration::from_millis(10));
                        let due = (t0.elapsed().as_secs_f64() * rate) as i64 - sent;
                        if due > 0 {
                            let chunk: AudioChunk = Arc::new(mixer.render(due as usize));
                            sent += due;
                            subs.lock().unwrap().0.retain(|tx| tx.send(chunk.clone()).is_ok());
                        }
                        let mut g = subs.lock().unwrap();
                        if g.0.is_empty() {
                            g.1 = false;
                            mixer.stream_active.store(false, Ordering::SeqCst);
                            return;
                        }
                    }
                })
                .ok();
        }
        rx
    }
}

// MARK: - Encoder

struct Encoder {
    running: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    fifo: PathBuf,
    pub counters: Arc<FrameCounters>,
}

struct EncoderStart<'a> {
    ffmpeg: &'a str,
    video: &'a VideoConfig,
    output: EncoderOutput,
    kind: EncoderKind,
    frames: Arc<LatestFrame>,
    frame_counter: Arc<AtomicU64>,
    audio: mpsc::Receiver<AudioChunk>,
    events: mpsc::Sender<StreamerEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl Encoder {
    /// Starts the encoder. For `EncoderOutput::Pipe` its stdout is returned for the fan-out.
    fn start(s: EncoderStart) -> Result<(Encoder, Option<std::process::ChildStdout>), String> {
        let fifo = std::env::temp_dir().join(format!("broadc4ster-audio-{}.pcm", uuid::Uuid::new_v4()));
        let cpath = std::ffi::CString::new(fifo.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        // SAFETY: plain libc call with a valid C string.
        if unsafe { libc::mkfifo(cpath.as_ptr(), 0o600) } != 0 {
            return Err("音声パイプを作成できません".into());
        }
        let piped = s.output == EncoderOutput::Pipe;
        let mut child = Command::new(s.ffmpeg)
            .args(encoder_arguments(&fifo.to_string_lossy(), s.video, &s.output))
            .stdin(Stdio::piped())
            .stdout(if piped { Stdio::piped() } else { Stdio::null() })
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                let _ = std::fs::remove_file(&fifo);
                e.to_string()
            })?;
        let stdin = child.stdin.take().ok_or("stdin を開けません")?;
        let stderr = child.stderr.take().ok_or("stderr を開けません")?;
        let stdout = child.stdout.take();
        let child = Arc::new(Mutex::new(Some(child)));
        let running = Arc::new(AtomicBool::new(true));
        let counters = Arc::new(FrameCounters::default());
        let tail = Arc::new(Mutex::new(Vec::<String>::new()));
        let t0 = Instant::now();
        let kind = s.kind;

        {
            let (tx, tail, wake) = (s.events.clone(), tail.clone(), s.wake.clone());
            std::thread::spawn(move || {
                read_lines(stderr, |line| {
                    if is_stats_line(&line) {
                        let _ = tx.send(StreamerEvent::EncoderStats(kind, line));
                    } else {
                        push_tail(&tail, &line);
                        let _ = tx.send(StreamerEvent::EncoderLog(kind, line));
                    }
                    wake();
                })
            });
        }
        {
            let (running, video, frames, fc, counters) = (running.clone(), s.video.clone(), s.frames, s.frame_counter, counters.clone());
            std::thread::Builder::new()
                .name("ffmpeg-video".into())
                .spawn(move || video_writer(stdin, t0, video, frames, fc, counters, running))
                .ok();
        }
        {
            let (running, fifo, audio) = (running.clone(), fifo.clone(), s.audio);
            std::thread::Builder::new().name("ffmpeg-audio".into()).spawn(move || audio_writer(fifo, audio, running)).ok();
        }
        {
            let (child, running, tx, fifo, wake) = (child.clone(), running.clone(), s.events.clone(), fifo.clone(), s.wake.clone());
            std::thread::spawn(move || {
                let code = wait_child(&child);
                running.store(false, Ordering::SeqCst);
                unblock_fifo(&fifo);
                let _ = std::fs::remove_file(&fifo);
                let last = tail_text(&tail, 8);
                let _ = tx.send(StreamerEvent::EncoderExit(kind, code, last));
                wake();
            });
        }
        Ok((Encoder { running, child, fifo, counters }, stdout))
    }

    fn is_running(&self) -> bool {
        self.child.lock().unwrap().is_some()
    }

    /// Graceful stop: closing both inputs makes ffmpeg flush and exit; it is killed after 4 s.
    fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        unblock_fifo(&self.fifo);
        let child = self.child.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(4));
            if let Some(c) = child.lock().unwrap().as_mut() {
                let _ = c.kill();
            }
        });
    }

    fn wait(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline && self.is_running() {
            std::thread::sleep(Duration::from_millis(50));
        }
        if let Some(c) = self.child.lock().unwrap().as_mut() {
            let _ = c.kill();
        }
    }
}

/// Polls the child until it exits and clears the slot; returns the exit code (-1 if killed).
fn wait_child(child: &Arc<Mutex<Option<Child>>>) -> i32 {
    loop {
        std::thread::sleep(Duration::from_millis(100));
        let mut g = child.lock().unwrap();
        match g.as_mut().map(|c| c.try_wait()) {
            Some(Ok(Some(status))) => {
                *g = None;
                return status.code().unwrap_or(-1);
            }
            Some(Ok(None)) => continue,
            _ => {
                *g = None;
                return -1;
            }
        }
    }
}

/// Opens the read end without blocking, so a writer still waiting in open() returns.
fn unblock_fifo(path: &PathBuf) {
    if let Ok(c) = std::ffi::CString::new(path.to_string_lossy().as_bytes()) {
        // SAFETY: plain libc calls with a valid C string; the descriptor is closed right away.
        unsafe {
            let fd = libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_NONBLOCK);
            if fd >= 0 {
                libc::close(fd);
            }
        }
    }
}

fn video_writer(
    mut stdin: ChildStdin,
    t0: Instant,
    video: VideoConfig,
    frames: Arc<LatestFrame>,
    frame_counter: Arc<AtomicU64>,
    counters: Arc<FrameCounters>,
    running: Arc<AtomicBool>,
) {
    let fps = video.fps.max(1) as f64;
    let size = (video.width * video.height * 4) as usize;
    let mut scratch = vec![0u8; size];
    let mut sent: i64 = 0;
    let mut last_rendered = u64::MAX;
    let tick = Duration::from_secs_f64(1.0 / fps / 2.0);
    while running.load(Ordering::SeqCst) {
        std::thread::sleep(tick);
        let due = (t0.elapsed().as_secs_f64() * fps) as i64 + 1 - sent;
        if due <= 0 {
            continue;
        }
        let rendered = frame_counter.load(Ordering::Relaxed);
        if rendered == last_rendered {
            counters.repeated.fetch_add(due as u64, Ordering::Relaxed);
        } else if due > 1 {
            counters.repeated.fetch_add(due as u64 - 1, Ordering::Relaxed);
        }
        last_rendered = rendered;
        if due > 1 && sent > 0 {
            counters.late.fetch_add(due as u64 - 1, Ordering::Relaxed);
        }
        if let Some(pm) = frames.get() {
            if pm.width() == video.width && pm.height() == video.height {
                scratch.copy_from_slice(pm.data());
            }
        }
        // Duplicate the latest frame when behind so the frame count tracks wall-clock time.
        for _ in 0..due {
            if stdin.write_all(&scratch).is_err() {
                return;
            }
        }
        sent += due;
        counters.sent.fetch_add(due as u64, Ordering::Relaxed);
    }
    // Dropping stdin closes it; ffmpeg then flushes.
}

fn audio_writer(fifo: PathBuf, audio: mpsc::Receiver<AudioChunk>, running: Arc<AtomicBool>) {
    // Blocks until ffmpeg opens the pipe for reading. Audio queued meanwhile is written right after.
    let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(&fifo) else { return };
    while running.load(Ordering::SeqCst) {
        let Ok(chunk) = audio.recv_timeout(Duration::from_millis(200)) else { continue };
        if chunk.is_empty() {
            continue;
        }
        let bytes: Vec<u8> = chunk.iter().flat_map(|s| s.to_le_bytes()).collect();
        if f.write_all(&bytes).is_err() {
            return;
        }
    }
}

// MARK: - Fan-out

const TS: usize = 188;
const VIDEO_PID: u16 = 0x100;
const PMT_PID: u16 = 0x1000;
/// Chunks waiting for one sink before it counts as having fallen behind (~3 MB, several seconds).
const SINK_QUEUE: usize = 512;
const CHUNK: usize = TS * 32;

fn ts_pid(p: &[u8]) -> u16 {
    (((p[1] & 0x1f) as u16) << 8) | p[2] as u16
}

/// A video packet that starts a keyframe (random access indicator set).
fn ts_is_keyframe(p: &[u8]) -> bool {
    ts_pid(p) == VIDEO_PID && p[1] & 0x40 != 0 && (p[3] >> 4) & 0x2 != 0 && p[4] > 0 && p[5] & 0x40 != 0
}

/// The packets a joining sink needs first: PAT, PMT, and everything since the last keyframe.
#[derive(Default)]
struct GopCache {
    pat: Option<Vec<u8>>,
    pmt: Option<Vec<u8>>,
    gop: Vec<u8>,
    keyframe: bool,
}

impl GopCache {
    fn push(&mut self, chunk: &[u8]) {
        for p in chunk.chunks_exact(TS) {
            match ts_pid(p) {
                0 => self.pat = Some(p.to_vec()),
                PMT_PID => self.pmt = Some(p.to_vec()),
                _ => {}
            }
            if ts_is_keyframe(p) {
                self.gop.clear();
                self.keyframe = true;
            }
            if self.keyframe {
                self.gop.extend_from_slice(p);
                if self.gop.len() > 32 << 20 {
                    // No keyframes seen for far too long: stop caching.
                    self.gop = Vec::new();
                    self.keyframe = false;
                }
            }
        }
    }

    fn snapshot(&self) -> Vec<u8> {
        let (Some(pat), Some(pmt), true) = (&self.pat, &self.pmt, self.keyframe) else { return Vec::new() };
        let mut v = Vec::with_capacity(self.gop.len() + TS * 2);
        v.extend_from_slice(pat);
        v.extend_from_slice(pmt);
        v.extend_from_slice(&self.gop);
        v
    }
}

struct Feed {
    id: SinkId,
    tx: mpsc::SyncSender<Arc<Vec<u8>>>,
    queued: Arc<AtomicUsize>,
    overflow: Arc<AtomicBool>,
}

#[derive(Default)]
struct Hub {
    cache: GopCache,
    feeds: Vec<Feed>,
    /// False once the main encoder's output has ended.
    open: bool,
    /// Bumped for each main encoder, so a finishing fan-out leaves its successor alone.
    generation: u64,
}

fn fan_out(mut stdout: std::process::ChildStdout, hub: Arc<Mutex<Hub>>, generation: u64) {
    let mut buf = vec![0u8; CHUNK];
    loop {
        if stdout.read_exact(&mut buf).is_err() {
            break;
        }
        // Stay aligned to packets if ffmpeg ever wrote something else.
        if buf[0] != 0x47 {
            continue;
        }
        let chunk = Arc::new(buf.clone());
        let mut h = hub.lock().unwrap();
        h.cache.push(&chunk);
        h.feeds.retain(|f| {
            f.queued.fetch_add(chunk.len(), Ordering::Relaxed);
            match f.tx.try_send(chunk.clone()) {
                Ok(()) => true,
                Err(mpsc::TrySendError::Full(_)) => {
                    f.overflow.store(true, Ordering::SeqCst);
                    false
                }
                Err(mpsc::TrySendError::Disconnected(_)) => false,
            }
        });
    }
    let mut h = hub.lock().unwrap();
    if h.generation == generation {
        h.open = false;
        h.feeds.clear();
        h.cache = GopCache::default();
    }
}

// MARK: - Sinks

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SinkKind {
    Destination,
    Recording,
}

#[derive(Clone, Debug)]
pub struct SinkSpec {
    pub label: String,
    /// Full output URL (key included) or file path.
    pub url: String,
    pub kind: SinkKind,
    /// Attempts after a drop; 0 disables reconnecting.
    pub max_attempts: u32,
    /// Masked in logs.
    pub secrets: Vec<String>,
}

struct SinkHandle {
    spec: SinkSpec,
    stop: Arc<AtomicBool>,
    retry_now: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    queued: Arc<AtomicUsize>,
    alive: Arc<AtomicBool>,
}

struct SinkCtx {
    id: SinkId,
    spec: SinkSpec,
    ffmpeg: String,
    hub: Arc<Mutex<Hub>>,
    stop: Arc<AtomicBool>,
    retry_now: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    queued: Arc<AtomicUsize>,
    alive: Arc<AtomicBool>,
    events: mpsc::Sender<StreamerEvent>,
    wake: Arc<dyn Fn() + Send + Sync>,
}

impl SinkCtx {
    fn send(&self, ev: StreamerEvent) {
        let _ = self.events.send(ev);
        (self.wake)();
    }

    fn run(self) {
        let mut attempt: u32 = 0;
        let mut ever_live = false;
        loop {
            if self.stop.load(Ordering::SeqCst) {
                break;
            }
            self.send(StreamerEvent::SinkState(self.id, SinkState::Starting));
            let (code, tail, overflow, went_live) = self.once();
            ever_live |= went_live;
            if went_live {
                attempt = 0;
            }
            let encoder_gone = !self.hub.lock().unwrap().open;
            self.send(StreamerEvent::SinkExit { id: self.id, code, tail, overflow, was_live: went_live });
            if self.stop.load(Ordering::SeqCst) || encoder_gone {
                self.send(StreamerEvent::SinkState(self.id, SinkState::Stopped));
                break;
            }
            // A destination that never connected gets only a couple of quick retries.
            let max = if ever_live { self.spec.max_attempts } else { self.spec.max_attempts.min(2) };
            if self.spec.kind == SinkKind::Recording || attempt >= max {
                self.send(StreamerEvent::SinkState(self.id, SinkState::Failed));
                break;
            }
            attempt += 1;
            let delay = Duration::from_secs((1u64 << attempt.min(5)).min(30));
            let at = Instant::now() + delay;
            self.send(StreamerEvent::SinkState(self.id, SinkState::Reconnecting { attempt, max, at }));
            while Instant::now() < at && !self.stop.load(Ordering::SeqCst) {
                if self.retry_now.swap(false, Ordering::SeqCst) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        self.alive.store(false, Ordering::SeqCst);
        (self.wake)();
    }

    /// Runs one sink process until it exits. Returns (code, tail, overflow, went live).
    fn once(&self) -> (i32, String, bool, bool) {
        let spawned = Command::new(&self.ffmpeg)
            .args(sink_arguments(&self.spec))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => return (-1, e.to_string(), false, false),
        };
        let mut stdin = child.stdin.take();
        let stderr = child.stderr.take();
        *self.child.lock().unwrap() = Some(child);

        let tail = Arc::new(Mutex::new(Vec::<String>::new()));
        let went_live = Arc::new(AtomicBool::new(false));
        let reader = stderr.map(|stderr| {
            let (tx, tail, live, wake, id) = (self.events.clone(), tail.clone(), went_live.clone(), self.wake.clone(), self.id);
            let secrets: Vec<String> = self.spec.secrets.iter().filter(|s| !s.is_empty()).cloned().collect();
            std::thread::spawn(move || {
                read_lines(stderr, |line| {
                    let line = mask(&line, &secrets);
                    if is_stats_line(&line) {
                        // Stats mean the output is open and packets are flowing.
                        if !live.swap(true, Ordering::SeqCst) {
                            let _ = tx.send(StreamerEvent::SinkState(id, SinkState::Live));
                        }
                        let _ = tx.send(StreamerEvent::SinkStats(id, line));
                    } else {
                        push_tail(&tail, &line);
                        let _ = tx.send(StreamerEvent::SinkLog(id, line));
                    }
                    wake();
                })
            })
        });

        // Join the fan-out, starting on the cached keyframe.
        let (tx, rx) = mpsc::sync_channel::<Arc<Vec<u8>>>(SINK_QUEUE);
        let overflow = Arc::new(AtomicBool::new(false));
        self.queued.store(0, Ordering::SeqCst);
        {
            let mut h = self.hub.lock().unwrap();
            if h.open {
                let first = h.cache.snapshot();
                if !first.is_empty() {
                    self.queued.fetch_add(first.len(), Ordering::Relaxed);
                    let _ = tx.try_send(Arc::new(first));
                }
                h.feeds.push(Feed { id: self.id, tx, queued: self.queued.clone(), overflow: overflow.clone() });
            } else {
                drop(tx);
            }
        }
        if let Some(input) = stdin.as_mut() {
            while let Ok(chunk) = rx.recv() {
                self.queued.fetch_sub(chunk.len().min(self.queued.load(Ordering::Relaxed)), Ordering::Relaxed);
                if input.write_all(&chunk).is_err() {
                    break;
                }
            }
        }
        self.hub.lock().unwrap().feeds.retain(|f| f.id != self.id);
        drop(rx);
        self.queued.store(0, Ordering::SeqCst);
        // Closing stdin lets ffmpeg finish the file / stream; kill it if it hangs.
        drop(stdin);
        let child = self.child.clone();
        let killer_done = Arc::new(AtomicBool::new(false));
        {
            let (child, done) = (child.clone(), killer_done.clone());
            std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(5);
                while Instant::now() < deadline && !done.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(100));
                }
                if !done.load(Ordering::SeqCst) {
                    if let Some(c) = child.lock().unwrap().as_mut() {
                        let _ = c.kill();
                    }
                }
            });
        }
        let code = wait_child(&child);
        killer_done.store(true, Ordering::SeqCst);
        if let Some(r) = reader {
            let _ = r.join();
        }
        (code, tail_text(&tail, 10), overflow.load(Ordering::SeqCst), went_live.load(Ordering::SeqCst))
    }
}

// MARK: - Streamer

pub struct EncodeParams {
    pub ffmpeg_path: String,
    pub video: VideoConfig,
}

pub struct Streamer {
    frames: Arc<LatestFrame>,
    frame_counter: Arc<AtomicU64>,
    wake: Arc<dyn Fn() + Send + Sync>,
    audio: AudioDistributor,
    main: Option<Encoder>,
    main_params: Option<EncodeParams>,
    hub: Arc<Mutex<Hub>>,
    recorder: Option<(Encoder, String)>,
    sinks: HashMap<SinkId, SinkHandle>,
    next_id: SinkId,
    events_tx: mpsc::Sender<StreamerEvent>,
    pub events: mpsc::Receiver<StreamerEvent>,
}

impl Streamer {
    pub fn new(mixer: Arc<AudioMixer>, frames: Arc<LatestFrame>, frame_counter: Arc<AtomicU64>, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (events_tx, events) = mpsc::channel();
        Streamer {
            audio: AudioDistributor::new(mixer),
            frames,
            frame_counter,
            wake,
            main: None,
            main_params: None,
            hub: Arc::new(Mutex::new(Hub::default())),
            recorder: None,
            sinks: HashMap::new(),
            next_id: 1,
            events_tx,
            events,
        }
    }

    pub fn main_running(&self) -> bool {
        self.main.as_ref().is_some_and(|e| e.is_running())
    }

    pub fn recorder_running(&self) -> bool {
        self.recorder.as_ref().is_some_and(|(e, _)| e.is_running())
    }

    pub fn is_busy(&self) -> bool {
        self.main_running() || self.recorder_running()
    }

    /// Counters of the main encoder's video writer, then the recorder's.
    pub fn counters(&self, kind: EncoderKind) -> Option<Arc<FrameCounters>> {
        match kind {
            EncoderKind::Main => self.main.as_ref().map(|e| e.counters.clone()),
            EncoderKind::Recorder => self.recorder.as_ref().map(|(e, _)| e.counters.clone()),
        }
    }

    /// Starts the main encoder (if it is not running) for sinks to be added to.
    pub fn ensure_main(&mut self, p: EncodeParams) -> Result<(), String> {
        if self.main_running() {
            return Ok(());
        }
        let (enc, stdout) = Encoder::start(EncoderStart {
            ffmpeg: &p.ffmpeg_path,
            video: &p.video,
            output: EncoderOutput::Pipe,
            kind: EncoderKind::Main,
            frames: self.frames.clone(),
            frame_counter: self.frame_counter.clone(),
            audio: self.audio.subscribe(),
            events: self.events_tx.clone(),
            wake: self.wake.clone(),
        })?;
        let generation = {
            let mut h = self.hub.lock().unwrap();
            h.open = true;
            h.generation += 1;
            h.cache = GopCache::default();
            h.feeds.clear();
            h.generation
        };
        if let Some(out) = stdout {
            let hub = self.hub.clone();
            std::thread::Builder::new().name("fan-out".into()).spawn(move || fan_out(out, hub, generation)).ok();
        }
        self.main = Some(enc);
        self.main_params = Some(p);
        Ok(())
    }

    pub fn add_sink(&mut self, spec: SinkSpec) -> SinkId {
        let id = self.next_id;
        self.next_id += 1;
        self.spawn_sink(id, spec);
        id
    }

    fn spawn_sink(&mut self, id: SinkId, spec: SinkSpec) {
        let handle = SinkHandle {
            spec: spec.clone(),
            stop: Arc::new(AtomicBool::new(false)),
            retry_now: Arc::new(AtomicBool::new(false)),
            child: Arc::new(Mutex::new(None)),
            queued: Arc::new(AtomicUsize::new(0)),
            alive: Arc::new(AtomicBool::new(true)),
        };
        let ctx = SinkCtx {
            id,
            spec,
            ffmpeg: self.main_params.as_ref().map(|p| p.ffmpeg_path.clone()).unwrap_or_default(),
            hub: self.hub.clone(),
            stop: handle.stop.clone(),
            retry_now: handle.retry_now.clone(),
            child: handle.child.clone(),
            queued: handle.queued.clone(),
            alive: handle.alive.clone(),
            events: self.events_tx.clone(),
            wake: self.wake.clone(),
        };
        std::thread::Builder::new().name(format!("sink-{id} {}", ctx.spec.label)).spawn(move || ctx.run()).ok();
        self.sinks.insert(id, handle);
    }

    /// Stops one sink (gracefully). The main encoder stops once no sink is left.
    pub fn remove_sink(&mut self, id: SinkId) {
        if let Some(h) = self.sinks.remove(&id) {
            h.stop.store(true, Ordering::SeqCst);
            self.hub.lock().unwrap().feeds.retain(|f| f.id != id);
        }
        if self.sinks.is_empty() {
            if let Some(e) = self.main.take() {
                e.stop();
            }
        }
    }

    /// Reconnects a sink now: skips the wait, restarts a failed one, or drops a live connection.
    pub fn reconnect(&mut self, id: SinkId) {
        let Some(h) = self.sinks.get(&id) else { return };
        if !h.alive.load(Ordering::SeqCst) {
            let spec = h.spec.clone();
            if self.main_running() {
                self.spawn_sink(id, spec);
            }
            return;
        }
        h.retry_now.store(true, Ordering::SeqCst);
        if let Some(c) = h.child.lock().unwrap().as_mut() {
            let _ = c.kill();
        }
    }

    /// Bytes waiting to be sent to this sink.
    pub fn backlog(&self, id: SinkId) -> usize {
        self.sinks.get(&id).map(|h| h.queued.load(Ordering::Relaxed)).unwrap_or(0)
    }

    pub fn pids(&self) -> Vec<i32> {
        let mut out = Vec::new();
        let mut push = |c: &Arc<Mutex<Option<Child>>>| {
            if let Some(ch) = c.lock().unwrap().as_ref() {
                out.push(ch.id() as i32);
            }
        };
        if let Some(e) = &self.main {
            push(&e.child);
        }
        if let Some((e, _)) = &self.recorder {
            push(&e.child);
        }
        for h in self.sinks.values() {
            push(&h.child);
        }
        out
    }

    /// Starts a recording with its own encoder, written straight to `path` (.mkv).
    pub fn start_recorder(&mut self, p: EncodeParams, path: String) -> Result<(), String> {
        self.stop_recorder();
        let (enc, _) = Encoder::start(EncoderStart {
            ffmpeg: &p.ffmpeg_path,
            video: &p.video,
            output: EncoderOutput::File(path.clone()),
            kind: EncoderKind::Recorder,
            frames: self.frames.clone(),
            frame_counter: self.frame_counter.clone(),
            audio: self.audio.subscribe(),
            events: self.events_tx.clone(),
            wake: self.wake.clone(),
        })?;
        self.recorder = Some((enc, path));
        Ok(())
    }

    pub fn stop_recorder(&mut self) {
        if let Some((e, _)) = self.recorder.take() {
            e.stop();
        }
    }

    /// Stops everything and waits (up to 5 s) for files and streams to be finished, e.g. before quitting.
    pub fn stop_all_and_wait(&mut self) {
        let ids: Vec<SinkId> = self.sinks.keys().copied().collect();
        let children: Vec<_> = self.sinks.values().map(|h| (h.child.clone(), h.alive.clone())).collect();
        for id in ids {
            self.remove_sink(id);
        }
        let main = self.main.take();
        if let Some(e) = &main {
            e.stop();
        }
        let rec = self.recorder.take();
        if let Some((e, _)) = &rec {
            e.stop();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && children.iter().any(|(_, alive)| alive.load(Ordering::SeqCst)) {
            std::thread::sleep(Duration::from_millis(50));
        }
        for (c, _) in &children {
            if let Some(ch) = c.lock().unwrap().as_mut() {
                let _ = ch.kill();
            }
        }
        let left = deadline.saturating_duration_since(Instant::now()).max(Duration::from_millis(500));
        if let Some(e) = &main {
            e.wait(left);
        }
        if let Some((e, _)) = &rec {
            e.wait(left);
        }
    }
}

// MARK: - Recording files

/// Rewrites a finished .mkv as .mp4 (no re-encoding). On success the .mkv is removed unless kept.
/// Runs on its own thread and reports back through the event channel.
pub fn remux_to_mp4(ffmpeg: String, mkv: String, keep_mkv: bool, events: mpsc::Sender<StreamerEvent>, wake: Arc<dyn Fn() + Send + Sync>) {
    std::thread::spawn(move || {
        let mp4 = PathBuf::from(&mkv).with_extension("mp4").to_string_lossy().into_owned();
        let result = Command::new(&ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i", &mkv, "-map", "0", "-c", "copy", "-movflags", "+faststart", &mp4])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output();
        let ev = match result {
            Ok(o) if o.status.success() => {
                if !keep_mkv {
                    let _ = std::fs::remove_file(&mkv);
                }
                StreamerEvent::RecordingSaved(mp4)
            }
            Ok(o) => {
                let _ = std::fs::remove_file(&mp4);
                StreamerEvent::RecordingError(format!(
                    "MP4 への変換に失敗しました（.mkv はそのまま残っています）: {}",
                    String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or("")
                ))
            }
            Err(e) => StreamerEvent::RecordingError(format!("MP4 への変換を開始できません: {e}")),
        };
        let _ = events.send(ev);
        wake();
    });
}

impl Streamer {
    pub fn events_sender(&self) -> mpsc::Sender<StreamerEvent> {
        self.events_tx.clone()
    }
    pub fn wake(&self) -> Arc<dyn Fn() + Send + Sync> {
        self.wake.clone()
    }
}

// MARK: - Log helpers

fn is_stats_line(line: &str) -> bool {
    line.starts_with("frame=") || line.starts_with("size=") || line.contains(" speed=")
}

fn mask(s: &str, secrets: &[String]) -> String {
    secrets.iter().fold(s.to_string(), |acc, k| acc.replace(k.as_str(), "••••"))
}

fn push_tail(tail: &Arc<Mutex<Vec<String>>>, line: &str) {
    let mut t = tail.lock().unwrap();
    t.push(line.to_string());
    let excess = t.len().saturating_sub(50);
    t.drain(..excess);
}

fn tail_text(tail: &Arc<Mutex<Vec<String>>>, n: usize) -> String {
    let t = tail.lock().unwrap();
    t[t.len().saturating_sub(n)..].join("\n")
}

/// Splits a stream into lines on \n or \r (ffmpeg ends stats lines with \r).
fn read_lines(mut r: impl Read, mut f: impl FnMut(String)) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(n) = r.read(&mut chunk) {
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        while let Some(i) = buf.iter().position(|b| *b == b'\n' || *b == b'\r') {
            let line: Vec<u8> = buf.drain(..=i).collect();
            let line = String::from_utf8_lossy(&line[..line.len() - 1]).trim().to_string();
            if !line.is_empty() {
                f(line);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sink_formats() {
        assert_eq!(sink_format("rtmp://a/live2/k"), "flv");
        assert_eq!(sink_format("RTMPS://a:443/app/k"), "flv");
        assert_eq!(sink_format("srt://host:9000?streamid=x"), "mpegts");
        assert_eq!(sink_format("/tmp/a.mkv"), "matroska");
        let spec = SinkSpec { label: "x".into(), url: "rtmp://a/b/KEY".into(), kind: SinkKind::Destination, max_attempts: 3, secrets: vec![] };
        let args = sink_arguments(&spec);
        assert_eq!(args.last().unwrap(), "rtmp://a/b/KEY");
        assert!(args.windows(2).any(|w| w == ["-f", "flv"]));
    }

    #[test]
    fn parses_stats_lines() {
        let s = parse_stats("frame=  150 fps= 30 q=-0.0 size=    1024KiB time=00:00:05.00 bitrate=1677.7kbits/s dup=3 drop=2 speed=0.98x").unwrap();
        assert_eq!(s.frame, 150);
        assert_eq!(s.fps, 30.0);
        assert!((s.bitrate_kbps - 1677.7).abs() < 0.01);
        assert_eq!((s.dup, s.drop), (3, 2));
        assert!((s.speed - 0.98).abs() < 1e-9);
        assert_eq!(parse_stats("[flv @ 0x1] something"), None);
    }

    #[test]
    fn gop_cache_starts_on_keyframe() {
        let packet = |pid: u16, key: bool| {
            let mut p = vec![0xffu8; TS];
            p[0] = 0x47;
            p[1] = ((pid >> 8) as u8 & 0x1f) | if key { 0x40 } else { 0 };
            p[2] = pid as u8;
            p[3] = if key { 0x30 } else { 0x10 };
            if key {
                p[4] = 7;
                p[5] = 0x40;
            }
            p
        };
        let mut c = GopCache::default();
        c.push(&packet(VIDEO_PID, false));
        assert!(c.snapshot().is_empty(), "no keyframe yet");
        let mut chunk = Vec::new();
        for p in [packet(0, false), packet(PMT_PID, false), packet(VIDEO_PID, true), packet(0x101, false), packet(VIDEO_PID, false)] {
            chunk.extend(p);
        }
        c.push(&chunk);
        let snap = c.snapshot();
        // PAT + PMT + keyframe + audio + video
        assert_eq!(snap.len(), TS * 5);
        assert!(ts_is_keyframe(&snap[TS * 2..TS * 3]));
        c.push(&packet(VIDEO_PID, true));
        assert_eq!(c.snapshot().len(), TS * 3);
    }

    /// Encodes ~4 s through the real pipeline into two recordings: one from the start, one joining
    /// after 2 s (it must start on a keyframe with both streams). Needs ffmpeg installed.
    #[test]
    #[ignore = "needs ffmpeg"]
    fn fan_out_to_files() {
        let ffmpeg = find_ffmpeg("").expect("ffmpeg");
        let dir = std::env::temp_dir().join(format!("broadc4ster-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.mkv"), dir.join("b.mkv"));
        let frames = Arc::new(LatestFrame::default());
        let mut pm = tiny_skia::Pixmap::new(320, 240).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(30, 160, 90, 255));
        frames.set(Some(Arc::new(pm)));
        let mixer = Arc::new(AudioMixer::default());
        let mut s = Streamer::new(mixer, frames, Arc::new(AtomicU64::new(0)), Arc::new(|| {}));
        let video = VideoConfig { width: 320, height: 240, fps: 30, bitrate_kbps: 800, ..Default::default() };
        s.ensure_main(EncodeParams { ffmpeg_path: ffmpeg.clone(), video: video.clone() }).unwrap();
        let spec = |p: &PathBuf| SinkSpec { label: "f".into(), url: p.to_string_lossy().into_owned(), kind: SinkKind::Recording, max_attempts: 0, secrets: vec![] };
        let ia = s.add_sink(spec(&a));
        std::thread::sleep(Duration::from_millis(2500));
        let ib = s.add_sink(spec(&b));
        std::thread::sleep(Duration::from_millis(2500));
        s.remove_sink(ib);
        s.remove_sink(ia);
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline && (s.main_running() || s.sinks.values().any(|h| h.alive.load(Ordering::SeqCst))) {
            std::thread::sleep(Duration::from_millis(100));
        }
        while let Ok(ev) = s.events.try_recv() {
            if let StreamerEvent::EncoderLog(_, l) | StreamerEvent::SinkLog(_, l) = ev {
                eprintln!("{l}");
            }
        }
        for f in [&a, &b] {
            let probe = Command::new(&ffmpeg).args(["-hide_banner", "-i"]).arg(f).output().unwrap();
            let info = String::from_utf8_lossy(&probe.stderr);
            assert!(info.contains("Video: h264") && info.contains("Audio: aac"), "{}: {info}", f.display());
            let d = regex::Regex::new(r"Duration: 00:00:(\d+\.\d+)").unwrap();
            let secs: f64 = d.captures(&info).and_then(|c| c[1].parse().ok()).unwrap_or(0.0);
            let min = if f == &b { 1.5 } else { 4.0 };
            assert!(secs >= min, "{}: {secs}s", f.display());
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A destination that drops while live reconnects by itself (an ffmpeg RTMP listener stands in
    /// for the service; it is killed and started again).
    #[test]
    #[ignore = "needs ffmpeg"]
    fn reconnects_after_drop() {
        let ffmpeg = find_ffmpeg("").expect("ffmpeg");
        let url = "rtmp://127.0.0.1:19357/app/KEY";
        let listen = || {
            Command::new(&ffmpeg)
                .args(["-hide_banner", "-loglevel", "error", "-listen", "1", "-i", url, "-c", "copy", "-f", "null", "-"])
                .stdin(Stdio::null())
                .spawn()
                .unwrap()
        };
        let mut server = listen();
        std::thread::sleep(Duration::from_millis(500));
        let frames = Arc::new(LatestFrame::default());
        let mut s = Streamer::new(Arc::new(AudioMixer::default()), frames, Arc::new(AtomicU64::new(0)), Arc::new(|| {}));
        let video = VideoConfig { width: 320, height: 240, fps: 30, bitrate_kbps: 500, ..Default::default() };
        s.ensure_main(EncodeParams { ffmpeg_path: ffmpeg.clone(), video }).unwrap();
        let id = s.add_sink(SinkSpec { label: "x".into(), url: url.into(), kind: SinkKind::Destination, max_attempts: 5, secrets: vec![] });
        let wait_for = |s: &Streamer, want: &dyn Fn(&SinkState) -> bool, secs: u64| -> bool {
            let deadline = Instant::now() + Duration::from_secs(secs);
            while Instant::now() < deadline {
                if let Ok(StreamerEvent::SinkState(i, st)) = s.events.recv_timeout(Duration::from_millis(200)) {
                    if i == id && want(&st) {
                        return true;
                    }
                }
            }
            false
        };
        assert!(wait_for(&s, &|st| *st == SinkState::Live, 10), "first connection");
        std::thread::sleep(Duration::from_secs(2));
        let _ = server.kill();
        let _ = server.wait();
        assert!(wait_for(&s, &|st| matches!(st, SinkState::Reconnecting { .. }), 10), "drop noticed");
        server = listen();
        assert!(wait_for(&s, &|st| *st == SinkState::Live, 20), "reconnected");
        s.stop_all_and_wait();
        let _ = server.kill();
        let _ = server.wait();
    }

    /// A destination that cannot be reached is retried, then given up on.
    #[test]
    #[ignore = "needs ffmpeg"]
    fn unreachable_destination_gives_up() {
        let ffmpeg = find_ffmpeg("").expect("ffmpeg");
        let frames = Arc::new(LatestFrame::default());
        let mut s = Streamer::new(Arc::new(AudioMixer::default()), frames, Arc::new(AtomicU64::new(0)), Arc::new(|| {}));
        let video = VideoConfig { width: 320, height: 240, fps: 30, bitrate_kbps: 500, ..Default::default() };
        s.ensure_main(EncodeParams { ffmpeg_path: ffmpeg, video }).unwrap();
        let spec = SinkSpec { label: "x".into(), url: "rtmp://127.0.0.1:1/app/KEY".into(), kind: SinkKind::Destination, max_attempts: 5, secrets: vec!["KEY".into()] };
        let id = s.add_sink(spec);
        let mut states = Vec::new();
        let mut logs = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline && !states.contains(&"failed") {
            if let Ok(ev) = s.events.recv_timeout(Duration::from_millis(200)) {
                match ev {
                    StreamerEvent::SinkState(i, st) if i == id => states.push(match st {
                        SinkState::Starting => "starting",
                        SinkState::Live => "live",
                        SinkState::Reconnecting { .. } => "reconnecting",
                        SinkState::Failed => "failed",
                        SinkState::Stopped => "stopped",
                    }),
                    StreamerEvent::SinkLog(_, l) => logs.push(l),
                    _ => {}
                }
            }
        }
        s.stop_all_and_wait();
        // Never connected: two quick retries, then failed.
        assert_eq!(states, ["starting", "reconnecting", "starting", "reconnecting", "starting", "failed"], "{logs:?}");
        assert!(logs.iter().all(|l| !l.contains("KEY")), "key must be masked: {logs:?}");
        assert!(logs.iter().any(|l| l.contains("Error opening output")), "{logs:?}");
    }
}
