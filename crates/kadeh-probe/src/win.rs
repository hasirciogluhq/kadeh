//! Windows side of kadeh-probe.
//!
//! The window registers for raw mouse input (RIDEV_INPUTSINK), hides and clips the cursor
//! and, with `--recenter`, moves the cursor back to the centre once per loop turn, as an
//! FPS game does. Events go into a preallocated buffer in the window procedure; nothing is
//! written until the window is gone.

use std::cell::RefCell;
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::Path;
use std::process::ExitCode;

use kadeh_probe::args::{self, ProbeArgs};
use kadeh_probe::format::{self, ClientRect, Meta, Reason, Record, VERSION};

type Hwnd = isize;
type WndProc = unsafe extern "system" fn(Hwnd, u32, usize, isize) -> isize;

const WM_INPUT: u32 = 0x00FF;
const WM_KEYDOWN: u32 = 0x0100;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_CLOSE: u32 = 0x0010;
const WM_ACTIVATE: u32 = 0x0006;
const WM_SETFOCUS: u32 = 0x0007;
const WM_KILLFOCUS: u32 = 0x0008;
const WM_MOUSEACTIVATE: u32 = 0x0021;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const VK_ESCAPE: usize = 0x1B;
const RID_INPUT: u32 = 0x1000_0003;
const RIM_TYPEMOUSE: u32 = 0;
const RIDEV_INPUTSINK: u32 = 0x0000_0100;
const PM_REMOVE: u32 = 0x0001;
const QS_ALLINPUT: u32 = 0x04FF;
const WS_POPUP: u32 = 0x8000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const CS_HREDRAW: u32 = 0x0002;
const CS_VREDRAW: u32 = 0x0001;
const SW_SHOW: i32 = 5;
/// Offsets inside the RAWINPUT buffer on x64: RAWINPUTHEADER is 24 bytes, then RAWMOUSE
/// (usFlags at 0, lLastX at 12, lLastY at 16).
const RAW_MOUSE_FLAGS: usize = 24;
const RAW_MOUSE_LAST_X: usize = 36;
const RAW_MOUSE_LAST_Y: usize = 40;
const RAW_HEADER_SIZE: u32 = 24;
const RAW_MOUSE_MIN_SIZE: u32 = 48;

/// Events kept in memory. About 24 MB; the probe drops events beyond this and says so.
const CAPACITY: usize = 1 << 20;

#[repr(C)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
#[derive(Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct Msg {
    hwnd: Hwnd,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt: Point,
}

#[repr(C)]
struct WndClassExW {
    size: u32,
    style: u32,
    wnd_proc: WndProc,
    cls_extra: i32,
    wnd_extra: i32,
    inst: isize,
    icon: isize,
    cursor: isize,
    background: isize,
    menu_name: *const u16,
    class_name: *const u16,
    icon_small: isize,
}

#[repr(C)]
struct RawInputDevice {
    usage_page: u16,
    usage: u16,
    flags: u32,
    target: Hwnd,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassExW(class: *const WndClassExW) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: Hwnd,
        menu: isize,
        inst: isize,
        param: *const c_void,
    ) -> Hwnd;
    fn DestroyWindow(hwnd: Hwnd) -> i32;
    fn DefWindowProcW(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
    fn SetForegroundWindow(hwnd: Hwnd) -> i32;
    fn PeekMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32, remove: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn MsgWaitForMultipleObjects(count: u32, handles: *const isize, all: i32, ms: u32, mask: u32) -> u32;
    fn GetClientRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
    fn ClientToScreen(hwnd: Hwnd, point: *mut Point) -> i32;
    fn SetCursorPos(x: i32, y: i32) -> i32;
    fn ShowCursor(show: i32) -> i32;
    fn ClipCursor(rect: *const Rect) -> i32;
    fn RegisterRawInputDevices(devices: *const RawInputDevice, count: u32, size: u32) -> i32;
    fn GetRawInputData(raw: isize, command: u32, data: *mut c_void, size: *mut u32, header: u32) -> u32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> isize;
    fn QueryPerformanceCounter(value: *mut i64) -> i32;
    fn QueryPerformanceFrequency(value: *mut i64) -> i32;
}

/// Per-thread recorder. The window procedure runs on the thread that owns the window.
struct Recorder {
    events: Vec<Record>,
    dropped: u64,
    raw: u64,
    moves: u64,
    warps: u64,
    msgs: u64,
    quit: Option<Reason>,
}

thread_local! {
    static REC: RefCell<Recorder> = RefCell::new(Recorder {
        events: Vec::with_capacity(CAPACITY),
        dropped: 0,
        raw: 0,
        moves: 0,
        warps: 0,
        msgs: 0,
        quit: None,
    });
}

fn push(rec: Record) {
    REC.with(|cell| {
        let mut r = cell.borrow_mut();
        if r.events.len() == r.events.capacity() {
            r.dropped += 1;
            return;
        }
        match rec {
            Record::Raw { .. } => r.raw += 1,
            Record::Move { .. } => r.moves += 1,
            Record::Warp { .. } => r.warps += 1,
            Record::Msg { .. } => r.msgs += 1,
        }
        r.events.push(rec);
    });
}

