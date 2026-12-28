//! Windows 11 style settings window: hotkey, hotkey mode and recognition language.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use crate::hotkey::{self, Hotkey};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN, VK_ESCAPE, VK_LEFT,
    VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::*;

const WIN_W: f32 = 560.0;
const WIN_H: f32 = 620.0;
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Draft of all settings edited in the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    pub hotkey: Hotkey,
    pub mode: String,
    pub language: String,
    pub trailing_space: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Id {
    None,
    Capture,
    ModeToggle,
    ModeHold,
    LangRu,
    LangEn,
    LangUk,
    LangAuto,
    Space,
    Reset,
    Cancel,
    Save,
}

const FOCUS_ORDER: [Id; 11] = [
    Id::Capture,
    Id::ModeToggle,
    Id::ModeHold,
    Id::LangRu,
    Id::LangEn,
    Id::LangUk,
    Id::LangAuto,
    Id::Space,
    Id::Reset,
    Id::Cancel,
    Id::Save,
];

fn d2rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}

fn rect_of(id: Id) -> D2D_RECT_F {
    match id {
        Id::Capture => d2rect(48.0, 134.0, 464.0, 70.0),
        Id::ModeToggle => d2rect(48.0, 236.0, 225.0, 76.0),
        Id::ModeHold => d2rect(287.0, 236.0, 225.0, 76.0),
        Id::Reset => d2rect(392.0, 102.0, 120.0, 28.0),
        Id::LangRu => d2rect(48.0, 396.0, 113.0, 44.0),
        Id::LangEn => d2rect(165.0, 396.0, 113.0, 44.0),
        Id::LangUk => d2rect(282.0, 396.0, 113.0, 44.0),
        Id::LangAuto => d2rect(399.0, 396.0, 113.0, 44.0),
        Id::Space => d2rect(48.0, 492.0, 464.0, 44.0),
        Id::Cancel => d2rect(286.0, 564.0, 104.0, 38.0),
        Id::Save => d2rect(400.0, 564.0, 132.0, 38.0),
        Id::None => D2D_RECT_F::default(),
    }
}

fn contains(r: &D2D_RECT_F, x: f32, y: f32) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

fn hit_test(x: f32, y: f32) -> Id {
    for id in [
        Id::Capture, Id::ModeToggle, Id::ModeHold, Id::Reset,
        Id::LangRu, Id::LangEn, Id::LangUk, Id::LangAuto, Id::Space,
        Id::Cancel, Id::Save,
    ] {
        if contains(&rect_of(id), x, y) {
            return id;
        }
    }
    Id::None
}

fn lang_code(id: Id) -> Option<&'static str> {
    match id {
        Id::LangRu => Some("ru"),
        Id::LangEn => Some("en"),
        Id::LangUk => Some("uk"),
        Id::LangAuto => Some("auto"),
        _ => None,
    }
}

// ---------- theme ----------

#[derive(Clone, Copy, Debug)]
struct Rgba {
    r: u8,
    g: u8,
    b: u8,
    a: f32,
}

impl Rgba {
    const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    fn hex(v: u32) -> Self {
        Self::rgb(((v >> 16) & 0xff) as u8, ((v >> 8) & 0xff) as u8, (v & 0xff) as u8)
    }

    fn mix(self, other: Rgba, t: f32) -> Rgba {
        let t = t.clamp(0.0, 1.0);
        Rgba {
            r: (self.r as f32 + (other.r as f32 - self.r as f32) * t) as u8,
            g: (self.g as f32 + (other.g as f32 - self.g as f32) * t) as u8,
            b: (self.b as f32 + (other.b as f32 - self.b as f32) * t) as u8,
            a: self.a + (other.a - self.a) * t,
        }
    }

    fn lighten(self, t: f32) -> Rgba {
        self.mix(Rgba::rgb(255, 255, 255), t)
    }

    fn colorref(self) -> u32 {
        (self.r as u32) | ((self.g as u32) << 8) | ((self.b as u32) << 16)
    }

    fn luminance(self) -> f32 {
        (0.2126 * self.r as f32 + 0.7152 * self.g as f32 + 0.0722 * self.b as f32) / 255.0
    }

    fn d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.r as f32 / 255.0,
            g: self.g as f32 / 255.0,
            b: self.b as f32 / 255.0,
            a: self.a,
        }
    }
}

#[derive(Clone, Copy)]
struct Theme {
    dark: bool,
    bg: Rgba,
    card: Rgba,
    card_border: Rgba,
    text: Rgba,
    secondary: Rgba,
    accent: Rgba,
    accent_hover: Rgba,
    accent_soft: Rgba,
    on_accent: Rgba,
    control: Rgba,
    control_hover: Rgba,
    control_border: Rgba,
    key: Rgba,
    key_border: Rgba,
    error: Rgba,
}

fn reg_dword(subkey: PCWSTR, name: PCWSTR) -> Option<u32> {
    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            name,
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    ok.is_ok().then_some(data)
}

