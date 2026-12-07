#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod actions;
#[cfg(windows)]
mod audio;
#[cfg(any(windows, target_os = "linux"))]
mod authority;
#[cfg(any(windows, target_os = "linux"))]
mod battery_sampling;
#[cfg(windows)]
mod brightness;
#[cfg(windows)]
mod device_state;
#[cfg(windows)]
mod display;
#[cfg(windows)]
mod energy_saver;
#[cfg(windows)]
mod feedback;
#[cfg(windows)]
mod lifecycle;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(any(windows, target_os = "linux"))]
mod media;
#[cfg(windows)]
mod native_com;
#[cfg(windows)]
mod nfc;
#[cfg(target_os = "linux")]
#[path = "linux/nfc.rs"]
mod nfc;
#[cfg(windows)]
mod osd;
#[cfg(windows)]
mod power_schemes;
#[cfg(windows)]
mod power_watch;
#[cfg(windows)]
mod profile;
#[cfg(any(windows, target_os = "linux"))]
mod remote;
#[cfg(any(windows, target_os = "linux"))]
mod store;
#[cfg(windows)]
mod system_actions;
#[cfg(any(windows, target_os = "linux"))]
mod tag_memory;
#[cfg(windows)]
mod telemetry;
#[cfg(target_os = "linux")]
#[path = "linux/telemetry.rs"]
mod telemetry;
#[cfg(all(test, windows))]
mod tests;
#[cfg(any(windows, target_os = "linux"))]
mod update_schedule;
#[cfg(windows)]
mod vendor_actions;
#[cfg(windows)]
mod vendor_input;

#[cfg(windows)]
#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    use std::path::Path;

    use koba_local_ipc::{
        installed::InstalledRuntime, machine::MachineClient, read_build_identity,
    };

    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if let [operation, output] = args.as_slice()
        && operation == "--probe-installed"
    {
        return installed_probe(Path::new(output)).await;
    }
    if matches!(args.as_slice(), [command] if command == "--probe-battery") {
        let observed =
            tokio::task::spawn_blocking(|| koba_windows_native::battery::Battery::default().read())
                .await
                .map_err(std::io::Error::other)?;
        println!("{observed:#?}");
        return Ok(());
    }
    if let Some(command) = args
        .first()
        .filter(|command| *command == "--resident" || *command == "--with-tray")
    {
        let microphone = match &args[1..] {
            [] => None,
            [key, chord] if key == "--microphone-hotkey" => Some(
                chord
                    .to_str()
                    .and_then(koba_domain::shortcuts::microphone_chord)
                    .ok_or_else(usage_error)?,
            ),
            _ => return Err(usage_error()),
        };
        let runtime = InstalledRuntime::locate()?;
        let profile = profile::Profile::installed(&runtime)?;
        let settings = store::Store::open(&profile.path, None)?;
        let tray = (command == "--with-tray" && settings.tray_autostart())
            .then(|| runtime.bin.join("koba-tray.exe"));
        return serve(
            profile,
            runtime.identity,
            settings,
            HostOptions {
                devices: true,
                nfc: true,
                machine: Some(MachineClient::Installed),
                tray,
                installed_bin: Some(runtime.bin),
                print_endpoints: false,
                microphone,
            },
        )
        .await;
    }
    let [mode, name, identity_path, options @ ..] = args.as_slice() else {
        return Err(usage_error());
    };
    if mode != "--preferences" && mode != "--development" {
        return Err(usage_error());
    }
    let options = parse_options(options)?;
    if mode == "--preferences" && (options.machine_process.is_some() || options.nfc) {
        return Err(usage_error());
    }
    let profile = profile::Profile::open(name)?;
    let identity = read_build_identity(Path::new(identity_path))?;
    let settings = store::Store::open(&profile.path, options.import)?;
    serve(
        profile,
        identity,
        settings,
        HostOptions {
            devices: mode == "--development",
            nfc: options.nfc,
            machine: options.machine_process.map(MachineClient::Development),
            tray: None,
            installed_bin: None,
            print_endpoints: true,
            microphone: None,
        },
    )
    .await
}

#[cfg(windows)]
async fn installed_probe(path: &std::path::Path) -> std::io::Result<()> {
    use koba_domain::RuntimeHealth;
    use koba_local_ipc::{ViewState, installed::InstalledRuntime};
    use std::{io, time::Duration};

    let runtime = InstalledRuntime::locate()?;
    let mut devices = runtime.session()?.observe(|| {})?;
    let mut preferences = runtime.preferences()?.observe(|| {})?;
    let report = tokio::time::timeout(Duration::from_secs(12), async {
        let health = loop {
            match devices.changed().await? {
                ViewState::Observing { health, .. } | ViewState::Offline(health) => break health,
                ViewState::Failed(error) => return Err(io::Error::other(error)),
                _ => {}
            }
        };
        let preferences = preferences.changed().await?;
        Ok::<_, io::Error>(serde_json::json!({
            "compatible": health == RuntimeHealth::Ready && preferences.connected && preferences.snapshot.is_some(),
            "sessionVersion": runtime.identity.version,
            "sessionBuild": runtime.identity.build,
            "build": runtime.identity.build,
            "health": format!("{health:?}"),
        }))
    }).await??;
    let bytes = serde_json::to_vec(&report).map_err(io::Error::other)?;
    tokio::task::spawn_blocking({
        let path = path.to_owned();
        move || std::fs::write(path, bytes)
    })
    .await
    .map_err(io::Error::other)?
}

