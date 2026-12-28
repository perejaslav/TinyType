#![allow(clippy::upper_case_acronyms)]
// Release EXE is a Windows GUI binary: no console window on launch.
// CLI modes explicitly attach to the parent console.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod hotkey;
mod resample;

use config::{models_dir, normalize_mode, Config};
use hotkey::Hotkey;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use tinyasr::{Models, Transcription};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Console::{AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const TIMER_ID: usize = 1;
const WM_TRAY: u32 = WM_APP + 1;
const PACK: &str = "en-ru-uk";
const HF_BASE: &str = "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models";

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

// ---------- shared state ----------

#[derive(Clone, Debug, PartialEq)]
enum Phase {
    Loading,
    Idle,
    Listening,
    Transcribing,
    Error(String),
}

#[derive(Clone)]
struct SharedState {
    phase: Phase,
    result_text: String,
    result_at: Option<Instant>,
    language: String,
    hold_mode: bool,
    overlay_text: String,
    overlay_color: u32, // 0x00BBGGRR
    overlay_visible: bool,
}

impl SharedState {
    fn new(language: &str, hold_mode: bool) -> Self {
        Self {
            phase: Phase::Loading,
            result_text: String::new(),
            result_at: None,
            language: language.to_string(),
            hold_mode,
            overlay_text: String::new(),
            overlay_color: 0,
            overlay_visible: false,
        }
    }
}

static STATE: OnceLock<Arc<Mutex<SharedState>>> = OnceLock::new();
static OVERLAY_HWND: OnceLock<isize> = OnceLock::new();
/// True while a hold-to-talk press started a recording that its release should stop.
static HOLD_ACTIVE: AtomicBool = AtomicBool::new(false);

fn state() -> Arc<Mutex<SharedState>> {
    STATE.get().expect("state initialized").clone()
}

const COL_GREEN: u32 = 0x0065C55A; // #5AC565 in BGR
const COL_AMBER: u32 = 0x0028B4F5; // #F5B428
const COL_RED: u32 = 0x004646F0;   // #F04646
const COL_BG: u32 = 0x00211E1A;    // #1A1E21

// ---------- worker ----------

enum Cmd {
    Start,
    Stop,
    SetLanguage(String, Config),
    Quit,
}

fn set_phase(shared: &Arc<Mutex<SharedState>>, p: Phase) {
    shared.lock().unwrap().phase = p;
}

fn set_error(shared: &Arc<Mutex<SharedState>>, msg: impl Into<String>) {
    shared.lock().unwrap().phase = Phase::Error(msg.into());
}

fn models_dir_for_cli(arg: Option<String>) -> PathBuf {
    arg.map(PathBuf::from).unwrap_or_else(models_dir)
}

fn thread_count(configured: u32) -> usize {
    if configured == 0 {
        thread::available_parallelism().map(|n| n.get().min(4)).unwrap_or(4)
    } else {
        (configured as usize).clamp(1, 128)
    }
}

fn ensure_models(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("Не удалось создать папку моделей: {e}"))?;
    let files = [
        (format!("{PACK}.tzf"), format!("{PACK}.tzf.gz"), true),
        ("silero_vad.onnx".to_string(), "silero_vad.onnx.gz".to_string(), true),
        ("tinylid.bin".to_string(), "tinylid.bin.gz".to_string(), false),
    ];
    for (name, gz, required) in files {
        let dest = dir.join(&name);
        if dest.exists() && std::fs::metadata(&dest).map(|m| m.len() > 1000).unwrap_or(false) {
            continue;
        }
        // download from Hugging Face directly into the portable models folder
        let url = format!("{HF_BASE}/{gz}");
        let res = (|| -> Result<(), String> {
            let resp = ureq::get(&url).timeout(Duration::from_secs(60)).call().map_err(|e| e.to_string())?;
            let reader = resp.into_reader();
            let part = dest.with_extension("part");
            let mut out = std::fs::File::create(&part).map_err(|e| e.to_string())?;
            if gz.ends_with(".gz") {
                let mut dec = flate2::read::GzDecoder::new(reader);
                std::io::copy(&mut dec, &mut out).map_err(|e| e.to_string())?;
            } else {
                let mut r = reader;
                std::io::copy(&mut r, &mut out).map_err(|e| e.to_string())?;
            }
            drop(out);
            std::fs::rename(&part, &dest).map_err(|e| e.to_string())?;
            Ok(())
        })();
        if let Err(e) = res {
            if required {
                return Err(format!("Не удалось скачать {name}: {e}"));
            }
        }
    }
    Ok(())
}

