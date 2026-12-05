use std::{
    io,
    mem::{offset_of, size_of},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
    time::{Duration, Instant},
};

use koba_domain::{BatteryTelemetry, Observation};
use windows_sys::Win32::{
    Devices::DeviceAndDriverInstallation::{
        DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA,
        SP_DEVICE_INTERFACE_DETAIL_DATA_W, SetupDiDestroyDeviceInfoList,
        SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
    },
    Foundation::{
        ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING, ERROR_NO_MORE_ITEMS, GENERIC_READ, HANDLE,
        INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
    },
    Storage::FileSystem::{
        CreateFileW, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    },
    System::{
        IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED},
        Power::{
            BATTERY_CAPACITY_RELATIVE, BATTERY_CHARGING, BATTERY_DISCHARGING, BATTERY_INFORMATION,
            BATTERY_POWER_ON_LINE, BATTERY_QUERY_INFORMATION, BATTERY_STATUS,
            BATTERY_SYSTEM_BATTERY, BATTERY_UNKNOWN_CAPACITY, BATTERY_UNKNOWN_RATE,
            BATTERY_UNKNOWN_VOLTAGE, BATTERY_WAIT_STATUS, BatteryInformation, GUID_DEVICE_BATTERY,
            IOCTL_BATTERY_QUERY_INFORMATION, IOCTL_BATTERY_QUERY_STATUS, IOCTL_BATTERY_QUERY_TAG,
        },
        Threading::CreateEventW,
    },
};

const DISCOVERY_VALIDITY: Duration = Duration::from_secs(60);
const MAX_INTERFACES: u32 = 32;
const IO_DEADLINE_MS: u32 = 2_000;

#[derive(Default)]
pub struct Battery {
    selected: Option<(Instant, Device)>,
}

impl Battery {
    pub fn read(&mut self) -> Observation<BatteryTelemetry> {
        let current = self.selected.take();
        if let Some((selected_at, device)) = current
            && selected_at.elapsed() < DISCOVERY_VALIDITY
        {
            return match device.read() {
                Ok(telemetry) => {
                    self.selected = Some((selected_at, device));
                    Observation::Ready(telemetry)
                }
                Err(_) => Observation::Failed,
            };
        }
        match discover() {
            Ok(Some((device, telemetry))) => {
                self.selected = Some((Instant::now(), device));
                Observation::Ready(telemetry)
            }
            Ok(None) => Observation::Unavailable,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => Observation::Denied,
            Err(_) => Observation::Failed,
        }
    }
}

