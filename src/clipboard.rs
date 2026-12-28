//! Safe insertion of recognized text without leaving it in the clipboard.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::OnceLock;
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::Graphics::Gdi::{DeleteEnhMetaFile, DeleteObject, HGDIOBJ, HENHMETAFILE};
use windows::Win32::System::Com::{
    IDataObject, DATADIR_GET, DVASPECT_CONTENT, FORMATETC, TYMED_ENHMF,
    TYMED_GDI, TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::{
    CountClipboardFormats, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalUnlock, GLOBAL_ALLOC_FLAGS, GMEM_MOVEABLE,
};
use windows::Win32::System::Ole::{
    ReleaseStgMedium, CLIPBOARD_FORMAT, OleDuplicateData, OleGetClipboard, OleInitialize, OleUninitialize,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_KEYBOARD, KEYBDINPUT, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VIRTUAL_KEY,
    VK_CONTROL, VK_V,
};

const CF_UNICODETEXT: u32 = 13;
/// Time for the focused application to process WM_PASTE before restoring the clipboard.
const PASTE_SETTLE: Duration = Duration::from_millis(350);
const SNAPSHOT_RETRIES: u32 = 30;
const RESTORE_RETRIES: u32 = 40;
const RETRY_DELAY: Duration = Duration::from_millis(20);

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// Initializes OLE on the calling thread. Call once on the thread that inserts text.
pub fn init_thread() {
    unsafe {
        let _ = OleInitialize(None);
    }
}

pub fn shutdown_thread() {
    unsafe {
        OleUninitialize();
    }
}

struct SavedFormat {
    format: u16,
    tymed: u32,
    handle: HANDLE,
}

impl SavedFormat {
    fn free_handle(&mut self) {
        if self.handle.0.is_null() {
            return;
        }
        unsafe {
            if self.tymed == TYMED_HGLOBAL.0 as u32 {
                let _ = GlobalFree(HGLOBAL(self.handle.0));
            } else if self.tymed == TYMED_GDI.0 as u32 {
                let _ = DeleteObject(HGDIOBJ(self.handle.0));
            } else if self.tymed == TYMED_ENHMF.0 as u32 {
                let _ = DeleteEnhMetaFile(HENHMETAFILE(self.handle.0));
            }
        }
        self.handle = HANDLE::default();
    }
}

impl Drop for SavedFormat {
    fn drop(&mut self) {
        self.free_handle();
    }
}

/// Copies of the clipboard formats, independent of the original clipboard owner.
enum Snapshot {
    Empty,
    Formats(Vec<SavedFormat>),
}

/// Eagerly copies every supported format out of the clipboard data object.
/// The object returned by OleGetClipboard is tied to the current clipboard
/// contents, so its handles cannot simply be put back after we overwrite it.
fn capture_formats(obj: &IDataObject) -> Vec<SavedFormat> {
    unsafe {
        let mut saved: Vec<SavedFormat> = Vec::new();
        let Ok(en) = obj.EnumFormatEtc(DATADIR_GET.0 as u32) else {
            return saved;
        };
        loop {
            let mut arr = [FORMATETC::default()];
            let mut fetched = 0u32;
            let _ = en.Next(&mut arr, Some(&mut fetched));
            if fetched == 0 {
                break;
            }
            let fe = arr[0];
            if fe.cfFormat == 0
                || fe.dwAspect != DVASPECT_CONTENT.0
                || fe.lindex != -1
                || saved.iter().any(|s| s.format == fe.cfFormat)
            {
                continue;
            }
            let mut req = fe;
            if req.tymed == 0 {
                req.tymed = TYMED_HGLOBAL.0 as u32;
            }
            let Ok(mut stg) = obj.GetData(&req) else {
                continue;
            };
            let tymed = stg.tymed;
            let src = if tymed == TYMED_HGLOBAL.0 as u32 {
                HANDLE(stg.u.hGlobal.0)
            } else if tymed == TYMED_GDI.0 as u32 {
                HANDLE(stg.u.hBitmap.0)
            } else if tymed == TYMED_ENHMF.0 as u32 {
                HANDLE(stg.u.hEnhMetaFile.0)
            } else {
                ReleaseStgMedium(&mut stg);
                continue;
            };
            let dup = OleDuplicateData(src, CLIPBOARD_FORMAT(fe.cfFormat), GLOBAL_ALLOC_FLAGS(0));
            ReleaseStgMedium(&mut stg);
            if !dup.0.is_null() {
                saved.push(SavedFormat {
                    format: fe.cfFormat,
                    tymed,
                    handle: dup,
                });
            }
        }
        saved
    }
}

fn history_exclusion_formats() -> [u32; 3] {
    static FORMATS: OnceLock<[u32; 3]> = OnceLock::new();
    *FORMATS.get_or_init(|| unsafe {
        let names = [
            "CanIncludeInClipboardHistory",
            "CanUploadToCloudClipboard",
            "ExcludeClipboardContentFromMonitorProcessing",
        ];
        names.map(|name| {
            let w = wide(name);
            RegisterClipboardFormatW(windows::core::PCWSTR(w.as_ptr()))
        })
    })
}

fn count_formats() -> i32 {
    unsafe { CountClipboardFormats() }
}

fn sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

fn take_snapshot() -> Result<(u32, Snapshot), String> {
    unsafe {
        for attempt in 0..SNAPSHOT_RETRIES {
            let seq = sequence();
            let snapshot = if count_formats() == 0 {
                Snapshot::Empty
            } else {
                match OleGetClipboard() {
                    Ok(obj) => {
                        let saved = capture_formats(&obj);
                        if saved.is_empty() {
                            return Err("буфер обмена содержит неподдерживаемый формат".into());
                        }
                        Snapshot::Formats(saved)
                    }
                    Err(_) => {
                        thread::sleep(RETRY_DELAY);
                        continue;
                    }
                }
            };
            if sequence() == seq {
                return Ok((seq, snapshot));
            }
            if attempt + 1 < SNAPSHOT_RETRIES {
                thread::sleep(RETRY_DELAY);
            }
        }
    }
    Err("буфер обмена занят".into())
}

fn alloc_bytes(bytes: &[u8]) -> Result<HANDLE, String> {
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)).map_err(|e| e.to_string())?;
        let p = GlobalLock(h) as *mut u8;
        if p.is_null() {
            return Err("GlobalLock failed".into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(h);
        Ok(HANDLE(h.0))
    }
}

