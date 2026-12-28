//! Runs shortcut actions (in-app keys and system-wide hot keys) and switches scenes.

use super::{App, keys};
use crate::capture::audio::Channel;
use crate::config::{Action, Scene};
use eframe::egui;

/// IDs of global hot keys for sound buttons start here (actions use their index in Action::ALL).
const SOUND_BASE: u32 = 1000;

impl App {
    pub fn run_action(&mut self, a: Action) {
        match a {
            Action::ToggleLive => self.engine.toggle_live(&self.config, &self.secrets),
            Action::ToggleRecording => self.engine.toggle_recording(&self.config),
            Action::TestComment => self.chat.add_test_message(),
            Action::OpenSettings => self.show_settings = !self.show_settings,
            Action::ToggleBgm => self.engine.bgm.toggle(),
            Action::MuteMic => self.engine.toggle_mute(Channel::Mic),
            Action::MuteSystem => self.engine.toggle_mute(Channel::System),
            Action::MuteBgm => self.engine.toggle_mute(Channel::Bgm),
            Action::ToggleBreak => self.engine.toggle_break(),
            Action::ClearSpotlight => self.spotlight(None),
            Action::NextScene => self.step_scene(1),
            Action::PreviousScene => self.step_scene(-1),
        }
    }

    pub fn play_sound(&mut self, index: usize) {
        if let Some(b) = self.config.sound_board.sounds.get(index) {
            let (path, volume) = (b.path.clone(), b.volume as f32);
            if !path.is_empty() {
                self.engine.sounds.play(&path, volume);
            }
        }
    }

    /// Applies scene `index` (fading if set) and marks it active.
    pub fn switch_scene(&mut self, index: usize) {
        let Some(scene) = self.config.scenes.get(index).cloned() else { return };
        self.engine.start_fade(self.config.scene_fade);
        scene.apply_to(&mut self.config);
        self.config.active_scene = scene.id.clone();
    }

    fn step_scene(&mut self, step: i32) {
        let n = self.config.scenes.len() as i32;
        if n == 0 {
            return;
        }
        let cur = self.config.scenes.iter().position(|s| s.id == self.config.active_scene).map(|i| i as i32).unwrap_or(-1);
        let next = if cur < 0 { if step > 0 { 0 } else { n - 1 } } else { (cur + step).rem_euclid(n) };
        self.switch_scene(next as usize);
    }

    pub fn save_scene(&mut self, name: &str) {
        let s = Scene::capture(name, &self.config);
        self.config.active_scene = s.id.clone();
        self.config.scenes.push(s);
    }

    /// Keyboard shortcuts in this window, plus system-wide hot keys when they are on.
    pub fn shortcuts(&mut self, ctx: &egui::Context) {
        let capturing = self.capturing_key.is_some();
        let typing = ctx.egui_wants_keyboard_input();
        // A registered system-wide hot key never reaches the window: it is handled below instead.
        let global = self.global_registered.clone();
        if !capturing {
            for a in Action::ALL {
                let key = self.config.shortcuts.key(a);
                // While a text field has focus, only combinations with ⌘ or ⌃ count, so typing is not taken.
                let Some(c) = keys::parse(&key) else { continue };
                if (typing && !(c.cmd || c.ctrl)) || global.contains(&key) {
                    continue;
                }
                if keys::consume(ctx, &key) {
                    self.run_action(a);
                }
            }
            for i in 0..self.config.sound_board.sounds.len() {
                let key = self.config.sound_board.sounds[i].hotkey.clone();
                let Some(c) = keys::parse(&key) else { continue };
                if (typing && !(c.cmd || c.ctrl)) || global.contains(&key) {
                    continue;
                }
                if keys::consume(ctx, &key) {
                    self.play_sound(i);
                }
            }
            // ⌘1〜⌘9 pick scenes.
            for (i, k) in [egui::Key::Num1, egui::Key::Num2, egui::Key::Num3, egui::Key::Num4, egui::Key::Num5, egui::Key::Num6, egui::Key::Num7, egui::Key::Num8, egui::Key::Num9]
                .into_iter()
                .enumerate()
            {
                if i < self.config.scenes.len() && ctx.input_mut(|inp| inp.consume_key(egui::Modifiers::COMMAND, k)) {
                    self.switch_scene(i);
                }
            }
        }
        self.global_hotkeys();
    }

    fn global_hotkeys(&mut self) {
        let mut combos: Vec<String> = Vec::new();
        let mut ids: Vec<u32> = Vec::new();
        if self.config.shortcuts.global && self.capturing_key.is_none() {
            for (i, a) in Action::ALL.iter().enumerate() {
                let k = self.config.shortcuts.key(*a);
                if keys::parse(&k).is_some() {
                    combos.push(k);
                    ids.push(i as u32);
                }
            }
            for (i, b) in self.config.sound_board.sounds.iter().enumerate() {
                if keys::parse(&b.hotkey).is_some() {
                    combos.push(b.hotkey.clone());
                    ids.push(SOUND_BASE + i as u32);
                }
            }
        }
        if combos != self.global_registered {
            let failed = crate::hotkeys::set(&combos, self.engine.waker());
            self.global_failed = failed;
            self.global_registered = combos.clone();
            self.global_ids = ids;
        }
        for slot in crate::hotkeys::take_pressed() {
            let Some(&id) = self.global_ids.get(slot as usize) else { continue };
            if id >= SOUND_BASE {
                self.play_sound((id - SOUND_BASE) as usize);
            } else if let Some(a) = Action::ALL.get(id as usize) {
                self.run_action(*a);
            }
        }
    }
}
