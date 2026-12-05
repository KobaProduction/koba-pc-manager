#[cfg(windows)]
mod firmware;
#[cfg(windows)]
mod host;
#[cfg(windows)]
mod policy;
#[cfg(windows)]
mod smb;

#[cfg(windows)]
fn main() -> std::io::Result<()> {
    host::run()
}

#[cfg(target_os = "linux")]
mod linux_host;

#[cfg(target_os = "linux")]
fn main() -> std::io::Result<()> {
    linux_host::run()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn main() -> std::process::ExitCode {
    eprintln!("Koba PC Manager does not have a machine host on this platform.");
    std::process::ExitCode::FAILURE
}
