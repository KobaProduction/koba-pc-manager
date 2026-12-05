use std::mem::size_of;

use windows_sys::Win32::{
    Foundation::FILETIME,
    System::{
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::{GetActiveProcessorGroupCount, GetSystemTimes},
    },
};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub cpu_percent: Option<f64>,
    pub memory: Option<Memory>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    pub total_bytes: u64,
    pub available_bytes: u64,
}

#[derive(Default)]
pub struct SystemTelemetry {
    previous: Option<Times>,
}

impl SystemTelemetry {
    pub fn sample(&mut self) -> Snapshot {
        let current = times();
        let cpu_percent = self
            .previous
            .zip(current)
            .and_then(|(previous, current)| utilization(previous, current));
        self.previous = current;
        Snapshot {
            cpu_percent,
            memory: memory(),
        }
    }
}

#[derive(Clone, Copy)]
struct Times {
    idle: u64,
    kernel: u64,
    user: u64,
}

fn utilization(previous: Times, current: Times) -> Option<f64> {
    let idle = current.idle.checked_sub(previous.idle)?;
    let kernel = current.kernel.checked_sub(previous.kernel)?;
    let user = current.user.checked_sub(previous.user)?;
    let total = kernel.checked_add(user)?;
    let used = total.checked_sub(idle)?;
    (total != 0).then(|| 100.0 * used as f64 / total as f64)
}

#[allow(unsafe_code)]
fn times() -> Option<Times> {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // GetSystemTimes is system-wide only for one processor group.
    unsafe {
        if GetActiveProcessorGroupCount() != 1
            || GetSystemTimes(&mut idle, &mut kernel, &mut user) == 0
        {
            return None;
        }
    }
    let ticks =
        |value: FILETIME| (u64::from(value.dwHighDateTime) << 32) | u64::from(value.dwLowDateTime);
    Some(Times {
        idle: ticks(idle),
        kernel: ticks(kernel),
        user: ticks(user),
    })
}

#[allow(unsafe_code)]
fn memory() -> Option<Memory> {
    let mut sample = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // The buffer describes real physical memory for the current system.
    (unsafe { GlobalMemoryStatusEx(&mut sample) } != 0
        && sample.ullTotalPhys > 0
        && sample.ullAvailPhys <= sample.ullTotalPhys)
        .then_some(Memory {
            total_bytes: sample.ullTotalPhys,
            available_bytes: sample.ullAvailPhys,
        })
}
