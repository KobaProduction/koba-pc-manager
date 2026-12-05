use std::{ffi::OsStr, fs, io, path::PathBuf};

use sha2::{Digest, Sha256};

pub struct Profile {
    pub path: PathBuf,
    pub endpoint: String,
    pub session_endpoint: String,
}

impl Profile {
    pub fn installed(runtime: &koba_local_ipc::installed::InstalledRuntime) -> io::Result<Self> {
        fs::create_dir_all(&runtime.settings_directory)?;
        Ok(Self {
            path: runtime.settings_directory.canonicalize()?,
            endpoint: runtime.preferences_endpoint.clone(),
            session_endpoint: runtime.session_endpoint.clone(),
        })
    }

    pub fn open(name: &OsStr) -> io::Result<Self> {
        let name = validate_name(name)?;
        let app_data = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, "Local AppData is unavailable")
            })?;
        let root = app_data
            .join("Koba Production")
            .join("Koba PC Manager Rust Development");
        fs::create_dir_all(&root)?;
        let root = root.canonicalize()?;
        let path = root.join(name);
        fs::create_dir_all(&path)?;
        let path = path.canonicalize()?;
        if path.parent() != Some(&root) || path.file_name() != Some(OsStr::new(name)) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "profile must be inside the development root",
            ));
        }
        let hash = format!("{:x}", Sha256::digest(path.to_string_lossy().as_bytes()));
        Ok(Self {
            path,
            endpoint: format!("KobaProduction.PcManager.Rust.Preferences.{}", &hash[..24]),
            session_endpoint: format!("KobaProduction.PcManager.Rust.Session.{}", &hash[..24]),
        })
    }
}

fn validate_name(name: &OsStr) -> io::Result<&str> {
    let name = name
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid profile name"))?;
    if name.is_empty()
        || name.len() > 40
        || !name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a lowercase development profile name",
        ));
    }
    Ok(name)
}
