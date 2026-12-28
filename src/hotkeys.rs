//! System-wide hot keys (they work while another app is in front), through the Carbon
//! RegisterEventHotKey API, which needs no accessibility permission.
//!
//! Registration happens on the main thread. Presses are queued and picked up by the UI each frame.

use std::ffi::c_void;
use std::sync::Mutex;

#[repr(C)]
#[derive(Clone, Copy)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct EventHotKeyId {
    signature: u32,
    id: u32,
}

type EventHandlerProc = extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i32;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> *mut c_void;
    fn InstallEventHandler(
        target: *mut c_void,
        handler: EventHandlerProc,
        num_types: u32,
        list: *const EventTypeSpec,
        user_data: *mut c_void,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn RegisterEventHotKey(code: u32, modifiers: u32, id: EventHotKeyId, target: *mut c_void, options: u32, out: *mut *mut c_void) -> i32;
    fn UnregisterEventHotKey(hot_key: *mut c_void) -> i32;
    fn GetEventParameter(
        event: *mut c_void,
        name: u32,
        desired_type: u32,
        actual_type: *mut u32,
        size: usize,
        actual_size: *mut usize,
        data: *mut c_void,
    ) -> i32;
}

const fn four(s: &[u8; 4]) -> u32 {
    ((s[0] as u32) << 24) | ((s[1] as u32) << 16) | ((s[2] as u32) << 8) | s[3] as u32
}

const K_EVENT_CLASS_KEYBOARD: u32 = four(b"keyb");
const K_EVENT_HOT_KEY_PRESSED: u32 = 5;
const K_EVENT_PARAM_DIRECT_OBJECT: u32 = four(b"----");
const TYPE_EVENT_HOT_KEY_ID: u32 = four(b"hkid");
const SIGNATURE: u32 = four(b"BC4s");

const CMD: u32 = 1 << 8;
const SHIFT: u32 = 1 << 9;
const OPTION: u32 = 1 << 11;
const CONTROL: u32 = 1 << 12;

static PRESSED: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static WAKE: Mutex<Option<Box<dyn Fn() + Send>>> = Mutex::new(None);

extern "C" fn on_hot_key(_next: *mut c_void, event: *mut c_void, _user: *mut c_void) -> i32 {
    let mut id = EventHotKeyId::default();
    // SAFETY: the event is a hot key event; the parameter is an EventHotKeyID of this size.
    let status = unsafe {
        GetEventParameter(
            event,
            K_EVENT_PARAM_DIRECT_OBJECT,
            TYPE_EVENT_HOT_KEY_ID,
            std::ptr::null_mut(),
            size_of::<EventHotKeyId>(),
            std::ptr::null_mut(),
            (&raw mut id).cast(),
        )
    };
    if status == 0 && id.signature == SIGNATURE {
        PRESSED.lock().unwrap().push(id.id);
        if let Some(w) = WAKE.lock().unwrap().as_ref() {
            w();
        }
    }
    0
}

