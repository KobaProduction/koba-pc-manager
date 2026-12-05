use std::{mem::ManuallyDrop, ptr};

use windows::{
    Win32::{
        Foundation::{E_ACCESSDENIED, RPC_E_CHANGED_MODE},
        System::{
            Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoSetProxyBlanket, CoUninitialize, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE, SAFEARRAY,
            },
            Ole::{
                SafeArrayAccessData, SafeArrayCreateVector, SafeArrayGetDim, SafeArrayGetElemsize,
                SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData,
            },
            Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE},
            Variant::{
                VAR_CHANGE_FLAGS, VARENUM, VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0,
                VT_ARRAY, VT_BSTR, VT_UI1, VT_UI2, VariantChangeType, VariantClear,
            },
            Wmi::{
                CIM_FLAG_ARRAY, CIM_UINT8, IWbemClassObject, IWbemContext, IWbemLocator,
                IWbemServices, WBEM_E_ACCESS_DENIED, WBEM_E_INVALID_CLASS,
                WBEM_E_INVALID_NAMESPACE, WBEM_E_NOT_FOUND, WBEM_FLAG_CONNECT_USE_MAX_WAIT,
                WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_GENERIC_FLAG_TYPE,
                WBEM_S_TIMEDOUT, WbemLocator,
            },
        },
    },
    core::{BSTR, Error, PCWSTR, w},
};

use super::{Fault, Sensor};

const WAIT_MS: i32 = 3_000;
const ARRAY_OF_BYTES: VARENUM = VARENUM(VT_ARRAY.0 | VT_UI1.0);

pub(super) struct Reader {
    signature: IWbemClassObject,
    services: IWbemServices,
    path: BSTR,
    _apartment: Apartment,
}

impl Reader {
    pub(super) fn open() -> Result<Self, Fault> {
        let apartment = Apartment::enter()?;
        let services = connect()?;
        let path = active_path(&services)?;
        let signature = signature(&services)?;
        Ok(Self {
            signature,
            services,
            path,
            _apartment: apartment,
        })
    }

    #[allow(unsafe_code)]
    pub(super) fn exchange(&self, request: &[u8; 32], write: bool) -> Result<[u8; 32], Fault> {
        let packet = Variant::from_packet(request)?;
        let mut pending = None;
        // The reader owns COM and method metadata for the lifetime of the call.
        let output = unsafe {
            let input = self.signature.SpawnInstance(0).map_err(classify)?;
            input
                .Put(w!("InData"), 0, &packet.0, CIM_UINT8.0 | CIM_FLAG_ARRAY.0)
                .map_err(classify)?;
            self.services
                .ExecMethod(
                    &self.path,
                    &BSTR::from("MiInterface"),
                    WBEM_FLAG_RETURN_IMMEDIATELY,
                    None::<&IWbemContext>,
                    &input,
                    None,
                    Some(&mut pending),
                )
                .map_err(|error| submitted_fault(classify(error), write))?;
            pending
                .ok_or_else(|| submitted_fault(Fault::Failed, write))?
                .GetResultObject(WAIT_MS)
                .map_err(|error| submitted_fault(classify(error), write))?
        };
        unpack(&output).map_err(|fault| submitted_fault(fault, write))
    }

    pub(super) fn request(&self, sensor: Sensor) -> Result<[u8; 32], Fault> {
        self.exchange(&sensor.request(), false)
    }
}

fn unpack(output: &IWbemClassObject) -> Result<[u8; 32], Fault> {
    let mut reply = [0; 32];
    Variant::read(output, w!("OutData"))?.copy_output(&mut reply)?;
    let tail = Variant::read(output, w!("ReturnCode"))?.to_u16()?;
    reply[30..].copy_from_slice(&tail.to_le_bytes());
    Ok(reply)
}

fn submitted_fault(fault: Fault, write: bool) -> Fault {
    if write { Fault::Unknown } else { fault }
}

struct Apartment(bool);

impl Apartment {
    #[allow(unsafe_code)]
    fn enter() -> Result<Self, Fault> {
        // COM must be entered and released on the same thread.
        let status = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if status == RPC_E_CHANGED_MODE {
            return Ok(Self(false));
        }
        status.ok().map_err(classify)?;
        Ok(Self(true))
    }
}

