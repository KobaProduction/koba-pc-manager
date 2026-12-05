#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod windows_dashboard;
#[cfg(windows)]
mod windows_restart;

#[cfg(windows)]
fn main() -> std::io::Result<()> {
    windows::run(
        std::env::args_os()
            .skip(1)
            .any(|arg| arg == "--open-dashboard"),
    )
}

#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    linux::run().await
}

#[cfg(not(any(windows, target_os = "linux")))]
fn main() -> std::process::ExitCode {
    eprintln!("Koba PC Manager does not have a tray host on this platform.");
    std::process::ExitCode::FAILURE
}
