use std::{io, os::windows::ffi::OsStrExt, path::PathBuf, ptr};

use windows_sys::Win32::{
    Foundation::ERROR_SUCCESS,
    System::RestartManager::{
        CCH_RM_SESSION_KEY, RmEndSession, RmRegisterResources, RmRestart, RmShutdown,
        RmStartSession,
    },
};

pub struct Group {
    session: u32,
    has_files: bool,
    shutdown_requested: bool,
}

impl Group {
    #[allow(unsafe_code)]
    pub fn register(files: &[PathBuf]) -> io::Result<Self> {
        let mut session = 0;
        let mut key = [0; CCH_RM_SESSION_KEY as usize + 1];
        // Restart Manager owns the session handle and copies the input paths.
        check(unsafe { RmStartSession(&mut session, 0, key.as_mut_ptr()) })?;
        let group = Self {
            session,
            has_files: !files.is_empty(),
            shutdown_requested: false,
        };
        if group.has_files {
            let names: Vec<_> = files
                .iter()
                .map(|file| {
                    file.as_os_str()
                        .encode_wide()
                        .chain([0])
                        .collect::<Vec<_>>()
                })
                .collect();
            let pointers: Vec<_> = names.iter().map(Vec::as_ptr).collect();
            check(unsafe {
                RmRegisterResources(
                    session,
                    pointers.len() as u32,
                    pointers.as_ptr(),
                    0,
                    ptr::null(),
                    0,
                    ptr::null(),
                )
            })?;
        }
        Ok(group)
    }

    #[allow(unsafe_code)]
    pub fn close_applications(&mut self) -> io::Result<()> {
        if self.has_files {
            self.shutdown_requested = true;
            // A zero flag permits graceful WM_ENDSESSION and does not force termination.
            check(unsafe { RmShutdown(self.session, 0, None) })?;
        }
        Ok(())
    }

    #[allow(unsafe_code)]
    pub fn restore(&mut self) -> io::Result<()> {
        if self.shutdown_requested {
            self.shutdown_requested = false;
            check(unsafe { RmRestart(self.session, 0, None) })?;
        }
        Ok(())
    }
}

impl Drop for Group {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // End only the maintenance session created by this process.
        unsafe { RmEndSession(self.session) };
    }
}

fn check(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}
