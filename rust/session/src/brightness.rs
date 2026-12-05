use std::{mem::ManuallyDrop, ptr, sync::Mutex};

use koba_domain::controls::{Outcome, Percent};
use windows::{
    Win32::{
        Foundation::{E_ACCESSDENIED, E_FAIL, E_POINTER, E_UNEXPECTED},
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, IGlobalInterfaceTable,
            },
            Variant::{
                VAR_CHANGE_FLAGS, VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BSTR, VT_I4,
                VT_UI4, VariantChangeType, VariantClear,
            },
            Wmi::{
                IWbemCallResult, IWbemClassObject, IWbemContext, IWbemServices,
                WBEM_E_ACCESS_DENIED, WBEM_E_INVALID_CLASS, WBEM_E_INVALID_NAMESPACE,
                WBEM_E_NOT_FOUND, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
                WBEM_GENERIC_FLAG_TYPE, WBEM_S_FALSE, WBEM_S_NO_ERROR,
            },
        },
    },
    core::{BSTR, Error, GUID, HRESULT, Interface, PCWSTR, w},
};

use crate::native_com::Apartment;

const WAIT_MS: i32 = 1_500;
const GLOBAL_INTERFACE_TABLE: GUID = GUID::from_u128(0x00000323_0000_0000_c000_000000000046);
const OBSERVE_QUERY: &str = "SELECT * FROM WmiMonitorBrightness WHERE Active=TRUE";
const CHANGE_QUERY: &str = "SELECT * FROM WmiMonitorBrightnessMethods WHERE Active=TRUE";

enum WriteState {
    Idle,
    Unknown,
    Tracked(u32),
}

static WRITE: Mutex<WriteState> = Mutex::new(WriteState::Idle);

pub fn observe() -> Result<Percent, Outcome> {
    let mut write = WRITE.lock().map_err(|_| Outcome::Unknown)?;
    let apartment = Apartment::enter(COINIT_MULTITHREADED).map_err(classify)?;
    let _ = write.reconcile();
    let services = apartment.wmi("ROOT\\WMI").map_err(classify)?;
    read(&services).map_err(classify)
}

pub fn set(requested: Percent) -> Outcome {
    match apply(requested) {
        Ok(outcome) | Err(outcome) => outcome,
    }
}

fn apply(requested: Percent) -> Result<Outcome, Outcome> {
    let mut write = WRITE.lock().map_err(|_| Outcome::Unknown)?;
    let apartment = Apartment::enter(COINIT_MULTITHREADED).map_err(classify)?;
    if !write.reconcile().map_err(|_| Outcome::Unknown)? {
        return Err(Outcome::Unknown);
    }
    let services = apartment.wmi("ROOT\\WMI").map_err(classify)?;
    if read(&services).map_err(classify)? == requested {
        return Ok(Outcome::Confirmed);
    }
    let target = unique_monitor(&services, CHANGE_QUERY).map_err(classify)?;
    let path = property(&target, w!("__PATH"))
        .and_then(|value| value.text())
        .map_err(classify)?;
    let parameters = parameters(&services, requested).map_err(classify)?;
    let table = interface_table().map_err(classify)?;
    *write = WriteState::Unknown;
    let call = submit(&services, &path, &parameters).map_err(|_| Outcome::Unknown)?;
    let cookie = register(&table, &call).map_err(|_| Outcome::Unknown)?;
    *write = WriteState::Tracked(cookie);
    let Some(status) = completion(&call, WAIT_MS).map_err(|_| Outcome::Unknown)? else {
        return Err(Outcome::Unknown);
    };
    revoke(&table, cookie).map_err(|_| Outcome::Unknown)?;
    *write = WriteState::Idle;
    if status.is_err() {
        return Err(classify(Error::from_hresult(status)));
    }
    Ok(if read(&services).is_ok_and(|value| value == requested) {
        Outcome::Confirmed
    } else {
        Outcome::Unconfirmed
    })
}

