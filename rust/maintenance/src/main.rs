#[cfg(windows)]
mod install;
#[cfg(windows)]
mod machine;
#[cfg(windows)]
mod payload;
#[cfg(windows)]
mod restart;
#[cfg(windows)]
mod task;

#[cfg(windows)]
fn main() -> std::io::Result<()> {
    use std::{ffi::OsStr, io, path::Path};
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [operation, directory] if operation == "--verify-payload" => {
            payload::verify(Path::new(directory)).map(|_| ())
        }
        [operation] if operation == OsStr::new("--install") => install::install(),
        [operation] if operation == OsStr::new("--uninstall") => install::uninstall(),
        [operation] if operation == OsStr::new("--restart-runtime") => install::restart_runtime(),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Koba PC Manager Maintenance received an invalid command",
        )),
    }
}

#[cfg(target_os = "linux")]
mod linux_update;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    match linux_update::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Koba PC Manager Maintenance: {error}");
            std::process::ExitCode::from(if error.kind() == std::io::ErrorKind::InvalidData {
                3
            } else {
                1
            })
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::FAILURE
}
