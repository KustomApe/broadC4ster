//! Key combinations as text ("Cmd+Shift+L"): parsing, display (⇧⌘L), exact matching, capture.

use eframe::egui::{self, Key, Modifiers};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Combo {
    pub cmd: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: Key,
}

pub fn parse(s: &str) -> Option<Combo> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let mut c = Combo { cmd: false, ctrl: false, alt: false, shift: false, key: Key::A };
    let mut key = None;
    for part in s.split('+').map(str::trim) {
        match part.to_ascii_lowercase().as_str() {
            "cmd" | "command" | "⌘" => c.cmd = true,
            "ctrl" | "control" | "⌃" => c.ctrl = true,
            "alt" | "option" | "opt" | "⌥" => c.alt = true,
            "shift" | "⇧" => c.shift = true,
            _ => key = Key::from_name(part).or_else(|| Key::from_name(&part.to_ascii_uppercase())),
        }
    }
    c.key = key?;
    Some(c)
}

pub fn format(c: &Combo) -> String {
    let mut parts = Vec::new();
    if c.ctrl {
        parts.push("Ctrl".to_string());
    }
    if c.alt {
        parts.push("Alt".to_string());
    }
    if c.shift {
        parts.push("Shift".to_string());
    }
    if c.cmd {
        parts.push("Cmd".to_string());
    }
    parts.push(c.key.name().to_string());
    parts.join("+")
}

/// The macOS way of showing a combination: ⌃⌥⇧⌘ then the key.
pub fn display(s: &str) -> String {
    let Some(c) = parse(s) else { return "なし".into() };
    let mut out = String::new();
    if c.ctrl {
        out.push('⌃');
    }
    if c.alt {
        out.push('⌥');
    }
    if c.shift {
        out.push('⇧');
    }
    if c.cmd {
        out.push('⌘');
    }
    out.push_str(match c.key {
        Key::Space => "Space",
        Key::Comma => ",",
        Key::Period => ".",
        Key::ArrowLeft => "←",
        Key::ArrowRight => "→",
        Key::ArrowUp => "↑",
        Key::ArrowDown => "↓",
        k => k.name(),
    });
    out
}

fn matches(c: &Combo, m: &Modifiers) -> bool {
    m.mac_cmd == c.cmd && m.ctrl == c.ctrl && m.alt == c.alt && m.shift == c.shift
}

/// Consumes a press of exactly this combination (extra modifiers do not match).
pub fn consume(ctx: &egui::Context, combo: &str) -> bool {
    let Some(c) = parse(combo) else { return false };
    ctx.input_mut(|i| {
        let mut hit = false;
        i.events.retain(|e| {
            let is = matches!(e, egui::Event::Key { key, modifiers, pressed: true, repeat: false, .. } if *key == c.key && matches(&c, modifiers));
            hit |= is;
            !is
        });
        hit
    })
}

/// The next key pressed with its modifiers, for the "change shortcut" button. Escape cancels (Some("")).
pub fn capture(ctx: &egui::Context) -> Option<String> {
    ctx.input_mut(|i| {
        let mut found = None;
        i.events.retain(|e| {
            if found.is_some() {
                return true;
            }
            if let egui::Event::Key { key, modifiers, pressed: true, .. } = e {
                if *key == Key::Escape && modifiers.is_none() {
                    found = Some(String::new());
                } else {
                    let c = Combo { cmd: modifiers.mac_cmd, ctrl: modifiers.ctrl, alt: modifiers.alt, shift: modifiers.shift, key: *key };
                    found = Some(format(&c));
                }
                return false;
            }
            true
        });
        found
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let c = parse("Cmd+Shift+L").unwrap();
        assert!(c.cmd && c.shift && !c.alt && c.key == Key::L);
        assert_eq!(parse(&format(&c)), Some(c));
        assert_eq!(display("Cmd+Alt+Right"), "⌥⌘→");
        assert_eq!(display("Cmd+Comma"), "⌘,");
        assert_eq!(parse("Alt+Space").unwrap().key, Key::Space);
        assert_eq!(parse(""), None);
        assert_eq!(parse("Cmd+"), None);
        assert_eq!(parse("cmd+1").unwrap().key, Key::Num1);
    }
}