fn load_theme() -> Theme {
    let light = reg_dword(
        w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
        w!("AppsUseLightTheme"),
    )
    .map(|v| v != 0)
    .unwrap_or(true);
    let accent_raw = reg_dword(
        w!("Software\\Microsoft\\Windows\\Dwm"),
        w!("AccentColor"),
    )
    .or_else(|| reg_dword(w!("Software\\Microsoft\\Windows\\Dwm"), w!("ColorizationColor")));
    let mut accent = accent_raw
        .map(|v| Rgba::rgb((v & 0xff) as u8, ((v >> 8) & 0xff) as u8, ((v >> 16) & 0xff) as u8))
        .unwrap_or(Rgba::hex(0x005FB8));

    // A grey or near-grey "accent" makes primary controls look disabled,
    // so fall back to the standard Windows 11 accent in that case.
    let ch = accent.r.max(accent.g).max(accent.b);
    let cl = accent.r.min(accent.g).min(accent.b);
    if ch.saturating_sub(cl) < 30 {
        accent = if light { Rgba::hex(0x005FB8) } else { Rgba::hex(0x60CDFF) };
    }

    if light {
        if accent.luminance() > 0.72 {
            accent = accent.mix(Rgba::rgb(0, 0, 0), 0.35);
        }
        Theme {
            dark: false,
            bg: Rgba::hex(0xF3F3F3),
            card: Rgba::hex(0xFFFFFF),
            card_border: Rgba::hex(0xE3E3E3),
            text: Rgba::hex(0x1A1A1A),
            secondary: Rgba::hex(0x5F5F5F),
            accent,
            accent_hover: accent.mix(Rgba::rgb(0, 0, 0), 0.12),
            accent_soft: accent.mix(Rgba::hex(0xFFFFFF), 0.88),
            on_accent: Rgba::rgb(255, 255, 255),
            control: Rgba::hex(0xF8F8F8),
            control_hover: Rgba::hex(0xF0F0F0),
            control_border: Rgba::hex(0xD8D8D8),
            key: Rgba::hex(0xFFFFFF),
            key_border: Rgba::hex(0xCFCFCF),
            error: Rgba::hex(0xC42B1C),
        }
    } else {
        let accent = accent.mix(Rgba::rgb(255, 255, 255), 0.42).lighten(0.05);
        Theme {
            dark: true,
            bg: Rgba::hex(0x202020),
            card: Rgba::hex(0x2B2B2B),
            card_border: Rgba::hex(0x3B3B3B),
            text: Rgba::hex(0xFFFFFF),
            secondary: Rgba::hex(0xC4C4C4),
            accent,
            accent_hover: accent.lighten(0.12),
            accent_soft: accent.mix(Rgba::hex(0x2B2B2B), 0.84),
            on_accent: Rgba::rgb(16, 16, 16),
            control: Rgba::hex(0x323232),
            control_hover: Rgba::hex(0x3C3C3C),
            control_border: Rgba::hex(0x545454),
            key: Rgba::hex(0x3A3A3A),
            key_border: Rgba::hex(0x5C5C5C),
            error: Rgba::hex(0xFF99A4),
        }
    }
}

unsafe fn apply_dwm(hwnd: HWND, theme: &Theme) {
    let pref = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &pref as *const _ as *const core::ffi::c_void,
        std::mem::size_of_val(&pref) as u32,
    );
    let dark: u32 = if theme.dark { 1 } else { 0 };
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_USE_IMMERSIVE_DARK_MODE,
        &dark as *const _ as *const core::ffi::c_void,
        std::mem::size_of_val(&dark) as u32,
    );
    let caption = theme.bg.colorref();
    let text = theme.text.colorref();
    let border = theme.bg.colorref();
    for (attr, value) in [
        (DWMWA_CAPTION_COLOR, caption),
        (DWMWA_TEXT_COLOR, text),
        (DWMWA_BORDER_COLOR, border),
    ] {
        let _ = DwmSetWindowAttribute(
            hwnd,
            attr,
            &value as *const _ as *const core::ffi::c_void,
            std::mem::size_of_val(&value) as u32,
        );
    }
}

// ---------- drawing ----------

struct Gfx {
    dwrite: IDWriteFactory,
    target: ID2D1HwndRenderTarget,
    theme: Theme,
    dpi: f32,
}

impl Gfx {
    unsafe fn new(hwnd: HWND, dpi: f32, theme: Theme) -> Option<Self> {
        let factory: ID2D1Factory =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?;
        let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?;
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            dpiX: dpi,
            dpiY: dpi,
            ..Default::default()
        };
        let hprops = D2D1_HWND_RENDER_TARGET_PROPERTIES {
            hwnd,
            pixelSize: D2D_SIZE_U {
                width: rc.right.max(1) as u32,
                height: rc.bottom.max(1) as u32,
            },
            ..Default::default()
        };
        let target = factory.CreateHwndRenderTarget(&props, &hprops).ok()?;
        let _ = factory;
        Some(Self { dwrite, target, theme, dpi })
    }

    fn set_dpi(&mut self, dpi: f32) {
        self.dpi = dpi;
        unsafe { self.target.SetDpi(dpi, dpi) };
    }

    fn resize(&mut self, w: u32, h: u32) {
        if w == 0 || h == 0 {
            return;
        }
        let size = D2D_SIZE_U { width: w, height: h };
        unsafe {
            let _ = self.target.Resize(&size);
        }
    }
}

unsafe fn brush(rt: &ID2D1HwndRenderTarget, c: Rgba) -> Option<ID2D1SolidColorBrush> {
    let color = c.d2d();
    rt.CreateSolidColorBrush(&color, None).ok()
}

