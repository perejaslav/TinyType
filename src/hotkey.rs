//! Configurable global hotkey: parsing, formatting, registration and capture dialog.


use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;
pub const MOD_NOREPEAT: u32 = 0x4000;

const WM_APP_HOTKEY: u32 = WM_APP + 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub mods: u32,
    pub vk: u32,
}

impl Hotkey {
    pub const DEFAULT: Hotkey = Hotkey { mods: MOD_CONTROL | MOD_ALT, vk: 0x20 };

    pub fn parse(s: &str) -> Option<Self> {
        let mut mods = 0u32;
        let mut vk: Option<u32> = None;
        for raw in s.split('+') {
            let part = raw.trim();
            if part.is_empty() {
                return None;
            }
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => mods |= MOD_CONTROL,
                "alt" => mods |= MOD_ALT,
                "shift" => mods |= MOD_SHIFT,
                "win" | "super" => mods |= MOD_WIN,
                other => {
                    if vk.is_some() {
                        return None;
                    }
                    vk = Some(key_to_vk(other)?);
                }
            }
        }
        let vk = vk?;
        if mods == 0 || vk == 0 {
            return None;
        }
        Some(Self { mods, vk })
    }

    pub fn format(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.mods & MOD_CONTROL != 0 { parts.push("Ctrl".into()); }
        if self.mods & MOD_ALT != 0 { parts.push("Alt".into()); }
        if self.mods & MOD_SHIFT != 0 { parts.push("Shift".into()); }
        if self.mods & MOD_WIN != 0 { parts.push("Win".into()); }
        parts.push(vk_to_token(self.vk));
        parts.join("+")
    }
}

impl Default for Hotkey {
    fn default() -> Self { Self::DEFAULT }
}

fn key_to_vk(token: &str) -> Option<u32> {
    let t = token.trim();
    if t.eq_ignore_ascii_case("space") { return Some(0x20); }
    if t.eq_ignore_ascii_case("tab") { return Some(0x09); }
    if t.eq_ignore_ascii_case("enter") || t.eq_ignore_ascii_case("return") { return Some(0x0D); }
    if t.eq_ignore_ascii_case("backspace") { return Some(0x08); }
    if t.eq_ignore_ascii_case("esc") || t.eq_ignore_ascii_case("escape") { return Some(0x1B); }
    if t.eq_ignore_ascii_case("insert") || t.eq_ignore_ascii_case("ins") { return Some(0x2D); }
    if t.eq_ignore_ascii_case("delete") || t.eq_ignore_ascii_case("del") { return Some(0x2E); }
    if t.eq_ignore_ascii_case("home") { return Some(0x24); }
    if t.eq_ignore_ascii_case("end") { return Some(0x23); }
    if t.eq_ignore_ascii_case("pageup") || t.eq_ignore_ascii_case("pgup") { return Some(0x21); }
    if t.eq_ignore_ascii_case("pagedown") || t.eq_ignore_ascii_case("pgdn") { return Some(0x22); }
    if t.eq_ignore_ascii_case("up") { return Some(0x26); }
    if t.eq_ignore_ascii_case("down") { return Some(0x28); }
    if t.eq_ignore_ascii_case("left") { return Some(0x25); }
    if t.eq_ignore_ascii_case("right") { return Some(0x27); }
    if t.eq_ignore_ascii_case("pause") { return Some(0x13); }
    if t.eq_ignore_ascii_case("printscreen") || t.eq_ignore_ascii_case("prtsc") { return Some(0x2C); }
    if t.eq_ignore_ascii_case("numlock") { return Some(0x90); }
    if t.eq_ignore_ascii_case("scrolllock") { return Some(0x91); }
    if t.eq_ignore_ascii_case("apps") { return Some(0x5D); }
    if t.eq_ignore_ascii_case("multiply") { return Some(0x6A); }
    if t.eq_ignore_ascii_case("add") { return Some(0x6B); }
    if t.eq_ignore_ascii_case("separator") { return Some(0x6C); }
    if t.eq_ignore_ascii_case("subtract") { return Some(0x6D); }
    if t.eq_ignore_ascii_case("decimal") { return Some(0x6E); }
    if t.eq_ignore_ascii_case("divide") { return Some(0x6F); }
    if t.eq_ignore_ascii_case("semicolon") { return Some(0xBA); }
    if t.eq_ignore_ascii_case("plus") || t.eq_ignore_ascii_case("equals") { return Some(0xBB); }
    if t.eq_ignore_ascii_case("comma") { return Some(0xBC); }
    if t.eq_ignore_ascii_case("minus") { return Some(0xBD); }
    if t.eq_ignore_ascii_case("period") || t.eq_ignore_ascii_case("dot") { return Some(0xBE); }
    if t.eq_ignore_ascii_case("slash") { return Some(0xBF); }
    if t.eq_ignore_ascii_case("tilde") || t.eq_ignore_ascii_case("grave") { return Some(0xC0); }
    if t.eq_ignore_ascii_case("bracketleft") { return Some(0xDB); }
    if t.eq_ignore_ascii_case("backslash") { return Some(0xDC); }
    if t.eq_ignore_ascii_case("bracketright") { return Some(0xDD); }
    if t.eq_ignore_ascii_case("quote") { return Some(0xDE); }
    if t.eq_ignore_ascii_case("oem8") { return Some(0xDF); }
    if t.eq_ignore_ascii_case("oem102") { return Some(0xE2); }
    let lower = t.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix('f') {
        if let Ok(n) = rest.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some(0x70 + n - 1);
            }
        }
    }
    if let Some(rest) = lower.strip_prefix("numpad") {
        if let Ok(n) = rest.parse::<u32>() {
            if n <= 9 {
                return Some(0x60 + n);
            }
        }
    }
    if let Some(rest) = lower.strip_prefix("vk_0x") {
        return u32::from_str_radix(rest, 16).ok().filter(|&v| v > 0);
    }
    let bytes = t.as_bytes();
    if bytes.len() == 1 {
        let b = bytes[0].to_ascii_uppercase();
        if b.is_ascii_uppercase() || b.is_ascii_digit() {
            return Some(b as u32);
        }
    }
    None
}

