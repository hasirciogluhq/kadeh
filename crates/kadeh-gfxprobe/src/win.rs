//! Win32 window, message pump, and small shared helpers (error text, feature level names).

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRect, CreateWindowExW, DefWindowProcW, DispatchMessageW, IsWindow, LoadCursorW,
    PeekMessageW, PostQuitMessage, RegisterClassExW, ShowWindow, TranslateMessage, CW_USEDEFAULT,
    IDC_ARROW, MSG, PM_REMOVE, SW_SHOW, WM_DESTROY, WM_QUIT, WNDCLASSEXW, WS_OVERLAPPEDWINDOW,
};
use windows::core::w;

/// Turns a windows-rs error into a short message for the report.
pub fn err(what: &str, e: windows::core::Error) -> String {
    format!("{what} failed: {e}")
}

/// Name of a D3D feature level, such as "11_1". `None` for values this probe does not know.
pub fn feature_level_name(raw: i32) -> Option<&'static str> {
    Some(match raw {
        0xc200 => "12_2",
        0xc100 => "12_1",
        0xc000 => "12_0",
        0xb100 => "11_1",
        0xb000 => "11_0",
        0xa100 => "10_1",
        0xa000 => "10_0",
        0x9300 => "9_3",
        0x9200 => "9_2",
        0x9100 => "9_1",
        _ => return None,
    })
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_DESTROY {
        // SAFETY: plain Win32 call with no pointers.
        unsafe { PostQuitMessage(0) };
    }
    // SAFETY: forwards the unmodified arguments Windows gave us.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// A plain top-level window whose client area is exactly `width` x `height`.
pub struct Window {
    hwnd: HWND,
}

impl Window {
    pub fn create(width: u32, height: u32) -> Result<Window, String> {
        let class_name = w!("KadehGfxProbe");
        // SAFETY: all calls take values we own or constants; the window class outlives the process.
        unsafe {
            let hinstance = GetModuleHandleW(None).map_err(|e| err("GetModuleHandleW", e))?;
            let cursor = LoadCursorW(None, IDC_ARROW).map_err(|e| err("LoadCursorW", e))?;
            let class = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinstance.into(),
                hCursor: cursor,
                lpszClassName: class_name,
                ..Default::default()
            };
            if RegisterClassExW(&class) == 0 {
                return Err("RegisterClassExW returned 0".to_string());
            }

            let mut rect = RECT { left: 0, top: 0, right: width as i32, bottom: height as i32 };
            AdjustWindowRect(&mut rect, WS_OVERLAPPEDWINDOW, false).map_err(|e| err("AdjustWindowRect", e))?;
            let hwnd = CreateWindowExW(
                Default::default(),
                class_name,
                w!("kadeh-gfxprobe"),
                WS_OVERLAPPEDWINDOW,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                rect.right - rect.left,
                rect.bottom - rect.top,
                None,
                None,
                Some(hinstance.into()),
                None,
            )
            .map_err(|e| err("CreateWindowExW", e))?;
            let _ = ShowWindow(hwnd, SW_SHOW);
            Ok(Window { hwnd })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Dispatches pending messages. Returns false once the window has been closed.
    pub fn pump(&self) -> bool {
        let mut msg = MSG::default();
        // SAFETY: `msg` is a valid out-pointer for the duration of each call.
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return false;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            IsWindow(Some(self.hwnd)).as_bool()
        }
    }
}