#[cfg(windows)]
struct HostOptions {
    devices: bool,
    nfc: bool,
    machine: Option<koba_local_ipc::machine::MachineClient>,
    tray: Option<std::path::PathBuf>,
    installed_bin: Option<std::path::PathBuf>,
    print_endpoints: bool,
    microphone: Option<koba_domain::shortcuts::Chord>,
}

#[cfg(windows)]
async fn serve(
    profile: profile::Profile,
    identity: koba_domain::BuildIdentity,
    store: store::Store,
    options: HostOptions,
) -> std::io::Result<()> {
    use koba_local_ipc::preference_server::PreferenceServer;
    use std::io;
    use tokio::sync::{mpsc, watch};

    let (mut authority, state, requests) = authority::Authority::new(store);
    let (metrics, projected) = watch::channel(remote::projection::Projection::default());
    let (metadata, invalidations) = mpsc::channel(1);
    let (feedback, osd_feedback) = mpsc::channel(8);
    let devices = if options.devices {
        let host = device_state::DeviceHost::bind(
            &profile.session_endpoint,
            identity.clone(),
            options.machine,
        )?;
        Some(host.with_preferences(state.clone()))
    } else {
        None
    };
    let tag = options
        .nfc
        .then(|| nfc::host::Host::bind(&profile.session_endpoint, identity.clone()))
        .transpose()?;
    let controls = if let Some(devices) = &devices {
        Some(
            actions::Host::bind(
                &profile.session_endpoint,
                identity.clone(),
                options.machine,
                devices.invalidate(),
                metadata.clone(),
                state.clone(),
            )?
            .with_feedback(feedback),
        )
    } else {
        None
    };
    if let (Some(devices), Some(controls)) = (&devices, &controls)
        && options.machine.is_some()
    {
        authority.attach_charge_reset(devices.publisher().subscribe(), controls.sender());
    }
    let installed = options.installed_bin.is_some();
    let (keys, microphone_keys) = mpsc::channel(1);
    let mut lifecycle = if installed {
        Some(lifecycle::Host::start(
            devices.as_ref().map(device_state::DeviceHost::invalidate),
            options.microphone.map(|chord| (chord, keys)),
        )?)
    } else {
        None
    };
    let catalog = if installed && let Some(devices) = &devices {
        let (sender, receiver) = watch::channel(remote::projection::PresetContext::default());
        authority.attach_catalog(receiver);
        Some(remote::projection::catalog(
            projected.clone(),
            devices.publisher().subscribe(),
            sender,
        ))
    } else {
        None
    };
    let remote = if installed {
        let (settings, updates) = authority.attach_integrations();
        match (&devices, &controls) {
            (Some(devices), Some(controls)) => Some(remote::Host::bind(remote::Binding {
                endpoint: profile.session_endpoint.clone(),
                directory: profile.path.clone(),
                identity: identity.clone(),
                settings,
                devices: devices.publisher().subscribe(),
                projected,
                preferences: state.clone(),
                nfc: tag.as_ref().map(nfc::host::Host::presence),
                invalidate: metadata,
                commands: controls.sender(),
                updates,
            })?),
            _ => None,
        }
    } else {
        None
    };
    let update_program = options
        .installed_bin
        .as_ref()
        .map(|bin| bin.join("koba-manager.exe"));
    let update_preferences = state.clone();
    let vendor = match (&devices, &controls, options.machine, options.installed_bin) {
        (Some(devices), Some(controls), Some(machine), Some(bin)) => {
            Some(vendor_actions::Host::new(
                machine,
                identity.clone(),
                state.clone(),
                devices.publisher(),
                controls,
                devices.invalidate(),
                bin,
            ))
        }
        _ => None,
    };
    let microphone = if options.microphone.is_some() {
        options
            .machine
            .zip(controls.as_ref().map(actions::Host::sender))
    } else {
        None
    };
    let osd_devices = devices
        .as_ref()
        .map(|devices| devices.publisher().subscribe());
    let osd_preferences = state.clone();
    let server = PreferenceServer::bind(&profile.endpoint, identity.clone(), state, requests)?;
    if options.print_endpoints {
        print_endpoints(&profile, devices.is_some())?;
    }
    start_tray(options.tray);

    let writer = tokio::spawn(authority.run());
    let result = tokio::select! {
        result = server.run() => result,
        result = run_devices(devices) => result,
        result = run_controls(controls) => result,
        result = run_remote(remote) => result,
        result = async move {
            if let Some(catalog) = catalog {
                tokio::try_join!(catalog, remote::projection::sample(invalidations, metrics))?;
                Ok(())
            } else {
                std::future::pending().await
            }
        } => result,
        () = run_vendor(vendor) => Ok(()),
        () = feedback::follow(osd_devices, osd_preferences, osd_feedback) => Ok(()),
        () = update_schedule::run(update_program, update_preferences) => Ok(()),
        () = microphone_shortcut(microphone, microphone_keys, identity) => Ok(()),
        result = run_nfc(tag) => result,
        signal = async {
            match &mut lifecycle {
                Some(host) => host.shutdown().await,
                None => tokio::signal::ctrl_c().await,
            }
        } => signal,
    };
    writer.await.map_err(io::Error::other)??;
    result
}

