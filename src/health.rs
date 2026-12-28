//! Stream health: encoder stats over time, CPU use, and warnings when something cannot keep up.

use crate::streamer::{FrameCounters, StatsSample};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::Ordering;
use std::time::Instant;

/// One second of the session.
#[derive(Clone, Copy, Debug, Default)]
pub struct HealthSample {
    /// Seconds since the encoder started.
    pub t: f64,
    pub fps: f64,
    pub bitrate_kbps: f64,
    pub speed: f64,
    /// Frames per second the renderer did not deliver in time (sent again).
    pub repeated: f64,
    /// Frames per second written late in a catch-up burst (encoder or pipe behind).
    pub late: f64,
    /// Frames per second ffmpeg itself dropped.
    pub dropped: f64,
    /// CPU use in percent of one core: this app, and its ffmpeg processes.
    pub cpu_app: f64,
    pub cpu_ffmpeg: f64,
}

/// A destination's sending state, for the backlog warning.
pub struct SinkLoad<'a> {
    pub label: &'a str,
    pub backlog_secs: f64,
}

const KEEP: usize = 600;

pub struct Health {
    pub samples: VecDeque<HealthSample>,
    pub warnings: Vec<String>,
    latest: Option<StatsSample>,
    prev: Option<(u64, u64, u64)>,
    started: Option<Instant>,
    last: Option<Instant>,
    cpu: CpuMeter,
    pub cores: usize,
}

impl Default for Health {
    fn default() -> Self {
        Health {
            samples: VecDeque::new(),
            warnings: Vec::new(),
            latest: None,
            prev: None,
            started: None,
            last: None,
            cpu: CpuMeter::default(),
            cores: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
        }
    }
}

impl Health {
    pub fn reset(&mut self) {
        let cores = self.cores;
        *self = Health { cores, ..Default::default() };
    }

    pub fn on_stats(&mut self, s: StatsSample) {
        self.latest = Some(s);
    }

    /// Records a sample once a second while encoding.
    pub fn tick(&mut self, counters: Option<&FrameCounters>, ffmpeg_pids: &[i32], target_fps: u32, sinks: &[SinkLoad]) {
        let now = Instant::now();
        let started = *self.started.get_or_insert(now);
        if self.last.is_some_and(|l| now.duration_since(l).as_secs_f64() < 1.0) {
            return;
        }
        let dt = self.last.map(|l| now.duration_since(l).as_secs_f64()).unwrap_or(1.0).max(0.001);
        self.last = Some(now);

        let s = self.latest.unwrap_or_default();
        let (rep, late) = counters
            .map(|c| (c.repeated.load(Ordering::Relaxed), c.late.load(Ordering::Relaxed)))
            .unwrap_or((0, 0));
        let (prep, plate, pdrop) = self.prev.unwrap_or((rep, late, s.drop));
        self.prev = Some((rep, late, s.drop));

        let app = self.cpu.percent(std::process::id() as i32).unwrap_or(0.0);
        let ff: f64 = ffmpeg_pids.iter().filter_map(|p| self.cpu.percent(*p)).sum();
        self.cpu.forget_except(&[ffmpeg_pids, &[std::process::id() as i32]].concat());

        let sample = HealthSample {
            t: now.duration_since(started).as_secs_f64(),
            fps: s.fps,
            bitrate_kbps: s.bitrate_kbps,
            speed: s.speed,
            repeated: rep.saturating_sub(prep) as f64 / dt,
            late: late.saturating_sub(plate) as f64 / dt,
            dropped: s.drop.saturating_sub(pdrop) as f64 / dt,
            cpu_app: app,
            cpu_ffmpeg: ff,
        };
        self.samples.push_back(sample);
        while self.samples.len() > KEEP {
            self.samples.pop_front();
        }
        self.warnings = warnings(&self.samples, target_fps, self.cores, sinks);
    }
}

