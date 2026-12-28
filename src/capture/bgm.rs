//! BGM playlist player. Files are decoded with symphonia, converted to 48 kHz stereo, and written
//! both to the stream mixer's BGM buffer and to the local output (heard at the monitor volume).
//!
//! Playback is gapless: when a track ends, the next one is decoded straight behind it, so a track
//! change (or a loop of the same track) has no silence between them. Decoding is paced by how much
//! audio is waiting in the stream buffer, which the mixer drains in real time.

use super::audio::{AudioMixer, SAMPLE_RATE};
use super::output::LocalAudio;
use crate::config::{BgmConfig, BgmRepeat};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder, DecoderOptions};
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

pub const AUDIO_EXTENSIONS: [&str; 11] = ["mp3", "m4a", "aac", "mp4", "wav", "aif", "aiff", "flac", "caf", "ogg", "alac"];

pub fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| AUDIO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

pub fn title(path: &str) -> String {
    Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string())
}

/// What the UI shows.
#[derive(Clone, Default, Debug)]
pub struct BgmStatus {
    pub is_playing: bool,
    /// Path of the loaded track (playing or paused); None when stopped.
    pub current_path: Option<String>,
    pub position: f64,
    pub duration: f64,
    pub last_error: Option<String>,
}

enum Command {
    Configure(BgmConfig),
    Play(String),
    Toggle,
    Resume,
    Stop,
    Next,
    Previous,
    Seek(f64),
}

/// Handle owned by the engine; the work happens on the "bgm" thread.
pub struct BgmPlayer {
    tx: mpsc::Sender<Command>,
    status: Arc<Mutex<BgmStatus>>,
}

impl BgmPlayer {
    pub fn start(mixer: Arc<AudioMixer>, local: Arc<LocalAudio>, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let (tx, rx) = mpsc::channel();
        let status = Arc::new(Mutex::new(BgmStatus::default()));
        let st = status.clone();
        std::thread::Builder::new()
            .name("bgm".into())
            .spawn(move || Worker::new(mixer, local, st, wake).run(rx))
            .ok();
        BgmPlayer { tx, status }
    }

    pub fn status(&self) -> BgmStatus {
        self.status.lock().unwrap().clone()
    }
    pub fn is_playing(&self) -> bool {
        self.status.lock().unwrap().is_playing
    }

    fn send(&self, c: Command) {
        let _ = self.tx.send(c);
    }
    pub fn configure(&self, c: &BgmConfig) {
        self.send(Command::Configure(c.clone()));
    }
    pub fn play(&self, path: &str) {
        self.send(Command::Play(path.to_string()));
    }
    pub fn toggle(&self) {
        self.send(Command::Toggle);
    }
    pub fn resume(&self) {
        self.send(Command::Resume);
    }
    pub fn stop(&self) {
        self.send(Command::Stop);
    }
    pub fn next(&self) {
        self.send(Command::Next);
    }
    pub fn previous(&self) {
        self.send(Command::Previous);
    }
    pub fn seek(&self, seconds: f64) {
        self.send(Command::Seek(seconds));
    }
}

// MARK: decoding

/// Decodes a whole (short) file to 48 kHz stereo, for sound effects. Stops after `max_seconds`.
pub fn decode_all(path: &str, max_seconds: f64) -> Result<Vec<f32>, String> {
    let mut r = TrackReader::open(path, 0.0)?;
    let limit = (max_seconds * SAMPLE_RATE as f64) as usize * 2;
    let mut out = Vec::new();
    while let Some(chunk) = r.next_chunk() {
        out.extend_from_slice(&chunk);
        if out.len() >= limit {
            out.truncate(limit);
            break;
        }
    }
    if out.is_empty() {
        return Err("音声を読み込めません".into());
    }
    Ok(out)
}

struct TrackReader {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    duration: f64,
    resampler: StreamResampler,
}