impl WriteState {
    fn reconcile(&mut self) -> windows::core::Result<bool> {
        match *self {
            Self::Idle => Ok(true),
            Self::Unknown => Ok(false),
            Self::Tracked(cookie) => {
                let table = interface_table()?;
                let call = global_call(&table, cookie)?;
                if completion(&call, 0)?.is_none() {
                    return Ok(false);
                }
                revoke(&table, cookie)?;
                *self = Self::Idle;
                Ok(true)
            }
        }
    }
}

fn read(services: &IWbemServices) -> windows::core::Result<Percent> {
    let monitor = unique_monitor(services, OBSERVE_QUERY)?;
    let value = property(&monitor, w!("CurrentBrightness"))?.unsigned()?;
    u8::try_from(value)
        .ok()
        .and_then(Percent::new)
        .ok_or_else(|| Error::from_hresult(E_FAIL))
}

#[allow(unsafe_code)]
fn unique_monitor(
    services: &IWbemServices,
    query: &str,
) -> windows::core::Result<IWbemClassObject> {
    // Both calls enumerate the same forward-only set of active monitors.
    unsafe {
        let rows = services.ExecQuery(
            &BSTR::from("WQL"),
            &BSTR::from(query),
            WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0),
            None::<&IWbemContext>,
        )?;
        let mut count = 0;
        let mut first = [None];
        let status = rows.Next(WAIT_MS, &mut first, &mut count);
        status.ok()?;
        if status.0 != WBEM_S_NO_ERROR.0 || count != 1 {
            return Err(Error::from_hresult(E_POINTER));
        }
        let mut second = [None];
        let end = rows.Next(WAIT_MS, &mut second, &mut count);
        end.ok()?;
        if end.0 != WBEM_S_FALSE.0 || count != 0 {
            return Err(Error::from_hresult(E_POINTER));
        }
        let [first] = first;
        first.ok_or_else(|| Error::from_hresult(E_POINTER))
    }
}

#[allow(unsafe_code)]
fn parameters(
    services: &IWbemServices,
    requested: Percent,
) -> windows::core::Result<IWbemClassObject> {
    let mut class = None;
    let mut method = None;
    // The WMI method signature supplies the input object to be filled.
    unsafe {
        services.GetObject(
            &BSTR::from("WmiMonitorBrightnessMethods"),
            WBEM_GENERIC_FLAG_TYPE(0),
            None::<&IWbemContext>,
            Some(&mut class),
            None,
        )?;
        class
            .ok_or_else(|| Error::from_hresult(E_POINTER))?
            .GetMethod(w!("WmiSetBrightness"), 0, &mut method, ptr::null_mut())?;
        let instance = method
            .ok_or_else(|| Error::from_hresult(E_POINTER))?
            .SpawnInstance(0)?;
        instance.Put(w!("Timeout"), 0, &signed(0), 0)?;
        instance.Put(w!("Brightness"), 0, &signed(i32::from(requested.get())), 0)?;
        Ok(instance)
    }
}

fn signed(value: i32) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_I4,
                Anonymous: VARIANT_0_0_0 { lVal: value },
                ..Default::default()
            }),
        },
    }
}

#[allow(unsafe_code)]
fn submit(
    services: &IWbemServices,
    path: &BSTR,
    input: &IWbemClassObject,
) -> windows::core::Result<IWbemCallResult> {
    let mut result = None;
    // Request semisynchronous execution and retain its native completion interface.
    unsafe {
        services.ExecMethod(
            path,
            &BSTR::from("WmiSetBrightness"),
            WBEM_FLAG_RETURN_IMMEDIATELY,
            None::<&IWbemContext>,
            input,
            None,
            Some(&mut result),
        )?;
    }
    result.ok_or_else(|| Error::from_hresult(E_POINTER))
}