impl Drop for Apartment {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if self.0 {
            // All COM objects from this call have already been released.
            unsafe { CoUninitialize() };
        }
    }
}

#[allow(unsafe_code)]
fn connect() -> Result<IWbemServices, Fault> {
    let default = BSTR::new();
    // The local WMI server authenticates this thread's Windows identity.
    unsafe {
        let locator: IWbemLocator =
            CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).map_err(classify)?;
        let services = locator
            .ConnectServer(
                &BSTR::from("ROOT\\WMI"),
                &default,
                &default,
                &default,
                WBEM_FLAG_CONNECT_USE_MAX_WAIT.0,
                &default,
                None::<&IWbemContext>,
            )
            .map_err(classify)?;
        CoSetProxyBlanket(
            &services,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )
        .map_err(classify)?;
        Ok(services)
    }
}

#[allow(unsafe_code)]
fn active_path(services: &IWbemServices) -> Result<BSTR, Fault> {
    // WMI returns one owned interface at a time into the initialized out slot.
    let objects = unsafe {
        services.ExecQuery(
            &BSTR::from("WQL"),
            &BSTR::from("SELECT * FROM MICommonInterface WHERE Active=TRUE"),
            WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_RETURN_IMMEDIATELY.0 | WBEM_FLAG_FORWARD_ONLY.0),
            None::<&IWbemContext>,
        )
    }
    .map_err(classify)?;
    let mut path = None;
    for _ in 0..32 {
        let mut items = [None];
        let mut returned = 0;
        let status = unsafe { objects.Next(WAIT_MS, &mut items, &mut returned) };
        if status.0 == WBEM_S_TIMEDOUT.0 {
            return Err(Fault::Failed);
        }
        status.ok().map_err(classify)?;
        if returned == 0 {
            return path.ok_or(Fault::Unavailable);
        }
        let [item] = items;
        let item = item.ok_or(Fault::Failed)?;
        let name = Variant::read(&item, w!("InstanceName"))?.text();
        if name.is_some_and(|name| is_mifs(&name.to_string())) {
            if path.is_some() {
                return Err(Fault::Failed);
            }
            path = Some(
                Variant::read(&item, w!("__PATH"))?
                    .text()
                    .ok_or(Fault::Failed)?,
            );
        }
    }
    Err(Fault::Failed)
}

fn is_mifs(name: &str) -> bool {
    let component = name.rsplit(['\\', '/']).next().unwrap_or_default();
    component.eq_ignore_ascii_case("MIFS")
        || component
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("MIFS_"))
}

#[allow(unsafe_code)]
fn signature(services: &IWbemServices) -> Result<IWbemClassObject, Fault> {
    let mut class = None;
    let mut input = None;
    // Both out parameters point to initialized Option slots.
    unsafe {
        services
            .GetObject(
                &BSTR::from("MICommonInterface"),
                WBEM_GENERIC_FLAG_TYPE(0),
                None::<&IWbemContext>,
                Some(&mut class),
                None,
            )
            .map_err(classify)?;
        class
            .ok_or(Fault::Failed)?
            .GetMethod(w!("MiInterface"), 0, &mut input, ptr::null_mut())
            .map_err(classify)?;
    }
    input.ok_or(Fault::Failed)
}

#[derive(Default)]
struct Variant(VARIANT);

impl Variant {
    #[allow(unsafe_code)]
    fn read(object: &IWbemClassObject, name: PCWSTR) -> Result<Self, Fault> {
        let mut value = Self::default();
        // The VARIANT starts empty and remains owned by this wrapper.
        unsafe { object.Get(name, 0, &mut value.0, None, None) }.map_err(classify)?;
        Ok(value)
    }

    #[allow(unsafe_code)]
    fn text(&self) -> Option<BSTR> {
        // The variant tag selects the BSTR member.
        unsafe {
            let inner = &*self.0.Anonymous.Anonymous;
            (inner.vt == VT_BSTR)
                .then(|| BSTR::clone(&inner.Anonymous.bstrVal))
                .filter(|text| !text.is_empty())
        }
    }