impl TrackReader {
    fn open(path: &str, at: f64) -> Result<TrackReader, String> {
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());
        let mut hint = Hint::new();
        if let Some(ext) = Path::new(path).extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let probed = symphonia::default::get_probe()
            .format(&hint, mss, &FormatOptions { enable_gapless: true, ..Default::default() }, &MetadataOptions::default())
            .map_err(|e| e.to_string())?;
        let format = probed.format;
        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL)
            .ok_or("音声トラックがありません")?
            .clone();
        let rate = track.codec_params.sample_rate.ok_or("サンプルレートが不明です")?;
        let duration = match (track.codec_params.n_frames, track.codec_params.time_base) {
            (Some(n), Some(tb)) => {
                let t = tb.calc_time(n);
                t.seconds as f64 + t.frac
            }
            (Some(n), None) => n as f64 / rate as f64,
            _ => 0.0,
        };
        let decoder = symphonia::default::get_codecs()
            .make(&track.codec_params, &DecoderOptions::default())
            .map_err(|e| e.to_string())?;
        let mut r = TrackReader { format, decoder, track_id: track.id, duration, resampler: StreamResampler::new(rate) };
        if at > 0.0 {
            let time = Time { seconds: at as u64, frac: at.fract() };
            r.format
                .seek(SeekMode::Accurate, SeekTo::Time { time, track_id: Some(r.track_id) })
                .map_err(|e| e.to_string())?;
            r.decoder.reset();
        }
        Ok(r)
    }

    /// Next chunk as 48 kHz interleaved stereo; None at the end of the file.
    fn next_chunk(&mut self) -> Option<Vec<f32>> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(_) => return None,
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(d) => d,
                // A corrupt packet is skipped rather than ending the track.
                Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
                Err(_) => return None,
            };
            let spec = *decoded.spec();
            let channels = spec.channels.count().max(1);
            let mut sb = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
            sb.copy_interleaved_ref(decoded);
            let samples = sb.samples();
            let stereo: Vec<f32> = samples
                .chunks_exact(channels)
                .flat_map(|f| if channels == 1 { [f[0], f[0]] } else { [f[0], f[1]] })
                .collect();
            if stereo.is_empty() {
                continue;
            }
            return Some(self.resampler.process(&stereo));
        }
    }
}

/// Linear resampler for interleaved stereo that carries its position across chunks.
struct StreamResampler {
    step: f64,
    /// Read position in the coming chunk's frames; -1 is the previous chunk's last frame.
    pos: f64,
    last: Option<[f32; 2]>,
}

impl StreamResampler {
    fn new(from: u32) -> Self {
        StreamResampler { step: from as f64 / SAMPLE_RATE as f64, pos: 0.0, last: None }
    }

    fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if (self.step - 1.0).abs() < 1e-9 {
            return input.to_vec();
        }
        let n = input.len() / 2;
        if n == 0 {
            return Vec::new();
        }
        let first = [input[0], input[1]];
        let last = self.last.unwrap_or(first);
        let frame = |i: isize| -> [f32; 2] {
            if i < 0 { last } else { [input[i as usize * 2], input[i as usize * 2 + 1]] }
        };
        let mut out = Vec::with_capacity(((n as f64 / self.step) as usize + 2) * 2);
        let mut p = self.pos;
        while p < (n - 1) as f64 {
            let i = p.floor() as isize;
            let t = (p - i as f64) as f32;
            let (a, b) = (frame(i), frame(i + 1));
            out.push(a[0] + (b[0] - a[0]) * t);
            out.push(a[1] + (b[1] - a[1]) * t);
            p += self.step;
        }
        self.last = Some(frame(n as isize - 1));
        self.pos = p - n as f64;
        out
    }
}

// MARK: worker

/// A track whose audio has been (or is being) written to the buffers.
struct Queued {
    path: String,
    /// Global frame count at which this track's audio starts.
    start: u64,
    /// File position (seconds) of its first frame.
    file_start: f64,
    duration: f64,
}

