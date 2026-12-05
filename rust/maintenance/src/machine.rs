use std::{
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use koba_domain::BuildIdentity;
use koba_local_ipc::{
    installed::machine_policy_directory,
    machine::{MachineClient, SERVICE_NAME},
};
use windows_service::{
    service::{
        Service, ServiceAccess, ServiceErrorControl, ServiceInfo, ServiceStartType, ServiceState,
        ServiceType,
    },
    service_manager::{ServiceManager, ServiceManagerAccess},
};
use windows_sys::Win32::Foundation::{ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_NOT_ACTIVE};

pub struct Host(ServiceManager);

pub struct Previous {
    binary: PathBuf,
    start_type: ServiceStartType,
    running: bool,
}

impl Host {
    pub fn connect() -> io::Result<Self> {
        ServiceManager::local_computer(
            None::<&str>,
            ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
        )
        .map(Self)
        .map_err(io::Error::other)
    }

    fn service(&self) -> io::Result<Option<Service>> {
        match self.0.open_service(
            SERVICE_NAME,
            ServiceAccess::QUERY_CONFIG
                | ServiceAccess::CHANGE_CONFIG
                | ServiceAccess::QUERY_STATUS
                | ServiceAccess::START
                | ServiceAccess::STOP
                | ServiceAccess::DELETE,
        ) {
            Ok(service) => Ok(Some(service)),
            Err(windows_service::Error::Winapi(error))
                if error.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) =>
            {
                Ok(None)
            }
            Err(error) => Err(io::Error::other(error)),
        }
    }

    pub fn snapshot(&self, bin: &Path) -> io::Result<Option<Previous>> {
        let Some(service) = self.service()? else {
            return Ok(None);
        };
        let config = service.query_config().map_err(io::Error::other)?;
        let binary = ["koba-core.exe", "redmibook-service.exe"]
            .into_iter()
            .map(|name| bin.join(name))
            .find(|path| {
                format!("\"{}\" --service", path.display())
                    .eq_ignore_ascii_case(&config.executable_path.to_string_lossy())
            })
            .ok_or_else(|| io::Error::other("unexpected existing machine-service command"))?;
        let running = service
            .query_status()
            .map_err(io::Error::other)?
            .current_state
            != ServiceState::Stopped;
        Ok(Some(Previous {
            binary,
            start_type: config.start_type,
            running,
        }))
    }

    pub fn stop(&self) -> io::Result<()> {
        if let Some(service) = self.service()? {
            stop(&service)?;
        }
        Ok(())
    }

    pub fn restart_existing(&self) -> io::Result<()> {
        let service = self
            .service()?
            .ok_or_else(|| io::Error::other("the machine service is not registered"))?;
        self.stop()?;
        service.start::<&str>(&[]).map_err(io::Error::other)?;
        wait(&service, ServiceState::Running)
    }

    pub fn register(&self, bin: &Path, identity: &BuildIdentity) -> io::Result<()> {
        protect_policy()?;
        let service = self.configure(&bin.join("koba-core.exe"), ServiceStartType::AutoStart)?;
        service.start::<&str>(&[]).map_err(io::Error::other)?;
        wait(&service, ServiceState::Running)?;
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(async {
                let reported = MachineClient::Installed.identity().await?;
                if reported.build != *identity {
                    return Err(io::Error::other(
                        "installed machine service reported an incompatible build",
                    ));
                }
                Ok(())
            })
    }

    fn configure(&self, binary: &Path, start_type: ServiceStartType) -> io::Result<Service> {
        let config = ServiceInfo {
            name: SERVICE_NAME.into(),
            display_name: "Koba PC Manager".into(),
            service_type: ServiceType::OWN_PROCESS,
            start_type,
            error_control: ServiceErrorControl::Normal,
            executable_path: binary.to_owned(),
            launch_arguments: vec!["--service".into()],
            dependencies: Vec::new(),
            account_name: Some("NT AUTHORITY\\LocalService".into()),
            account_password: None,
        };
        if let Some(service) = self.service()? {
            service.change_config(&config).map_err(io::Error::other)?;
            return Ok(service);
        }
        self.0
            .create_service(&config, ServiceAccess::QUERY_STATUS | ServiceAccess::START)
            .map_err(io::Error::other)
    }

    pub fn restore(&self, previous: Option<&Previous>) -> io::Result<()> {
        let Some(previous) = previous else {
            return self.remove();
        };
        let service = self.configure(&previous.binary, previous.start_type)?;
        if previous.running {
            service.start::<&str>(&[]).map_err(io::Error::other)?;
            wait(&service, ServiceState::Running)?;
        }
        Ok(())
    }

    pub fn remove(&self) -> io::Result<()> {
        if let Some(service) = self.service()? {
            stop(&service)?;
            service.delete().map_err(io::Error::other)?;
        }
        Ok(())
    }
}

fn stop(service: &Service) -> io::Result<()> {
    let status = service.query_status().map_err(io::Error::other)?;
    if status.current_state == ServiceState::Stopped {
        return Ok(());
    }
    if status.current_state != ServiceState::StopPending {
        match service.stop() {
            Err(windows_service::Error::Winapi(error))
                if error.raw_os_error() == Some(ERROR_SERVICE_NOT_ACTIVE as i32) => {}
            other => {
                other.map_err(io::Error::other)?;
            }
        }
    }
    wait(service, ServiceState::Stopped)
}

fn wait(service: &Service, desired: ServiceState) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(16);
    loop {
        let observed = service.query_status().map_err(io::Error::other)?;
        if observed.current_state == desired {
            return Ok(());
        }
        if (desired == ServiceState::Running && observed.current_state == ServiceState::Stopped)
            || Instant::now() >= deadline
        {
            return Err(io::Error::other(format!(
                "machine service did not reach {desired:?}: {observed:?}"
            )));
        }
        // Only the elevated setup worker waits on the SCM's bounded state transition.
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[allow(unsafe_code)]
fn protect_policy() -> io::Result<()> {
    use std::{os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::{
        Foundation::{ERROR_SUCCESS, LocalFree},
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
                SE_FILE_OBJECT, SetNamedSecurityInfoW,
            },
            DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl,
            PROTECTED_DACL_SECURITY_INFORMATION,
        },
    };
    let path = machine_policy_directory()?;
    std::fs::create_dir_all(&path)?;
    for ancestor in path.ancestors().take(3) {
        crate::payload::directory(ancestor)?;
    }
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let sddl: Vec<_> = "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;LS)"
        .encode_utf16()
        .chain([0])
        .collect();
    let mut descriptor = ptr::null_mut();
    // The DACL belongs to the LocalFree-managed descriptor until SetNamedSecurityInfo returns.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            ptr::null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut acl = ptr::null_mut();
        let mut present = 0;
        let mut defaulted = 0;
        let result =
            if GetSecurityDescriptorDacl(descriptor, &mut present, &mut acl, &mut defaulted) != 0
                && present != 0
            {
                match SetNamedSecurityInfoW(
                    path.as_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    acl,
                    ptr::null_mut(),
                ) {
                    ERROR_SUCCESS => Ok(()),
                    code => Err(io::Error::from_raw_os_error(code as i32)),
                }
            } else {
                Err(io::Error::other(
                    "could not initialize machine policy permissions",
                ))
            };
        LocalFree(descriptor);
        result
    }
}