fn discover() -> io::Result<Option<(Device, BatteryTelemetry)>> {
    let list = DeviceList::new()?;
    let mut selected = None;
    let mut access_denied = false;
    for index in 0..=MAX_INTERFACES {
        let Some(mut item) = list.interface(index)? else {
            if selected.is_none() && access_denied {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            return Ok(selected);
        };
        if index == MAX_INTERFACES {
            return Ok(None);
        }
        let path = list.path(&mut item)?;
        match Device::open(&path) {
            Ok(Some(device)) => {
                if selected.is_some() {
                    return Ok(None);
                }
                let telemetry = device.read()?;
                selected = Some((device, telemetry));
            }
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => access_denied = true,
            _ => {}
        }
    }
    Ok(None)
}

struct DeviceList(HDEVINFO);

impl DeviceList {
    #[allow(unsafe_code)]
    fn new() -> io::Result<Self> {
        // The SetupAPI output handle owns a list for the battery interface class.
        let list = unsafe {
            SetupDiGetClassDevsW(
                &GUID_DEVICE_BATTERY,
                ptr::null(),
                ptr::null_mut(),
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            )
        };
        if list == INVALID_HANDLE_VALUE as HDEVINFO {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(list))
        }
    }

    #[allow(unsafe_code)]
    fn interface(&self, index: u32) -> io::Result<Option<SP_DEVICE_INTERFACE_DATA>> {
        let mut item = SP_DEVICE_INTERFACE_DATA {
            cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        // SetupAPI fills the initialized interface record for this owned list.
        if unsafe {
            SetupDiEnumDeviceInterfaces(self.0, ptr::null(), &GUID_DEVICE_BATTERY, index, &mut item)
        } != 0
        {
            return Ok(Some(item));
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_NO_MORE_ITEMS as i32) {
            Ok(None)
        } else {
            Err(error)
        }
    }

    #[allow(unsafe_code)]
    fn path(&self, item: &mut SP_DEVICE_INTERFACE_DATA) -> io::Result<Vec<u16>> {
        let mut required = 0;
        // A null details buffer asks SetupAPI for the size of the subsequent UTF-16 record.
        let sized = unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                self.0,
                item,
                ptr::null_mut(),
                0,
                &mut required,
                ptr::null_mut(),
            )
        };
        let error = io::Error::last_os_error();
        if sized != 0
            || error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32)
            || !(size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32..=65_536).contains(&required)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid battery path size",
            ));
        }
        let mut data = vec![0u32; (required as usize).div_ceil(size_of::<u32>())];
        let detail = data
            .as_mut_ptr()
            .cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
        // The allocation is aligned to u32 and the entire writable range is initialized.
        unsafe {
            ptr::addr_of_mut!((*detail).cbSize)
                .write_unaligned(size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32)
        };
        if unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                self.0,
                item,
                detail,
                required,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let offset = offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath);
        // The UTF-16 tail begins at the declared offset and is bounded by the owned allocation.
        let path = unsafe {
            std::slice::from_raw_parts(
                data.as_ptr().cast::<u8>().add(offset).cast::<u16>(),
                (required as usize - offset) / size_of::<u16>(),
            )
        };
        let end = path
            .iter()
            .position(|code| *code == 0)
            .filter(|index| *index != 0)
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid battery device path")
            })?;
        Ok(path[..=end].to_vec())
    }
}

impl Drop for DeviceList {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // The list was returned by SetupDiGetClassDevsW and is destroyed once.
        unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}

struct Device {
    handle: OwnedHandle,
    tag: u32,
    information: BATTERY_INFORMATION,
}

impl Device {
    #[allow(unsafe_code)]
    fn open(path: &[u16]) -> io::Result<Option<Self>> {
        // The only caller supplies a terminated SetupAPI-controlled battery interface path.
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        // These control codes have fixed POD buffers specified by the battery class API.
        let tag: u32 = unsafe { query(&handle, IOCTL_BATTERY_QUERY_TAG, &0u32) }?;
        if tag == 0 {
            return Ok(None);
        }
        let request = BATTERY_QUERY_INFORMATION {
            BatteryTag: tag,
            InformationLevel: BatteryInformation,
            AtRate: 0,
        };
        let information: BATTERY_INFORMATION =
            unsafe { query(&handle, IOCTL_BATTERY_QUERY_INFORMATION, &request) }?;
        Ok(
            (information.Capabilities & BATTERY_SYSTEM_BATTERY != 0).then_some(Self {
                handle,
                tag,
                information,
            }),
        )
    }

    #[allow(unsafe_code)]
    fn read(&self) -> io::Result<BatteryTelemetry> {
        let wait = BATTERY_WAIT_STATUS {
            BatteryTag: self.tag,
            ..Default::default()
        };
        // The documented status query uses BATTERY_WAIT_STATUS and returns BATTERY_STATUS.
        let status: BATTERY_STATUS =
            unsafe { query(&self.handle, IOCTL_BATTERY_QUERY_STATUS, &wait) }?;
        Ok(measured(&self.information, &status))
    }
}