#[cfg(windows)]
fn print_endpoints(profile: &profile::Profile, devices: bool) -> std::io::Result<()> {
    use std::io::{self, Write};
    if devices {
        println!(
            "{}",
            serde_json::json!({"session": profile.session_endpoint, "preferences": profile.endpoint})
        );
    } else {
        println!("{}", profile.endpoint);
    }
    io::stdout().flush()
}

#[cfg(windows)]
fn start_tray(executable: Option<std::path::PathBuf>) {
    use std::os::windows::process::CommandExt;
    if let Some(executable) = executable
        && let Err(error) = std::process::Command::new(executable)
            .creation_flags(0x0800_0000)
            .spawn()
    {
        eprintln!("Koba PC Manager tray: {error}");
    }
}

#[cfg(windows)]
async fn microphone_shortcut(
    ports: Option<(
        koba_local_ipc::machine::MachineClient,
        tokio::sync::mpsc::Sender<koba_local_ipc::controls::ControlJob>,
    )>,
    mut keys: tokio::sync::mpsc::Receiver<()>,
    identity: koba_domain::BuildIdentity,
) {
    use koba_domain::{
        Observation,
        controls::{Control, FirmwareCommand},
    };
    if let Some((machine, actions)) = ports {
        while let Some(()) = keys.recv().await {
            if let Ok(state) = machine.firmware(&identity).await
                && let Observation::Ready(muted) = state.microphone_desired_muted
            {
                let _ = koba_local_ipc::controls::dispatch(
                    Control::Firmware(FirmwareCommand::MicrophoneMuted(!muted)),
                    &actions,
                )
                .await;
            }
        }
    }
    std::future::pending::<()>().await;
}

#[cfg(windows)]
async fn run_remote(remote: Option<remote::Host>) -> std::io::Result<()> {
    match remote {
        Some(remote) => remote.run().await,
        None => std::future::pending().await,
    }
}

#[cfg(windows)]
async fn run_vendor(vendor: Option<vendor_actions::Host>) {
    if let Some(vendor) = vendor {
        vendor.run().await;
    }
    std::future::pending::<()>().await;
}

#[cfg(windows)]
async fn run_controls(controls: Option<actions::Host>) -> std::io::Result<()> {
    match controls {
        Some(controls) => controls.run().await,
        None => std::future::pending().await,
    }
}

#[cfg(windows)]
async fn run_devices(devices: Option<device_state::DeviceHost>) -> std::io::Result<()> {
    match devices {
        Some(devices) => devices.run().await,
        None => std::future::pending().await,
    }
}

#[cfg(windows)]
async fn run_nfc(tag: Option<nfc::host::Host>) -> std::io::Result<()> {
    match tag {
        Some(tag) => tag.run().await,
        None => std::future::pending().await,
    }
}

#[cfg(windows)]
fn usage_error() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        "koba-session (--development | --preferences) <profile> <build-identity.json> [--import <settings.json>] [--machine-process <pid>] [--nfc] or --probe-battery",
    )
}

#[cfg(windows)]
#[derive(Default)]
struct ProfileOptions<'a> {
    import: Option<&'a std::path::Path>,
    machine_process: Option<std::num::NonZeroU32>,
    nfc: bool,
}

#[cfg(windows)]
fn parse_options(args: &[std::ffi::OsString]) -> std::io::Result<ProfileOptions<'_>> {
    let mut options = ProfileOptions::default();
    let mut args = args.iter();
    while let Some(key) = args.next() {
        if key == "--import" && options.import.is_none() {
            options.import = Some(std::path::Path::new(args.next().ok_or_else(usage_error)?));
        } else if key == "--machine-process" && options.machine_process.is_none() {
            options.machine_process = Some(
                args.next()
                    .and_then(|pid| pid.to_str())
                    .and_then(|pid| pid.parse().ok())
                    .ok_or_else(usage_error)?,
            );
        } else if key == "--nfc" && !options.nfc {
            options.nfc = true;
        } else {
            return Err(usage_error());
        }
    }
    Ok(options)
}

#[cfg(target_os = "linux")]
#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    linux::run().await
}

#[cfg(not(any(windows, target_os = "linux")))]
fn main() -> std::process::ExitCode {
    eprintln!("The Rust session is currently available for Windows development profiles.");
    std::process::ExitCode::FAILURE
}
