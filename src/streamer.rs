//! Sends composed frames and mixed audio to one ffmpeg process, which encodes once
//! (VideoToolbox H.264 + AAC) and fans out to every destination with the tee muxer.
//!
//! Video goes in on stdin as raw RGBA, audio through a named pipe as f32le.
//! Both writers count frames/samples against the same clock origin, so ffmpeg's
//! timestamps (derived from counts) stay in sync.

use crate::capture::LatestFrame;
use crate::capture::audio::{AudioMixer, CHANNELS, SAMPLE_RATE};
use crate::config::VideoConfig;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Output {
    pub label: String,
    pub url: String,
    /// "flv" or "matroska"
    pub format: String,
}

pub struct Parameters {
    pub ffmpeg_path: String,
    pub video: VideoConfig,
    pub outputs: Vec<Output>,
    /// Masked in logs.
    pub secrets: Vec<String>,
}

pub enum StreamerEvent {
    Log(String),
    Stats(String),
    Exit(i32, String),
}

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

/// Escapes a value for use inside ffmpeg's tee muxer slave list.
pub fn tee_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '\\' | '|' | '\'' | '[' | ']') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

pub fn arguments(fifo: &str, v: &VideoConfig, outputs: &[Output]) -> Vec<String> {
    let gop = v.fps * 2;
    let mut args: Vec<String> = [
        "-hide_banner", "-loglevel", "warning", "-stats", "-stats_period", "1",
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
        "-flags".into(), "+global_header".into(),
        "-f".into(), "tee".into(), "-use_fifo".into(), "1".into(),
    ]);
    let slaves: Vec<String> = outputs
        .iter()
        .map(|o| {
            let mut opts = format!("f={}:onfail=ignore", o.format);
            if o.format == "flv" {
                opts.push_str(":flvflags=no_duration_filesize");
            }
            format!("[{opts}]{}", tee_escape(&o.url))
        })
        .collect();
    args.push(slaves.join("|"));
    args
}

pub struct Streamer {
    running: Arc<AtomicBool>,
    child: Arc<Mutex<Option<Child>>>,
    fifo: Option<PathBuf>,
    events_tx: mpsc::Sender<StreamerEvent>,
    pub events: mpsc::Receiver<StreamerEvent>,
}

impl Streamer {
    pub fn new() -> Self {
        let (events_tx, events) = mpsc::channel();
        Streamer { running: Arc::new(AtomicBool::new(false)), child: Arc::new(Mutex::new(None)), fifo: None, events_tx, events }
    }