#[allow(unsafe_code)]
fn completion(call: &IWbemCallResult, wait: i32) -> windows::core::Result<Option<HRESULT>> {
    let mut method = 0;
    // The raw return distinguishes WBEM_S_TIMEDOUT from WBEM_S_NO_ERROR.
    let status = unsafe { (call.vtable().GetCallStatus)(call.as_raw(), wait, &mut method) };
    status.ok()?;
    Ok((status.0 == WBEM_S_NO_ERROR.0).then_some(HRESULT(method)))
}

#[allow(unsafe_code)]
fn interface_table() -> windows::core::Result<IGlobalInterfaceTable> {
    // The standard table marshals outstanding calls across COM worker apartments.
    unsafe { CoCreateInstance(&GLOBAL_INTERFACE_TABLE, None, CLSCTX_INPROC_SERVER) }
}

#[allow(unsafe_code)]
fn register(table: &IGlobalInterfaceTable, call: &IWbemCallResult) -> windows::core::Result<u32> {
    // The table retains its own reference until the cookie is revoked.
    unsafe { table.RegisterInterfaceInGlobal(call, &IWbemCallResult::IID) }
}

#[allow(unsafe_code)]
fn revoke(table: &IGlobalInterfaceTable, cookie: u32) -> windows::core::Result<()> {
    // The caller has observed completion of this cookie's native request.
    unsafe { table.RevokeInterfaceFromGlobal(cookie) }
}

#[allow(unsafe_code)]
fn global_call(
    table: &IGlobalInterfaceTable,
    cookie: u32,
) -> windows::core::Result<IWbemCallResult> {
    let mut raw = ptr::null_mut();
    // The table returns a new reference for the requested IID.
    unsafe { table.GetInterfaceFromGlobal(cookie, &IWbemCallResult::IID, &mut raw)? };
    if raw.is_null() {
        return Err(Error::from_hresult(E_POINTER));
    }
    Ok(unsafe { IWbemCallResult::from_raw(raw) })
}

#[derive(Default)]
struct Variant(VARIANT);

impl Variant {
    #[allow(unsafe_code)]
    fn text(&self) -> windows::core::Result<BSTR> {
        // Inspect the tag before accessing the BSTR member.
        unsafe {
            let view = &*self.0.Anonymous.Anonymous;
            if view.vt != VT_BSTR || view.Anonymous.bstrVal.is_empty() {
                return Err(Error::from_hresult(E_UNEXPECTED));
            }
            Ok(BSTR::clone(&view.Anonymous.bstrVal))
        }
    }

    #[allow(unsafe_code)]
    fn unsigned(&self) -> windows::core::Result<u32> {
        let mut converted = Self::default();
        // A successful conversion initializes the integer member.
        unsafe {
            VariantChangeType(&mut converted.0, &self.0, VAR_CHANGE_FLAGS(0), VT_UI4)?;
            Ok((*converted.0.Anonymous.Anonymous).Anonymous.ulVal)
        }
    }
}

impl Drop for Variant {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        let _ = unsafe { VariantClear(&mut self.0) };
    }
}

#[allow(unsafe_code)]
fn property(object: &IWbemClassObject, name: PCWSTR) -> windows::core::Result<Variant> {
    let mut variant = Variant::default();
    // The output starts empty and remains owned by Variant.
    unsafe { object.Get(name, 0, &mut variant.0, None, None)? };
    Ok(variant)
}

fn classify(error: Error) -> Outcome {
    let code = error.code().0;
    if [E_ACCESSDENIED.0, WBEM_E_ACCESS_DENIED.0].contains(&code) {
        Outcome::Denied
    } else if [
        WBEM_E_INVALID_CLASS.0,
        WBEM_E_INVALID_NAMESPACE.0,
        WBEM_E_NOT_FOUND.0,
        E_POINTER.0,
    ]
    .contains(&code)
    {
        Outcome::Unavailable
    } else {
        Outcome::Failed
    }
}