unsafe fn fill_round(rt: &ID2D1HwndRenderTarget, r: D2D_RECT_F, radius: f32, color: Rgba) {
    if let Some(b) = brush(rt, color) {
        let rr = D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius };
        rt.FillRoundedRectangle(&rr, &b);
    }
}

unsafe fn stroke_round(rt: &ID2D1HwndRenderTarget, r: D2D_RECT_F, radius: f32, color: Rgba, width: f32) {
    if let Some(b) = brush(rt, color) {
        let rr = D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius };
        rt.DrawRoundedRectangle(&rr, &b, width, None);
    }
}

unsafe fn fill_circle(rt: &ID2D1HwndRenderTarget, cx: f32, cy: f32, radius: f32, color: Rgba) {
    if let Some(b) = brush(rt, color) {
        let e = D2D1_ELLIPSE {
            point: D2D_POINT_2F { x: cx, y: cy },
            radiusX: radius,
            radiusY: radius,
        };
        rt.FillEllipse(&e, &b);
    }
}

unsafe fn stroke_circle(rt: &ID2D1HwndRenderTarget, cx: f32, cy: f32, radius: f32, color: Rgba, width: f32) {
    if let Some(b) = brush(rt, color) {
        let e = D2D1_ELLIPSE {
            point: D2D_POINT_2F { x: cx, y: cy },
            radiusX: radius,
            radiusY: radius,
        };
        rt.DrawEllipse(&e, &b, width, None);
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn draw_text(
    rt: &ID2D1HwndRenderTarget,
    dwrite: &IDWriteFactory,
    text: &str,
    r: D2D_RECT_F,
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
    color: Rgba,
    family: &str,
    align: DWRITE_TEXT_ALIGNMENT,
    valign: DWRITE_PARAGRAPH_ALIGNMENT,
    wrap: DWRITE_WORD_WRAPPING,
) {
    let fam = wide(family);
    let fmt = match dwrite.CreateTextFormat(
        PCWSTR(fam.as_ptr()),
        None,
        weight,
        DWRITE_FONT_STYLE_NORMAL,
        DWRITE_FONT_STRETCH_NORMAL,
        size,
        w!("ru-RU"),
    ) {
        Ok(f) => f,
        Err(_) => return,
    };
    let _ = fmt.SetTextAlignment(align);
    let _ = fmt.SetParagraphAlignment(valign);
    let _ = fmt.SetWordWrapping(wrap);
    let Some(b) = brush(rt, color) else { return };
    let w: Vec<u16> = OsStr::new(text).encode_wide().collect();
    rt.DrawText(
        &w,
        &fmt,
        &r,
        &b,
        D2D1_DRAW_TEXT_OPTIONS_CLIP,
        DWRITE_MEASURING_MODE_NATURAL,
    );
}

fn fit_width(r: D2D_RECT_F, dx: f32, dy: f32) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.left + dx,
        top: r.top + dy,
        right: r.right - dx,
        bottom: r.bottom - dy,
    }
}

fn inflate(r: D2D_RECT_F, d: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: r.left - d, top: r.top - d, right: r.right + d, bottom: r.bottom + d }
}

unsafe fn focus_ring(rt: &ID2D1HwndRenderTarget, theme: &Theme, r: D2D_RECT_F, radius: f32, accent_button: bool) {
    let color = if accent_button { theme.text } else { theme.accent };
    stroke_round(rt, inflate(r, 2.0), radius + 2.0, color, 1.6);
}

fn hotkey_tokens(hk: Hotkey) -> Vec<String> {
    hk.format().split('+').map(|s| s.to_string()).collect()
}

unsafe fn draw_keycaps(
    rt: &ID2D1HwndRenderTarget,
    dwrite: &IDWriteFactory,
    theme: &Theme,
    field: D2D_RECT_F,
    tokens: &[String],
) {
    let avail = field.right - field.left - 32.0;
    let gap_base = 7.0f32;
    let mut widths: Vec<f32> = tokens
        .iter()
        .map(|t| {
            let tw: f32 = t.chars().map(|c| if c.is_ascii() { 9.2 } else { 11.5 }).sum();
            (tw + 24.0).max(38.0)
        })
        .collect();
    let mut total: f32 = widths.iter().sum::<f32>() + gap_base * (tokens.len().saturating_sub(1)) as f32;
    let mut h = 34.0;
    let mut font = 15.0;
    let mut gap = gap_base;
    if total > avail && total > 0.0 {
        let k = (avail / total).max(0.68);
        for w in &mut widths {
            *w *= k;
        }
        gap *= k;
        h *= k.max(0.85);
        font *= k.max(0.82);
        total = widths.iter().sum::<f32>() + gap * (tokens.len().saturating_sub(1)) as f32;
    }
    let mut x = field.left + (field.right - field.left - total) / 2.0;
    let y = field.top + (field.bottom - field.top - h) / 2.0;
    for (token, w) in tokens.iter().zip(widths.iter()) {
        let r = d2rect(x, y, *w, h);
        fill_round(rt, r, 6.0, theme.key);
        stroke_round(rt, r, 6.0, theme.key_border, 1.0);
        draw_text(
            rt, dwrite, token, r, font, DWRITE_FONT_WEIGHT_SEMI_BOLD,
            theme.text, "Segoe UI Variable Text", DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_NO_WRAP,
        );
        x += *w + gap;
    }
}