fn transcribe_pcm(models: &Models, lid: Option<&tinyasr::lid::Model>, pcm: &[f32], lang: &str, words: &[String]) -> Result<(String, String), String> {
    let langs = models.langs();
    let recognize = if lang == "auto" {
        let mut picked: Option<String> = None;
        if let Some(l) = lid {
            let allowed: Vec<&str> = ["en", "ru", "uk"].iter().copied().filter(|c| langs.iter().any(|x| x.eq_ignore_ascii_case(c))).collect();
            if let Some((code, _p)) = l.detect(pcm, &allowed) { picked = Some(code); }
        }
        picked.unwrap_or_else(|| {
            langs.iter().find(|l| l.eq_ignore_ascii_case("ru")).map(|s| s.to_string()).unwrap_or_else(|| langs[0].to_string())
        })
    } else {
        lang.to_string()
    };
    let mut tr = Transcription::new(models, &recognize, tinyasr::DEFAULT_BEAM)?;
    if !words.is_empty() {
        let phrases: Vec<&str> = words.iter().map(|s| s.as_str()).filter(|s| !s.trim().is_empty()).collect();
        if !phrases.is_empty() { tr.set_context_phrases(&phrases, 0.0); }
    }
    tr.push(pcm);
    tr.finish();
    let mut text = String::new();
    for piece in tr {
        for w in piece {
            if text.is_empty() || w.join { text.push_str(&w.text); } else { text.push(' '); text.push_str(&w.text); }
        }
    }
    Ok((text, recognize))
}

fn worker_main(rx: mpsc::Receiver<Cmd>, shared: Arc<Mutex<SharedState>>, cfg: Config) {
    let dir = models_dir();
    set_phase(&shared, Phase::Loading);
    {
        let mut st = shared.lock().unwrap();
        st.language = cfg.language.clone();
        st.hold_mode = normalize_mode(&cfg.mode) == "hold";
    }

    if let Err(e) = ensure_models(&dir) {
        set_error(&shared, e);
        // Keep the worker alive so the tray menu still responds; retry on next Start.
    } else {
        set_phase(&shared, Phase::Idle);
    }

    let asr_path = dir.join(format!("{PACK}.tzf"));
    let vad_path = dir.join("silero_vad.onnx");
    let lid_path = dir.join("tinylid.bin");

    let mut models: Option<Models> = None;
    let mut lid: Option<tinyasr::lid::Model> = None;
    let mut lang = cfg.language.clone();
    let mut words = cfg.custom_words.clone();
    let mut paste = cfg.paste;
    let mut beeps = cfg.play_beeps;

    let worker_threads = thread_count(cfg.threads);
    let load_models = |models: &mut Option<Models>, lid: &mut Option<tinyasr::lid::Model>| -> Result<(), String> {
        if models.is_some() { return Ok(()); }
        let mut m = Models::load_file(&asr_path, &vad_path).map_err(|e| format!("Не удалось загрузить модель: {e}"))?;
        m.set_threads(worker_threads);
        *models = Some(m);
        if lid_path.exists() {
            if let Ok(l) = tinyasr::lid::Model::from_file(&lid_path) {
                *lid = Some(l);
            }
        }
        Ok(())
    };

    loop {
        let cmd = match rx.recv() {
            Ok(c) => c,
            Err(_) => break,
        };
        match cmd {
            Cmd::Quit => break,
            Cmd::SetLanguage(l, c) => {
                lang = l.clone();
                words = c.custom_words.clone();
                paste = c.paste;
                beeps = c.play_beeps;
                let mut st = shared.lock().unwrap();
                st.language = l;
                st.hold_mode = normalize_mode(&c.mode) == "hold";
            }
            Cmd::Stop => { /* not recording */ }
            Cmd::Start => {
                if models.is_none() {
                    set_phase(&shared, Phase::Loading);
                    if let Err(e) = ensure_models(&dir) {
                        set_error(&shared, e);
                        continue;
                    }
                    if let Err(e) = load_models(&mut models, &mut lid) {
                        set_error(&shared, e);
                        continue;
                    }
                }

                // --- record ---
                let samples: Arc<Mutex<Vec<f32>>> = Arc::new(Mutex::new(Vec::new()));
                let rec_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
                let sr_holder: Arc<Mutex<u32>> = Arc::new(Mutex::new(0));
                let stream = match start_capture(samples.clone(), rec_err.clone(), sr_holder.clone()) {
                    Ok(s) => s,
                    Err(e) => { set_error(&shared, e); continue; }
                };
                let _ = beeps;
                {
                    let mut st = shared.lock().unwrap();
                    st.phase = Phase::Listening;
                    st.result_text.clear();
                    st.result_at = None;
                }
                let started = Instant::now();
                loop {
                    match rx.recv_timeout(Duration::from_millis(40)) {
                        Ok(Cmd::Stop) => { break; }
                        Ok(Cmd::Start) => { /* ignore double start */ }
                        Ok(Cmd::SetLanguage(l, c)) => {
                            lang = l.clone(); words = c.custom_words.clone(); paste = c.paste; beeps = c.play_beeps;
                            let mut st = shared.lock().unwrap();
                            st.language = l;
                            st.hold_mode = normalize_mode(&c.mode) == "hold";
                        }
                        Ok(Cmd::Quit) => { drop(stream); return; }
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if started.elapsed() > Duration::from_secs(180) { break; }
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => { drop(stream); return; }
                    }
                }
                drop(stream);
                let _ = beeps;

                let raw = std::mem::take(&mut *samples.lock().unwrap());
                let sr = *sr_holder.lock().unwrap();
                let capture_err = rec_err.lock().unwrap().clone();
                if let Some(e) = capture_err {
                    if raw.is_empty() { set_error(&shared, format!("Микрофон: {e}")); continue; }
                }
                if raw.is_empty() {
                    set_error(&shared, "Микрофон не записал звук");
                    continue;
                }
                set_phase(&shared, Phase::Transcribing);
                let pcm = resample::to_16k(&raw, if sr == 0 { 16_000 } else { sr });
                let models_ref = models.as_ref().unwrap();
                match transcribe_pcm(models_ref, lid.as_ref(), &pcm, &lang, &words) {
                    Ok((text, used_lang)) => {
                        let shown = text.trim().to_string();
                        if !shown.is_empty() && paste {
                            if let Err(e) = paste_text(&shown) {
                                set_error(&shared, format!("Вставка: {e}"));
                                continue;
                            }
                        }
                        let mut st = shared.lock().unwrap();
                        st.phase = Phase::Idle;
                        st.result_text = if shown.is_empty() { format!("Ничего не распознано ({used_lang})") } else { shown };
                        st.result_at = Some(Instant::now());
                    }
                    Err(e) => set_error(&shared, e),
                }
            }
        }
    }
}

