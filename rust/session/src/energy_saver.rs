use std::{
    collections::HashMap,
    ffi::c_void,
    mem::{size_of, transmute},
    ptr,
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use koba_domain::controls::Outcome;
use windows_sys::{
    Win32::{
        Foundation::{ERROR_SUCCESS, STATUS_ACCESS_DENIED},
        System::{
            LibraryLoader::{GetModuleHandleW, GetProcAddress},
            Power::{
                DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY, POWERBROADCAST_SETTING,
                PowerSettingRegisterNotification, PowerSettingUnregisterNotification,
            },
        },
        UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_POWERSETTINGCHANGE},
    },
    core::GUID,
};

const ENERGY_SAVER: GUID = GUID::from_u128(0x550e8400_e29b_41d4_a716_446655440000);
const MANUAL_OVERRIDE: u64 = 0x41c6013da3bc3075;
const INITIAL: Duration = Duration::from_millis(1_500);
const CONFIRM: Duration = Duration::from_millis(2_500);

static LISTENERS: LazyLock<Mutex<HashMap<usize, mpsc::SyncSender<bool>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_ID: AtomicUsize = AtomicUsize::new(1);

pub struct Observation {
    pub controllable: bool,
    pub enabled: bool,
}

pub fn observe() -> Result<Observation, Outcome> {
    let subscription = Subscription::open()?;
    let enabled = subscription.initial()?;
    let controllable = Manual::resolve().and_then(|native| native.read()).is_some();
    Ok(Observation {
        controllable,
        enabled,
    })
}

pub fn set(requested: bool) -> Outcome {
    match apply(requested) {
        Ok(outcome) | Err(outcome) => outcome,
    }
}

fn apply(requested: bool) -> Result<Outcome, Outcome> {
    let subscription = Subscription::open()?;
    let initial = subscription.initial()?;
    let native = Manual::resolve().ok_or(Outcome::Unsupported)?;
    let (observed, stamp) = native.read().ok_or(Outcome::Unsupported)?;
    let desired = if requested { 1_u32 } else { 2_u32 };
    if observed != desired {
        native.update(desired, stamp)?;
    }
    if initial == requested {
        return Ok(Outcome::Confirmed);
    }
    if subscription.wait_for(requested) {
        Ok(Outcome::Confirmed)
    } else {
        Ok(Outcome::Unconfirmed)
    }
}

type Query = unsafe extern "system" fn(
    *const u64,
    *const c_void,
    *const c_void,
    *mut u32,
    *mut c_void,
    *mut u32,
) -> i32;
type Update = unsafe extern "system" fn(
    *const u64,
    *const c_void,
    u32,
    *const c_void,
    *const c_void,
    u32,
    u32,
) -> i32;

struct Manual {
    query: Query,
    update: Update,
}

impl Manual {
    #[allow(unsafe_code)]
    fn resolve() -> Option<Self> {
        let module: Vec<_> = "ntdll.dll".encode_utf16().chain([0]).collect();
        // Resolve only the two known functions and qualify the state payload before use.
        unsafe {
            let module = GetModuleHandleW(module.as_ptr());
            if module.is_null() {
                return None;
            }
            let query = GetProcAddress(module, c"NtQueryWnfStateData".as_ptr().cast())?;
            let update = GetProcAddress(module, c"NtUpdateWnfStateData".as_ptr().cast())?;
            Some(Self {
                query: transmute::<unsafe extern "system" fn() -> isize, Query>(query),
                update: transmute::<unsafe extern "system" fn() -> isize, Update>(update),
            })
        }
    }

    #[allow(unsafe_code)]
    fn read(&self) -> Option<(u32, u32)> {
        let mut stamp = 0;
        let mut value = 0_u32;
        let mut length = size_of::<u32>() as u32;
        // This qualified state supplies one DWORD and a matching-change stamp.
        let status = unsafe {
            (self.query)(
                &MANUAL_OVERRIDE,
                ptr::null(),
                ptr::null(),
                &mut stamp,
                ptr::from_mut(&mut value).cast(),
                &mut length,
            )
        };
        (status >= 0 && length as usize == size_of::<u32>() && matches!(value, 1 | 2))
            .then_some((value, stamp))
    }

