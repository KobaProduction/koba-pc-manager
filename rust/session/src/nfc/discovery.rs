use std::{fs::File, io::Read, mem::size_of, os::windows::ffi::OsStringExt, path::PathBuf, ptr};

use koba_domain::nfc::Status;
use sha2::{Digest, Sha256};
use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::{
        DIGCF_ALLCLASSES, DIGCF_PRESENT, HDEVINFO, SP_DEVINFO_DATA, SPDRP_HARDWAREID,
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
        SetupDiGetDeviceRegistryPropertyW,
    },
    Foundation::{ERROR_NO_MORE_ITEMS, GetLastError, INVALID_HANDLE_VALUE},
    System::SystemInformation::GetSystemDirectoryW,
};

const DRIVER_SHA256: [u8; 32] = [
    0xea, 0xc8, 0xe8, 0xbe, 0x0d, 0xe5, 0x60, 0x11, 0x9e, 0x7a, 0x98, 0x62, 0xde, 0x7d, 0x34, 0x3b,
    0xf7, 0xb9, 0x55, 0x5a, 0xa2, 0x7c, 0x32, 0x2e, 0x89, 0xbc, 0x47, 0x3e, 0x85, 0x2e, 0xf1, 0x80,
];
const DRIVER_LIMIT: usize = 1_048_576;

struct Devices(HDEVINFO);

impl Drop for Devices {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // The list is owned by this discovery.
        unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}

#[allow(unsafe_code)]
pub fn present() -> Result<bool, Status> {
    let acpi = [b'A' as u16, b'C' as u16, b'P' as u16, b'I' as u16, 0];
    // Enumerate the present ACPI devices only.
    let handle = unsafe {
        SetupDiGetClassDevsW(
            ptr::null(),
            acpi.as_ptr(),
            ptr::null_mut(),
            DIGCF_ALLCLASSES | DIGCF_PRESENT,
        )
    };
    if handle == INVALID_HANDLE_VALUE as HDEVINFO {
        return Err(Status::Failed);
    }
    let devices = Devices(handle);
    for index in 0..1024 {
        let mut item = SP_DEVINFO_DATA {
            cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
            ..Default::default()
        };
        // The initialized item receives the current device record.
        if unsafe { SetupDiEnumDeviceInfo(devices.0, index, &mut item) } == 0 {
            // Read the status of the failed enumeration immediately.
            return if unsafe { GetLastError() } == ERROR_NO_MORE_ITEMS {
                Ok(false)
            } else {
                Err(Status::Failed)
            };
        }
        if ntag_hardware_id(&devices, &item) {
            return Ok(true);
        }
    }
    Err(Status::Failed)
}

#[allow(unsafe_code)]
fn ntag_hardware_id(devices: &Devices, item: &SP_DEVINFO_DATA) -> bool {
    let mut ids = [0_u16; 512];
    // The hardware IDs use a UTF-16 MULTI_SZ in this aligned buffer.
    if unsafe {
        SetupDiGetDeviceRegistryPropertyW(
            devices.0,
            item,
            SPDRP_HARDWAREID,
            ptr::null_mut(),
            ids.as_mut_ptr().cast(),
            size_of::<[u16; 512]>() as u32,
            ptr::null_mut(),
        )
    } == 0
    {
        return false;
    }
    ids.split(|code| *code == 0)
        .take_while(|id| !id.is_empty())
        .any(|id| {
            let id = String::from_utf16_lossy(id).to_ascii_uppercase();
            id == "ACPI\\NTAG5332" || id.starts_with("ACPI\\VEN_NTAG&DEV_5332")
        })
}

pub fn qualify_driver() -> Result<(), Status> {
    let path = system_directory()?.join("drivers").join("NTAG5Driver.sys");
    let file = File::open(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => Status::DriverMissing,
        std::io::ErrorKind::PermissionDenied => Status::Denied,
        _ => Status::Failed,
    })?;
    let mut bytes = Vec::new();
    file.take((DRIVER_LIMIT + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| Status::Failed)?;
    if bytes.is_empty() || bytes.len() > DRIVER_LIMIT {
        return Err(Status::Incompatible);
    }
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    if digest != DRIVER_SHA256 {
        return Err(Status::Incompatible);
    }
    Ok(())
}

#[allow(unsafe_code)]
fn system_directory() -> Result<PathBuf, Status> {
    let mut path = [0_u16; 260];
    // The path buffer is writable for the supplied character count.
    let len = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32) } as usize;
    if len == 0 || len >= path.len() {
        return Err(Status::Failed);
    }
    Ok(PathBuf::from(std::ffi::OsString::from_wide(&path[..len])))
}