fn mods_text(mods: u32) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if mods & hotkey::MOD_CONTROL != 0 { parts.push("Ctrl"); }
    if mods & hotkey::MOD_ALT != 0 { parts.push("Alt"); }
    if mods & hotkey::MOD_SHIFT != 0 { parts.push("Shift"); }
    if mods & hotkey::MOD_WIN != 0 { parts.push("Win"); }
    parts.join(" + ")
}

struct State {
    draft: Draft,
    focus: Id,
    hover: Id,
    capturing: bool,
    partial_mods: u32,
    hint: String,
    hint_error: bool,
    apply_error: Option<String>,
    applied: bool,
}

impl State {
    fn default_hint() -> String {
        "Кликните по полю или нажмите Enter, чтобы сменить сочетание.".into()
    }

    fn capture_hint() -> String {
        "Esc — отмена. Нужен хотя бы один модификатор: Ctrl, Alt, Shift или Win.".into()
    }

    fn clear_messages(&mut self) {
        self.apply_error = None;
        self.hint = Self::default_hint();
        self.hint_error = false;
    }
}

fn draw(rt: &ID2D1HwndRenderTarget, dwrite: &IDWriteFactory, th: &Theme, st: &State) {
    unsafe {
        let _ = rt.Clear(Some(&th.bg.d2d()));
        let display = "Segoe UI Variable Display";
        let body = "Segoe UI Variable Text";

        // Header
        draw_text(rt, dwrite, "Настройки", d2rect(28.0, 18.0, 504.0, 40.0), 30.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD, th.text, display, DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_NO_WRAP);
        draw_text(rt, dwrite, &format!("TinyType {VERSION} · офлайн-диктовка"), d2rect(30.0, 58.0, 500.0, 18.0), 13.0,
            DWRITE_FONT_WEIGHT_NORMAL, th.secondary, body, DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_NO_WRAP);

        // Card: hotkey
        let c1 = d2rect(28.0, 88.0, 504.0, 250.0);
        fill_round(rt, c1, 9.0, th.card);
        stroke_round(rt, c1, 9.0, th.card_border, 1.0);
        draw_text(rt, dwrite, "Горячая клавиша", d2rect(48.0, 102.0, 300.0, 28.0), 15.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD, th.text, body, DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_NO_WRAP);

        let reset_color = if st.focus == Id::Reset || st.hover == Id::Reset { th.accent_hover } else { th.accent };
        draw_text(rt, dwrite, "Сбросить", rect_of(Id::Reset), 13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD,
            reset_color, body, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            DWRITE_WORD_WRAPPING_NO_WRAP);
        if st.focus == Id::Reset {
            let r = d2rect(468.0, 127.0, 60.0, 2.0);
            fill_round(rt, r, 1.0, th.accent);
        }

        let field = rect_of(Id::Capture);
        let field_bg = if st.capturing || st.hover == Id::Capture || st.focus == Id::Capture {
            th.control_hover
        } else {
            th.control
        };
        fill_round(rt, field, 8.0, field_bg);
        let field_border = if st.capturing || st.focus == Id::Capture { th.accent } else { th.control_border };
        stroke_round(rt, field, 8.0, field_border, if st.capturing || st.focus == Id::Capture { 1.8 } else { 1.0 });

        if st.capturing {
            let mt = mods_text(st.partial_mods);
            if mt.is_empty() {
                draw_text(rt, dwrite, "Нажмите сочетание клавиш…", fit_width(field, 18.0, 0.0), 16.0,
                    DWRITE_FONT_WEIGHT_NORMAL, th.accent, body, DWRITE_TEXT_ALIGNMENT_LEADING,
                    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_NO_WRAP);
            } else {
                let mut tokens: Vec<String> = mt.split(" + ").map(|s| s.to_string()).collect();
                tokens.push("…".into());
                draw_keycaps(rt, dwrite, th, field, &tokens);
            }
        } else {
            draw_keycaps(rt, dwrite, th, field, &hotkey_tokens(st.draft.hotkey));
        }

        let (hint_text, hint_color) = if let Some(err) = &st.apply_error {
            (err.as_str(), th.error)
        } else if st.hint_error {
            (st.hint.as_str(), th.error)
        } else {
            (st.hint.as_str(), th.secondary)
        };
        if st.apply_error.is_some() {
            draw_text(rt, dwrite, hint_text, d2rect(48.0, 207.0, 464.0, 28.0), 11.5,
                DWRITE_FONT_WEIGHT_NORMAL, hint_color, body, DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_WORD_WRAPPING_WRAP);
        } else {
            draw_text(rt, dwrite, hint_text, d2rect(48.0, 210.0, 464.0, 18.0), 12.0,
                DWRITE_FONT_WEIGHT_NORMAL, hint_color, body, DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_NO_WRAP);
        }

        // Mode tiles
        for (id, code, title, desc) in [
            (Id::ModeToggle, "toggle", "По нажатию", "Нажмите — начало и остановка"),
            (Id::ModeHold, "hold", "По удержанию", "Держите, пока говорите"),
        ] {
            let r = rect_of(id);
            let selected = st.draft.mode == code;
            let hovered = st.hover == id;
            let bg = if selected { th.accent_soft } else if hovered { th.control_hover } else { th.control };
            fill_round(rt, r, 8.0, bg);
            if selected {
                stroke_round(rt, r, 8.0, th.accent, 1.6);
            } else if hovered {
                stroke_round(rt, r, 8.0, th.control_border, 1.0);
            }
            let cx = r.left + 25.0;
            let cy = r.top + 27.0;
            if selected {
                stroke_circle(rt, cx, cy, 8.5, th.accent, 1.8);
                fill_circle(rt, cx, cy, 4.2, th.accent);
            } else {
                stroke_circle(rt, cx, cy, 8.5, th.secondary, 1.4);
            }
            draw_text(rt, dwrite, title, d2rect(r.left + 46.0, r.top + 12.0, r.right - r.left - 56.0, 22.0), 14.0,
                DWRITE_FONT_WEIGHT_SEMI_BOLD, th.text, body, DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_NO_WRAP);
            draw_text(rt, dwrite, desc, d2rect(r.left + 46.0, r.top + 36.0, r.right - r.left - 52.0, 20.0), 11.0,
                DWRITE_FONT_WEIGHT_NORMAL, th.secondary, body, DWRITE_TEXT_ALIGNMENT_LEADING,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_NO_WRAP);
            if st.focus == id {
                focus_ring(rt, th, r, 8.0, false);
            }
        }

        // Card: language
        let c2 = d2rect(28.0, 352.0, 504.0, 116.0);
        fill_round(rt, c2, 9.0, th.card);
        stroke_round(rt, c2, 9.0, th.card_border, 1.0);
        draw_text(rt, dwrite, "Язык распознавания", d2rect(48.0, 366.0, 400.0, 24.0), 15.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD, th.text, body, DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_NO_WRAP);

        for (id, code, label) in [
            (Id::LangRu, "ru", "Русский"),
            (Id::LangEn, "en", "English"),
            (Id::LangUk, "uk", "Українська"),
            (Id::LangAuto, "auto", "Авто"),
        ] {
            let r = rect_of(id);
            let selected = st.draft.language == code;
            let hovered = st.hover == id;
            let bg = if selected { th.accent } else if hovered { th.control_hover } else { th.control };
            fill_round(rt, r, 7.0, bg);
            if !selected && hovered {
                stroke_round(rt, r, 7.0, th.control_border, 1.0);
            }
            let (color, weight) = if selected {
                (th.on_accent, DWRITE_FONT_WEIGHT_SEMI_BOLD)
            } else {
                (th.text, DWRITE_FONT_WEIGHT_NORMAL)
            };
            draw_text(rt, dwrite, label, r, 13.0, weight, color, body, DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_NO_WRAP);
            if st.focus == id {
                focus_ring(rt, th, r, 7.0, selected);
            }
        }

        // Card: trailing space
        let c3 = d2rect(28.0, 482.0, 504.0, 66.0);
        fill_round(rt, c3, 9.0, th.card);
        stroke_round(rt, c3, 9.0, th.card_border, 1.0);
        let space_row = rect_of(Id::Space);
        let space_hovered = st.hover == Id::Space;
        if space_hovered || st.focus == Id::Space {
            fill_round(rt, space_row, 8.0,
                if space_hovered { th.control_hover } else { th.control });
        }
        draw_text(rt, dwrite, "Пробел в конце фразы", d2rect(48.0, 492.0, 340.0, 22.0), 14.0,
            DWRITE_FONT_WEIGHT_SEMI_BOLD, th.text, body, DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_NO_WRAP);
        draw_text(rt, dwrite, "Чтобы следующие фразы не сливались", d2rect(48.0, 513.0, 360.0, 18.0), 11.5,
            DWRITE_FONT_WEIGHT_NORMAL, th.secondary, body, DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_NO_WRAP);
        let track = d2rect(468.0, 502.0, 44.0, 24.0);
        let space_on = st.draft.trailing_space;
        let track_color = if space_on {
            if space_hovered { th.accent_hover } else { th.accent }
        } else {
            th.control
        };
        fill_round(rt, track, 12.0, track_color);
        if !space_on {
            stroke_round(rt, track, 12.0, th.control_border, 1.0);
        }
        let knob_x = if space_on { 500.0 } else { 480.0 };
        fill_circle(rt, knob_x, 514.0, 9.0,
            if space_on { th.on_accent } else { th.text });
        if st.focus == Id::Space {
            focus_ring(rt, th, space_row, 8.0, false);
        }

        // Footer
        draw_text(rt, dwrite, &format!("Версия {VERSION}"), d2rect(28.0, 574.0, 220.0, 20.0), 12.0,
            DWRITE_FONT_WEIGHT_NORMAL, th.secondary, body, DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_WORD_WRAPPING_NO_WRAP);

        for (id, label, primary) in [(Id::Cancel, "Отмена", false), (Id::Save, "Сохранить", true)] {
            let r = rect_of(id);
            let hovered = st.hover == id;
            let (bg, border, color) = if primary {
                (if hovered { th.accent_hover } else { th.accent }, None, th.on_accent)
            } else {
                (
                    if hovered { th.control_hover } else { th.control },
                    Some(th.control_border),
                    th.text,
                )
            };
            fill_round(rt, r, 6.0, bg);
            if let Some(b) = border {
                stroke_round(rt, r, 6.0, b, 1.0);
            }
            draw_text(rt, dwrite, label, r, 13.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, color, body,
                DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                DWRITE_WORD_WRAPPING_NO_WRAP);
            if st.focus == id {
                focus_ring(rt, th, r, 6.0, primary);
            }
        }
    }
}

