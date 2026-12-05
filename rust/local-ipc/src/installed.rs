use std::{io, os::windows::ffi::OsStringExt, path::PathBuf, ptr};

use koba_domain::BuildIdentity;
use sha2::{Digest, Sha256};
use windows_sys::{
    Win32::{
        System::{Com::CoTaskMemFree, RemoteDesktop::ProcessIdToSessionId},
        UI::Shell::{
            FOLDERID_LocalAppData, FOLDERID_ProgramData, FOLDERID_ProgramFilesX64,
            SHGetKnownFolderPath,
        },
    },
    core::GUID,
};

use crate::{
    Session, preferences::PreferenceChannel, read_build_identity, windows_pipe::current_user_sid,
};

pub struct InstalledRuntime {
    pub bin: PathBuf,
    pub settings_directory: PathBuf,
    pub session_endpoint: String,
    pub preferences_endpoint: String,
    pub identity: BuildIdentity,
}

impl InstalledRuntime {
    pub fn locate() -> io::Result<Self> {
        let bin = std::env::current_exe()?
            .parent()
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::other("missing runtime directory"))?;
        Self::at(bin)
    }

    pub fn at(bin: PathBuf) -> io::Result<Self> {
        let identity = read_build_identity(&bin.join("build-identity.json"))?;
        let settings_directory = known_folder(&FOLDERID_LocalAppData)?
            .join("Koba Production")
            .join("Redmibook Manager");
        let user = current_user_sid()?;
        let session = current_session()?;
        let session_key = format!("{:x}", Sha256::digest(format!("{user}:{session}")));
        let user_key = format!("{:x}", Sha256::digest(user));
        Ok(Self {
            bin,
            settings_directory,
            session_endpoint: format!("KobaProduction.PcManager.Session.{}", &session_key[..24]),
            preferences_endpoint: format!(
                "KobaProduction.PcManager.Preferences.{}",
                &user_key[..24]
            ),
            identity,
        })
    }

    pub fn session(&self) -> io::Result<Session> {
        Session::new(self.session_endpoint.clone(), self.identity.clone())
    }

    pub fn preferences(&self) -> io::Result<PreferenceChannel> {
        PreferenceChannel::new(self.preferences_endpoint.clone(), self.identity.clone())
    }
}

pub fn machine_policy_directory() -> io::Result<PathBuf> {
    Ok(known_folder(&FOLDERID_ProgramData)?
        .join("Koba Production")
        .join("Redmibook Manager")
        .join("service"))
}

pub fn installation_root() -> io::Result<PathBuf> {
    Ok(known_folder(&FOLDERID_ProgramFilesX64)?
        .join("Koba Production")
        .join("Redmibook Manager"))
}

pub(crate) fn current_session() -> io::Result<u32> {
    user_session(std::process::id())
}

#[allow(unsafe_code)]
pub(crate) fn user_session(pid: u32) -> io::Result<u32> {
    let mut session = 0;
    // The output slot receives the Windows desktop session identity.
    if unsafe { ProcessIdToSessionId(pid, &mut session) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if session == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "expected a user session",
        ));
    }
    Ok(session)
}

#[allow(unsafe_code)]
fn known_folder(folder: &GUID) -> io::Result<PathBuf> {
    let mut value = ptr::null_mut();
    // The Shell allocates a terminated string using the COM task allocator.
    let result = unsafe { SHGetKnownFolderPath(folder, 0, ptr::null_mut(), &mut value) };
    if result < 0 || value.is_null() {
        if !value.is_null() {
            unsafe { CoTaskMemFree(value.cast()) };
        }
        return Err(io::Error::other(format!(
            "Windows known folder lookup failed ({result:#x})"
        )));
    }
    // The returned allocation contains the UTF-16 terminator. Keep it alive while copying.
    let length = unsafe { windows_sys::Win32::Globalization::lstrlenW(value) };
    let path = if length > 0 {
        let words = unsafe { std::slice::from_raw_parts(value, length as usize) };
        Ok(PathBuf::from(std::ffi::OsString::from_wide(words)))
    } else {
        Err(io::Error::other(
            "Windows known folder lookup returned an empty path",
        ))
    };
    unsafe { CoTaskMemFree(value.cast()) };
    path
}
