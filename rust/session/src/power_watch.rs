use std::{
    collections::HashMap,
    ffi::c_void,
    io, ptr,
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use tokio::sync::mpsc;
use windows_sys::Win32::{
    Foundation::ERROR_SUCCESS,
    System::{
        Power::{
            DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY,
            PowerRegisterSuspendResumeNotification, PowerSettingRegisterNotification,
            PowerSettingUnregisterNotification, PowerUnregisterSuspendResumeNotification,
        },
        SystemServices::{GUID_ACDC_POWER_SOURCE, GUID_BATTERY_PERCENTAGE_REMAINING},
    },
    UI::WindowsAndMessaging::{
        DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND,
        PBT_POWERSETTINGCHANGE,
    },
};

static WATCHERS: LazyLock<Mutex<HashMap<usize, mpsc::Sender<()>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_ID: AtomicUsize = AtomicUsize::new(1);

pub struct PowerWatch {
    id: usize,
    parameters: Option<Box<DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS>>,
    ac: *mut c_void,
    battery: *mut c_void,
    resume: *mut c_void,
}

impl PowerWatch {
    pub fn subscribe(changes: mpsc::Sender<()>) -> io::Result<Self> {
        let id = NEXT_ID
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| io::Error::other("power notification IDs exhausted"))?;
        WATCHERS
            .lock()
            .map_err(|_| io::Error::other("power notification registration unavailable"))?
            .insert(id, changes);
        let mut result = Self {
            id,
            parameters: Some(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
                Callback: Some(on_power_change),
                // This cookie is compared as an integer, never dereferenced.
                Context: ptr::without_provenance_mut(id),
            })),
            ac: ptr::null_mut(),
            battery: ptr::null_mut(),
            resume: ptr::null_mut(),
        };
        result.register()?;
        Ok(result)
    }

    #[allow(unsafe_code)]
    fn register(&mut self) -> io::Result<()> {
        let parameters = ptr::from_mut(self.parameters.as_deref_mut().unwrap()).cast::<c_void>();
        // The callback structure remains at this address until all registrations are removed.
        // Registration may call back before returning and the cookie is already in WATCHERS.
        unsafe {
            check(PowerSettingRegisterNotification(
                &GUID_ACDC_POWER_SOURCE,
                DEVICE_NOTIFY_CALLBACK,
                parameters,
                &mut self.ac,
            ))?;
            check(PowerSettingRegisterNotification(
                &GUID_BATTERY_PERCENTAGE_REMAINING,
                DEVICE_NOTIFY_CALLBACK,
                parameters,
                &mut self.battery,
            ))?;
            check(PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                parameters,
                &mut self.resume,
            ))
        }
    }
}

impl Drop for PowerWatch {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if let Ok(mut watchers) = WATCHERS.lock() {
            watchers.remove(&self.id);
        }
        // An in-flight callback only references an opaque cookie. Remove its sender first.
        // Each non-null handle comes from its matching Windows registration function.
        let (ac, battery, resume) = unsafe {
            (
                self.ac.is_null()
                    || PowerSettingUnregisterNotification(self.ac as HPOWERNOTIFY) == ERROR_SUCCESS,
                self.battery.is_null()
                    || PowerSettingUnregisterNotification(self.battery as HPOWERNOTIFY)
                        == ERROR_SUCCESS,
                self.resume.is_null()
                    || PowerUnregisterSuspendResumeNotification(self.resume as HPOWERNOTIFY)
                        == ERROR_SUCCESS,
            )
        };
        if !(ac && battery && resume)
            && let Some(parameters) = self.parameters.take()
        {
            // Windows can still own the callback descriptor if unregistration failed.
            let _ = Box::leak(parameters);
        }
    }
}

extern "system" fn on_power_change(context: *const c_void, event: u32, _: *const c_void) -> u32 {
    if matches!(
        event,
        PBT_POWERSETTINGCHANGE | PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND
    ) && let Ok(watchers) = WATCHERS.try_lock()
        && let Some(changes) = watchers.get(&context.addr())
    {
        let _ = changes.try_send(());
    }
    ERROR_SUCCESS
}

fn check(result: u32) -> io::Result<()> {
    if result == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(result as i32))
    }
}