    pub fn start(&mut self, p: Parameters, frames: Arc<LatestFrame>, mixer: Arc<AudioMixer>, wake: Arc<dyn Fn() + Send + Sync>) -> Result<(), String> {
        self.stop();
        let fifo = std::env::temp_dir().join(format!("broadc4ster-audio-{}.pcm", uuid::Uuid::new_v4()));
        let cpath = std::ffi::CString::new(fifo.to_string_lossy().as_bytes()).map_err(|e| e.to_string())?;
        // SAFETY: plain libc call with a valid C string.
        if unsafe { libc::mkfifo(cpath.as_ptr(), 0o600) } != 0 {
            return Err("音声パイプを作成できません".into());
        }
        self.fifo = Some(fifo.clone());

        let mut child = Command::new(&p.ffmpeg_path)
            .args(arguments(&fifo.to_string_lossy(), &p.video, &p.outputs))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                let _ = std::fs::remove_file(&fifo);
                e.to_string()
            })?;
        let stdin = child.stdin.take().ok_or("stdin を開けません")?;
        let stderr = child.stderr.take().ok_or("stderr を開けません")?;
        *self.child.lock().unwrap() = Some(child);
        self.running.store(true, Ordering::SeqCst);

        let secrets: Vec<String> = p.secrets.into_iter().filter(|s| !s.is_empty()).collect();
        let tail = Arc::new(Mutex::new(Vec::<String>::new()));
        let t0 = Instant::now();

        // stderr: stats lines vs. log lines, keys masked.
        {
            let (tx, tail, wake) = (self.events_tx.clone(), tail.clone(), wake.clone());
            std::thread::spawn(move || read_stderr(stderr, secrets, tx, tail, wake));
        }
        // Video writer.
        {
            let (running, video) = (self.running.clone(), p.video.clone());
            std::thread::Builder::new()
                .name("ffmpeg-video".into())
                .spawn(move || video_writer(stdin, t0, video, frames, running))
                .ok();
        }
        // Audio writer.
        {
            let (running, fifo) = (self.running.clone(), fifo.clone());
            std::thread::Builder::new()
                .name("ffmpeg-audio".into())
                .spawn(move || audio_writer(fifo, t0, mixer, running))
                .ok();
        }
        // Exit watcher.
        {
            let (child, running, tx, fifo) = (self.child.clone(), self.running.clone(), self.events_tx.clone(), fifo);
            std::thread::spawn(move || {
                let code = loop {
                    std::thread::sleep(Duration::from_millis(200));
                    let mut g = child.lock().unwrap();
                    match g.as_mut().map(|c| c.try_wait()) {
                        Some(Ok(Some(status))) => {
                            *g = None;
                            break status.code().unwrap_or(-1);
                        }
                        Some(Ok(None)) => continue,
                        _ => {
                            *g = None;
                            break -1;
                        }
                    }
                };
                running.store(false, Ordering::SeqCst);
                unblock_fifo(&fifo);
                let _ = std::fs::remove_file(&fifo);
                let t = tail.lock().unwrap();
                let last = t[t.len().saturating_sub(8)..].join("\n");
                let _ = tx.send(StreamerEvent::Exit(code, last));
                wake();
            });
        }
        Ok(())
    }

    /// Graceful stop: closing both inputs makes ffmpeg flush and exit; it is killed after 4 s.
    pub fn stop(&mut self) {
        if !self.running.swap(false, Ordering::SeqCst) && self.child.lock().unwrap().is_none() {
            return;
        }
        if let Some(f) = &self.fifo {
            unblock_fifo(f);
        }
        let child = self.child.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(4));
            if let Some(c) = child.lock().unwrap().as_mut() {
                let _ = c.kill();
            }
        });
    }

    /// Stops and waits (up to 4 s) for ffmpeg to finish writing, e.g. before the app quits.
    pub fn stop_and_wait(&mut self) {
        self.stop();
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline && self.child.lock().unwrap().is_some() {
            std::thread::sleep(Duration::from_millis(100));
        }
        if let Some(c) = self.child.lock().unwrap().as_mut() {
            let _ = c.kill();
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

fn video_writer(mut stdin: std::process::ChildStdin, t0: Instant, video: VideoConfig, frames: Arc<LatestFrame>, running: Arc<AtomicBool>) {
    let fps = video.fps.max(1) as f64;
    let size = (video.width * video.height * 4) as usize;
    let mut scratch = vec![0u8; size];
    let mut sent: i64 = 0;
    let tick = Duration::from_secs_f64(1.0 / fps / 2.0);
    while running.load(Ordering::SeqCst) {
        std::thread::sleep(tick);
        let due = (t0.elapsed().as_secs_f64() * fps) as i64 + 1 - sent;
        if due <= 0 {
            continue;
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
    }
    // Dropping stdin closes it; ffmpeg then flushes.
}

fn audio_writer(fifo: PathBuf, t0: Instant, mixer: Arc<AudioMixer>, running: Arc<AtomicBool>) {
    // Blocks until ffmpeg opens the pipe for reading.
    let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(&fifo) else { return };
    // Take over from the idle pump; hand back when this writer ends.
    struct Driving(Arc<AudioMixer>);
    impl Drop for Driving {
        fn drop(&mut self) {
            self.0.stream_active.store(false, Ordering::SeqCst);
        }
    }
    mixer.stream_active.store(true, Ordering::SeqCst);
    let _driving = Driving(mixer.clone());
    let mut sent: i64 = 0;
    let rate = SAMPLE_RATE as f64;
    while running.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(10));
        let due = (t0.elapsed().as_secs_f64() * rate) as i64 - sent;
        if due <= 0 {
            continue;
        }
        let samples = mixer.render(due as usize);
        let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        if f.write_all(&bytes).is_err() {
            return;
        }
        sent += due;
    }
}

fn read_stderr(
    mut stderr: std::process::ChildStderr,
    secrets: Vec<String>,
    tx: mpsc::Sender<StreamerEvent>,
    tail: Arc<Mutex<Vec<String>>>,
    wake: Arc<dyn Fn() + Send + Sync>,
) {
    let mask = |s: &str| secrets.iter().fold(s.to_string(), |acc, k| acc.replace(k.as_str(), "••••"));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(n) = stderr.read(&mut chunk) {
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        while let Some(i) = buf.iter().position(|b| *b == b'\n' || *b == b'\r') {
            let line: Vec<u8> = buf.drain(..=i).collect();
            let line = String::from_utf8_lossy(&line[..line.len() - 1]).trim().to_string();
            if line.is_empty() {
                continue;
            }
            let masked = mask(&line);
            if masked.starts_with("frame=") || masked.contains(" speed=") {
                let _ = tx.send(StreamerEvent::Stats(masked));
            } else {
                {
                    let mut t = tail.lock().unwrap();
                    t.push(masked.clone());
                    let excess = t.len().saturating_sub(50);
                    t.drain(..excess);
                }
                let _ = tx.send(StreamerEvent::Log(masked));
            }
            wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tee_escaping() {
        assert_eq!(tee_escape("rtmp://a/b|c[d]"), "rtmp://a/b\\|c\\[d\\]");
    }

    #[test]
    fn tee_outputs() {
        let outs = vec![
            Output { label: "YouTube".into(), url: "rtmp://x/live2/KEY".into(), format: "flv".into() },
            Output { label: "録画".into(), url: "/tmp/a.mkv".into(), format: "matroska".into() },
        ];
        let args = arguments("/tmp/fifo", &VideoConfig::default(), &outs);
        assert_eq!(
            args.last().unwrap(),
            "[f=flv:onfail=ignore:flvflags=no_duration_filesize]rtmp://x/live2/KEY|[f=matroska:onfail=ignore]/tmp/a.mkv"
        );
        assert!(args.windows(2).any(|w| w[0] == "-c:v" && w[1] == "h264_videotoolbox"));
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;

    /// Encodes ~2 s to a local .mkv through the real ffmpeg pipeline (needs ffmpeg installed).
    #[test]
    #[ignore = "needs ffmpeg"]
    fn records_to_file() {
        let ffmpeg = find_ffmpeg("").expect("ffmpeg");
        let out = std::env::temp_dir().join(format!("broadc4ster-test-{}.mkv", std::process::id()));
        let video = VideoConfig { width: 320, height: 180, fps: 30, ..Default::default() };
        let frames = Arc::new(LatestFrame::default());
        let mut pm = tiny_skia::Pixmap::new(320, 180).unwrap();
        pm.fill(tiny_skia::Color::from_rgba8(200, 50, 50, 255));
        frames.set(Some(Arc::new(pm)));
        let mut s = Streamer::new();
        let params = Parameters {
            ffmpeg_path: ffmpeg.clone(),
            video,
            outputs: vec![Output { label: "rec".into(), url: out.to_string_lossy().into(), format: "matroska".into() }],
            secrets: vec![],
        };
        s.start(params, frames, Arc::new(AudioMixer::default()), Arc::new(|| {})).unwrap();
        std::thread::sleep(Duration::from_secs(2));
        s.stop_and_wait();
        let code = loop {
            match s.events.recv_timeout(Duration::from_secs(5)).expect("exit event") {
                StreamerEvent::Exit(c, tail) => break (c, tail),
                _ => {}
            }
        };
        assert_eq!(code.0, 0, "{}", code.1);
        let probe = Command::new(ffmpeg).args(["-hide_banner", "-i"]).arg(&out).output().unwrap();
        let info = String::from_utf8_lossy(&probe.stderr);
        assert!(info.contains("h264") && info.contains("aac"), "{info}");
        let _ = std::fs::remove_file(out);
    }
}
