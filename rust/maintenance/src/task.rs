use std::{io, path::Path};

use windows::{
    Win32::System::{
        Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        TaskScheduler::{
            ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE, TASK_LOGON_GROUP,
            TASK_RUN_USE_SESSION_ID, TaskScheduler,
        },
        Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BSTR, VariantClear},
    },
    core::{BSTR, HRESULT},
};

const NAME: &str = "KobaProduction.RedmibookManager.Session";

pub struct Task {
    root: ITaskFolder,
    _apartment: Apartment,
}

struct Apartment;

impl Drop for Apartment {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // This thread initialized one COM apartment.
        unsafe { CoUninitialize() };
    }
}

impl Task {
    #[allow(unsafe_code)]
    pub fn connect() -> io::Result<Self> {
        let empty = VARIANT::default();
        // Task Scheduler is a local typed COM service.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .map_err(io::Error::other)?;
            let apartment = Apartment;
            let service: ITaskService =
                CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)
                    .map_err(io::Error::other)?;
            service
                .Connect(&empty, &empty, &empty, &empty)
                .map_err(io::Error::other)?;
            let root = service
                .GetFolder(&BSTR::from("\\"))
                .map_err(io::Error::other)?;
            Ok(Self {
                root,
                _apartment: apartment,
            })
        }
    }

    #[allow(unsafe_code)]
    pub fn snapshot(&self) -> io::Result<Option<BSTR>> {
        // Capture the complete task definition for rollback before modifying it.
        unsafe {
            match self.root.GetTask(&BSTR::from(NAME)) {
                Ok(task) => task.Xml().map(Some).map_err(io::Error::other),
                Err(error) if missing(&error) => Ok(None),
                Err(error) => Err(io::Error::other(error)),
            }
        }
    }

    #[allow(unsafe_code)]
    pub fn disable(&self) -> io::Result<()> {
        // A disabled logon trigger cannot start a second session during the swap.
        unsafe {
            match self.root.GetTask(&BSTR::from(NAME)) {
                Ok(task) => task
                    .SetEnabled(windows::Win32::Foundation::VARIANT_BOOL(0))
                    .map_err(io::Error::other),
                Err(error) if missing(&error) => Ok(()),
                Err(error) => Err(io::Error::other(error)),
            }
        }
    }

    pub fn register(&self, bin: &Path) -> io::Result<()> {
        let executable = xml_escape(&bin.join("koba-session.exe").to_string_lossy());
        let bin = xml_escape(&bin.to_string_lossy());
        let xml = format!(
            r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
<RegistrationInfo><Author>Koba Production</Author><Description>Koba PC Manager session</Description></RegistrationInfo>
<Triggers><LogonTrigger><Enabled>true</Enabled></LogonTrigger></Triggers>
<Principals><Principal id="User"><GroupId>S-1-5-32-545</GroupId><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
<Settings><MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
<AllowHardTerminate>false</AllowHardTerminate><StartWhenAvailable>true</StartWhenAvailable>
<RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable><Enabled>true</Enabled>
<RunOnlyIfIdle>false</RunOnlyIfIdle><ExecutionTimeLimit>PT0S</ExecutionTimeLimit></Settings>
<Actions Context="User"><Exec><Command>{executable}</Command><Arguments>--with-tray</Arguments><WorkingDirectory>{bin}</WorkingDirectory></Exec></Actions></Task>"#
        );
        self.write(&BSTR::from(xml))
    }

    #[allow(unsafe_code)]
    fn write(&self, xml: &BSTR) -> io::Result<()> {
        let empty = VARIANT::default();
        let mut group = VARIANT {
            Anonymous: VARIANT_0 {
                Anonymous: std::mem::ManuallyDrop::new(VARIANT_0_0 {
                    vt: VT_BSTR,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: VARIANT_0_0_0 {
                        bstrVal: std::mem::ManuallyDrop::new(BSTR::from("S-1-5-32-545")),
                    },
                }),
            },
        };
        // The group principal runs interactively as the signed-in user without elevation.
        let result = unsafe {
            let result = self.root.RegisterTask(
                &BSTR::from(NAME),
                xml,
                TASK_CREATE_OR_UPDATE.0,
                &group,
                &empty,
                TASK_LOGON_GROUP,
                &empty,
            );
            let _ = VariantClear(&mut group);
            result
        };
        result.map(|_| ()).map_err(io::Error::other)
    }

    #[allow(unsafe_code)]
    pub fn start_console_session(&self) -> io::Result<bool> {
        // Task Scheduler resolves the user logged on to this validated Windows session.
        unsafe {
            let session = windows_sys::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId();
            let Ok(session) = i32::try_from(session) else {
                return Ok(false);
            };
            if session == 0 {
                return Ok(false);
            }
            let task = self
                .root
                .GetTask(&BSTR::from(NAME))
                .map_err(io::Error::other)?;
            task.RunEx(
                &VARIANT::default(),
                TASK_RUN_USE_SESSION_ID.0,
                session,
                &BSTR::new(),
            )
            .map_err(io::Error::other)?;
            let mut caller_session = 0;
            Ok(
                windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId(
                    std::process::id(),
                    &mut caller_session,
                ) != 0
                    && caller_session == session as u32,
            )
        }
    }

    pub fn restore(&self, previous: Option<&BSTR>) -> io::Result<()> {
        previous.map_or_else(|| self.remove(), |xml| self.write(xml))
    }

    #[allow(unsafe_code)]
    pub fn remove(&self) -> io::Result<()> {
        match unsafe { self.root.DeleteTask(&BSTR::from(NAME), 0) } {
            Ok(()) => Ok(()),
            Err(error) if missing(&error) => Ok(()),
            Err(error) => Err(io::Error::other(error)),
        }
    }
}

fn missing(error: &windows::core::Error) -> bool {
    error.code() == HRESULT(0x8007_0002_u32 as i32)
}

fn xml_escape(path: &str) -> String {
    path.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