// ---------- window state and logic ----------

struct Ctx {
    state: State,
    gfx: Option<Gfx>,
    apply: Box<dyn Fn(&Draft) -> Result<(), String>>,
    dpi: f32,
    tracking_mouse: bool,
}

impl Ctx {
    fn hit(&self, client_x: f32, client_y: f32) -> Id {
        let scale = 96.0 / self.dpi;
        hit_test(client_x * scale, client_y * scale)
    }

    fn start_capture(&mut self, hwnd: HWND) {
        if self.state.capturing {
            return;
        }
        match hotkey::start_capture_hook(hwnd) {
            Ok(()) => {
                self.state.capturing = true;
                self.state.partial_mods = 0;
                self.state.hint = State::capture_hint();
                self.state.hint_error = false;
                self.state.apply_error = None;
                self.state.focus = Id::Capture;
                self.state.hover = Id::None;
                invalidate(hwnd);
            }
            Err(e) => {
                self.state.hint = format!("Не удалось начать захват сочетания: {e}");
                self.state.hint_error = true;
                self.state.apply_error = None;
                invalidate(hwnd);
            }
        }
    }

    fn cancel_capture(&mut self, restore_hint: bool) {
        if self.state.capturing {
            hotkey::stop_capture_hook();
            self.state.capturing = false;
            self.state.partial_mods = 0;
            if restore_hint {
                self.state.hint = State::default_hint();
                self.state.hint_error = false;
            }
        }
    }