struct Worker {
    mixer: Arc<AudioMixer>,
    local: Arc<LocalAudio>,
    status: Arc<Mutex<BgmStatus>>,
    wake: Arc<dyn Fn() + Send + Sync>,
    config: BgmConfig,
    reader: Option<TrackReader>,
    /// Tracks written to the buffers, oldest first; the first is the one being heard.
    queue: VecDeque<Queued>,
    /// 48 kHz frames written to the stream buffer since the player was created.
    produced: u64,
    playing: bool,
    /// Position kept while paused.
    paused_at: Option<(String, f64)>,
    history: Vec<String>,
    /// Tracks still to come in this shuffle round.
    shuffle_queue: Vec<String>,
    last_error: Option<String>,
}

/// Keep this much audio decoded ahead (the buffer drops beyond 24 000 frames).
const AHEAD_FRAMES: usize = 14_400;

impl Worker {
    fn new(mixer: Arc<AudioMixer>, local: Arc<LocalAudio>, status: Arc<Mutex<BgmStatus>>, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Worker {
            mixer,
            local,
            status,
            wake,
            config: BgmConfig::default(),
            reader: None,
            queue: VecDeque::new(),
            produced: 0,
            playing: false,
            paused_at: None,
            history: Vec::new(),
            shuffle_queue: Vec::new(),
            last_error: None,
        }
    }