fn open_clipboard_retry() -> Result<(), String> {
    unsafe {
        for attempt in 0..RESTORE_RETRIES {
            if OpenClipboard(HWND::default()).is_ok() {
                return Ok(());
            }
            if attempt + 1 < RESTORE_RETRIES {
                thread::sleep(RETRY_DELAY);
            }
        }
    }
    Err("буфер обмена занят".into())
}

/// Replaces the clipboard with the dictated text, marked so clipboard history,
/// cloud sync and clipboard monitors ignore it.
fn write_text(text: &str) -> Result<(), String> {
    open_clipboard_retry()?;
    unsafe {
        let _ = EmptyClipboard();
        let w = wide(text);
        let bytes = std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2);
        let h = match alloc_bytes(bytes) {
            Ok(h) => h,
            Err(e) => {
                let _ = windows::Win32::System::DataExchange::CloseClipboard();
                return Err(e);
            }
        };
        if SetClipboardData(CF_UNICODETEXT, HANDLE(h.0)).is_err() {
            let _ = windows::Win32::Foundation::GlobalFree(HGLOBAL(h.0));
            let _ = windows::Win32::System::DataExchange::CloseClipboard();
            return Err("SetClipboardData failed".into());
        }
        let zero = 0u32.to_le_bytes();
        for format in history_exclusion_formats() {
            if format != 0 {
                if let Ok(h) = alloc_bytes(&zero) {
                    let _ = SetClipboardData(format, h);
                }
            }
        }
        let _ = windows::Win32::System::DataExchange::CloseClipboard();
    }
    Ok(())
}