/// macOS virtual key code of a key (US layout positions).
fn key_code(k: eframe::egui::Key) -> Option<u32> {
    use eframe::egui::Key::*;
    Some(match k {
        A => 0x00, S => 0x01, D => 0x02, F => 0x03, H => 0x04, G => 0x05, Z => 0x06, X => 0x07, C => 0x08, V => 0x09,
        B => 0x0B, Q => 0x0C, W => 0x0D, E => 0x0E, R => 0x0F, Y => 0x10, T => 0x11,
        Num1 => 0x12, Num2 => 0x13, Num3 => 0x14, Num4 => 0x15, Num6 => 0x16, Num5 => 0x17, Equals => 0x18, Num9 => 0x19,
        Num7 => 0x1A, Minus => 0x1B, Num8 => 0x1C, Num0 => 0x1D, CloseBracket => 0x1E, O => 0x1F, U => 0x20,
        OpenBracket => 0x21, I => 0x22, P => 0x23, Enter => 0x24, L => 0x25, J => 0x26, Quote => 0x27, K => 0x28,
        Semicolon => 0x29, Backslash => 0x2A, Comma => 0x2B, Slash => 0x2C, N => 0x2D, M => 0x2E, Period => 0x2F,
        Tab => 0x30, Space => 0x31, Backtick => 0x32, Backspace => 0x33, Escape => 0x35,
        F1 => 0x7A, F2 => 0x78, F3 => 0x63, F4 => 0x76, F5 => 0x60, F6 => 0x61, F7 => 0x62, F8 => 0x64, F9 => 0x65,
        F10 => 0x6D, F11 => 0x67, F12 => 0x6F, F13 => 0x69, F14 => 0x6B, F15 => 0x71, F16 => 0x6A, F17 => 0x40,
        F18 => 0x4F, F19 => 0x50, F20 => 0x5A,
        ArrowLeft => 0x7B, ArrowRight => 0x7C, ArrowDown => 0x7D, ArrowUp => 0x7E,
        Home => 0x73, End => 0x77, PageUp => 0x74, PageDown => 0x79, Delete => 0x75,
        _ => return None,
    })
}

struct Registered(*mut c_void);
// The handle is only used on the main thread; the Mutex just owns it.
unsafe impl Send for Registered {}

pub struct HotKeys {
    installed: bool,
    registered: Vec<Registered>,
    /// The combinations registered now, to tell when they change.
    current: Vec<String>,
}

static INSTANCE: Mutex<Option<HotKeys>> = Mutex::new(None);

/// Registers `combos` (index = ID reported by `take_pressed`), replacing earlier ones.
/// Returns the combinations that could not be registered (taken by another app, or unsupported keys).
/// Call on the main thread.
pub fn set(combos: &[String], wake: impl Fn() + Send + 'static) -> Vec<String> {
    let mut g = INSTANCE.lock().unwrap();
    let hk = g.get_or_insert_with(|| HotKeys { installed: false, registered: Vec::new(), current: Vec::new() });
    if hk.current == combos {
        return Vec::new();
    }
    *WAKE.lock().unwrap() = Some(Box::new(wake));
    // SAFETY: Carbon calls on the main thread with valid arguments; handles are released below.
    unsafe {
        if !hk.installed {
            let spec = EventTypeSpec { event_class: K_EVENT_CLASS_KEYBOARD, event_kind: K_EVENT_HOT_KEY_PRESSED };
            let status = InstallEventHandler(GetApplicationEventTarget(), on_hot_key, 1, &spec, std::ptr::null_mut(), std::ptr::null_mut());
            hk.installed = status == 0;
        }
        for r in hk.registered.drain(..) {
            UnregisterEventHotKey(r.0);
        }
        let mut failed = Vec::new();
        for (i, c) in combos.iter().enumerate() {
            let Some(combo) = crate::ui::keys::parse(c) else { continue };
            let Some(code) = key_code(combo.key) else {
                failed.push(c.clone());
                continue;
            };
            let mut mods = 0;
            if combo.cmd {
                mods |= CMD;
            }
            if combo.shift {
                mods |= SHIFT;
            }
            if combo.alt {
                mods |= OPTION;
            }
            if combo.ctrl {
                mods |= CONTROL;
            }
            let mut out = std::ptr::null_mut();
            let id = EventHotKeyId { signature: SIGNATURE, id: i as u32 };
            if RegisterEventHotKey(code, mods, id, GetApplicationEventTarget(), 0, &mut out) == 0 && !out.is_null() {
                hk.registered.push(Registered(out));
            } else {
                failed.push(c.clone());
            }
        }
        hk.current = combos.to_vec();
        failed
    }
}

/// IDs of the hot keys pressed since the last call.
pub fn take_pressed() -> Vec<u32> {
    std::mem::take(&mut *PRESSED.lock().unwrap())
}