fn request_quit(reason: Reason) {
    REC.with(|cell| {
        let mut r = cell.borrow_mut();
        if r.quit.is_none() {
            r.quit = Some(reason);
        }
    });
}

fn quit_requested() -> Option<Reason> {
    REC.with(|cell| cell.borrow().quit)
}

fn qpc() -> i64 {
    let mut v = 0i64;
    // SAFETY: the pointer is to a valid local.
    unsafe { QueryPerformanceCounter(&mut v) };
    v
}

fn qpc_frequency() -> i64 {
    let mut v = 0i64;
    // SAFETY: the pointer is to a valid local.
    unsafe { QueryPerformanceFrequency(&mut v) };
    v.max(1)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn read_u16(buf: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([buf[at], buf[at + 1]])
}

fn read_i32(buf: &[u8], at: usize) -> i32 {
    i32::from_le_bytes([buf[at], buf[at + 1], buf[at + 2], buf[at + 3]])
}

/// WM_INPUT: copy the RAWINPUT block into a stack buffer and record mouse reports.
fn on_raw_input(hraw: isize) {
    let t = qpc();
    let mut buf = [0u8; 128];
    let mut size = buf.len() as u32;
    // SAFETY: the buffer is `size` bytes long and the header size matches RAWINPUTHEADER.
    let n = unsafe {
        GetRawInputData(hraw, RID_INPUT, buf.as_mut_ptr().cast(), &mut size, RAW_HEADER_SIZE)
    };
    if n == u32::MAX || n < RAW_MOUSE_MIN_SIZE {
        return;
    }
    // RAWINPUTHEADER.dwType
    let kind = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    if kind != RIM_TYPEMOUSE {
        return;
    }
    push(Record::Raw {
        t,
        x: read_i32(&buf, RAW_MOUSE_LAST_X),
        y: read_i32(&buf, RAW_MOUSE_LAST_Y),
        flags: read_u16(&buf, RAW_MOUSE_FLAGS),
    });
}

/// Window procedure. Only records events; everything else goes to DefWindowProc.
unsafe extern "system" fn wnd_proc(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize {
    match msg {
        WM_INPUT => on_raw_input(lparam),
        WM_MOUSEMOVE => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            push(Record::Move { t: qpc(), x, y });
        }
        WM_ACTIVATE | WM_SETFOCUS | WM_KILLFOCUS | WM_MOUSEACTIVATE | WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let x = (lparam & 0xFFFF) as i16 as i32;
            let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            push(Record::Msg { t: qpc(), msg, x: if msg == WM_ACTIVATE { wparam as i32 } else { x }, y });
        }
        WM_KEYDOWN if wparam == VK_ESCAPE => request_quit(Reason::Escape),
        WM_CLOSE => {
            request_quit(Reason::Closed);
            return 0;
        }
        _ => {}
    }
    // SAFETY: forwarding the arguments the system gave us.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

pub fn run() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match args::parse(&argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("kadeh-probe: {e}");
            return ExitCode::from(2);
        }
    };
    match probe(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("kadeh-probe: {e}");
            ExitCode::FAILURE
        }
    }
}