fn vk_to_token(vk: u32) -> String {
    match vk {
        0x08 => "Backspace".into(),
        0x09 => "Tab".into(),
        0x0D => "Enter".into(),
        0x13 => "Pause".into(),
        0x1B => "Esc".into(),
        0x20 => "Space".into(),
        0x21 => "PageUp".into(),
        0x22 => "PageDown".into(),
        0x23 => "End".into(),
        0x24 => "Home".into(),
        0x25 => "Left".into(),
        0x26 => "Up".into(),
        0x27 => "Right".into(),
        0x28 => "Down".into(),
        0x2C => "PrintScreen".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0x30..=0x39 => ((vk as u8) as char).to_string(),
        0x41..=0x5A => ((vk as u8) as char).to_string(),
        0x5D => "Apps".into(),
        0x60..=0x69 => format!("Numpad{}", vk - 0x60),
        0x6A => "Multiply".into(),
        0x6B => "Add".into(),
        0x6C => "Separator".into(),
        0x6D => "Subtract".into(),
        0x6E => "Decimal".into(),
        0x6F => "Divide".into(),
        0x70..=0x87 => format!("F{}", vk - 0x70 + 1),
        0x90 => "NumLock".into(),
        0x91 => "ScrollLock".into(),
        0xBA => "Semicolon".into(),
        0xBB => "Plus".into(),
        0xBC => "Comma".into(),
        0xBD => "Minus".into(),
        0xBE => "Period".into(),
        0xBF => "Slash".into(),
        0xC0 => "Tilde".into(),
        0xDB => "BracketLeft".into(),
        0xDC => "Backslash".into(),
        0xDD => "BracketRight".into(),
        0xDE => "Quote".into(),
        0xDF => "Oem8".into(),
        0xE2 => "Oem102".into(),
        other => format!("VK_0x{other:02X}"),
    }
}

/// Registers (or replaces) the global hotkey with the given id.
pub fn register(hwnd: HWND, hk: Hotkey) -> Result<(), String> {
    unsafe {
        RegisterHotKey(hwnd, WM_APP_HOTKEY as i32, HOT_KEY_MODIFIERS(hk.mods | MOD_NOREPEAT), hk.vk)
            .map_err(|e| e.message())
    }
}

pub fn unregister(hwnd: HWND) {
    unsafe {
        let _ = UnregisterHotKey(hwnd, WM_APP_HOTKEY as i32);
    }
}

pub fn hotkey_message() -> u32 {
    WM_APP_HOTKEY
}

// ---------- hold-to-talk keyboard hook ----------

pub const WM_HOLD_DOWN: u32 = WM_APP + 2;
pub const WM_HOLD_UP: u32 = WM_APP + 3;