fn start_capture(samples: Arc<Mutex<Vec<f32>>>, err_slot: Arc<Mutex<Option<String>>>, sr_holder: Arc<Mutex<u32>>) -> Result<cpal::Stream, String> {
    let host = cpal::default_host();
    let device = host.default_input_device().ok_or_else(|| "Не найден микрофон".to_string())?;
    let supported = device.default_input_config().map_err(|e| format!("{e}"))?;
    let sample_format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let channels = config.channels as usize;
    *sr_holder.lock().unwrap() = config.sample_rate.0;

    let mk_err = || {
        let slot = err_slot.clone();
        move |e: cpal::StreamError| {
            if let Ok(mut s) = slot.lock() { if s.is_none() { *s = Some(e.to_string()); } }
        }
    };

    let stream_res = match sample_format {
        cpal::SampleFormat::F32 => {
            let buf = samples.clone();
            device.build_input_stream(&config, move |data: &[f32], _| {
                let mut v = buf.lock().unwrap();
                for frame in data.chunks(channels.max(1)) { v.push(frame.iter().sum::<f32>() / channels.max(1) as f32); }
            }, mk_err(), None)
        }
        cpal::SampleFormat::I16 => {
            let buf = samples.clone();
            device.build_input_stream(&config, move |data: &[i16], _| {
                let mut v = buf.lock().unwrap();
                for frame in data.chunks(channels.max(1)) {
                    let s: i32 = frame.iter().map(|&x| x as i32).sum();
                    v.push((s as f32 / channels.max(1) as f32) / 32768.0);
                }
            }, mk_err(), None)
        }
        cpal::SampleFormat::U16 => {
            let buf = samples.clone();
            device.build_input_stream(&config, move |data: &[u16], _| {
                let mut v = buf.lock().unwrap();
                for frame in data.chunks(channels.max(1)) {
                    let s: i32 = frame.iter().map(|&x| x as i32 - 32768).sum();
                    v.push((s as f32 / channels.max(1) as f32) / 32768.0);
                }
            }, mk_err(), None)
        }
        other => return Err(format!("Формат микрофона не поддерживается: {other:?}")),
    };
    let stream = stream_res.map_err(|e| format!("{e}"))?;
    stream.play().map_err(|e| format!("{e}"))?;
    Ok(stream)
}

// ---------- paste ----------

fn clipboard_set(text: &str) -> Result<(), String> {
    unsafe {
        if OpenClipboard(HWND::default()).is_err() { return Err("буфер обмена занят".into()); }
        let _ = EmptyClipboard();
        let w = wide(text);
        let bytes = w.len() * std::mem::size_of::<u16>();
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes).map_err(|e| e.to_string())?;
        let p = GlobalLock(h) as *mut u16;
        if p.is_null() { return Err("GlobalLock failed".into()); }
        std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
        let _ = GlobalUnlock(h);
        if SetClipboardData(13u32, windows::Win32::Foundation::HANDLE(h.0)).is_err() {
            let _ = CloseClipboard();
            return Err("SetClipboardData failed".into());
        }
        let _ = CloseClipboard();
    }
    Ok(())
}

fn send_ctrl_v() {
    unsafe {
        let send = |vk: VIRTUAL_KEY, up: bool| {
            let mut inp: INPUT = std::mem::zeroed();
            inp.r#type = INPUT_KEYBOARD;
            inp.Anonymous.ki = KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0,
                dwExtraInfo: 0,
            };
            let _ = SendInput(&[inp], std::mem::size_of::<INPUT>() as i32);
        };
        send(VK_CONTROL, false);
        send(VK_V, false);
        send(VK_V, true);
        send(VK_CONTROL, true);
    }
}

