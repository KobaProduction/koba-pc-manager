use std::{
    ffi::OsString,
    io::{self, Write},
    num::NonZeroU32,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use koba_local_ipc::{
    installed::machine_policy_directory,
    machine::{MachineClient, MachineServer, SERVICE_NAME},
    read_build_identity,
};
use koba_windows_native::battery::Battery;
use tokio::sync::watch;
use windows_service::{
    define_windows_service,
    service::{
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
        ServiceType,
    },
    service_control_handler::{self, ServiceControlHandlerResult, ServiceStatusHandle},
    service_dispatcher,
};

use crate::{firmware, policy, smb};

const START_HINT: Duration = Duration::from_secs(3);

pub fn run() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [mode] if mode == "--probe-firmware" => {
            println!("{:#?}", firmware::read()?);
            Ok(())
        }
        [mode] if mode == "--service" => {
            service_dispatcher::start(SERVICE_NAME, ffi_main).map_err(io::Error::other)
        }
        [mode] if mode == "--probe" => runtime()?.block_on(async {
            println!("{:#?}", MachineClient::Installed.identity().await?);
            Ok(())
        }),
        [mode, manifest] if mode == "--development" => {
            runtime()?.block_on(development(Path::new(manifest)))
        }
        [mode, manifest] if mode == "--firmware-installed" => runtime()?.block_on(async {
            let expected = read_build_identity(Path::new(manifest))?;
            println!("{:#?}", MachineClient::Installed.firmware(&expected).await?);
            Ok(())
        }),
        [mode, pid, manifest]
            if mode == "--profile-development" || mode == "--firmware-development" =>
        {
            runtime()?.block_on(async {
                let pid = pid
                    .to_str()
                    .and_then(|pid| pid.parse::<NonZeroU32>().ok())
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "expected Windows process ID")
                    })?;
                let client = MachineClient::Development(pid);
                let expected = read_build_identity(Path::new(manifest))?;
                if mode == "--profile-development" {
                    println!("{:#?}", client.profile(&expected).await?);
                } else {
                    println!("{:#?}", client.firmware(&expected).await?);
                }
                Ok(())
            })
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            concat!(
                "koba-core --service | --probe | --probe-firmware\n",
                "koba-core --development <build-identity.json>\n",
                "koba-core --profile-development <pid> <build-identity.json>\n",
                "koba-core --firmware-development <pid> <build-identity.json>\n",
                "koba-core --firmware-installed <build-identity.json>"
            ),
        )),
    }
}

fn runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

async fn development(manifest: &Path) -> io::Result<()> {
    let server = MachineServer::bind_development(read_build_identity(manifest)?)?;
    println!("{}", serde_json::json!({"pid": std::process::id()}));
    io::stdout().flush()?;
    tokio::select! {
        result = server.run(smb::read, firmware::read) => result,
        signal = tokio::signal::ctrl_c() => signal,
    }
}

define_windows_service!(ffi_main, service_main);

fn service_main(_: Vec<OsString>) {
    if let Err(error) = serve_installed() {
        eprintln!("Koba machine service: {error}");
    }
}

fn serve_installed() -> io::Result<()> {
    let (request_stop, mut stop) = watch::channel(false);
    let handle = service_control_handler::register(SERVICE_NAME, move |event| match event {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            request_stop.send_replace(true);
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    })
    .map_err(io::Error::other)?;
    report(&handle, ServiceState::StartPending, 0)?;
    let result = runtime().and_then(|runtime| {
        let result = runtime.block_on(async {
            let manifest = std::env::current_exe()?.with_file_name("build-identity.json");
            let authority = Arc::new(Mutex::new(policy::Authority::open(
                machine_policy_directory()?,
                NativeFirmware,
                Battery::default(),
            )?));
            let writes = authority.clone();
            let reads = authority.clone();
            let server = MachineServer::bind_installed(read_build_identity(&manifest)?)?
                .with_mutations(move |command| match writes.try_lock() {
                    Ok(authority) => authority.apply(command),
                    Err(std::sync::TryLockError::WouldBlock) => {
                        koba_domain::controls::Outcome::Busy
                    }
                    Err(std::sync::TryLockError::Poisoned(_)) => {
                        koba_domain::controls::Outcome::Unknown
                    }
                });
            let firmware_slot = server.firmware_slot();
            report(&handle, ServiceState::Running, 0)?;
            tokio::select! {
                result = server.run(smb::read, move || {
                    match reads.try_lock() {
                        Ok(authority) => authority.read(),
                        Err(std::sync::TryLockError::WouldBlock) => Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "machine policy is busy",
                        )),
                        Err(std::sync::TryLockError::Poisoned(_)) => {
                            Err(io::Error::other("machine policy is unavailable"))
                        }
                    }
                }) => result,
                result = maintain_charge(authority, firmware_slot) => result,
                signal = stop.wait_for(|requested| *requested) => {
                    signal.map_err(io::Error::other)?;
                    report(&handle, ServiceState::StopPending, 0)
                },
            }
        });
        runtime.shutdown_timeout(Duration::from_secs(2));
        result
    });
    report(
        &handle,
        ServiceState::Stopped,
        if result.is_ok() { 0 } else { 31 },
    )?;
    result
}

async fn maintain_charge(
    authority: Arc<Mutex<policy::Authority<NativeFirmware, Battery>>>,
    firmware_slot: Arc<tokio::sync::Mutex<()>>,
) -> io::Result<()> {
    let mut timer = tokio::time::interval(Duration::from_secs(10));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        timer.tick().await;
        let Ok(slot) = firmware_slot.clone().try_lock_owned() else {
            continue;
        };
        let worker = authority.clone();
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            if let Ok(mut authority) = worker.try_lock() {
                authority.maintain(true);
            }
        })
        .await
        .map_err(io::Error::other)?;
    }
}

struct NativeFirmware;

impl policy::FirmwarePort for NativeFirmware {
    type Connection = firmware::Control;

    fn read(&self) -> io::Result<koba_domain::firmware::FirmwareObservations> {
        firmware::read()
    }

    fn connect(&self) -> Result<Self::Connection, koba_domain::controls::Outcome> {
        firmware::Control::open()
    }
}

impl policy::FirmwareConnection for firmware::Control {
    fn charge(&self) -> Result<koba_domain::ChargeLimit, koba_domain::controls::Outcome> {
        self.charge()
    }

    fn verify(
        &self,
        command: koba_domain::controls::FirmwareCommand,
    ) -> Result<bool, koba_domain::controls::Outcome> {
        self.verify(command)
    }

    fn set(
        &self,
        command: koba_domain::controls::FirmwareCommand,
    ) -> koba_domain::controls::Outcome {
        self.set(command)
    }
}

impl policy::BatteryPort for Battery {
    fn read(&mut self) -> koba_domain::Observation<koba_domain::BatteryTelemetry> {
        self.read()
    }
}

fn report(handle: &ServiceStatusHandle, service_state: ServiceState, exit: u32) -> io::Result<()> {
    let pending = matches!(
        service_state,
        ServiceState::StartPending | ServiceState::StopPending
    );
    handle
        .set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: service_state,
            controls_accepted: if service_state == ServiceState::Running {
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
            } else {
                ServiceControlAccept::empty()
            },
            exit_code: ServiceExitCode::Win32(exit),
            checkpoint: u32::from(pending),
            wait_hint: if pending { START_HINT } else { Duration::ZERO },
            process_id: None,
        })
        .map_err(io::Error::other)
}
