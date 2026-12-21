//! Physical pointer reports through IOHIDManager (macOS only).
//!
//! Reads relative X and Y values (usage page 0x01, usages 0x30 and 0x31) from every pointing
//! device. Needs Input Monitoring permission for the process that runs it. Without it,
//! IOHIDManagerOpen returns kIOReturnNotPermitted and the caller prints a hint.

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use crate::clock;

/// kIOReturnNotPermitted (iokit_common_err(0x2e2)).
pub const K_IO_RETURN_NOT_PERMITTED: i32 = 0xE000_02E2_u32 as i32;

const K_HID_PAGE_GENERIC_DESKTOP: u32 = 0x01;
const K_HID_USAGE_X: u32 = 0x30;
const K_HID_USAGE_Y: u32 = 0x31;
const K_IOHID_REQUEST_TYPE_LISTEN_EVENT: u32 = 1;
const K_IOHID_ACCESS_GRANTED: u32 = 0;
const K_IOHID_ACCESS_DENIED: u32 = 1;

/// One relative axis value from a pointing device.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeviceValue {
    /// Mach time, nanoseconds.
    pub t_ns: i64,
    /// True for X, false for Y.
    pub x_axis: bool,
    pub value: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMonitoring {
    Granted,
    Denied,
    Unknown,
}

#[derive(Debug, thiserror::Error)]
pub enum HidError {
    #[error("Input Monitoring permission is missing for this process")]
    NotPermitted,
    #[error("IOHIDManagerOpen failed with 0x{0:08x}")]
    Open(u32),
    #[error("the HID thread died before it started")]
    Thread,
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOHIDManagerCreate(allocator: *const c_void, options: u32) -> *mut c_void;
    fn IOHIDManagerSetDeviceMatching(manager: *mut c_void, matching: *const c_void);
    fn IOHIDManagerRegisterInputValueCallback(
        manager: *mut c_void,
        callback: extern "C" fn(*mut c_void, i32, *mut c_void, *mut c_void),
        context: *mut c_void,
    );
    fn IOHIDManagerScheduleWithRunLoop(manager: *mut c_void, run_loop: *mut c_void, mode: *const c_void);
    fn IOHIDManagerUnscheduleFromRunLoop(manager: *mut c_void, run_loop: *mut c_void, mode: *const c_void);
    fn IOHIDManagerOpen(manager: *mut c_void, options: u32) -> i32;
    fn IOHIDManagerClose(manager: *mut c_void, options: u32) -> i32;
    fn IOHIDValueGetElement(value: *mut c_void) -> *mut c_void;
    fn IOHIDValueGetIntegerValue(value: *mut c_void) -> isize;
    fn IOHIDValueGetTimeStamp(value: *mut c_void) -> u64;
    fn IOHIDElementGetUsagePage(element: *mut c_void) -> u32;
    fn IOHIDElementGetUsage(element: *mut c_void) -> u32;
    fn IOHIDCheckAccess(request: u32) -> u32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRunLoopGetCurrent() -> *mut c_void;
    fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, return_after_source: bool) -> i32;
    static kCFRunLoopDefaultMode: *const c_void;
    fn CFRelease(cf: *const c_void);
}

/// Whether this process may read the keyboard and pointer (Input Monitoring).
pub fn input_monitoring() -> InputMonitoring {
    // SAFETY: plain call with a request constant.
    match unsafe { IOHIDCheckAccess(K_IOHID_REQUEST_TYPE_LISTEN_EVENT) } {
        K_IOHID_ACCESS_GRANTED => InputMonitoring::Granted,
        K_IOHID_ACCESS_DENIED => InputMonitoring::Denied,
        _ => InputMonitoring::Unknown,
    }
}

/// A running capture. Stop it to get the values.
pub struct Capture {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<Vec<DeviceValue>>,
}

impl Capture {
    /// Open the pointer devices and start collecting on a thread with its own run loop.
    pub fn start() -> Result<Capture, HidError> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), HidError>>();
        let stop2 = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("kadeh-hid".into())
            .spawn(move || collect(stop2, ready_tx))
            .map_err(|_| HidError::Thread)?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Capture { stop, thread }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => Err(HidError::Thread),
        }
    }

    /// Stop collecting and return every value seen, in arrival order.
    pub fn finish(self) -> Vec<DeviceValue> {
        self.stop.store(true, Ordering::SeqCst);
        self.thread.join().unwrap_or_default()
    }
}

fn collect(stop: Arc<AtomicBool>, ready: std::sync::mpsc::Sender<Result<(), HidError>>) -> Vec<DeviceValue> {
    let mut values: Vec<DeviceValue> = Vec::new();
    // SAFETY: the manager is created, used and released on this thread. The context pointer
    // refers to `values`, which lives until after the manager is closed and released.
    unsafe {
        let manager = IOHIDManagerCreate(std::ptr::null(), 0);
        if manager.is_null() {
            let _ = ready.send(Err(HidError::Open(0)));
            return values;
        }
        IOHIDManagerSetDeviceMatching(manager, std::ptr::null());
        let ctx: *mut Vec<DeviceValue> = &mut values;
        IOHIDManagerRegisterInputValueCallback(manager, on_value, ctx.cast());
        let run_loop = CFRunLoopGetCurrent();
        IOHIDManagerScheduleWithRunLoop(manager, run_loop, kCFRunLoopDefaultMode);
        let rc = IOHIDManagerOpen(manager, 0);
        if rc != 0 {
            IOHIDManagerUnscheduleFromRunLoop(manager, run_loop, kCFRunLoopDefaultMode);
            CFRelease(manager);
            let err = if rc == K_IO_RETURN_NOT_PERMITTED { HidError::NotPermitted } else { HidError::Open(rc as u32) };
            let _ = ready.send(Err(err));
            return values;
        }
        let _ = ready.send(Ok(()));
        while !stop.load(Ordering::SeqCst) {
            CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.05, false);
        }
        IOHIDManagerClose(manager, 0);
        IOHIDManagerUnscheduleFromRunLoop(manager, run_loop, kCFRunLoopDefaultMode);
        CFRelease(manager);
    }
    values
}

extern "C" fn on_value(context: *mut c_void, _result: i32, _sender: *mut c_void, value: *mut c_void) {
    // SAFETY: `context` is the `Vec` pointer set in `collect`, used only on that thread.
    // `value` is the IOHIDValueRef the system passes to this callback.
    unsafe {
        let element = IOHIDValueGetElement(value);
        if IOHIDElementGetUsagePage(element) != K_HID_PAGE_GENERIC_DESKTOP {
            return;
        }
        let usage = IOHIDElementGetUsage(element);
        if usage != K_HID_USAGE_X && usage != K_HID_USAGE_Y {
            return;
        }
        let values = &mut *(context as *mut Vec<DeviceValue>);
        values.push(DeviceValue {
            t_ns: clock::ticks_to_ns(IOHIDValueGetTimeStamp(value)),
            x_axis: usage == K_HID_USAGE_X,
            value: IOHIDValueGetIntegerValue(value) as i64,
        });
    }
}