fn paste_text(text: &str) -> Result<(), String> {
    clipboard_set(text)?;
    thread::sleep(Duration::from_millis(60));
    send_ctrl_v();
    Ok(())
}

// ---------- overlay ----------

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let (text, color) = {
                let s = state();
                let st = s.lock().unwrap();
                (st.overlay_text.clone(), st.overlay_color)
            };
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let bg = CreateSolidBrush(COLORREF(COL_BG));
            FillRect(hdc, &rc, bg);
            let _ = DeleteObject(bg);

            // colored dot
            let dot = CreateSolidBrush(COLORREF(color));
            let old_brush = SelectObject(hdc, dot);
            let _ = Ellipse(hdc, 18, (rc.bottom - 10) / 2, 28, (rc.bottom - 10) / 2 + 10);
            SelectObject(hdc, old_brush);
            let _ = DeleteObject(dot);

            let face = wide("Segoe UI");
            let font = CreateFontW(-18, 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0, DEFAULT_CHARSET.0 as u32, OUT_DEFAULT_PRECIS.0 as u32, CLIP_DEFAULT_PRECIS.0 as u32, CLEARTYPE_QUALITY.0 as u32, (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32, PCWSTR(face.as_ptr()));
            let old_font = SelectObject(hdc, font);
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, COLORREF(0x00F2F2F2));
            let mut wtext = wide(&text);
            let mut trc = RECT { left: 40, top: 0, right: rc.right - 16, bottom: rc.bottom };
            DrawTextW(hdc, &mut wtext, &mut trc, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX);
            SelectObject(hdc, old_font);
            let _ = DeleteObject(font);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn create_overlay(hinst: HINSTANCE) -> HWND {
    unsafe {
        let cls = wide("TinyTypeOverlay");
        let icon = app_icon(hinst);
        let wc = WNDCLASSW {
            style: WNDCLASS_STYLES(0),
            lpfnWndProc: Some(overlay_proc),
            hInstance: hinst,
            hIcon: icon,
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(ex, PCWSTR(cls.as_ptr()), PCWSTR(wide("TinyType").as_ptr()), WS_POPUP, 0, 0, 400, 52, HWND::default(), HMENU::default(), hinst, None).unwrap_or_default();
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 240, LWA_ALPHA);
        let _ = OVERLAY_HWND.set(hwnd.0 as isize);
        hwnd
    }
}

fn show_overlay(text: &str, color: u32) {
    unsafe {
        let Some(&raw) = OVERLAY_HWND.get() else { return; };
        let hwnd = HWND(raw as *mut _);
        if let Ok(st) = STATE.get().unwrap().lock() {
            if st.overlay_text == text && st.overlay_color == color && st.overlay_visible { return; }
        }
        let chars = text.chars().count() as i32;
        let width = (40 + chars * 10 + 24).clamp(240, 860);
        let height = 52;
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        let x = (sw - width) / 2;
        let y = sh - height - 110;
        {
            let mut st = STATE.get().unwrap().lock().unwrap();
            st.overlay_text = text.to_string();
            st.overlay_color = color;
            st.overlay_visible = true;
        }
        let rgn = CreateRoundRectRgn(0, 0, width + 1, height + 1, 22, 22);
        let _ = SetWindowRgn(hwnd, rgn, true);
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, width, height, SWP_NOACTIVATE | SWP_SHOWWINDOW);
        let _ = InvalidateRect(hwnd, None, true);
        let _ = UpdateWindow(hwnd);
    }
}

fn hide_overlay() {
    unsafe {
        let Some(&raw) = OVERLAY_HWND.get() else { return; };
        let hwnd = HWND(raw as *mut _);
        let (vis, text, color) = {
            let mut st = STATE.get().unwrap().lock().unwrap();
            let was = st.overlay_visible;
            st.overlay_visible = false;
            (was, st.overlay_text.clone(), st.overlay_color)
        };
        if vis {
            let _ = ShowWindow(hwnd, SW_HIDE);
            let _ = (text, color);
        }
    }
}

fn refresh_overlay() {
    let st = STATE.get().unwrap().lock().unwrap().clone();
    match &st.phase {
        Phase::Loading => show_overlay("Загрузка модели…", COL_AMBER),
        Phase::Listening => {
            let hint = if st.hold_mode { "Слушаю…  отпустите клавишу, чтобы остановить" } else { "Слушаю…  нажмите ещё раз, чтобы остановить" };
            show_overlay(hint, COL_GREEN);
        }
        Phase::Transcribing => show_overlay("Распознаю…", COL_AMBER),
        Phase::Idle => {
            if let Some(at) = st.result_at {
                if at.elapsed() < Duration::from_millis(1800) && !st.result_text.is_empty() {
                    show_overlay(&st.result_text, COL_GREEN);
                    return;
                }
            }
            hide_overlay();
        }
        Phase::Error(msg) => {
            // errors stay until replaced or 5 s pass
            show_overlay(&format!("Ошибка: {msg}"), COL_RED);
        }
    }
}

