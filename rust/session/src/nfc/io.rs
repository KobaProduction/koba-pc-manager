use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
};

use koba_domain::nfc::Status;
use windows_sys::Win32::{
    Foundation::{
        ERROR_ACCESS_DENIED, ERROR_BUSY, ERROR_DEVICE_NOT_CONNECTED, ERROR_FILE_NOT_FOUND,
        ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, ERROR_SHARING_VIOLATION, ERROR_TIMEOUT,
        GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Storage::FileSystem::{CreateFileW, FILE_FLAG_OVERLAPPED, OPEN_EXISTING, WriteFile},
    System::{
        IO::{CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED},
        Threading::{
            CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
        },
    },
};

const OPEN_CONTROLLER: u32 = 0x0400_0400;
const WRITE_READ: u32 = 0x0400_0410;
const WAIT_INTERRUPT: u32 = 0x0400_0420;
const IO_TIMEOUT: u32 = 1_500;

pub struct Device(OwnedHandle);

impl Device {
    #[allow(unsafe_code)]
    pub fn open() -> Result<Self, Status> {
        let path: Vec<u16> = r"\\.\SPBNFC01".encode_utf16().chain([0]).collect();
        // This is the exclusively opened endpoint of the already qualified driver.
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(last_status());
        }
        // A successful CreateFileW transfers ownership of the handle.
        let device = Self(unsafe { OwnedHandle::from_raw_handle(handle) });
        device.transfer(Some(OPEN_CONTROLLER), &[], &mut [], IO_TIMEOUT, None)?;
        Ok(device)
    }

    pub fn exchange(&self, command: &[u8], reply: &mut [u8]) -> Result<(), Status> {
        self.transfer(Some(WRITE_READ), command, reply, IO_TIMEOUT, None)
    }

    pub fn write(&self, bytes: &[u8]) -> Result<(), Status> {
        self.transfer(None, bytes, &mut [], IO_TIMEOUT, None)
    }

    pub fn wait_interrupt(&self, stop: &StopEvent) -> Result<(), Status> {
        self.transfer(Some(WAIT_INTERRUPT), &[], &mut [], INFINITE, Some(stop))
    }

    #[allow(unsafe_code)]
    fn transfer(
        &self,
        code: Option<u32>,
        input: &[u8],
        output: &mut [u8],
        deadline: u32,
        stop: Option<&StopEvent>,
    ) -> Result<(), Status> {
        let event = event()?;
        let handle = self.0.as_raw_handle();
        let mut operation = OVERLAPPED {
            hEvent: event.as_raw_handle(),
            ..Default::default()
        };
        let mut transferred = 0;
        // The handle, both buffers and the operation stay live through completion.
        let immediate = unsafe {
            if let Some(code) = code {
                DeviceIoControl(
                    handle,
                    code,
                    input.as_ptr().cast(),
                    input.len() as u32,
                    output.as_mut_ptr().cast(),
                    output.len() as u32,
                    &mut transferred,
                    &mut operation,
                )
            } else {
                WriteFile(
                    handle,
                    input.as_ptr(),
                    input.len() as u32,
                    &mut transferred,
                    &mut operation,
                )
            }
        };
        if immediate == 0 {
            if native_error() != ERROR_IO_PENDING {
                return Err(last_status());
            }
            // The optional stop event can wake a driver interrupt request on shutdown.
            let waited = unsafe {
                match stop {
                    Some(stop) => WaitForMultipleObjects(
                        2,
                        [event.as_raw_handle(), stop.0.as_raw_handle()].as_ptr(),
                        0,
                        deadline,
                    ),
                    None => WaitForSingleObject(event.as_raw_handle(), deadline),
                }
            };
            if waited != WAIT_OBJECT_0 {
                // This worker remains the sole owner until the cancellation is actually drained.
                unsafe {
                    CancelIoEx(handle, &operation);
                    GetOverlappedResult(handle, &operation, &mut transferred, 1);
                }
                return Err(if waited == WAIT_TIMEOUT {
                    Status::TimedOut
                } else {
                    Status::Failed
                });
            }
            // The event signalled completion for this request only.
            if unsafe { GetOverlappedResult(handle, &operation, &mut transferred, 0) } == 0 {
                return Err(last_status());
            }
        }
        if !output.is_empty() && transferred as usize != output.len() {
            return Err(Status::Failed);
        }
        Ok(())
    }
}

pub struct StopEvent(OwnedHandle);

impl StopEvent {
    pub fn new() -> Result<Self, Status> {
        event().map(Self)
    }

    #[allow(unsafe_code)]
    pub fn signal(&self) {
        // A manual-reset event can wake the interrupt worker once teardown starts.
        unsafe { SetEvent(self.0.as_raw_handle()) };
    }

    #[allow(unsafe_code)]
    pub fn signalled(&self) -> bool {
        // Zero timeout checks the state without blocking.
        (unsafe { WaitForSingleObject(self.0.as_raw_handle(), 0) }) == WAIT_OBJECT_0
    }
}

#[allow(unsafe_code)]
fn event() -> Result<OwnedHandle, Status> {
    // The event is unnamed and owned by this process.
    let handle = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
    if handle.is_null() {
        return Err(last_status());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn native_error() -> u32 {
    io::Error::last_os_error()
        .raw_os_error()
        .unwrap_or_default() as u32
}

fn last_status() -> Status {
    match native_error() {
        ERROR_ACCESS_DENIED => Status::Denied,
        ERROR_BUSY | ERROR_SHARING_VIOLATION => Status::Busy,
        ERROR_DEVICE_NOT_CONNECTED | ERROR_FILE_NOT_FOUND | ERROR_OPERATION_ABORTED => {
            Status::Unavailable
        }
        ERROR_TIMEOUT | WAIT_TIMEOUT => Status::TimedOut,
        _ => Status::Failed,
    }
}