const P_CTRL_L: u32 = 1 << 0;
const P_CTRL_R: u32 = 1 << 1;
const P_ALT_L: u32 = 1 << 2;
const P_ALT_R: u32 = 1 << 3;
const P_SHIFT_L: u32 = 1 << 4;
const P_SHIFT_R: u32 = 1 << 5;
const P_WIN_L: u32 = 1 << 6;
const P_WIN_R: u32 = 1 << 7;

static HOOK_RAW: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static HOST_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static HOLD_VK: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static HOLD_MODS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static HOLD_DOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static PHYS_MODS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn phys_bit(vk: u32) -> Option<u32> {
    match vk {
        x if x == VK_LCONTROL.0 as u32 || x == VK_CONTROL.0 as u32 => Some(P_CTRL_L),
        x if x == VK_RCONTROL.0 as u32 => Some(P_CTRL_R),
        x if x == VK_LMENU.0 as u32 || x == VK_MENU.0 as u32 => Some(P_ALT_L),
        x if x == VK_RMENU.0 as u32 => Some(P_ALT_R),
        x if x == VK_LSHIFT.0 as u32 || x == VK_SHIFT.0 as u32 => Some(P_SHIFT_L),
        x if x == VK_RSHIFT.0 as u32 => Some(P_SHIFT_R),
        x if x == VK_LWIN.0 as u32 => Some(P_WIN_L),
        x if x == VK_RWIN.0 as u32 => Some(P_WIN_R),
        _ => None,
    }
}

fn tracked_mods(bits: u32) -> u32 {
    let mut m = 0u32;
    if bits & (P_CTRL_L | P_CTRL_R) != 0 { m |= MOD_CONTROL; }
    if bits & (P_ALT_L | P_ALT_R) != 0 { m |= MOD_ALT; }
    if bits & (P_SHIFT_L | P_SHIFT_R) != 0 { m |= MOD_SHIFT; }
    if bits & (P_WIN_L | P_WIN_R) != 0 { m |= MOD_WIN; }
    m
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    use std::sync::atomic::Ordering;
    if code >= 0 {
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let vk = kb.vkCode;
        let msg = wparam.0 as u32;
        let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        if is_down || is_up {
            if let Some(bit) = phys_bit(vk) {
                if is_down {
                    PHYS_MODS.fetch_or(bit, Ordering::SeqCst);
                } else {
                    PHYS_MODS.fetch_and(!bit, Ordering::SeqCst);
                }
            } else if vk == HOLD_VK.load(Ordering::SeqCst) {
                if is_down {
                    // auto-repeat while the hotkey is already held
                    if HOLD_DOWN.load(Ordering::SeqCst) {
                        return LRESULT(1);
                    }
                    if tracked_mods(PHYS_MODS.load(Ordering::SeqCst)) == HOLD_MODS.load(Ordering::SeqCst) {
                        HOLD_DOWN.store(true, Ordering::SeqCst);
                        post_host(WM_HOLD_DOWN);
                        return LRESULT(1);
                    }
                } else if HOLD_DOWN.swap(false, Ordering::SeqCst) {
                    post_host(WM_HOLD_UP);
                    return LRESULT(1);
                }
            }
        }
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

fn post_host(msg: u32) {
    use std::sync::atomic::Ordering;
    let raw = HOST_HWND.load(Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(HWND(raw as *mut core::ffi::c_void), msg, WPARAM(0), LPARAM(0));
        }
    }
}

/// Installs a low-level keyboard hook that reports hold/release of the hotkey.
pub fn install_keyboard_hook(hwnd: HWND, hk: Hotkey) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    uninstall_keyboard_hook();
    HOST_HWND.store(hwnd.0 as isize, Ordering::SeqCst);
    HOLD_VK.store(hk.vk, Ordering::SeqCst);
    HOLD_MODS.store(hk.mods, Ordering::SeqCst);
    HOLD_DOWN.store(false, Ordering::SeqCst);
    let mut bits = 0u32;
    unsafe {
        for (vk, bit) in [
            (VK_LCONTROL.0 as i32, P_CTRL_L),
            (VK_RCONTROL.0 as i32, P_CTRL_R),
            (VK_LMENU.0 as i32, P_ALT_L),
            (VK_RMENU.0 as i32, P_ALT_R),
            (VK_LSHIFT.0 as i32, P_SHIFT_L),
            (VK_RSHIFT.0 as i32, P_SHIFT_R),
            (VK_LWIN.0 as i32, P_WIN_L),
            (VK_RWIN.0 as i32, P_WIN_R),
        ] {
            if GetAsyncKeyState(vk) < 0 {
                bits |= bit;
            }
        }
    }
    PHYS_MODS.store(bits, Ordering::SeqCst);
    let module = unsafe { GetModuleHandleW(None) }.map_err(|e| e.message())?;
    let hook = unsafe {
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), HINSTANCE(module.0), 0)
    }
    .map_err(|e| e.message())?;
    HOOK_RAW.store(hook.0 as isize, Ordering::SeqCst);
    Ok(())
}

