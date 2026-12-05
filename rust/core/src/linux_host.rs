use std::{
    io::{self, Read},
    path::Path,
};

use koba_domain::device_profile::DeviceProfile;
use koba_local_ipc::{
    machine::{MachineClient, MachineServer},
    read_build_identity,
};

pub fn run() -> io::Result<()> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        match arguments.as_slice() {
            [command] if command == "--service" => serve().await,
            [command] if command == "--probe" => {
                let expected = read_build_identity(
                    &std::env::current_exe()?.with_file_name("build-identity.json"),
                )?;
                let identity = MachineClient::Installed.identity().await?;
                let profile = MachineClient::Installed.profile(&expected).await?;
                println!("{identity:?}\n{profile:?}");
                Ok(())
            }
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected --service or --probe",
            )),
        }
    })
}

async fn serve() -> io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let identity =
        read_build_identity(&std::env::current_exe()?.with_file_name("build-identity.json"))?;
    let server = MachineServer::bind(identity)?;
    let profile = tokio::task::spawn_blocking(profile)
        .await
        .map_err(io::Error::other)?;
    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        result = server.run(profile) => result,
        _ = terminate.recv() => Ok(()),
        signal = tokio::signal::ctrl_c() => signal,
    }
}

fn profile() -> DeviceProfile {
    let root = Path::new("/sys/class/dmi/id");
    DeviceProfile {
        manufacturer: line(root, "sys_vendor"),
        model: line(root, "product_name"),
        board_model: line(root, "board_name"),
        bios_vendor: line(root, "bios_vendor"),
        bios_version: line(root, "bios_version"),
        bios_date: line(root, "bios_date"),
        controller_version: line(root, "ec_firmware_release"),
    }
}

fn line(root: &Path, name: &str) -> String {
    let mut result = String::new();
    let length = std::fs::File::open(root.join(name))
        .and_then(|file| file.take(512).read_to_string(&mut result));
    if length.is_ok() {
        result.trim().to_owned()
    } else {
        String::new()
    }
}
