use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use koba_domain::{
    preferences::{PreferenceChange, PreferenceSnapshot},
    presets::{Catalog, Preset, STARTER_POWER_ID, migrate_starter},
};
use koba_local_ipc::preferences::project_document;
use serde_json::{Value, json};

use crate::remote::config::Settings;

const SETTINGS_LIMIT: usize = 65_536;

pub struct Store {
    _ownership: File,
    path: PathBuf,
    document: Value,
    snapshot: PreferenceSnapshot,
}

pub struct StagedIntegrations {
    document: Value,
    snapshot: PreferenceSnapshot,
}

impl Store {
    pub fn open(directory: &Path, import: Option<&Path>) -> io::Result<Self> {
        let lock_path = directory.join("preferences-authority.lock");
        check_regular_or_missing(&lock_path)?;
        let ownership = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)?;
        ownership.try_lock().map_err(|error| match error {
            TryLockError::WouldBlock => io::Error::new(
                io::ErrorKind::WouldBlock,
                "profile is already owned by a session",
            ),
            TryLockError::Error(error) => error,
        })?;

        let path = directory.join("settings.json");
        let document = Self::load(&path, import)?;
        let snapshot = project_document(&document)?;
        Ok(Self {
            _ownership: ownership,
            path,
            document,
            snapshot,
        })
    }

    fn load(path: &Path, import: Option<&Path>) -> io::Result<Value> {
        let exists = check_regular_or_missing(path)?;
        match (exists, import) {
            (true, Some(_)) => Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "profile already contains settings",
            )),
            (true, None) => read_document(path),
            (false, Some(source)) => {
                let document = read_document(source)?;
                project_document(&document)?;
                let bytes = serialized(&document)?;
                write_document(path, &bytes)?;
                Ok(document)
            }
            (false, None) => Ok(json!({"schema": 1, "revision": 0, "ui": {}})),
        }
    }

    pub fn snapshot(&self) -> PreferenceSnapshot {
        self.snapshot
    }

    pub fn tray_autostart(&self) -> bool {
        self.snapshot.tray_autostart
    }

    pub fn apply(&mut self, change: PreferenceChange) -> io::Result<bool> {
        let (key, value) = change.setting();
        let value = match change {
            PreferenceChange::OsdEnabled(value)
            | PreferenceChange::OsdSound(value)
            | PreferenceChange::CheckUpdates(value)
            | PreferenceChange::TrayAutostart(value) => json!(value),
            PreferenceChange::FnS(value) | PreferenceChange::MiKey(value) => json!(value.code()),
            PreferenceChange::RefreshCycle(value) => json!(value.values()),
            PreferenceChange::TraySections(value) => json!(value.ids().collect::<Vec<_>>()),
            PreferenceChange::BatteryIntervalMs(value) => json!(value),
            _ => json!(value),
        };
        if self.snapshot.contains(change) {
            return Ok(false);
        }
        let mut candidate = self.document.clone();
        candidate["schema"] = json!(1);
        candidate["revision"] = json!(self.snapshot.revision + 1);
        candidate["ui"][key] = value;
        let validated = project_document(&candidate)?;
        serialized(&candidate)?;
        self.document = candidate;
        self.snapshot = validated;
        Ok(true)
    }

    pub fn persisted_bytes(&self) -> io::Result<(PathBuf, Vec<u8>)> {
        Ok((self.path.clone(), serialized(&self.document)?))
    }

    pub fn integrations(&self) -> Settings {
        Settings::from_document(&self.document)
    }

    pub fn save_integrations(&mut self, settings: &Settings) -> io::Result<()> {
        let (staged, _) = self.stage_integrations(settings)?;
        self.commit_integrations(staged);
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn stage_integrations(
        &self,
        settings: &Settings,
    ) -> io::Result<(StagedIntegrations, Vec<u8>)> {
        let mut candidate = self.document.clone();
        settings.document(&mut candidate);
        candidate["schema"] = json!(1);
        candidate["revision"] = json!(
            self.snapshot
                .revision
                .checked_add(1)
                .ok_or_else(|| io::Error::other("settings revision exhausted"))?
        );
        let snapshot = project_document(&candidate)?;
        let bytes = serialized(&candidate)?;
        Ok((
            StagedIntegrations {
                document: candidate,
                snapshot,
            },
            bytes,
        ))
    }

    pub fn commit_integrations(&mut self, staged: StagedIntegrations) {
        self.document = staged.document;
        self.snapshot = staged.snapshot;
    }

    pub fn presets(&self) -> Vec<Preset> {
        koba_local_ipc::presets::decode(&self.document["ui"]["trayPresets"]).unwrap_or_default()
    }

    pub fn save_presets(&mut self, revision: u64, presets: Vec<Preset>) -> io::Result<bool> {
        if self.snapshot.revision != revision {
            return Err(io::Error::other(
                "preferences changed while the preset editor was open",
            ));
        }
        self.update_presets(presets, None)
    }

    pub fn reset_presets(&mut self, revision: u64, catalog: &Catalog) -> io::Result<bool> {
        if self.snapshot.revision != revision {
            return Err(io::Error::other(
                "preferences changed while the preset editor was open",
            ));
        }
        self.update_presets(vec![catalog.starter()], Some(3))
    }

    pub fn reset_preferences(&mut self, revision: u64, catalog: &Catalog) -> io::Result<bool> {
        if self.snapshot.revision != revision {
            return Err(io::Error::other("settings changed before reset"));
        }
        let mut candidate = self.document.clone();
        let ui = candidate["ui"]
            .as_object_mut()
            .ok_or_else(|| io::Error::other("invalid settings"))?;
        for key in [
            "language",
            "theme",
            "osdPosition",
            "osdScreen",
            "osdEnabled",
            "osdSound",
            "trayAutostart",
            "design",
            "autoUpdates",
            "roundedCorners",
            "fnSAction",
            "vendorKeyAction",
            "batteryIntervalMs",
            "traySections",
        ] {
            ui.remove(key);
        }
        let starter = catalog.starter();
        ui.insert(
            "trayPresets".into(),
            koba_local_ipc::presets::encode(&[starter])?,
        );
        ui.insert("starterPresetVersion".into(), json!(3));
        if candidate == self.document {
            return Ok(false);
        }
        candidate["schema"] = json!(1);
        candidate["revision"] = json!(self.snapshot.revision + 1);
        let validated = project_document(&candidate)?;
        serialized(&candidate)?;
        self.document = candidate;
        self.snapshot = validated;
        Ok(true)
    }

    pub fn init_presets(&mut self, catalog: &Catalog) -> io::Result<bool> {
        let version = self.document["ui"]["starterPresetVersion"]
            .as_u64()
            .unwrap_or_default();
        if version >= 3
            || !catalog.performance && !catalog.energy_saver && catalog.power_schemes.is_empty()
        {
            return Ok(false);
        }
        let mut presets = koba_local_ipc::presets::decode(&self.document["ui"]["trayPresets"])?;
        if version < 2 {
            for preset in &mut presets {
                migrate_starter(preset);
            }
        }
        let starter = catalog.starter();
        if (version == 0 || presets.iter().any(|preset| preset.id == "starter-energy"))
            && presets.len() < 16
            && !presets.iter().any(|preset| preset.id == STARTER_POWER_ID)
            && starter
                .buttons
                .iter()
                .any(|button| !button.actions.is_empty())
        {
            presets.insert(0, starter);
        }
        self.update_presets(presets, Some(3))
    }

    fn update_presets(
        &mut self,
        presets: Vec<Preset>,
        starter_version: Option<u8>,
    ) -> io::Result<bool> {
        let value = koba_local_ipc::presets::encode(&presets)?;
        let mut candidate = self.document.clone();
        candidate["ui"]["trayPresets"] = value;
        if let Some(version) = starter_version {
            candidate["ui"]["starterPresetVersion"] = json!(version);
        }
        if candidate == self.document {
            return Ok(false);
        }
        candidate["schema"] = json!(1);
        candidate["revision"] = json!(
            self.snapshot
                .revision
                .checked_add(1)
                .ok_or_else(|| io::Error::other("settings revision exhausted"))?
        );
        let validated = project_document(&candidate)?;
        serialized(&candidate)?;
        self.document = candidate;
        self.snapshot = validated;
        Ok(true)
    }
}

fn check_regular_or_missing(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(stat) if stat.is_file() => Ok(true),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn read_document(path: &Path) -> io::Result<Value> {
    let mut buffer = Vec::new();
    File::open(path)?
        .take(SETTINGS_LIMIT as u64 + 1)
        .read_to_end(&mut buffer)?;
    if buffer.len() > SETTINGS_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "settings exceed size limit",
        ));
    }
    serde_json::from_slice(&buffer).map_err(io::Error::other)
}

fn serialized(document: &Value) -> io::Result<Vec<u8>> {
    let bytes = serde_json::to_vec(document).map_err(io::Error::other)?;
    if bytes.len() > SETTINGS_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "settings exceed size limit",
        ));
    }
    Ok(bytes)
}

pub fn write_document(path: &Path, content: &[u8]) -> io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "settings directory missing"))?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    temp.write_all(content)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}
