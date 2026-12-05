use std::{
    fs,
    io::{self, Read},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};

use serde::Deserialize;
use sha2::{Digest, Sha256};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

const FILES: &[&str] = &[
    "Koba PC Manager Maintenance.exe",
    "app-icon.ico",
    "build-identity.json",
    "koba-core.exe",
    "koba-manager.exe",
    "koba-session.exe",
    "koba-tray.exe",
];
pub const PREVIOUS: &[&str] = &["bin", "plugins", "qml", "licenses", "payload.manifest"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    name: String,
    size: u64,
    sha256: String,
}

pub fn verify(bin: &Path) -> io::Result<koba_domain::BuildIdentity> {
    directory(bin)?;
    let manifest = read_regular(&bin.join("payload.json"))?;
    let entries: Vec<Entry> = serde_json::from_slice(&manifest).map_err(io::Error::other)?;
    if entries.len() != FILES.len() || fs::read_dir(bin)?.count() != FILES.len() + 1 {
        return Err(invalid("unexpected staged payload contents"));
    }
    for &expected in FILES {
        let entry = entries
            .iter()
            .find(|entry| entry.name == expected)
            .ok_or_else(|| invalid("an expected payload file is missing"))?;
        check(bin, entry)?;
    }
    koba_local_ipc::read_build_identity(&bin.join("build-identity.json"))
}

fn check(bin: &Path, entry: &Entry) -> io::Result<()> {
    let file = bin.join(&entry.name);
    let metadata = regular(&file)?;
    if entry.size == 0 || metadata.len() != entry.size {
        return Err(invalid("staged file length differs from its manifest"));
    }
    let mut contents = fs::File::open(file)?;
    let mut hash = Sha256::new();
    io::copy(&mut contents, &mut hash)?;
    if format!("{:x}", hash.finalize()) != entry.sha256 {
        return Err(invalid("staged file digest differs from its manifest"));
    }
    Ok(())
}

fn read_regular(path: &Path) -> io::Result<Vec<u8>> {
    if regular(path)?.len() > 16_384 {
        return Err(invalid("payload manifest is too large"));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(16_385).read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub fn directory(path: &Path) -> io::Result<()> {
    let metadata = plain(path)?;
    if !metadata.is_dir() {
        return Err(invalid("expected a payload directory"));
    }
    Ok(())
}

fn regular(path: &Path) -> io::Result<fs::Metadata> {
    let metadata = plain(path)?;
    if !metadata.is_file() {
        return Err(invalid("expected a regular payload file"));
    }
    Ok(metadata)
}

fn plain(path: &Path) -> io::Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(invalid("unexpected reparse point in installation paths"));
    }
    Ok(metadata)
}

pub fn movable(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut entries = Vec::new();
    for &name in PREVIOUS {
        let path = root.join(name);
        match plain(&path) {
            Ok(metadata) if (name == "payload.manifest") == metadata.is_file() => {
                entries.push(path)
            }
            Ok(_) => return Err(invalid("unexpected object in installation directory")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(entries)
}

pub fn binaries(root: &Path) -> io::Result<Vec<PathBuf>> {
    let path = root.join("bin");
    match directory(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other?,
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(path)? {
        let path = entry?.path();
        if path
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|value| {
                value.eq_ignore_ascii_case("exe") || value.eq_ignore_ascii_case("dll")
            })
        {
            regular(&path)?;
            files.push(path);
        }
    }
    Ok(files)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn write_manifest(bin: &Path, entries: &[Value]) -> io::Result<()> {
        fs::write(
            bin.join("payload.json"),
            serde_json::to_vec(entries).unwrap(),
        )
    }

    #[test]
    fn staged_payload_refuses_changed_files_and_unexpected_manifest_paths() -> io::Result<()> {
        let stage = tempfile::tempdir()?;
        let bin = stage.path().join("bin");
        fs::create_dir(&bin)?;
        let build = "g0123456789abcdef0123456789abcdef01234567";
        let mut entries = Vec::new();
        for &name in FILES {
            let content = if name == "build-identity.json" {
                serde_json::to_vec(&json!({"version": "1.2.11", "build": build})).unwrap()
            } else {
                name.as_bytes().to_vec()
            };
            fs::write(bin.join(name), &content)?;
            entries.push(json!({"name": name, "size": content.len(), "sha256": format!("{:x}", Sha256::digest(content))}));
        }
        write_manifest(&bin, &entries)?;
        assert_eq!(verify(&bin)?.build, build);

        let session = bin.join("koba-session.exe");
        fs::write(&session, b"koba-session.eXe")?;
        assert_eq!(verify(&bin).unwrap_err().kind(), io::ErrorKind::InvalidData);
        fs::write(&session, b"koba-session.exe")?;

        let external = stage.path().join("outside.txt");
        fs::write(&external, b"external sentinel")?;
        entries[0]["name"] = json!("../outside.txt");
        write_manifest(&bin, &entries)?;
        assert_eq!(verify(&bin).unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read(external)?, b"external sentinel");
        Ok(())
    }

    #[test]
    fn upgrade_moves_only_owned_payload_paths() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        for name in ["bin", "plugins", "qml", "licenses", "notes"] {
            fs::create_dir(root.path().join(name))?;
        }
        fs::write(root.path().join("payload.manifest"), "previous payload")?;
        fs::write(root.path().join("settings.json"), "owner data")?;
        let paths = movable(root.path())?;
        assert_eq!(
            paths,
            PREVIOUS
                .iter()
                .map(|name| root.path().join(name))
                .collect::<Vec<_>>()
        );
        Ok(())
    }
}