// The caller supplies the input and output structures documented for the read-only code.
// Both must be plain data, with every possible returned bit pattern valid in Rust.
#[allow(unsafe_code)]
unsafe fn query<Input, Output: Default>(
    device: &OwnedHandle,
    code: u32,
    input: &Input,
) -> io::Result<Output> {
    let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    let event = unsafe { OwnedHandle::from_raw_handle(event) };
    let mut operation = OVERLAPPED {
        hEvent: event.as_raw_handle(),
        ..Default::default()
    };
    let mut output = Output::default();
    let mut bytes = 0;
    let handle: HANDLE = device.as_raw_handle();
    // input, output, OVERLAPPED and event remain live until the overlapped completion.
    let completed = unsafe {
        DeviceIoControl(
            handle,
            code,
            ptr::from_ref(input).cast(),
            size_of::<Input>() as u32,
            ptr::from_mut(&mut output).cast(),
            size_of::<Output>() as u32,
            &mut bytes,
            &mut operation,
        )
    };
    if completed == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
            return Err(error);
        }
        if unsafe { GetOverlappedResultEx(handle, &operation, &mut bytes, IO_DEADLINE_MS, 0) } == 0
        {
            let error = io::Error::last_os_error();
            // CancelIoEx only initiates cancellation. Drain the completion before freeing
            // the buffers even if cancellation raced with a normal completion.
            unsafe {
                CancelIoEx(handle, &operation);
                GetOverlappedResult(handle, &operation, &mut bytes, 1);
            }
            return Err(if error.raw_os_error() == Some(WAIT_TIMEOUT as i32) {
                io::Error::new(io::ErrorKind::TimedOut, "battery query timed out")
            } else {
                error
            });
        }
    }
    if bytes as usize != size_of::<Output>() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "incomplete battery response",
        ));
    }
    Ok(output)
}

fn measured(info: &BATTERY_INFORMATION, status: &BATTERY_STATUS) -> BatteryTelemetry {
    let full = known_capacity(info.FullChargedCapacity).filter(|value| *value > 0);
    let remaining = known_capacity(status.Capacity);
    let relative = info.Capabilities & BATTERY_CAPACITY_RELATIVE != 0;
    BatteryTelemetry {
        online: Some(status.PowerState & BATTERY_POWER_ON_LINE != 0),
        charging: Some(status.PowerState & BATTERY_CHARGING != 0),
        discharging: Some(status.PowerState & BATTERY_DISCHARGING != 0),
        percent: remaining.zip(full).map(|(remaining, full)| {
            (100.0 * f64::from(remaining) / f64::from(full))
                .round()
                .clamp(0.0, 100.0) as u8
        }),
        remaining_wh: remaining.filter(|_| !relative).map(to_base_unit),
        full_wh: full.filter(|_| !relative).map(to_base_unit),
        design_wh: known_capacity(info.DesignedCapacity)
            .filter(|_| !relative)
            .map(to_base_unit),
        voltage: (status.Voltage != BATTERY_UNKNOWN_VOLTAGE).then(|| to_base_unit(status.Voltage)),
        rate_w: (!relative && status.Rate != BATTERY_UNKNOWN_RATE as i32)
            .then(|| f64::from(status.Rate) / 1000.0),
    }
}

fn known_capacity(value: u32) -> Option<u32> {
    (value != BATTERY_UNKNOWN_CAPACITY).then_some(value)
}

fn to_base_unit(value: u32) -> f64 {
    f64::from(value) / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_relative_and_unknown_battery_measurements() {
        let information = BATTERY_INFORMATION {
            FullChargedCapacity: 100,
            DesignedCapacity: BATTERY_UNKNOWN_CAPACITY,
            Capabilities: BATTERY_SYSTEM_BATTERY | BATTERY_CAPACITY_RELATIVE,
            ..Default::default()
        };
        let status = BATTERY_STATUS {
            Capacity: 76,
            Rate: BATTERY_UNKNOWN_RATE as i32,
            Voltage: BATTERY_UNKNOWN_VOLTAGE,
            PowerState: BATTERY_DISCHARGING,
        };
        let result = measured(&information, &status);
        assert_eq!(result.percent, Some(76));
        assert_eq!(result.discharging, Some(true));
        assert_eq!(result.full_wh, None);
        assert_eq!(result.remaining_wh, None);
        assert_eq!(result.voltage, None);
        assert_eq!(result.rate_w, None);
    }
}