fn probe(a: &ProbeArgs) -> Result<(), String> {
    let hz = qpc_frequency();
    let hinst = unsafe { GetModuleHandleW(std::ptr::null()) };
    let class = wide("kadeh-probe-window");
    let title = wide("kadeh-probe");
    let wc = WndClassExW {
        size: std::mem::size_of::<WndClassExW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        wnd_proc,
        cls_extra: 0,
        wnd_extra: 0,
        inst: hinst,
        icon: 0,
        cursor: 0,
        background: 0,
        menu_name: std::ptr::null(),
        class_name: class.as_ptr(),
        icon_small: 0,
    };
    // SAFETY: `wc` and the strings outlive the calls.
    if unsafe { RegisterClassExW(&wc) } == 0 {
        return Err("RegisterClassExW failed".into());
    }
    let (x0, y0) = (100, 100);
    // SAFETY: the class is registered; the title outlives the call.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_VISIBLE,
            x0,
            y0,
            a.width,
            a.height,
            0,
            0,
            hinst,
            std::ptr::null(),
        )
    };
    if hwnd == 0 {
        return Err("CreateWindowExW failed".into());
    }
    let mut client = Rect { left: 0, top: 0, right: 0, bottom: 0 };
    let mut origin = Point::default();
    // SAFETY: valid out-pointers for the duration of the calls.
    unsafe {
        GetClientRect(hwnd, &mut client);
        ClientToScreen(hwnd, &mut origin);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
    }
    let rect = ClientRect {
        x: origin.x,
        y: origin.y,
        w: client.right - client.left,
        h: client.bottom - client.top,
    };

    let dev = RawInputDevice { usage_page: 0x01, usage: 0x02, flags: RIDEV_INPUTSINK, target: hwnd };
    // SAFETY: one device description, sized as the struct.
    if unsafe { RegisterRawInputDevices(&dev, 1, std::mem::size_of::<RawInputDevice>() as u32) } == 0 {
        unsafe { DestroyWindow(hwnd) };
        return Err("RegisterRawInputDevices failed".into());
    }

    let clip = Rect {
        left: rect.x,
        top: rect.y,
        right: rect.x + rect.w,
        bottom: rect.y + rect.h,
    };
    let centre = (rect.x + rect.w / 2, rect.y + rect.h / 2);
    // SAFETY: the clip rectangle is a valid local.
    unsafe {
        ClipCursor(&clip);
        ShowCursor(0);
    }

    REC.with(|cell| cell.borrow_mut().events.clear());
    let start = qpc();
    write_ready(a, hz, start, rect, hwnd)?;

    let deadline = start.saturating_add((a.seconds * hz as f64) as i64);
    // Recentre at 1 kHz, not every loop turn: each SetCursorPos queues a WM_MOUSEMOVE that
    // wakes the loop again, which would otherwise spin.
    let frame_ticks = (hz / 1000).max(1);
    let mut next_warp = start;
    let mut msg = Msg {
        hwnd: 0,
        message: 0,
        wparam: 0,
        lparam: 0,
        time: 0,
        pt: Point::default(),
    };
    loop {
        if quit_requested().is_some() || qpc() >= deadline {
            break;
        }
        // SAFETY: no handles are passed; 1 ms timeout so the deadline is checked.
        unsafe { MsgWaitForMultipleObjects(0, std::ptr::null(), 0, 1, QS_ALLINPUT) };
        // SAFETY: `msg` is a valid out-pointer.
        while unsafe { PeekMessageW(&mut msg, 0, 0, 0, PM_REMOVE) } != 0 {
            // SAFETY: `msg` was filled in by PeekMessageW.
            unsafe {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if a.recenter {
            let now = qpc();
            if now >= next_warp {
                // SAFETY: plain call.
                unsafe { SetCursorPos(centre.0, centre.1) };
                push(Record::Warp { t: now, x: centre.0, y: centre.1 });
                next_warp = now + frame_ticks;
            }
        }
    }
    let end = qpc();
    let reason = quit_requested().unwrap_or(Reason::Timeout);

    // SAFETY: undoing the calls above; the window handle is still valid.
    unsafe {
        ClipCursor(std::ptr::null());
        ShowCursor(1);
        DestroyWindow(hwnd);
    }
    write_capture(a, hz, start, end, rect, reason)
}

fn write_ready(a: &ProbeArgs, hz: i64, start: i64, rect: ClientRect, hwnd: Hwnd) -> Result<(), String> {
    ensure_parent(&a.ready)?;
    let text = format!(
        "{{\"hwnd\":{hwnd},\"qpc_hz\":{hz},\"start\":{start},\"client\":{{\"x\":{},\"y\":{},\"w\":{},\"h\":{}}}}}\n",
        rect.x, rect.y, rect.w, rect.h
    );
    // Write then rename, so a reader never sees a half-written file.
    let tmp = format!("{}.tmp", a.ready);
    fs::write(&tmp, text).map_err(|e| format!("writing {tmp}: {e}"))?;
    fs::rename(&tmp, &a.ready).map_err(|e| format!("renaming {tmp}: {e}"))
}

fn write_capture(a: &ProbeArgs, hz: i64, start: i64, end: i64, rect: ClientRect, reason: Reason) -> Result<(), String> {
    let (events, counts) = REC.with(|cell| {
        let mut r = cell.borrow_mut();
        let events = std::mem::take(&mut r.events);
        (events, (r.raw, r.moves, r.warps, r.msgs, r.dropped))
    });
    let (raw_events, move_events, warp_events, msg_events, dropped) = counts;
    let meta = Meta {
        version: VERSION,
        qpc_hz: hz,
        start,
        end,
        recenter: a.recenter,
        client: rect,
        raw_events,
        move_events,
        warp_events,
        msg_events,
        dropped,
        reason,
    };
    ensure_parent(&a.out)?;
    let file = File::create(&a.out).map_err(|e| format!("creating {}: {e}", a.out))?;
    let mut out = BufWriter::new(file);
    format::write(&mut out, &events, &meta).map_err(|e| format!("writing {}: {e}", a.out))?;
    use std::io::Write as _;
    out.flush().map_err(|e| format!("writing {}: {e}", a.out))?;
    let secs = (end - start) as f64 / hz as f64;
    println!(
        "kadeh-probe: {raw_events} raw, {move_events} move, {warp_events} warp, {msg_events} msg events in {secs:.2} s, \
         {dropped} dropped, stopped by {reason:?}; wrote {}",
        a.out
    );
    Ok(())
}

fn ensure_parent(path: &str) -> Result<(), String> {
    match Path::new(path).parent() {
        Some(dir) if !dir.as_os_str().is_empty() => {
            fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))
        }
        _ => Ok(()),
    }
}