    fn on_capture_message(&mut self, hwnd: HWND, vk: u32, mods: u32) {
        if !self.state.capturing {
            return;
        }
        if vk == 0 {
            self.state.partial_mods = mods;
            invalidate(hwnd);
            return;
        }
        if vk == VK_ESCAPE.0 as u32 && mods == 0 {
            self.cancel_capture(false);
            self.state.hint = "Изменение сочетания отменено.".into();
            self.state.hint_error = false;
            invalidate(hwnd);
            return;
        }
        if mods == 0 {
            self.state.hint = "Нужен хотя бы один модификатор: Ctrl, Alt, Shift или Win.".into();
            self.state.hint_error = true;
            self.state.partial_mods = 0;
            invalidate(hwnd);
            return;
        }
        hotkey::stop_capture_hook();
        self.state.capturing = false;
        self.state.partial_mods = 0;
        self.state.draft.hotkey = Hotkey { mods, vk };
        self.state.hint = "Нажмите «Сохранить», чтобы применить сочетание.".into();
        self.state.hint_error = false;
        self.state.apply_error = None;
        invalidate(hwnd);
    }

    fn activate(&mut self, hwnd: HWND, id: Id) {
        match id {
            Id::None => {}
            Id::Capture => {
                self.state.focus = Id::Capture;
                self.start_capture(hwnd);
            }
            Id::ModeToggle | Id::ModeHold => {
                self.state.focus = id;
                let mode = if id == Id::ModeHold { "hold" } else { "toggle" };
                if self.state.draft.mode != mode {
                    self.state.draft.mode = mode.into();
                    self.state.clear_messages();
                }
                invalidate(hwnd);
            }
            Id::LangRu | Id::LangEn | Id::LangUk | Id::LangAuto => {
                self.state.focus = id;
                if let Some(code) = lang_code(id) {
                    if self.state.draft.language != code {
                        self.state.draft.language = code.into();
                        self.state.clear_messages();
                    }
                }
                invalidate(hwnd);
            }
            Id::Space => {
                self.state.focus = Id::Space;
                self.state.draft.trailing_space = !self.state.draft.trailing_space;
                let _ = self.cancel_capture(false);
                self.state.clear_messages();
                invalidate(hwnd);
            }
            Id::Reset => {
                self.cancel_capture(false);
                self.state.draft.hotkey = Hotkey::DEFAULT;
                self.state.hint = "Сочетание сброшено на Ctrl+Alt+Space.".into();
                self.state.hint_error = false;
                self.state.apply_error = None;
                self.state.focus = Id::Reset;
                invalidate(hwnd);
            }
            Id::Cancel => {
                let _ = unsafe { DestroyWindow(hwnd) };
            }
            Id::Save => {
                let draft = self.state.draft.clone();
                match (self.apply)(&draft) {
                    Ok(()) => {
                        self.state.applied = true;
                        let _ = unsafe { DestroyWindow(hwnd) };
                    }
                    Err(e) => {
                        self.state.apply_error = Some(e);
                        self.state.focus = Id::Save;
                        self.state.hover = Id::None;
                        invalidate(hwnd);
                    }
                }
            }
        }
    }

    fn cycle_focus(&mut self, hwnd: HWND, forward: bool) {
        let pos = FOCUS_ORDER.iter().position(|&x| x == self.state.focus).unwrap_or(0);
        let n = FOCUS_ORDER.len();
        self.state.focus = if forward {
            FOCUS_ORDER[(pos + 1) % n]
        } else {
            FOCUS_ORDER[(pos + n - 1) % n]
        };
        self.state.hover = Id::None;
        invalidate(hwnd);
    }