pub fn uninstall_keyboard_hook() {
    use std::sync::atomic::Ordering;
    let raw = HOOK_RAW.swap(0, Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(raw as *mut core::ffi::c_void));
        }
    }
    HOLD_DOWN.store(false, Ordering::SeqCst);
    HOST_HWND.store(0, Ordering::SeqCst);
}

// ---------- hotkey capture hook ----------

pub const WM_CAPTURE_KEY: u32 = WM_APP + 4;
static CAP_HOOK_RAW: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static CAP_HOST: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static CAP_BITS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

unsafe extern "system" fn capture_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    use std::sync::atomic::Ordering;
    if code >= 0 {
        let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let vk = kb.vkCode;
        let msg = wparam.0 as u32;
        let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let is_up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        if is_down || is_up {
            if let Some(bit) = phys_bit(vk) {
                if is_down {
                    CAP_BITS.fetch_or(bit, Ordering::SeqCst);
                } else {
                    CAP_BITS.fetch_and(!bit, Ordering::SeqCst);
                }
                let mods = tracked_mods(CAP_BITS.load(Ordering::SeqCst));
                post_capture(0, mods);
            } else if is_down {
                let mods = tracked_mods(CAP_BITS.load(Ordering::SeqCst));
                post_capture(vk, mods);
            }
        }
        // Swallow every key while capturing so Win/Alt shortcuts and the shell
        // do not react to the combination being recorded.
        return LRESULT(1);
    }
    CallNextHookEx(HHOOK::default(), code, wparam, lparam)
}

fn post_capture(vk: u32, mods: u32) {
    use std::sync::atomic::Ordering;
    let raw = CAP_HOST.load(Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(
                HWND(raw as *mut core::ffi::c_void),
                WM_CAPTURE_KEY,
                WPARAM(vk as usize),
                LPARAM(mods as isize),
            );
        }
    }
}

/// Installs a temporary low-level hook that forwards the next key combination
/// to `hwnd` as WM_CAPTURE_KEY (wparam = virtual key or 0 for modifier-only
/// updates, lparam = modifier mask) and swallows all keyboard input.
pub fn start_capture_hook(hwnd: HWND) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    stop_capture_hook();
    let mut bits = 0u32;
    unsafe {
        for (vk, bit) in [
            (VK_LCONTROL.0 as i32, P_CTRL_L),
            (VK_RCONTROL.0 as i32, P_CTRL_R),
            (VK_LMENU.0 as i32, P_ALT_L),
            (VK_RMENU.0 as i32, P_ALT_R),
            (VK_LSHIFT.0 as i32, P_SHIFT_L),
            (VK_RSHIFT.0 as i32, P_SHIFT_R),
            (VK_LWIN.0 as i32, P_WIN_L),
            (VK_RWIN.0 as i32, P_WIN_R),
        ] {
            if GetAsyncKeyState(vk) < 0 {
                bits |= bit;
            }
        }
    }
    CAP_BITS.store(bits, Ordering::SeqCst);
    CAP_HOST.store(hwnd.0 as isize, Ordering::SeqCst);
    let module = unsafe { GetModuleHandleW(None) }.map_err(|e| e.message())?;
    let hook = unsafe {
        SetWindowsHookExW(WH_KEYBOARD_LL, Some(capture_hook), HINSTANCE(module.0), 0)
    };
    match hook {
        Ok(h) => {
            CAP_HOOK_RAW.store(h.0 as isize, Ordering::SeqCst);
            Ok(())
        }
        Err(e) => {
            CAP_HOST.store(0, Ordering::SeqCst);
            Err(e.message())
        }
    }
}

pub fn stop_capture_hook() {
    use std::sync::atomic::Ordering;
    let raw = CAP_HOOK_RAW.swap(0, Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let _ = UnhookWindowsHookEx(HHOOK(raw as *mut core::ffi::c_void));
        }
    }
    CAP_HOST.store(0, Ordering::SeqCst);
}