    #[allow(unsafe_code)]
    fn update(&self, desired: u32, stamp: u32) -> Result<(), Outcome> {
        // Check the stamp so a concurrent native state change cannot be overwritten.
        let status = unsafe {
            (self.update)(
                &MANUAL_OVERRIDE,
                ptr::from_ref(&desired).cast(),
                size_of::<u32>() as u32,
                ptr::null(),
                ptr::null(),
                stamp,
                1,
            )
        };
        if status >= 0 {
            Ok(())
        } else if status == STATUS_ACCESS_DENIED {
            Err(Outcome::Denied)
        } else {
            Err(Outcome::Unconfirmed)
        }
    }
}

struct Subscription {
    id: usize,
    parameters: Option<Box<DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS>>,
    handle: *mut c_void,
    updates: mpsc::Receiver<bool>,
}

impl Subscription {
    #[allow(unsafe_code)]
    fn open() -> Result<Self, Outcome> {
        let id = NEXT_ID
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| Outcome::Failed)?;
        let (sender, updates) = mpsc::sync_channel(4);
        LISTENERS
            .lock()
            .map_err(|_| Outcome::Failed)?
            .insert(id, sender);
        let mut result = Self {
            id,
            updates,
            handle: ptr::null_mut(),
            parameters: Some(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
                Callback: Some(on_setting),
                Context: ptr::without_provenance_mut(id),
            })),
        };
        let parameters = ptr::from_mut(result.parameters.as_deref_mut().ok_or(Outcome::Failed)?);
        // The initialized callback descriptor remains allocated for the subscription.
        if unsafe {
            PowerSettingRegisterNotification(
                &ENERGY_SAVER,
                DEVICE_NOTIFY_CALLBACK,
                parameters.cast(),
                &mut result.handle,
            )
        } != ERROR_SUCCESS
        {
            return Err(Outcome::Unsupported);
        }
        Ok(result)
    }

    fn initial(&self) -> Result<bool, Outcome> {
        self.updates
            .recv_timeout(INITIAL)
            .map_err(|_| Outcome::Unavailable)
    }

    fn wait_for(&self, expected: bool) -> bool {
        let deadline = Instant::now() + CONFIRM;
        while let Ok(observed) = self
            .updates
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            if observed == expected {
                return true;
            }
        }
        false
    }
}

impl Drop for Subscription {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if let Ok(mut listeners) = LISTENERS.lock() {
            listeners.remove(&self.id);
        }
        // Remove the cookie before unregistering so any late callback cannot reach this consumer.
        if !self.handle.is_null()
            && unsafe { PowerSettingUnregisterNotification(self.handle as HPOWERNOTIFY) }
                != ERROR_SUCCESS
            && let Some(parameters) = self.parameters.take()
        {
            let _ = Box::leak(parameters);
        }
    }
}

#[allow(unsafe_code)]
unsafe extern "system" fn on_setting(
    context: *const c_void,
    kind: u32,
    payload: *const c_void,
) -> u32 {
    if kind != PBT_POWERSETTINGCHANGE || payload.is_null() {
        return ERROR_SUCCESS;
    }
    // Power notifications provide the header and DataLength trailing bytes for this callback.
    let update = payload.cast::<POWERBROADCAST_SETTING>();
    let setting = unsafe { ptr::addr_of!((*update).PowerSetting).read_unaligned() };
    let length = unsafe { ptr::addr_of!((*update).DataLength).read_unaligned() };
    if setting.data1 != ENERGY_SAVER.data1
        || setting.data2 != ENERGY_SAVER.data2
        || setting.data3 != ENERGY_SAVER.data3
        || setting.data4 != ENERGY_SAVER.data4
        || length != 4
    {
        return ERROR_SUCCESS;
    }
    let value = unsafe { ptr::addr_of!((*update).Data).cast::<u32>().read_unaligned() };
    if value <= 2
        && let Ok(listeners) = LISTENERS.lock()
        && let Some(sender) = listeners.get(&context.addr())
    {
        let _ = sender.try_send(value != 0);
    }
    ERROR_SUCCESS
}