    fn on_key(&mut self, hwnd: HWND, vk: u32, shift: bool) {
        if self.state.capturing {
            return;
        }
        match vk {
            v if v == VK_TAB.0 as u32 => self.cycle_focus(hwnd, !shift),
            v if v == VK_RETURN.0 as u32 || v == VK_SPACE.0 as u32 => {
                self.activate(hwnd, self.state.focus);
            }
            v if v == VK_LEFT.0 as u32 || v == VK_RIGHT.0 as u32 => {
                let forward = v == VK_RIGHT.0 as u32;
                match self.state.focus {
                    Id::ModeToggle | Id::ModeHold => {
                        let next = if self.state.focus == Id::ModeToggle { Id::ModeHold } else { Id::ModeToggle };
                        self.activate(hwnd, next);
                    }
                    Id::LangRu | Id::LangEn | Id::LangUk | Id::LangAuto => {
                        let idx = [Id::LangRu, Id::LangEn, Id::LangUk, Id::LangAuto]
                            .iter()
                            .position(|&x| x == self.state.focus)
                            .unwrap_or(0);
                        let n = 4;
                        let next_idx = if forward { (idx + 1) % n } else { (idx + n - 1) % n };
                        let next = [Id::LangRu, Id::LangEn, Id::LangUk, Id::LangAuto][next_idx];
                        self.activate(hwnd, next);
                    }
                    _ => {}
                }
            }
            v if v == VK_UP.0 as u32 || v == VK_DOWN.0 as u32 => {
                match self.state.focus {
                    Id::ModeToggle | Id::ModeHold => {
                        let next = if self.state.focus == Id::ModeToggle { Id::ModeHold } else { Id::ModeToggle };
                        self.activate(hwnd, next);
                    }
                    _ => {}
                }
            }
            v if v == VK_ESCAPE.0 as u32 => {
                let _ = unsafe { DestroyWindow(hwnd) };
            }
            _ => {}
        }
    }

