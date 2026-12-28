//! Sound effects (the sound board and alert sounds): decoded once, then played into the stream
//! mix and on this Mac at their own volumes.

use super::audio::AudioMixer;
use super::output::LocalAudio;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, mpsc};

/// Longest sound effect kept in memory.
const MAX_SECONDS: f64 = 120.0;

pub struct SoundPlayer {
    cache: Arc<Mutex<HashMap<String, Arc<Vec<f32>>>>>,
    mixer: Arc<AudioMixer>,
    local: Arc<LocalAudio>,
    errors: mpsc::Sender<String>,
}

impl SoundPlayer {
    pub fn new(mixer: Arc<AudioMixer>, local: Arc<LocalAudio>, errors: mpsc::Sender<String>) -> Self {
        SoundPlayer { cache: Arc::default(), mixer, local, errors }
    }

    /// Plays a file at `volume` (decoding it first if needed, off the UI thread).
    pub fn play(&self, path: &str, volume: f32) {
        if path.trim().is_empty() {
            return;
        }
        let (cache, mixer, local, errors, path) = (self.cache.clone(), self.mixer.clone(), self.local.clone(), self.errors.clone(), path.to_string());
        std::thread::spawn(move || {
            let cached = cache.lock().unwrap().get(&path).cloned();
            let samples = match cached {
                Some(s) => s,
                None => match super::bgm::decode_all(&path, MAX_SECONDS) {
                    Ok(s) => {
                        let s = Arc::new(s);
                        cache.lock().unwrap().insert(path.clone(), s.clone());
                        s
                    }
                    Err(e) => {
                        let _ = errors.send(format!("効果音を再生できません（{}）: {e}", super::bgm::title(&path)));
                        return;
                    }
                },
            };
            mixer.sfx.play(samples.clone(), volume);
            local.sfx.play(samples, volume);
        });
    }

    pub fn stop_all(&self) {
        self.mixer.sfx.stop_all();
        self.local.sfx.stop_all();
    }

    pub fn is_playing(&self) -> bool {
        self.mixer.sfx.is_active() || self.local.sfx.is_active()
    }

    /// Forgets decoded sounds, e.g. after a file was replaced on disk.
    pub fn clear_cache(&self) {
        self.cache.lock().unwrap().clear();
    }
}