fn restore_empty() -> Result<(), String> {
    open_clipboard_retry()?;
    unsafe {
        let _ = EmptyClipboard();
        let _ = windows::Win32::System::DataExchange::CloseClipboard();
    }
    Ok(())
}

fn restore(snapshot: Snapshot) -> Result<(), String> {
    match snapshot {
        Snapshot::Empty => restore_empty(),
        Snapshot::Formats(mut saved) => {
            open_clipboard_retry()?;
            let mut failed = false;
            unsafe {
                let _ = EmptyClipboard();
                for sf in &mut saved {
                    if SetClipboardData(sf.format as u32, sf.handle).is_ok() {
                        // Ownership moved to the clipboard.
                        sf.handle = HANDLE::default();
                    } else {
                        failed = true;
                    }
                }
                let _ = windows::Win32::System::DataExchange::CloseClipboard();
            }
            if failed {
                Err("не удалось вернуть буфер обмена".into())
            } else {
                Ok(())
            }
        }
    }
}

fn send_ctrl_v() -> Result<(), String> {
    unsafe {
        let send = |vk: VIRTUAL_KEY, up: bool| -> INPUT {
            let mut inp: INPUT = std::mem::zeroed();
            inp.r#type = INPUT_KEYBOARD;
            inp.Anonymous.ki = KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0,
                dwExtraInfo: 0,
            };
            inp
        };
        let inputs = [
            send(VK_CONTROL, false),
            send(VK_V, false),
            send(VK_V, true),
            send(VK_CONTROL, true),
        ];
        let sent = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        if sent != inputs.len() as u32 {
            return Err("не удалось отправить Ctrl+V (возможно, активное окно запущено от администратора)".into());
        }
    }
    Ok(())
}