    fn on_mouse_move(&mut self, hwnd: HWND, x: f32, y: f32) {
        let id = self.hit(x, y);
        if id != self.state.hover {
            self.state.hover = id;
            invalidate(hwnd);
        }
        if !self.tracking_mouse {
            self.tracking_mouse = true;
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn invalidate(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(hwnd, None, false);
    }
}

unsafe fn ctx_from(hwnd: HWND) -> Option<&'static mut Ctx> {
    let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Ctx;
    raw.as_mut()
}

fn ensure_gfx(ctx: &mut Ctx, hwnd: HWND) {
    if ctx.gfx.is_none() {
        let theme = load_theme();
        ctx.gfx = unsafe { Gfx::new(hwnd, ctx.dpi, theme) };
        if ctx.gfx.is_some() {
            unsafe { apply_dwm(hwnd, &theme) };
        }
    }
}

unsafe extern "system" fn settings_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let cs = &*(lparam.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            if let Some(ctx) = ctx_from(hwnd) {
                ensure_gfx(ctx, hwnd);
                let Ctx { state, gfx, .. } = ctx;
                if let Some(g) = gfx.as_mut() {
                    let _ = g.target.BeginDraw();
                    draw(&g.target, &g.dwrite, &g.theme, state);
                    if g.target.EndDraw(None, None).is_err() {
                        *gfx = None;
                    }
                }
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_SIZE => {
            if let Some(ctx) = ctx_from(hwnd) {
                let w = (lparam.0 & 0xffff) as u32;
                let h = ((lparam.0 >> 16) & 0xffff) as u32;
                if let Some(g) = ctx.gfx.as_mut() {
                    g.resize(w, h);
                }
                invalidate(hwnd);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            if let Some(ctx) = ctx_from(hwnd) {
                ctx.dpi = (wparam.0 & 0xffff) as f32;
                if let Some(g) = ctx.gfx.as_mut() {
                    g.set_dpi(ctx.dpi);
                    g.theme = load_theme();
                    apply_dwm(hwnd, &g.theme);
                }
                let suggested = &*(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    HWND::default(),
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                invalidate(hwnd);
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            if let Some(ctx) = ctx_from(hwnd) {
                let theme = load_theme();
                if let Some(g) = ctx.gfx.as_mut() {
                    g.theme = theme;
                }
                apply_dwm(hwnd, &theme);
                invalidate(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if let Some(ctx) = ctx_from(hwnd) {
                let x = (lparam.0 & 0xffff) as i16 as f32;
                let y = ((lparam.0 >> 16) & 0xffff) as i16 as f32;
                ctx.on_mouse_move(hwnd, x, y);
            }
            LRESULT(0)
        }
        0x02A3 => { // WM_MOUSELEAVE
            if let Some(ctx) = ctx_from(hwnd) {
                ctx.tracking_mouse = false;
                if ctx.state.hover != Id::None {
                    ctx.state.hover = Id::None;
                    invalidate(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            if (lparam.0 & 0xffff) as u32 == HTCLIENT {
                if let Some(ctx) = ctx_from(hwnd) {
                    let mut pt = windows::Win32::Foundation::POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let _ = ScreenToClient(hwnd, &mut pt);
                    if ctx.hit(pt.x as f32, pt.y as f32) != Id::None {
                        if let Ok(cur) = LoadCursorW(HINSTANCE::default(), IDC_HAND) {
                            let _ = SetCursor(cur);
                        }
                        return LRESULT(1);
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_LBUTTONDOWN => {
            if let Some(ctx) = ctx_from(hwnd) {
                let x = (lparam.0 & 0xffff) as i16 as f32;
                let y = ((lparam.0 >> 16) & 0xffff) as i16 as f32;
                let id = ctx.hit(x, y);
                if ctx.state.capturing && id != Id::Capture {
                    ctx.cancel_capture(true);
                }
                if id != Id::None {
                    ctx.activate(hwnd, id);
                } else {
                    ctx.state.focus = Id::None;
                    invalidate(hwnd);
                }
            }
            LRESULT(0)
        }
        v if v == hotkey::WM_CAPTURE_KEY => {
            if let Some(ctx) = ctx_from(hwnd) {
                ctx.on_capture_message(hwnd, wparam.0 as u32, lparam.0 as u32);
            }
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            if let Some(ctx) = ctx_from(hwnd) {
                let vk = wparam.0 as u32;
                let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                ctx.on_key(hwnd, vk, shift);
                if ctx.state.capturing || matches!(vk, 0x09 | 0x0D | 0x20 | 0x1B | 0x25..=0x28) {
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xffff) as u32 == WA_INACTIVE {
                if let Some(ctx) = ctx_from(hwnd) {
                    if ctx.state.capturing {
                        ctx.cancel_capture(true);
                        invalidate(hwnd);
                    }
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            hotkey::stop_capture_hook();
            ACTIVE_HWND.store(0, std::sync::atomic::Ordering::SeqCst);
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

static ACTIVE_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Brings the already open settings window to the foreground.
pub fn activate() {
    let raw = ACTIVE_HWND.load(std::sync::atomic::Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let hwnd = HWND(raw as *mut core::ffi::c_void);
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

/// Shows the modal settings window. `apply` is called on Save; if it returns an
/// error, the message is shown inside the window and the window stays open.
/// Returns Some(draft) after a successful Save, None when cancelled.
pub fn show<F>(owner: HWND, hinst: windows::Win32::Foundation::HINSTANCE, initial: Draft, apply: F) -> Option<Draft>
where
    F: Fn(&Draft) -> Result<(), String> + 'static,
{
    unsafe {
        let co = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let cls = wide("TinyTypeSettings");
        let icon = GetClassLongPtrW(owner, GCLP_HICON) as isize;
        let wc = WNDCLASSW {
            style: WNDCLASS_STYLES(0),
            lpfnWndProc: Some(settings_proc),
            hInstance: hinst,
            hIcon: HICON(icon as *mut core::ffi::c_void),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let dpi = GetDpiForSystem() as f32;
        let mut rc = RECT { left: 0, top: 0, right: (WIN_W * dpi / 96.0).round() as i32, bottom: (WIN_H * dpi / 96.0).round() as i32 };
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
        let _ = AdjustWindowRectExForDpi(&mut rc, style, false, WINDOW_EX_STYLE(0), dpi as u32);
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;

        let mut pt = windows::Win32::Foundation::POINT::default();
        let _ = GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let work = if GetMonitorInfoW(mon, &mut mi).as_bool() {
            mi.rcWork
        } else {
            RECT { left: 0, top: 0, right: GetSystemMetrics(SM_CXSCREEN), bottom: GetSystemMetrics(SM_CYSCREEN) }
        };
        let x = work.left + ((work.right - work.left) - w) / 2;
        let y = work.top + ((work.bottom - work.top) - h) / 2;

        let hint = State::default_hint();
        let mut ctx = Box::new(Ctx {
            state: State {
                draft: initial,
                focus: Id::Capture,
                hover: Id::None,
                capturing: false,
                partial_mods: 0,
                hint,
                hint_error: false,
                apply_error: None,
                applied: false,
            },
            gfx: None,
            apply: Box::new(apply),
            dpi,
            tracking_mouse: false,
        });

        let title = wide("Настройки TinyType");
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            style,
            x, y, w, h,
            owner,
            HMENU::default(),
            hinst,
            Some(&mut *ctx as *mut Ctx as *const core::ffi::c_void),
        )
        .unwrap_or_default();
        if hwnd.0.is_null() {
            drop(ctx);
            if co.is_ok() { CoUninitialize(); }
            return None;
        }
        ACTIVE_HWND.store(hwnd.0 as isize, std::sync::atomic::Ordering::SeqCst);
        let theme = load_theme();
        apply_dwm(hwnd, &theme);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(hwnd);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let applied = ctx.state.applied;
        let draft = ctx.state.draft.clone();
        drop(ctx);
        if co.is_ok() {
            CoUninitialize();
        }
        applied.then_some(draft)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_testing_covers_capture_and_buttons() {
        assert_eq!(hit_test(50.0, 140.0), Id::Capture);
        assert_eq!(hit_test(300.0, 250.0), Id::ModeHold);
        assert_eq!(hit_test(60.0, 400.0), Id::LangRu);
        assert_eq!(hit_test(470.0, 514.0), Id::Space);
        assert_eq!(hit_test(450.0, 580.0), Id::Save);
        assert_eq!(hit_test(10.0, 10.0), Id::None);
    }

    fn lang_id(code: &str) -> Id {
        match code {
            "en" => Id::LangEn,
            "uk" => Id::LangUk,
            "auto" => Id::LangAuto,
            _ => Id::LangRu,
        }
    }

    #[test]
    fn language_mapping_roundtrip() {
        for code in ["ru", "en", "uk", "auto"] {
            assert_eq!(lang_code(lang_id(code)), Some(code));
        }
    }
}
