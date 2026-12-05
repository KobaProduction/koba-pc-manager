use std::{
    io,
    mem::size_of,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
};

use windows_sys::Win32::{
    Foundation::HWND,
    System::Threading::{GetExitCodeProcess, WaitForSingleObject},
    UI::{
        Shell::{SEE_MASK_NO_CONSOLE, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
        WindowsAndMessaging::{MB_ICONWARNING, MB_OK, MessageBoxW, PostMessageW, SW_HIDE},
    },
};

#[allow(unsafe_code)]
pub fn request(window: HWND, helper: PathBuf) -> io::Result<()> {
    let owner = window as usize;
    std::thread::Builder::new()
        .name("koba-tray-restart".into())
        .spawn(move || {
            let succeeded = elevated(&helper).is_ok();
            unsafe {
                PostMessageW(
                    owner as HWND,
                    crate::windows::RESTART_FINISHED,
                    usize::from(succeeded),
                    0,
                )
            };
        })?;
    Ok(())
}

#[allow(unsafe_code)]
fn elevated(path: &Path) -> io::Result<()> {
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let verb = wide("runas");
    let args = wide("--restart-runtime");
    let mut launch = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NO_CONSOLE,
        lpFile: path.as_ptr(),
        lpVerb: verb.as_ptr(),
        lpParameters: args.as_ptr(),
        nShow: SW_HIDE,
        ..Default::default()
    };
    // The absolute helper path comes from Program Files. Windows controls UAC consent.
    if unsafe { ShellExecuteExW(&mut launch) } == 0 || launch.hProcess.is_null() {
        return Err(io::Error::last_os_error());
    }
    let process = unsafe { OwnedHandle::from_raw_handle(launch.hProcess) };
    let finished = unsafe { WaitForSingleObject(process.as_raw_handle(), 30_000) } == 0;
    let mut status = 1;
    if finished
        && unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut status) } != 0
        && status == 0
    {
        Ok(())
    } else {
        Err(io::Error::other("runtime restart did not complete"))
    }
}

#[allow(unsafe_code)]
pub fn report_failure(window: HWND, russian: bool) {
    let caption = wide("Koba PC Manager");
    let reason = wide(if russian {
        "Перезапуск фоновых компонентов не завершился."
    } else {
        "The background components did not finish restarting."
    });
    unsafe {
        MessageBoxW(
            window,
            reason.as_ptr(),
            caption.as_ptr(),
            MB_OK | MB_ICONWARNING,
        )
    };
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