    #[allow(unsafe_code)]
    fn from_packet(bytes: &[u8; 32]) -> Result<Self, Fault> {
        // The variant owns the array immediately after allocation.
        let array = unsafe { SafeArrayCreateVector(VT_UI1, 0, bytes.len() as u32) };
        if array.is_null() {
            return Err(Fault::Failed);
        }
        let value = Self(VARIANT {
            Anonymous: VARIANT_0 {
                Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                    vt: ARRAY_OF_BYTES,
                    Anonymous: VARIANT_0_0_0 { parray: array },
                    ..Default::default()
                }),
            },
        });
        let data = ArrayData::lock(array)?;
        // This fresh byte array contains exactly bytes.len() writable elements.
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), data.bytes, bytes.len()) };
        data.unlock()?;
        Ok(value)
    }

    #[allow(unsafe_code)]
    fn copy_output(&self, reply: &mut [u8; 32]) -> Result<(), Fault> {
        // Read the array member only for an array of bytes.
        let array = unsafe {
            let inner = &*self.0.Anonymous.Anonymous;
            if inner.vt != ARRAY_OF_BYTES {
                return Err(Fault::Failed);
            }
            inner.Anonymous.parray
        };
        let payload = &mut reply[..30];
        check_array(array, payload.len())?;
        let data = ArrayData::lock(array)?;
        // The descriptor was checked and the array stays locked during the copy.
        unsafe { ptr::copy_nonoverlapping(data.bytes, payload.as_mut_ptr(), payload.len()) };
        data.unlock()
    }

    #[allow(unsafe_code)]
    fn to_u16(&self) -> Result<u16, Fault> {
        let mut converted = Self::default();
        // A successful conversion initializes the unsigned 16-bit union member.
        unsafe {
            VariantChangeType(&mut converted.0, &self.0, VAR_CHANGE_FLAGS(0), VT_UI2)
                .map_err(classify)?;
            let inner = &*converted.0.Anonymous.Anonymous;
            Ok(inner.Anonymous.uiVal)
        }
    }
}

impl Drop for Variant {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // VariantClear releases the current member using its type tag.
        let _ = unsafe { VariantClear(&mut self.0) };
    }
}

#[allow(unsafe_code)]
fn check_array(array: *mut SAFEARRAY, length: usize) -> Result<(), Fault> {
    // WMI owns a non-null descriptor for the lifetime of the parent VARIANT.
    unsafe {
        if array.is_null() || SafeArrayGetDim(array) != 1 || SafeArrayGetElemsize(array) != 1 {
            return Err(Fault::Failed);
        }
        let lower = SafeArrayGetLBound(array, 1).map_err(classify)?;
        let upper = SafeArrayGetUBound(array, 1).map_err(classify)?;
        if i64::from(upper) - i64::from(lower) + 1 != length as i64 {
            return Err(Fault::Failed);
        }
    }
    Ok(())
}

struct ArrayData {
    array: *mut SAFEARRAY,
    bytes: *mut u8,
}

impl ArrayData {
    #[allow(unsafe_code)]
    fn lock(array: *mut SAFEARRAY) -> Result<Self, Fault> {
        let mut data = ptr::null_mut();
        // Callers hold the descriptor alive until the returned lock is released.
        unsafe { SafeArrayAccessData(array, &mut data) }.map_err(classify)?;
        let lock = Self {
            array,
            bytes: data.cast(),
        };
        if data.is_null() {
            return Err(Fault::Failed);
        }
        Ok(lock)
    }

    #[allow(unsafe_code)]
    fn unlock(mut self) -> Result<(), Fault> {
        let array = std::mem::replace(&mut self.array, ptr::null_mut());
        // The successful access in lock must be paired with exactly one release.
        unsafe { SafeArrayUnaccessData(array) }.map_err(classify)
    }
}

impl Drop for ArrayData {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if !self.array.is_null() {
            // Also release the lock on early exits.
            let _ = unsafe { SafeArrayUnaccessData(self.array) };
        }
    }
}

fn classify(error: Error) -> Fault {
    let code = error.code().0;
    if [E_ACCESSDENIED.0, WBEM_E_ACCESS_DENIED.0].contains(&code) {
        Fault::Denied
    } else if [
        WBEM_E_INVALID_CLASS.0,
        WBEM_E_INVALID_NAMESPACE.0,
        WBEM_E_NOT_FOUND.0,
    ]
    .contains(&code)
    {
        Fault::Unavailable
    } else {
        Fault::Failed
    }
}
