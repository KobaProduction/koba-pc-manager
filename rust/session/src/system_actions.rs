use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
};

use koba_domain::controls::{Outcome, Playback};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ACCESS_DENIED, ERROR_NO_TOKEN, ERROR_PRIVILEGE_NOT_HELD, ERROR_SUCCESS,
        ERROR_TIMEOUT, GetLastError, SetLastError,
    },
    Security::{
        AdjustTokenPrivileges, DuplicateTokenEx, LookupPrivilegeValueW, RevertToSelf,
        SE_PRIVILEGE_ENABLED, SecurityImpersonation, TOKEN_ADJUST_PRIVILEGES, TOKEN_DUPLICATE,
        TOKEN_IMPERSONATE, TOKEN_PRIVILEGES, TOKEN_QUERY, TokenImpersonation,
    },
    System::{
        Shutdown::{
            EWX_POWEROFF, ExitWindowsEx, LockWorkStation, SHTDN_REASON_FLAG_PLANNED,
            SHTDN_REASON_MAJOR_APPLICATION, SHTDN_REASON_MINOR_OTHER,
        },
        SystemServices::{
            APPCOMMAND_MEDIA_NEXTTRACK, APPCOMMAND_MEDIA_PAUSE, APPCOMMAND_MEDIA_PLAY,
            APPCOMMAND_MEDIA_PLAY_PAUSE, APPCOMMAND_MEDIA_PREVIOUSTRACK,
        },
        Threading::{
            GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken, SetThreadToken,
        },
    },
    UI::WindowsAndMessaging::{
        GetShellWindow, SMTO_ABORTIFHUNG, SMTO_BLOCK, SendMessageTimeoutW, WM_APPCOMMAND,
    },
};

#[allow(unsafe_code)]
pub fn media(command: Playback) -> Outcome {
    let command = match command {
        Playback::Play => APPCOMMAND_MEDIA_PLAY,
        Playback::Pause => APPCOMMAND_MEDIA_PAUSE,
        Playback::PlayPause => APPCOMMAND_MEDIA_PLAY_PAUSE,
        Playback::Next => APPCOMMAND_MEDIA_NEXTTRACK,
        Playback::Previous => APPCOMMAND_MEDIA_PREVIOUSTRACK,
    };
    // Send an explicit app command to the shell with a worker-side deadline.
    unsafe {
        let shell = GetShellWindow();
        if shell.is_null() {
            return Outcome::Unavailable;
        }
        let mut handled = 0;
        SetLastError(ERROR_SUCCESS);
        let sent = SendMessageTimeoutW(
            shell,
            WM_APPCOMMAND,
            shell as usize,
            (command << 16) as isize,
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            1_000,
            &mut handled,
        );
        if sent != 0 {
            if handled != 0 {
                Outcome::Accepted
            } else {
                Outcome::Unavailable
            }
        } else {
            native_failure()
        }
    }
}

#[allow(unsafe_code)]
pub fn lock() -> Outcome {
    // The resident user session requests its own lock screen.
    if unsafe { LockWorkStation() } != 0 {
        Outcome::Accepted
    } else {
        native_failure()
    }
}

#[allow(unsafe_code)]
pub fn shutdown() -> Outcome {
    let Ok(_identity) = ShutdownIdentity::enter() else {
        return Outcome::Denied;
    };
    // The planned shutdown lets applications save work and does not force any process to close.
    if unsafe {
        ExitWindowsEx(
            EWX_POWEROFF,
            SHTDN_REASON_MAJOR_APPLICATION | SHTDN_REASON_MINOR_OTHER | SHTDN_REASON_FLAG_PLANNED,
        )
    } != 0
    {
        Outcome::Accepted
    } else {
        native_failure()
    }
}

#[allow(unsafe_code)]
fn native_failure() -> Outcome {
    // Invoke immediately after a failed Win32 command.
    match unsafe { GetLastError() } {
        ERROR_ACCESS_DENIED | ERROR_PRIVILEGE_NOT_HELD => Outcome::Denied,
        ERROR_TIMEOUT => Outcome::TimedOut,
        _ => Outcome::Failed,
    }
}

struct ShutdownIdentity {
    previous: Option<OwnedHandle>,
}

impl ShutdownIdentity {
    #[allow(unsafe_code)]
    fn enter() -> Result<Self, ()> {
        // Enable the shutdown right only on a duplicated impersonation token.
        unsafe {
            let mut original = ptr::null_mut();
            if OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_DUPLICATE | TOKEN_QUERY,
                &mut original,
            ) == 0
            {
                return Err(());
            }
            let original = OwnedHandle::from_raw_handle(original);
            let mut temporary = ptr::null_mut();
            if DuplicateTokenEx(
                original.as_raw_handle(),
                TOKEN_IMPERSONATE | TOKEN_QUERY | TOKEN_ADJUST_PRIVILEGES,
                ptr::null(),
                SecurityImpersonation,
                TokenImpersonation,
                &mut temporary,
            ) == 0
            {
                return Err(());
            }
            let temporary = OwnedHandle::from_raw_handle(temporary);
            let mut privileges = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                ..Default::default()
            };
            let name: Vec<_> = "SeShutdownPrivilege".encode_utf16().chain([0]).collect();
            if LookupPrivilegeValueW(
                ptr::null(),
                name.as_ptr(),
                &mut privileges.Privileges[0].Luid,
            ) == 0
            {
                return Err(());
            }
            privileges.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
            SetLastError(ERROR_SUCCESS);
            if AdjustTokenPrivileges(
                temporary.as_raw_handle(),
                0,
                &privileges,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
            ) == 0
                || GetLastError() != ERROR_SUCCESS
            {
                return Err(());
            }
            let mut previous = ptr::null_mut();
            let previous = if OpenThreadToken(
                GetCurrentThread(),
                TOKEN_IMPERSONATE | TOKEN_QUERY,
                1,
                &mut previous,
            ) != 0
            {
                Some(OwnedHandle::from_raw_handle(previous))
            } else if GetLastError() == ERROR_NO_TOKEN {
                None
            } else {
                return Err(());
            };
            if SetThreadToken(ptr::null(), temporary.as_raw_handle()) == 0 {
                return Err(());
            }
            Ok(Self { previous })
        }
    }
}

impl Drop for ShutdownIdentity {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        let previous = self
            .previous
            .as_ref()
            .map_or(ptr::null_mut(), AsRawHandle::as_raw_handle);
        // A worker must never return to the pool with the temporary identity still installed.
        if unsafe { SetThreadToken(ptr::null(), previous) == 0 && RevertToSelf() == 0 } {
            std::process::abort();
        }
    }
}
