//! kadeh-probe: a Windows program that receives mouse input the way an FPS game does, and
//! logs every event with a QueryPerformanceCounter timestamp. Build it with
//! `cargo build -p kadeh-probe --target x86_64-pc-windows-gnu`.

#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    win::run()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("kadeh-probe runs on Windows only: build it with --target x86_64-pc-windows-gnu");
    std::process::ExitCode::from(2)
}
