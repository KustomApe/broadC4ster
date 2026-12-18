//! Camera input through ffmpeg's avfoundation device, read as raw RGBA frames.

use super::LatestFrame;
use super::segment::{Segmenter, apply_mask};
use crate::config::SegmentationQuality;
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};
use tiny_skia::Pixmap;

/// Lists avfoundation video devices as (index, name), screens excluded.
pub fn cameras(ffmpeg: Option<&str>) -> Vec<(usize, String)> {
    let Some(ffmpeg) = ffmpeg else { return Vec::new() };
    let Ok(out) = Command::new(ffmpeg)
        .args(["-hide_banner", "-f", "avfoundation", "-list_devices", "true", "-i", ""])
        .stdin(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    parse_device_list(&String::from_utf8_lossy(&out.stderr))
}

pub fn parse_device_list(log: &str) -> Vec<(usize, String)> {
    let re = regex::Regex::new(r"\] \[(\d+)\] (.+)$").unwrap();
    let mut in_video = false;
    let mut out = Vec::new();
    for line in log.lines() {
        if line.contains("AVFoundation video devices") {
            in_video = true;
            continue;
        }
        if line.contains("AVFoundation audio devices") {
            break;
        }
        if !in_video {
            continue;
        }
        if let Some(c) = re.captures(line) {
            let name = c[2].trim().to_string();
            if !name.starts_with("Capture screen") {
                if let Ok(i) = c[1].parse() {
                    out.push((i, name));
                }
            }
        }
    }
    out
}

/// Background removal settings: quality and edge softness, or None when off.
pub type SegmentationSetting = Arc<Mutex<Option<(SegmentationQuality, f64)>>>;

pub struct CameraSource {
    pub latest: Arc<LatestFrame>,
    pub segmentation: SegmentationSetting,
    child: Arc<Mutex<Option<Child>>>,
    generation: Arc<AtomicU64>,
    active: Option<String>,
    errors: mpsc::Sender<String>,
}

impl CameraSource {
    pub fn new(errors: mpsc::Sender<String>) -> Self {
        CameraSource {
            latest: Arc::new(LatestFrame::default()),
            segmentation: Arc::new(Mutex::new(None)),
            child: Arc::new(Mutex::new(None)),
            generation: Arc::new(AtomicU64::new(0)),
            active: None,
            errors,
        }
    }

    /// Starts (or switches) the camera. An empty name selects the first camera.
    pub fn start(&mut self, device: &str, ffmpeg: Option<String>) {
        if self.active.as_deref() == Some(device) {
            return;
        }
        self.stop();
        let Some(ffmpeg) = ffmpeg else {
            let _ = self.errors.send("カメラには ffmpeg が必要です（brew install ffmpeg）".into());
            return;
        };
        self.active = Some(device.to_string());
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let (latest, child_slot, gen_ref, errors, wanted) =
            (self.latest.clone(), self.child.clone(), self.generation.clone(), self.errors.clone(), device.to_string());
        let seg = self.segmentation.clone();
        std::thread::Builder::new()
            .name("camera".into())
            .spawn(move || {
                let list = cameras(Some(&ffmpeg));
                let index = list
                    .iter()
                    .find(|(_, n)| !wanted.is_empty() && *n == wanted)
                    .or_else(|| list.first())
                    .map(|(i, _)| *i);
                let Some(index) = index else {
                    let _ = errors.send("カメラが見つかりません".into());
                    return;
                };
                let mut last_err = String::new();
                for rate in ["30", "29.97", "25", "24", "15", "60"] {
                    if gen_ref.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    match run_capture(&ffmpeg, index, rate, &latest, &seg, &child_slot, &gen_ref, generation) {
                        Ok(()) => return,
                        Err(e) if e.contains("framerate") || e.contains("frame rate") => last_err = e,
                        Err(e) => {
                            last_err = e;
                            break;
                        }
                    }
                }
                if gen_ref.load(Ordering::SeqCst) == generation {
                    let _ = errors.send(format!("カメラを開けません: {last_err}"));
                }
            })
            .ok();
    }

    pub fn stop(&mut self) {
        self.active = None;
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Some(mut c) = self.child.lock().unwrap().take() {
            // Closing its stdin is what kills ffmpeg (see `tied_command`); then end the shell.
            drop(c.stdin.take());
            let _ = c.kill();
            let _ = c.wait();
        }
        self.latest.set(None);
    }
}

impl Drop for CameraSource {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Runs `program` (with the arguments added to the returned command) so that it is killed as
/// soon as this app goes away, however it goes. A small shell starts the program, then waits for
/// its own stdin, a pipe from the app, to close: that happens when the app drops the `Child` or
/// exits, crashes or is killed. Then it kills the program. Without this, a camera ffmpeg left
/// behind can keep the camera open, because macOS may stop sending it frames once the app that
/// opened the camera is gone, and ffmpeg then waits for a frame instead of exiting.
fn tied_command(program: &str) -> Command {
    // Background jobs get /dev/null as stdin, so the app's pipe is kept on fd 3 for the watcher.
    const SCRIPT: &str = r#"exec 3<&0
"$0" "$@" </dev/null 3<&- &
pid=$!
(cat >/dev/null; kill -KILL "$pid") <&3 >/dev/null 2>&1 &
exec 3<&-
wait "$pid""#;
    let mut c = Command::new("/bin/sh");
    c.arg("-c").arg(SCRIPT).arg(program).stdin(Stdio::piped());
    c
}

/// Runs one ffmpeg capture until it ends. Ok means it produced frames and then stopped.
fn run_capture(
    ffmpeg: &str,
    index: usize,
    rate: &str,
    latest: &LatestFrame,
    seg: &SegmentationSetting,
    child_slot: &Mutex<Option<Child>>,
    gen_ref: &AtomicU64,
    generation: u64,
) -> Result<(), String> {
    let mut child = tied_command(ffmpeg)
        .args(["-hide_banner", "-nostats", "-loglevel", "info", "-f", "avfoundation", "-framerate", rate])
        .arg("-i")
        .arg(format!("{index}:none"))
        // Pass frames through as they arrive. Cameras report a 1000k fps time base, and
        // ffmpeg's default constant-rate output pads to it with duplicate frames; when the app
        // exits or is killed, that flush keeps ffmpeg (and the camera) busy for seconds.
        .args(["-fps_mode", "passthrough"])
        // Keep frames small enough for real-time compositing.
        .args(["-vf", "scale='min(1920,iw)':-2", "-pix_fmt", "rgba", "-f", "rawvideo", "-"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut stdout = child.stdout.take().ok_or("no stdout")?;
    let stderr = child.stderr.take().ok_or("no stderr")?;
    *child_slot.lock().unwrap() = Some(child);
    if gen_ref.load(Ordering::SeqCst) != generation {
        if let Some(mut c) = child_slot.lock().unwrap().take() {
            let _ = c.kill();
        }
        return Ok(());
    }

    // ffmpeg prints the output stream size before the first frame.
    let (size_tx, size_rx) = mpsc::channel::<Result<(usize, usize), String>>();
    std::thread::spawn(move || {
        let size_re = regex::Regex::new(r", (\d{2,5})x(\d{2,5})").unwrap();
        let mut in_output = false;
        let mut sent = false;
        let mut tail: Vec<String> = Vec::new();
        let mut fr_err: Option<String> = None;
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if line.starts_with("Output #0") {
                in_output = true;
            }
            if !sent && in_output && line.contains("Video:") {
                if let Some(c) = size_re.captures(&line) {
                    let w = c[1].parse().unwrap_or(0);
                    let h = c[2].parse().unwrap_or(0);
                    let _ = size_tx.send(Ok((w, h)));
                    sent = true;
                }
            }
            if !sent {
                if line.contains("not supported") && fr_err.is_none() {
                    fr_err = Some(line.clone());
                }
                tail.push(line);
                if tail.len() > 6 {
                    tail.remove(0);
                }
            }
        }
        if !sent {
            let msg = fr_err.or_else(|| tail.iter().rev().find(|l| l.contains("rror")).cloned());
            let _ = size_tx.send(Err(msg.unwrap_or_else(|| tail.join(" / "))));
        }
    });

    let (w, h) = size_rx
        .recv_timeout(Duration::from_secs(15))
        .map_err(|_| "カメラの応答がありません".to_string())??;
    if w == 0 || h == 0 {
        return Err("カメラ映像のサイズを取得できません".into());
    }
    let started = Instant::now();
    let mut frames = 0u64;
    let mut buf = vec![0u8; w * h * 4];
    let mut segmenter: Option<Segmenter> = None;
    loop {
        if stdout.read_exact(&mut buf).is_err() {
            break;
        }
        if gen_ref.load(Ordering::SeqCst) != generation {
            break;
        }
        if let Some(mut pm) = Pixmap::new(w as u32, h as u32) {
            pm.data_mut().copy_from_slice(&buf);
            // Cameras are opaque; make sure alpha is too so the data is valid premultiplied RGBA.
            for px in pm.data_mut().chunks_exact_mut(4) {
                px[3] = 255;
            }
            // Background removal runs here so each mask stays paired with its own frame.
            let setting = *seg.lock().unwrap();
            let mut cut_out = false;
            match setting {
                Some((quality, softness)) => {
                    if segmenter.as_ref().map(Segmenter::quality) != Some(quality) {
                        segmenter = Some(Segmenter::new(quality));
                    }
                    if let Some(mask) = segmenter.as_mut().and_then(|s| s.mask(&pm)) {
                        apply_mask(&mut pm, &mask, softness);
                        cut_out = true;
                    }
                }
                None => segmenter = None,
            }
            latest.set_cut_out(std::sync::Arc::new(pm), cut_out);
            frames += 1;
        }
    }
    if let Some(mut c) = child_slot.lock().unwrap().take() {
        let _ = c.kill();
        let _ = c.wait();
    }
    if frames == 0 && started.elapsed() < Duration::from_secs(5) {
        return Err("カメラから映像が届きません".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_avfoundation_list() {
        let log = "[AVFoundation indev @ 0x1] AVFoundation video devices:\n\
                   [AVFoundation indev @ 0x1] [0] FaceTime HD Camera\n\
                   [AVFoundation indev @ 0x1] [1] Capture screen 0\n\
                   [AVFoundation indev @ 0x1] AVFoundation audio devices:\n\
                   [AVFoundation indev @ 0x1] [0] MacBook Pro Microphone\n";
        assert_eq!(parse_device_list(log), vec![(0, "FaceTime HD Camera".to_string())]);
    }

    fn running(pattern: &str) -> bool {
        Command::new("pgrep").args(["-f", pattern]).output().map(|o| o.status.success()).unwrap_or(false)
    }

    #[test]
    fn tied_program_passes_output_through_and_exits() {
        let out = tied_command("/bin/echo").arg("tied-hello").stdout(Stdio::piped()).output().unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8_lossy(&out.stdout), "tied-hello\n");
    }

    #[test]
    fn tied_program_dies_when_its_pipe_closes() {
        // A program that never writes, like an ffmpeg waiting for camera frames that stopped.
        let marker = format!("{}.{}", 300, std::process::id());
        let child = tied_command("/bin/sleep").arg(&marker).stdout(Stdio::null()).spawn().unwrap();
        let pattern = format!("^/bin/sleep {marker}$");
        let started = Instant::now();
        while !running(&pattern) {
            assert!(started.elapsed() < Duration::from_secs(5), "the program did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        // What the OS does when the app exits or is killed: its end of the pipe closes.
        drop(child);
        let closed = Instant::now();
        while running(&pattern) {
            assert!(closed.elapsed() < Duration::from_secs(2), "the program outlived its pipe");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}
