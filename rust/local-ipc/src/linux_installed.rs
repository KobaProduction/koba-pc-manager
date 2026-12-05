use std::{io, path::PathBuf};

use koba_domain::BuildIdentity;

use crate::{
    Session, preferences::PreferenceChannel, read_build_identity, unix_socket::ENDPOINT_PREFIX,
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
        let settings_directory = data_directory()?
            .join("Koba Production")
            .join("Redmibook Manager");
        Ok(Self {
            bin,
            settings_directory,
            identity,
            session_endpoint: format!("{ENDPOINT_PREFIX}session"),
            preferences_endpoint: format!("{ENDPOINT_PREFIX}preferences"),
        })
    }

    pub fn session(&self) -> io::Result<Session> {
        Session::new(self.session_endpoint.clone(), self.identity.clone())
    }

    pub fn preferences(&self) -> io::Result<PreferenceChannel> {
        PreferenceChannel::new(self.preferences_endpoint.clone(), self.identity.clone())
    }
}

pub fn data_directory() -> io::Result<PathBuf> {
    if let Some(directory) = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        return Ok(directory);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| io::Error::other("user home is unavailable"))?;
    Ok(home.join(".local/share"))
}