/// Inserts text into the focused window via Ctrl+V and then puts the clipboard
/// back exactly as it was. The dictated text never enters clipboard history or
/// cloud sync, and if the clipboard cannot be read safely it is left untouched.
pub fn insert_text(text: &str) -> Result<(), String> {
    // Snapshot, re-checking if the clipboard changed while we were reading it.
    let (before_seq, snapshot) = loop {
        let (seq, snapshot) = take_snapshot()?;
        if sequence() == seq {
            break (seq, snapshot);
        }
    };
    let _ = before_seq;
    write_text(text)?;
    let ours = sequence();

    thread::sleep(Duration::from_millis(60));
    let send_result = send_ctrl_v();
    if let Err(e) = send_result {
        let _ = restore(snapshot);
        return Err(e);
    }

    thread::sleep(PASTE_SETTLE);

    // Only restore if the clipboard is still ours. If the user copied something
    // else in the meantime, their new content must win.
    if sequence() == ours {
        restore(snapshot)?;
    }
    Ok(())
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Instant;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, CreateWindowExW, DefWindowProcW, DestroyWindow,
        DispatchMessageW, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
        PeekMessageW, RegisterClassW, SetForegroundWindow, ShowWindow, TranslateMessage,
        UnregisterClassW, MSG, PM_REMOVE, SW_SHOW, WNDCLASSW, WS_BORDER,
        WS_CHILD, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_VISIBLE,
    };

    unsafe extern "system" fn test_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        DefWindowProcW(hwnd, msg, w, l)
    }

    fn pump(ms: u64) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(ms) {
            unsafe {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn put_clipboard_text(text: &str) {
        unsafe {
            assert!(OpenClipboard(HWND::default()).is_ok());
            let _ = EmptyClipboard();
            let w = wide(text);
            let bytes = std::slice::from_raw_parts(w.as_ptr() as *const u8, w.len() * 2);
            let h = alloc_bytes(bytes).unwrap();
            assert!(SetClipboardData(CF_UNICODETEXT, h).is_ok());
            let _ = CloseClipboard();
        }
    }

    fn clipboard_text() -> Option<String> {
        unsafe {
            if OpenClipboard(HWND::default()).is_err() {
                return None;
            }
            let out = GetClipboardData(CF_UNICODETEXT).ok().and_then(|h| {
                let p = GlobalLock(HGLOBAL(h.0)) as *const u16;
                if p.is_null() {
                    return None;
                }
                let mut len = 0usize;
                while *p.add(len) != 0 {
                    len += 1;
                }
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
                let _ = GlobalUnlock(HGLOBAL(h.0));
                Some(s)
            });
            let _ = CloseClipboard();
            out
        }
    }

    fn run_insert_test() {
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap();
            let class_name = wide("TinyTypeClipboardTest");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(test_proc),
                hInstance: HINSTANCE(hinst.0),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&wc), 0);
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(wide("clip test").as_ptr()),
                WS_POPUP | WS_VISIBLE | WS_BORDER,
                80, 80, 320, 80,
                HWND::default(),
                windows::Win32::UI::WindowsAndMessaging::HMENU::default(),
                HINSTANCE(hinst.0),
                None,
            ).unwrap();
            assert!(!hwnd.0.is_null());
            let edit_class = wide("EDIT");
            let edit = CreateWindowExW(
                windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
                PCWSTR(edit_class.as_ptr()),
                PCWSTR(wide("").as_ptr()),
                WS_CHILD | WS_VISIBLE | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(0x0004),
                0, 0, 300, 40,
                hwnd,
                windows::Win32::UI::WindowsAndMessaging::HMENU::default(),
                HINSTANCE(hinst.0),
                None,
            ).unwrap();
            assert!(!edit.0.is_null());
            let _ = ShowWindow(hwnd, SW_SHOW);
            let fg = GetForegroundWindow();
            let fg_thread = GetWindowThreadProcessId(fg, None);
            let cur_thread = GetCurrentThreadId();
            let attached = fg_thread != 0 && fg_thread != cur_thread
                && AttachThreadInput(cur_thread, fg_thread, true).as_bool();
            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetFocus(edit);
            if attached {
                let _ = AttachThreadInput(cur_thread, fg_thread, false);
            }
            pump(120);
            assert_eq!(GetForegroundWindow(), hwnd, "test window could not take foreground; no keys were sent");
            let _ = SetFocus(edit);

            put_clipboard_text("OLD-SECRET");

            let (tx, rx) = mpsc::channel();
            let worker = thread::spawn(move || {
                init_thread();
                let r = insert_text("Привет, TinyType! ");
                shutdown_thread();
                tx.send(r).unwrap();
            });
            let start = Instant::now();
            let result = loop {
                match rx.try_recv() {
                    Ok(r) => break r,
                    Err(mpsc::TryRecvError::Empty) if start.elapsed() < Duration::from_secs(3) => pump(10),
                    Err(e) => panic!("insert worker did not finish: {e}"),
                }
            };
            worker.join().unwrap();
            pump(60);
            assert!(result.is_ok(), "insert_text failed: {result:?}");

            let mut buf = [0u16; 128];
            let n = GetWindowTextW(edit, &mut buf) as usize;
            let inserted = String::from_utf16_lossy(&buf[..n]);
            assert_eq!(inserted, "Привет, TinyType! ");
            assert_eq!(clipboard_text().as_deref(), Some("OLD-SECRET"));

            let _ = DestroyWindow(edit);
            let _ = DestroyWindow(hwnd);
            let _ = UnregisterClassW(PCWSTR(class_name.as_ptr()), HINSTANCE(hinst.0));
        }
    }

    /// Touches the real clipboard and a foreground window; run explicitly with
    /// `cargo test --lib clipboard::tests::insert_restores_clipboard -- --ignored --test-threads=1`.
    #[test]
    #[ignore]
    fn insert_restores_clipboard() {
        unsafe {
            let _ = OleInitialize(None);
        }
        let (_, original) = take_snapshot().expect("snapshot of current clipboard");
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run_insert_test));
        let _ = restore(original);
        unsafe {
            OleUninitialize();
        }
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }
}
