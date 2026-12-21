//! Synthetic mouse moves through CoreGraphics (macOS only).
//!
//! A posted move carries an absolute location with fractional coordinates, plus the
//! delta fields (which are integers in the CGEvent API). Posting goes to the HID event tap,
//! so the window server and Wine see it like a real pointer move.

use std::ffi::c_void;

type EventRef = *mut c_void;

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

const K_CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
const K_CG_EVENT_LEFT_MOUSE_UP: u32 = 2;
const K_CG_EVENT_MOUSE_MOVED: u32 = 5;
const K_CG_MOUSE_BUTTON_LEFT: u32 = 0;
const K_CG_MOUSE_EVENT_DELTA_X: u32 = 4;
const K_CG_MOUSE_EVENT_DELTA_Y: u32 = 5;
const K_CG_HID_EVENT_TAP: u32 = 0;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreate(source: *const c_void) -> EventRef;
    fn CGEventGetLocation(event: EventRef) -> Point;
    fn CGEventCreateMouseEvent(source: *const c_void, kind: u32, position: Point, button: u32) -> EventRef;
    fn CGEventSetIntegerValueField(event: EventRef, field: u32, value: i64);
    fn CGEventPost(tap: u32, event: EventRef);
    fn CGWarpMouseCursorPosition(position: Point) -> i32;
    fn CGPreflightPostEventAccess() -> bool;
    fn CGRequestPostEventAccess() -> bool;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
}

/// Whether this process may post events (Accessibility on current macOS).
pub fn post_access_granted() -> bool {
    // SAFETY: no arguments.
    unsafe { CGPreflightPostEventAccess() }
}

/// Ask macOS to show the permission prompt. Returns the state at the time of the call.
pub fn request_post_access() -> bool {
    // SAFETY: no arguments.
    unsafe { CGRequestPostEventAccess() }
}

/// Current cursor position in points (global display coordinates).
pub fn cursor_position() -> Point {
    // SAFETY: a null source is allowed; the event is released below.
    unsafe {
        let ev = CGEventCreate(std::ptr::null());
        let p = CGEventGetLocation(ev);
        CFRelease(ev);
        p
    }
}

/// Move the cursor without generating an event (used to place it before a run).
pub fn warp(p: Point) {
    // SAFETY: plain call.
    unsafe { CGWarpMouseCursorPosition(p) };
}

/// Post one mouse-moved event to `to`, with the delta fields set to the rounded deltas.
pub fn post_move(to: Point, dx: f64, dy: f64) {
    post_mouse(K_CG_EVENT_MOUSE_MOVED, to, Some((dx, dy)));
}

/// Left click at `at` (down then up). Activates the window under the cursor, so later moves
/// reach it.
pub fn click(at: Point) {
    post_mouse(K_CG_EVENT_LEFT_MOUSE_DOWN, at, None);
    post_mouse(K_CG_EVENT_LEFT_MOUSE_UP, at, None);
}

fn post_mouse(kind: u32, to: Point, delta: Option<(f64, f64)>) {
    // SAFETY: the event is created, configured, posted and released here.
    unsafe {
        let ev = CGEventCreateMouseEvent(std::ptr::null(), kind, to, K_CG_MOUSE_BUTTON_LEFT);
        if let Some((dx, dy)) = delta {
            CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_DELTA_X, dx.round() as i64);
            CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_DELTA_Y, dy.round() as i64);
        }
        CGEventPost(K_CG_HID_EVENT_TAP, ev);
        CFRelease(ev);
    }
}