// ---------- host window / tray ----------

struct AppCtx {
    tx: mpsc::Sender<Cmd>,
    config: Mutex<Config>,
    hinst: isize,
}

static APP: OnceLock<Arc<AppCtx>> = OnceLock::new();

fn app() -> Arc<AppCtx> { APP.get().expect("app initialized").clone() }

fn send_toggle() {
    let phase = state().lock().unwrap().phase.clone();
    let a = app();
    match phase {
        Phase::Listening => { let _ = a.tx.send(Cmd::Stop); }
        Phase::Idle | Phase::Error(_) => { let _ = a.tx.send(Cmd::Start); }
        _ => {}
    }
}

fn set_language(lang: &str) {
    let a = app();
    let mut cfg = a.config.lock().unwrap();
    cfg.language = lang.to_string();
    if let Err(e) = cfg.save() {
        set_error(&state(), format!("Настройки: {e}"));
    }
    let _ = a.tx.send(Cmd::SetLanguage(cfg.language.clone(), cfg.clone()));
}

/// Resource id used by tauri-winres' set_icon() (integer 32512).
const IDI_APP_ICON: u16 = 32512;

fn app_icon(hinst: HINSTANCE) -> HICON {
    unsafe {
        if let Ok(icon) = LoadIconW(hinst, PCWSTR(IDI_APP_ICON as usize as *const u16)) {
            return icon;
        }
        // Fallback: icon.ico next to the executable.
        if let Ok(exe) = std::env::current_exe() {
            let dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
            for p in [dir.join("icon.ico"), dir.join("assets").join("icon.ico")] {
                if p.exists() {
                    let w = wide(p.to_string_lossy().as_ref());
                    if let Ok(h) = LoadImageW(hinst, PCWSTR(w.as_ptr()), IMAGE_ICON, 32, 32, LR_LOADFROMFILE) {
                        return HICON(h.0);
                    }
                }
            }
        }
        LoadIconW(HINSTANCE::default(), IDI_APPLICATION).unwrap_or_default()
    }
}

fn current_hotkey() -> Hotkey {
    let raw = app().config.lock().unwrap().hotkey.clone();
    Hotkey::parse(&raw).unwrap_or(Hotkey::DEFAULT)
}

fn current_mode() -> &'static str {
    let raw = app().config.lock().unwrap().mode.clone();
    normalize_mode(&raw)
}

fn tray_tooltip() -> String {
    let hk = current_hotkey().format();
    if current_mode() == "hold" {
        format!("TinyType — диктовка (удерживайте {hk})")
    } else {
        format!("TinyType — диктовка ({hk})")
    }
}

fn disarm_hotkey(hwnd: HWND) {
    hotkey::unregister(hwnd);
    hotkey::uninstall_keyboard_hook();
    HOLD_ACTIVE.store(false, Ordering::SeqCst);
}

/// Arms the hotkey for the selected mode: RegisterHotKey for toggle,
/// low-level keyboard hook (press/release) for hold-to-talk.
fn arm_hotkey(hwnd: HWND, hk: Hotkey, mode: &str) -> Result<(), String> {
    disarm_hotkey(hwnd);
    if normalize_mode(mode) == "hold" {
        hotkey::install_keyboard_hook(hwnd, hk)
    } else {
        hotkey::register(hwnd, hk)
    }
}

fn show_warning(owner: HWND, msg: &str) {
    unsafe {
        let text = wide(msg);
        let cap = wide("TinyType");
        let _ = MessageBoxW(owner, PCWSTR(text.as_ptr()), PCWSTR(cap.as_ptr()), MB_OK | MB_ICONWARNING);
    }
}

fn tray_icon_data(hwnd: HWND, hinst: HINSTANCE) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = app_icon(hinst);
    let tip = wide(&tray_tooltip());
    for (i, ch) in tip.iter().take(127).enumerate() { nid.szTip[i] = *ch; }
    nid
}