    fn run(mut self, rx: mpsc::Receiver<Command>) {
        loop {
            let timeout = if self.playing { Duration::from_millis(10) } else { Duration::from_millis(200) };
            match rx.recv_timeout(timeout) {
                Ok(c) => {
                    self.handle(c);
                    while let Ok(c) = rx.try_recv() {
                        self.handle(c);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            if self.playing {
                self.fill();
            }
            self.publish();
        }
    }

    /// Frames heard so far (written minus still waiting in the stream buffer).
    fn consumed(&self) -> u64 {
        self.produced.saturating_sub(self.mixer.bgm.buffered_frames() as u64)
    }

    /// The track being heard and its position.
    fn current(&mut self) -> Option<(String, f64, f64)> {
        let heard = self.consumed();
        while self.queue.len() > 1 && self.queue[1].start <= heard {
            self.queue.pop_front();
            let p = self.queue[0].path.clone();
            self.remember(&p);
        }
        let q = self.queue.front()?;
        let pos = q.file_start + heard.saturating_sub(q.start) as f64 / SAMPLE_RATE as f64;
        Some((q.path.clone(), pos.min(q.duration.max(pos)), q.duration))
    }

    fn publish(&mut self) {
        let cur = self.current();
        let mut s = self.status.lock().unwrap();
        let before = (s.is_playing, s.current_path.clone(), (s.position * 10.0) as i64, s.last_error.clone());
        s.is_playing = self.playing;
        match (&cur, &self.paused_at) {
            (Some((p, pos, d)), _) if self.playing => {
                s.current_path = Some(p.clone());
                s.position = *pos;
                s.duration = *d;
            }
            (_, Some((p, pos))) => {
                s.current_path = Some(p.clone());
                s.position = *pos;
            }
            _ => {
                s.current_path = None;
                s.position = 0.0;
                s.duration = 0.0;
            }
        }
        s.last_error = self.last_error.clone();
        let after = (s.is_playing, s.current_path.clone(), (s.position * 10.0) as i64, s.last_error.clone());
        drop(s);
        if before != after {
            (self.wake)();
        }
    }

    fn handle(&mut self, c: Command) {
        match c {
            Command::Configure(c) => self.configure(c),
            Command::Play(p) => self.play(&p),
            Command::Toggle => {
                if self.playing {
                    self.pause()
                } else {
                    self.resume()
                }
            }
            Command::Resume => self.resume(),
            Command::Stop => self.stop(),
            Command::Next => match self.current_path().and_then(|p| self.next_track(Some(&p), true)).or_else(|| self.first_track()) {
                Some(p) => self.play(&p),
                None => self.stop(),
            },
            Command::Previous => self.previous(),
            Command::Seek(s) => {
                if let Some(p) = self.current_path() {
                    let playing = self.playing;
                    self.load(&p, s, playing, false, 0);
                }
            }
        }
    }

    fn current_path(&mut self) -> Option<String> {
        if self.playing {
            self.current().map(|c| c.0)
        } else {
            self.paused_at.as_ref().map(|p| p.0.clone())
        }
    }

    fn configure(&mut self, c: BgmConfig) {
        let old = std::mem::replace(&mut self.config, c);
        self.local.set_bgm_volume(self.config.monitor_volume as f32);
        let Some(p) = self.current_path() else { return };
        if !self.config.tracks.contains(&p) {
            // A track removed from the playlist stops playing.
            self.stop();
        } else if self.config.tracks != old.tracks || self.config.repeat_mode != old.repeat_mode || self.config.shuffle != old.shuffle {
            if self.config.shuffle != old.shuffle {
                self.shuffle_queue.clear();
            }
            // What comes next may have changed: drop what was decoded ahead and continue from here.
            if self.playing {
                let pos = self.current().map(|c| c.1).unwrap_or(0.0);
                self.load(&p, pos, true, false, 0);
            }
        }
    }

    fn play(&mut self, path: &str) {
        if self.config.shuffle && self.shuffle_queue.is_empty() {
            self.shuffle_queue = self.config.tracks.iter().filter(|t| *t != path).cloned().collect();
            fastrand::shuffle(&mut self.shuffle_queue);
        }
        self.load(path, 0.0, true, true, 0);
    }

    fn resume(&mut self) {
        if self.playing {
            return;
        }
        if let Some((p, pos)) = self.paused_at.take() {
            self.load(&p, pos, true, false, 0);
        } else if let Some(first) = self.first_track() {
            self.play(&first);
        }
    }

    fn pause(&mut self) {
        if !self.playing {
            return;
        }
        let cur = self.current();
        self.halt();
        self.paused_at = cur.map(|(p, pos, _)| (p, pos));
    }

    fn stop(&mut self) {
        self.halt();
        self.paused_at = None;
    }

    /// Stops output and drops everything decoded ahead.
    fn halt(&mut self) {
        self.playing = false;
        self.reader = None;
        self.queue.clear();
        self.mixer.bgm.reset();
        self.local.bgm.reset();
        self.produced = 0;
    }

    /// Back to the start of the track, or to the previous one when near the start.
    fn previous(&mut self) {
        let (path, pos) = if self.playing {
            match self.current() {
                Some((p, pos, _)) => (Some(p), pos),
                None => (None, 0.0),
            }
        } else {
            match &self.paused_at {
                Some((p, pos)) => (Some(p.clone()), *pos),
                None => (None, 0.0),
            }
        };
        if pos > 3.0 {
            if let Some(p) = path {
                let playing = self.playing;
                self.load(&p, 0.0, playing, false, 0);
                return;
            }
        }
        if self.config.shuffle && self.history.len() >= 2 {
            self.history.pop();
            if let Some(p) = self.history.pop() {
                self.play(&p);
                return;
            }
        }
        let tracks = &self.config.tracks;
        if tracks.is_empty() {
            return;
        }
        let i = path.and_then(|p| tracks.iter().position(|t| *t == p)).unwrap_or(0);
        let p = tracks[(i + tracks.len() - 1) % tracks.len()].clone();
        self.play(&p);
    }

    // MARK: playlist order

    fn first_track(&mut self) -> Option<String> {
        if self.config.tracks.is_empty() {
            return None;
        }
        if !self.config.shuffle {
            return self.config.tracks.first().cloned();
        }
        self.shuffle_queue = self.config.tracks.clone();
        fastrand::shuffle(&mut self.shuffle_queue);
        Some(self.shuffle_queue.remove(0))
    }

    fn next_track(&mut self, path: Option<&str>, wrap: bool) -> Option<String> {
        let tracks = self.config.tracks.clone();
        if tracks.is_empty() {
            return None;
        }
        if self.config.shuffle {
            // Each track plays once per round, in random order.
            self.shuffle_queue.retain(|t| tracks.contains(t) && Some(t.as_str()) != path);
            if self.shuffle_queue.is_empty() {
                if !wrap {
                    return None;
                }
                self.shuffle_queue = tracks.iter().filter(|t| Some(t.as_str()) != path).cloned().collect();
                fastrand::shuffle(&mut self.shuffle_queue);
            }
            return if self.shuffle_queue.is_empty() { tracks.first().cloned() } else { Some(self.shuffle_queue.remove(0)) };
        }
        let Some(i) = path.and_then(|p| tracks.iter().position(|t| t == p)) else { return tracks.first().cloned() };
        if i + 1 < tracks.len() {
            Some(tracks[i + 1].clone())
        } else if wrap {
            tracks.first().cloned()
        } else {
            None
        }
    }

    /// The track that follows `path` under the current repeat mode.
    fn following(&mut self, path: &str) -> Option<String> {
        match self.config.repeat_mode {
            BgmRepeat::One => Some(path.to_string()),
            BgmRepeat::All => self.next_track(Some(path), true),
            BgmRepeat::Off => self.next_track(Some(path), false),
        }
    }

    fn remember(&mut self, path: &str) {
        self.history.push(path.to_string());
        let excess = self.history.len().saturating_sub(100);
        self.history.drain(..excess);
    }

    /// Replaces playback with `path` from `seconds`.
    fn load(&mut self, path: &str, seconds: f64, autoplay: bool, record_history: bool, attempts: usize) {
        self.halt();
        match TrackReader::open(path, seconds.max(0.0)) {
            Ok(r) => {
                self.last_error = None;
                let duration = r.duration;
                self.reader = Some(r);
                self.queue.push_back(Queued { path: path.to_string(), start: 0, file_start: seconds.max(0.0), duration });
                if record_history {
                    self.remember(path);
                }
                if autoplay {
                    self.playing = true;
                    self.paused_at = None;
                } else {
                    self.reader = None;
                    self.queue.clear();
                    self.paused_at = Some((path.to_string(), seconds.max(0.0)));
                }
            }
            Err(_) => {
                self.last_error = Some(format!("BGM を開けません: {}", title(path)));
                // Skip unreadable files, but give up after trying every track once.
                if autoplay && attempts < self.config.tracks.len() {
                    if let Some(n) = self.following(path).filter(|n| n != path) {
                        let err = self.last_error.clone();
                        self.load(&n, 0.0, true, true, attempts + 1);
                        if self.last_error.is_none() {
                            self.last_error = err;
                        }
                    }
                }
            }
        }
    }

    /// Decodes until enough audio is waiting; moves to the following track at the end of a file.
    fn fill(&mut self) {
        let mut guard = 0;
        while self.mixer.bgm.buffered_frames() < AHEAD_FRAMES {
            guard += 1;
            if guard > 200 {
                break;
            }
            let chunk = self.reader.as_mut().and_then(|r| r.next_chunk());
            match chunk {
                Some(samples) => {
                    self.mixer.bgm.write(&samples);
                    self.local.bgm.write(&samples);
                    self.produced += (samples.len() / 2) as u64;
                }
                None => {
                    // End of the file: queue the following track right behind it.
                    let Some(last) = self.queue.back().map(|q| q.path.clone()) else {
                        self.playing = false;
                        return;
                    };
                    let mut next = self.following(&last);
                    let mut tries = 0;
                    self.reader = None;
                    while let Some(p) = next.take() {
                        tries += 1;
                        match TrackReader::open(&p, 0.0) {
                            Ok(r) => {
                                self.queue.push_back(Queued { path: p, start: self.produced, file_start: 0.0, duration: r.duration });
                                self.reader = Some(r);
                            }
                            Err(_) => {
                                self.last_error = Some(format!("BGM を開けません: {}", title(&p)));
                                if tries < self.config.tracks.len().max(1) {
                                    next = self.following(&p);
                                }
                            }
                        }
                    }
                    if self.reader.is_none() {
                        // Nothing follows: play out what is buffered, then stop.
                        if self.mixer.bgm.buffered_frames() == 0 || self.consumed() >= self.produced {
                            self.stop();
                        }
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_keeps_rate_across_chunks() {
        let mut r = StreamResampler::new(44_100);
        let input: Vec<f32> = (0..44_100).flat_map(|i| [i as f32, i as f32]).collect();
        let mut out = Vec::new();
        for chunk in input.chunks(1152 * 2) {
            out.extend(r.process(chunk));
        }
        let frames = out.len() / 2;
        assert!((frames as i64 - 48_000).abs() <= 2, "{frames}");
        // Monotonic ramp: no jumps back at chunk edges.
        for w in out.chunks_exact(2).collect::<Vec<_>>().windows(2) {
            assert!(w[1][0] >= w[0][0] - 1e-3);
            assert!(w[1][0] - w[0][0] < 1.0);
        }
    }

    /// Decodes real files made by ffmpeg (mp3 / m4a / wav, 44.1 kHz). Run with --ignored.
    #[test]
    #[ignore]
    fn decodes_common_formats() {
        let dir = std::env::temp_dir().join(format!("bc4-bgm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for ext in ["mp3", "m4a", "wav", "flac"] {
            let path = dir.join(format!("tone.{ext}"));
            let ok = std::process::Command::new("ffmpeg")
                .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=44100:duration=2"])
                .args(["-ac", "2"])
                .arg(&path)
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            assert!(ok, "ffmpeg could not make {ext}");
            let mut r = TrackReader::open(path.to_str().unwrap(), 0.0).unwrap_or_else(|e| panic!("{ext}: {e}"));
            let mut frames = 0;
            while let Some(c) = r.next_chunk() {
                frames += c.len() / 2;
            }
            // 2 s at 48 kHz, allowing for encoder padding.
            assert!((frames as i64 - 96_000).abs() < 4_000, "{ext}: {frames} frames");
            // Seeking lands roughly where asked.
            let mut r = TrackReader::open(path.to_str().unwrap(), 1.5).unwrap();
            let mut rest = 0;
            while let Some(c) = r.next_chunk() {
                rest += c.len() / 2;
            }
            assert!((rest as i64 - 24_000).abs() < 4_000, "{ext} after seek: {rest} frames");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Plays a real file through the player and the mixer's idle pump. Run with --ignored.
    #[test]
    #[ignore]
    fn player_loops_and_stops() {
        let dir = std::env::temp_dir().join(format!("bc4-player-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone.m4a");
        assert!(std::process::Command::new("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=44100:duration=1.5", "-ac", "2"])
            .arg(&path)
            .status()
            .unwrap()
            .success());
        let path = path.to_string_lossy().into_owned();
        let mixer = Arc::new(AudioMixer::default());
        mixer.start_idle_pump();
        let local = Arc::new(LocalAudio::default());
        let player = BgmPlayer::start(mixer.clone(), local, Arc::new(|| {}));
        player.configure(&BgmConfig { tracks: vec![path.clone()], repeat_mode: BgmRepeat::One, ..Default::default() });
        player.play(&path);
        std::thread::sleep(Duration::from_millis(1000));
        let s = player.status();
        assert!(s.is_playing);
        assert!((s.duration - 1.5).abs() < 0.1, "duration {}", s.duration);
        assert!(s.position > 0.5 && s.position < 1.1, "position {}", s.position);
        let peak = mixer.bgm.take_peak();
        assert!(peak > 0.05, "peak {peak}");
        // Past the end: repeat-one keeps playing from the start, with no gap.
        std::thread::sleep(Duration::from_millis(1000));
        let s = player.status();
        assert!(s.is_playing);
        assert!(s.position < 0.9, "looped position {}", s.position);
        // Repeat off: stops at the end.
        player.configure(&BgmConfig { tracks: vec![path.clone()], repeat_mode: BgmRepeat::Off, ..Default::default() });
        std::thread::sleep(Duration::from_millis(2200));
        let s = player.status();
        assert!(!s.is_playing && s.current_path.is_none(), "{s:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn audio_extensions() {
        assert!(is_audio(Path::new("/a/b/Song.MP3")));
        assert!(!is_audio(Path::new("/a/b/cover.jpg")));
        assert_eq!(title("/x/My Song.m4a"), "My Song");
    }
}