/// What is going wrong, judged over the last few seconds.
pub fn warnings(samples: &VecDeque<HealthSample>, target_fps: u32, cores: usize, sinks: &[SinkLoad]) -> Vec<String> {
    let mut out = Vec::new();
    let recent: Vec<&HealthSample> = samples.iter().rev().take(5).collect();
    // Ignore the first seconds, while ffmpeg settles.
    if recent.len() == 5 && recent.iter().all(|s| s.t > 5.0) {
        let all = |f: &dyn Fn(&HealthSample) -> bool| recent.iter().all(|s| f(s));
        if all(&|s| s.speed > 0.0 && s.speed < 0.95) {
            out.push(format!(
                "エンコードが追いついていません（速度 {:.2}x）。解像度・fps・ビットレートを下げるか、エンコーダを VideoToolbox にしてください。",
                recent[0].speed
            ));
        }
        let limit = (target_fps as f64 * 0.15).max(1.0);
        if all(&|s| s.repeated > limit) {
            out.push(format!(
                "映像の合成が追いついていません（毎秒 約{:.0} フレームが重複）。背景除去の精度を下げるか、解像度を下げてください。",
                recent[0].repeated
            ));
        }
        if all(&|s| s.late > 0.5) || all(&|s| s.dropped > 0.5) {
            out.push("フレームが落ちています。CPU や GPU の負荷が高い可能性があります。".into());
        }
        let total = recent[0].cpu_app + recent[0].cpu_ffmpeg;
        if all(&|s| s.cpu_app + s.cpu_ffmpeg > 90.0 * cores as f64) {
            out.push(format!("CPU 使用率が高くなっています（{:.0}%）。ほかのアプリを閉じるか設定を下げてください。", total));
        }
    }
    for s in sinks {
        if s.backlog_secs > 2.0 {
            out.push(format!(
                "{} への送信が遅れています（約 {:.0} 秒分たまっています）。回線の上り速度に対してビットレートが高すぎる可能性があります。",
                s.label, s.backlog_secs
            ));
        }
    }
    out
}

/// CPU time of processes, turned into percent of one core between calls.
#[derive(Default)]
pub struct CpuMeter {
    prev: HashMap<i32, (Instant, f64)>,
}

impl CpuMeter {
    pub fn percent(&mut self, pid: i32) -> Option<f64> {
        let now = Instant::now();
        let cpu = cpu_seconds(pid)?;
        let out = self.prev.get(&pid).map(|(t, c)| {
            let dt = now.duration_since(*t).as_secs_f64().max(0.001);
            ((cpu - c) / dt * 100.0).max(0.0)
        });
        self.prev.insert(pid, (now, cpu));
        out
    }

    fn forget_except(&mut self, pids: &[i32]) {
        self.prev.retain(|p, _| pids.contains(p));
    }
}

#[repr(C)]
struct Timebase {
    numer: u32,
    denom: u32,
}

unsafe extern "C" {
    fn mach_timebase_info(info: *mut Timebase) -> i32;
}

/// Total user + system CPU time of a process, in seconds.
pub fn cpu_seconds(pid: i32) -> Option<f64> {
    // SAFETY: proc_pidinfo fills the struct it is given (size checked below); mach_timebase_info
    // fills a plain struct.
    unsafe {
        let mut info: libc::proc_taskinfo = std::mem::zeroed();
        let size = size_of::<libc::proc_taskinfo>() as i32;
        let n = libc::proc_pidinfo(pid, libc::PROC_PIDTASKINFO, 0, (&raw mut info).cast(), size);
        if n != size {
            return None;
        }
        let mut tb = Timebase { numer: 0, denom: 0 };
        mach_timebase_info(&mut tb);
        let (numer, denom) = if tb.denom == 0 { (1.0, 1.0) } else { (tb.numer as f64, tb.denom as f64) };
        let ticks = (info.pti_total_user + info.pti_total_system) as f64;
        Some(ticks * numer / denom / 1e9)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_cpu_time_is_readable() {
        let a = cpu_seconds(std::process::id() as i32).unwrap();
        let mut x = 0u64;
        for i in 0..20_000_000u64 {
            x = x.wrapping_add(i * i);
        }
        std::hint::black_box(x);
        let b = cpu_seconds(std::process::id() as i32).unwrap();
        assert!(b > a, "{a} {b}");
    }

    #[test]
    fn warns_when_encoder_is_slow() {
        let mut v = VecDeque::new();
        for i in 0..6 {
            v.push_back(HealthSample { t: 10.0 + i as f64, speed: 0.8, fps: 24.0, ..Default::default() });
        }
        let w = warnings(&v, 30, 8, &[SinkLoad { label: "Twitch", backlog_secs: 3.0 }]);
        assert_eq!(w.len(), 2, "{w:?}");
        assert!(w[0].contains("エンコード"));
        assert!(w[1].starts_with("Twitch"));
        let fine: VecDeque<_> = (0..6).map(|i| HealthSample { t: 10.0 + i as f64, speed: 1.0, ..Default::default() }).collect();
        assert!(warnings(&fine, 30, 8, &[]).is_empty());
    }
}