fn update_tray_tooltip(hwnd: HWND, hinst: HINSTANCE) {
    let nid = tray_icon_data(hwnd, hinst);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

fn edit_hotkey(hwnd: HWND) {
    let hinst = HINSTANCE(app().hinst as *mut core::ffi::c_void);
    let old = current_hotkey();
    let mode = current_mode();
    // Temporarily release the current hotkey/hook so the dialog can capture it too.
    disarm_hotkey(hwnd);
    let picked = hotkey::pick_hotkey(hwnd, hinst, old);
    match picked {
        None => {
            if let Err(e) = arm_hotkey(hwnd, old, mode) {
                show_warning(hwnd, &format!("Не удалось вернуть горячую клавишу {}: {e}", old.format()));
            }
        }
        Some(new) => {
            if let Err(e) = arm_hotkey(hwnd, new, mode) {
                let restored = arm_hotkey(hwnd, old, mode);
                let msg = if restored.is_ok() {
                    format!("Не удалось назначить {}: {e}\nВозможно, сочетание уже занято другой программой.\nОставлено прежнее: {}.", new.format(), old.format())
                } else {
                    format!("Не удалось назначить {}: {e}\nИ не удалось вернуть прежнее сочетание {}.", new.format(), old.format())
                };
                show_warning(hwnd, &msg);
            } else {
                {
                    let a = app();
                    let mut cfg = a.config.lock().unwrap();
                    cfg.hotkey = new.format();
                    if let Err(e) = cfg.save() {
                        show_warning(hwnd, &format!("Горячая клавиша изменена на {}, но сохранить настройки не удалось: {e}", new.format()));
                    }
                }
                update_tray_tooltip(hwnd, hinst);
            }
        }
    }
}

fn set_mode(hwnd: HWND, mode: &str) {
    let new_mode = normalize_mode(mode);
    let old_mode = current_mode();
    if old_mode == new_mode {
        return;
    }
    let hk = current_hotkey();
    {
        let a = app();
        let mut cfg = a.config.lock().unwrap();
        cfg.mode = new_mode.to_string();
        if let Err(e) = cfg.save() {
            set_error(&state(), format!("Настройки: {e}"));
        }
    }
    if let Err(e) = arm_hotkey(hwnd, hk, new_mode) {
        let label = if new_mode == "hold" { "по удержанию" } else { "по нажатию" };
        let msg = format!("Не удалось включить режим «{label}»: {e}");
        {
            let a = app();
            let mut cfg = a.config.lock().unwrap();
            cfg.mode = old_mode.to_string();
            let _ = cfg.save();
        }
        if let Err(e2) = arm_hotkey(hwnd, hk, old_mode) {
            show_warning(hwnd, &format!("{msg}\nИ вернуть прежний режим не удалось: {e2}"));
        } else {
            show_warning(hwnd, &msg);
        }
    } else {
        let a = app();
        let cfg_for_worker = {
            let c = a.config.lock().unwrap();
            (c.language.clone(), c.clone())
        };
        let _ = a.tx.send(Cmd::SetLanguage(cfg_for_worker.0, cfg_for_worker.1));
        let hinst = HINSTANCE(a.hinst as *mut core::ffi::c_void);
        update_tray_tooltip(hwnd, hinst);
    }
}

fn show_tray_menu(hwnd: HWND) {
    unsafe {
        let a = app();
        let (lang, mode) = {
            let c = a.config.lock().unwrap();
            (c.language.clone(), normalize_mode(&c.mode))
        };
        let listening = state().lock().unwrap().phase == Phase::Listening;
        let hmenu = match CreatePopupMenu() { Ok(h) => h, Err(_) => return };
        let toggle = wide(if listening { "Остановить диктовку" } else { "Начать диктовку" });
        let _ = AppendMenuW(hmenu, MF_STRING, 100, PCWSTR(toggle.as_ptr()));
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let header = wide("Язык распознавания");
        let _ = AppendMenuW(hmenu, MF_STRING | MF_DISABLED, 0, PCWSTR(header.as_ptr()));
        for (id, code, label) in [(201u32, "ru", "Русский"), (202, "en", "English"), (203, "uk", "Українська"), (204, "auto", "Авто (ru/en/uk)")] {
            let l = wide(label);
            let flags = MF_STRING | if lang == code { MF_CHECKED } else { MF_UNCHECKED };
            let _ = AppendMenuW(hmenu, flags, id as usize, PCWSTR(l.as_ptr()));
        }
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        for (id, code, label) in [(501u32, "toggle", "Режим: по нажатию"), (502, "hold", "Режим: по удержанию")] {
            let l = wide(label);
            let flags = MF_STRING | if mode == code { MF_CHECKED } else { MF_UNCHECKED };
            let _ = AppendMenuW(hmenu, flags, id as usize, PCWSTR(l.as_ptr()));
        }
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let hk_item = wide(&format!("Горячая клавиша: {}…", current_hotkey().format()));
        let _ = AppendMenuW(hmenu, MF_STRING, 400, PCWSTR(hk_item.as_ptr()));
        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
        let quit = wide("Выход");
        let _ = AppendMenuW(hmenu, MF_STRING, 300, PCWSTR(quit.as_ptr()));
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(hmenu, TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_TOPALIGN, pt.x, pt.y, 0, hwnd, None).0 as usize;
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(hmenu);
        match cmd as u32 {
            100 => send_toggle(),
            201 => set_language("ru"),
            202 => set_language("en"),
            203 => set_language("uk"),
            204 => set_language("auto"),
            501 => set_mode(hwnd, "toggle"),
            502 => set_mode(hwnd, "hold"),
            300 => { let _ = DestroyWindow(hwnd); }
            400 => edit_hotkey(hwnd),
            _ => {}
        }
    }
}

unsafe extern "system" fn host_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY => {
            if wparam.0 == hotkey::hotkey_message() as usize { send_toggle(); }
            LRESULT(0)
        }
        hotkey::WM_HOLD_DOWN => {
            let phase = state().lock().unwrap().phase.clone();
            if matches!(phase, Phase::Idle | Phase::Error(_)) {
                HOLD_ACTIVE.store(true, Ordering::SeqCst);
                let _ = app().tx.send(Cmd::Start);
            }
            LRESULT(0)
        }
        hotkey::WM_HOLD_UP => {
            if HOLD_ACTIVE.swap(false, Ordering::SeqCst) {
                let _ = app().tx.send(Cmd::Stop);
            }
            LRESULT(0)
        }
        WM_TRAY => {
            let ev = lparam.0 as u32 & 0xffff;
            match ev {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => send_toggle(),
                WM_RBUTTONUP | WM_CONTEXTMENU => show_tray_menu(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_ID { refresh_overlay(); }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xffff) as u32;
            match id {
                100 => send_toggle(),
                201 => set_language("ru"),
                202 => set_language("en"),
                203 => set_language("uk"),
                204 => set_language("auto"),
                501 => set_mode(hwnd, "toggle"),
                502 => set_mode(hwnd, "hold"),
                300 => { let _ = DestroyWindow(hwnd); }
                400 => edit_hotkey(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => { let _ = DestroyWindow(hwnd); LRESULT(0) }
        WM_DESTROY => {
            disarm_hotkey(hwnd);
            unsafe {
                let a = app();
                let nid = tray_icon_data(hwnd, HINSTANCE(a.hinst as *mut core::ffi::c_void));
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                let _ = a.tx.send(Cmd::Quit);
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn run_gui(config: Config) {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let hold_mode = normalize_mode(&config.mode) == "hold";
        let _ = STATE.set(Arc::new(Mutex::new(SharedState::new(&config.language, hold_mode))));

        let hmodule = GetModuleHandleW(None).unwrap_or_default();
        let hinst = HINSTANCE(hmodule.0);

        // worker
        let (tx, rx) = mpsc::channel::<Cmd>();
        let shared = state();
        let worker_cfg = config.clone();
        thread::Builder::new().name("tinyasr-worker".into()).spawn(move || worker_main(rx, shared, worker_cfg)).expect("worker thread");

        // overlay (hidden until needed)
        let overlay = create_overlay(hinst);
        let _ = overlay;

        // host window (hidden, receives hotkey/tray/timer)
        let cls = wide("TinyTypeHost");
        let icon = app_icon(hinst);
        let wc = WNDCLASSW {
            style: WNDCLASS_STYLES(0),
            lpfnWndProc: Some(host_proc),
            hInstance: hinst,
            hIcon: icon,
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), PCWSTR(cls.as_ptr()), PCWSTR(wide("TinyType").as_ptr()), WS_OVERLAPPED, 0, 0, 0, 0, HWND::default(), HMENU::default(), hinst, None).unwrap_or_default();

        let app_ctx = Arc::new(AppCtx { tx: tx.clone(), config: Mutex::new(config.clone()), hinst: hinst.0 as isize });
        let _ = APP.set(app_ctx);

        let nid = tray_icon_data(hwnd, hinst);
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);

        // Register the configured hotkey; fall back to the default with a warning.
        let cfg_hotkey = {
            let raw = config.hotkey.clone();
            match Hotkey::parse(&raw) {
                Some(hk) => hk,
                None => {
                    show_warning(hwnd, &format!("Некорректная горячая клавиша в config.json: «{raw}».\nИспользуется Ctrl+Alt+Space."));
                    Hotkey::DEFAULT
                }
            }
        };
        let cfg_mode = {
            let m = normalize_mode(&config.mode);
            if !config.mode.eq_ignore_ascii_case("hold") && !config.mode.eq_ignore_ascii_case("toggle") && !config.mode.is_empty() {
                show_warning(hwnd, &format!("Неизвестный режим в config.json: «{}».\nИспользуется режим по нажатию.", config.mode));
            }
            m
        };
        if let Err(e) = arm_hotkey(hwnd, cfg_hotkey, cfg_mode) {
            let msg = format!("Не удалось назначить горячую клавишу {}: {e}", cfg_hotkey.format());
            if cfg_hotkey != Hotkey::DEFAULT {
                if arm_hotkey(hwnd, Hotkey::DEFAULT, cfg_mode).is_ok() {
                    show_warning(hwnd, &format!("{msg}\nВременно используется Ctrl+Alt+Space."));
                } else {
                    show_warning(hwnd, &format!("{msg}\nИ Ctrl+Alt+Space тоже недоступна."));
                }
            } else {
                show_warning(hwnd, &msg);
            }
        }
        let _ = SetTimer(hwnd, TIMER_ID, 40, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

// ---------- CLI ----------

fn cli_transcribe(args: &[String]) -> i32 {
    let mut wav: Option<String> = None;
    let mut models_arg: Option<String> = None;
    let mut lang = "ru".to_string();
    let mut threads_arg: Option<u32> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--transcribe" => { i += 1; if i < args.len() { wav = Some(args[i].clone()); } }
            "--models" => { i += 1; if i < args.len() { models_arg = Some(args[i].clone()); } }
            "--lang" => { i += 1; if i < args.len() { lang = args[i].clone(); } }
            "--threads" => { i += 1; if i < args.len() { threads_arg = args[i].parse::<u32>().ok(); } }
            _ => {}
        }
        i += 1;
    }
    let Some(wav_path) = wav else { eprintln!("usage: tinytype --transcribe <wav> [--models <dir>] [--lang ru] [--threads N]"); return 2; };
    let dir = models_dir_for_cli(models_arg);
    let vad = dir.join("silero_vad.onnx");
    let asr = dir.join(format!("{PACK}.tzf"));
    let mut models = match Models::load_file(&asr, &vad) {
        Ok(m) => m,
        Err(e) => { eprintln!("model load error: {e}"); return 1; }
    };
    let configured_threads = threads_arg.unwrap_or_else(|| Config::load().threads);
    models.set_threads(thread_count(configured_threads));
    let mut reader = match hound::WavReader::open(&wav_path) {
        Ok(r) => r,
        Err(e) => { eprintln!("wav open error: {e}"); return 1; }
    };
    let spec = reader.spec();
    let ch = spec.channels.max(1) as usize;
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().map(|s| s.unwrap_or(0.0)).collect(),
        hound::SampleFormat::Int => {
            let scale = (1i32 << (spec.bits_per_sample.saturating_sub(1)).min(30)) as f32;
            reader.samples::<i32>().map(|s| s.unwrap_or(0) as f32 / scale).collect()
        }
    };
    let mono: Vec<f32> = if ch > 1 {
        raw.chunks(ch).map(|c| c.iter().sum::<f32>() / ch as f32).collect()
    } else { raw };
    let pcm = resample::to_16k(&mono, spec.sample_rate);
    let t0 = Instant::now();
    match transcribe_pcm(&models, None, &pcm, &lang, &[]) {
        Ok((text, used_lang)) => {
            println!("{text}");
            eprintln!("[lang={used_lang}, audio={:.2}s, elapsed={:.2}s]", pcm.len() as f32 / 16000.0, t0.elapsed().as_secs_f32());
            0
        }
        Err(e) => { eprintln!("transcribe error: {e}"); 1 }
    }
}

/// Release builds are GUI-subsystem binaries, so when the user runs CLI modes from a
/// terminal we attach to its console and wire stdout/stderr/stdin if they are missing.
/// Already valid handles (pipes, redirection) are left untouched.
fn ensure_console_handles() {
    use windows::Win32::Foundation::HANDLE;
    use std::os::windows::io::AsRawHandle;

    unsafe {
        let handle_ok = |h: HANDLE| !h.is_invalid() && !h.0.is_null();
        let out = GetStdHandle(STD_OUTPUT_HANDLE).unwrap_or_default();
        let err = GetStdHandle(STD_ERROR_HANDLE).unwrap_or_default();
        let inp = GetStdHandle(STD_INPUT_HANDLE).unwrap_or_default();
        let (out_ok, err_ok, inp_ok) = (handle_ok(out), handle_ok(err), handle_ok(inp));
        if out_ok && err_ok && inp_ok {
            return;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS).is_err() {
            return;
        }
        let open_dev = |name: &str, read: bool, write: bool| -> Option<HANDLE> {
            let mut o = std::fs::OpenOptions::new();
            o.read(read).write(write);
            let f = o.open(name).ok()?;
            let h = HANDLE(f.as_raw_handle());
            std::mem::forget(f); // keep the device handle open for the process lifetime
            Some(h)
        };
        if !out_ok {
            if let Some(h) = open_dev("CONOUT$", false, true) {
                let _ = SetStdHandle(STD_OUTPUT_HANDLE, h);
            }
        }
        if !err_ok {
            if let Some(h) = open_dev("CONOUT$", false, true) {
                let _ = SetStdHandle(STD_ERROR_HANDLE, h);
            }
        }
        if !inp_ok {
            if let Some(h) = open_dev("CONIN$", true, false) {
                let _ = SetStdHandle(STD_INPUT_HANDLE, h);
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let is_cli = args.iter().any(|a| a == "--transcribe");
    let is_help = args.iter().any(|a| a == "--help" || a == "-h");
    if is_cli || is_help {
        ensure_console_handles();
    }
    if is_cli {
        std::process::exit(cli_transcribe(&args));
    }
    if is_help {
        println!("TinyType — портативная офлайн-диктовка на TinyASR (CPU).\n\nЗапуск без аргументов: иконка в трее, горячая клавиша — начать/остановить диктовку\n(по умолчанию Ctrl+Alt+Space; меняется в меню трея «Горячая клавиша…»).\nРежим: по нажатию (toggle) или по удержанию (hold) — в меню трея.\n\n  tinytype --transcribe <wav> [--models <dir>] [--lang ru] [--threads N]\n\nНастройки и модели: config.json и models\\ рядом с tinytype.exe (портативно).");
        return;
    }
    let cfg = Config::load();
    run_gui(cfg);
}
