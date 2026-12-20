//! Windows services inside a bottle, driven through Wine's `sc.exe`.
//! Wine runs services under `services.exe`; drivers (`type= kernel`) are hosted in user
//! mode by `winedevice.exe`. Real kernel-mode code (kernel anti-cheat) cannot work.

use kadeh_proto::{WinService, WinServiceAction, WinServiceSpec};

/// `sc.exe` arguments that list every service with its state: `queryex type= all state= all`.
pub fn list_args() -> Vec<String> {
    todo!()
}

/// Parse `sc queryex` output (CRLF or LF) into services.
pub fn parse_queryex(output: &str) -> Vec<WinService> {
    todo!()
}

/// `sc.exe` arguments for `create` (note: `sc` wants `key= value` as two args).
pub fn install_args(spec: &WinServiceSpec) -> Vec<String> {
    todo!()
}

/// One or more `sc.exe` argument lists to run in order (Restart = stop, then start).
pub fn control_args(name: &str, action: WinServiceAction) -> Vec<Vec<String>> {
    todo!()
}
