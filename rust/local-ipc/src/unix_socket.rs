use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    future::Future,
    io,
    os::{
        fd::AsRawFd,
        unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        },
    },
    path::{Path, PathBuf},
};

use tokio::{
    net::{UnixListener, UnixStream},
    task::JoinSet,
};

const PREFIX: &str = "koba-pc.";
pub const ENDPOINT_PREFIX: &str = PREFIX;

pub struct UserListener {
    socket: UnixListener,
    path: PathBuf,
    _lease: File,
}

impl UserListener {
    pub fn bind(name: &str) -> io::Result<Self> {
        crate::validate_endpoint(name)?;
        let path = endpoint_path(name)?;
        let lease = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path.with_extension(format!(
                "{}.lock",
                path.extension().unwrap_or_default().to_string_lossy()
            )))?;
        if !lease.metadata()?.is_file() || lease.metadata()?.uid() != uid() {
            return Err(denied("local endpoint lease does not belong to this user"));
        }
        lease
            .try_lock()
            .map_err(|error| io::Error::other(error.to_string()))?;
        if let Ok(existing) = fs::symlink_metadata(&path) {
            if !existing.file_type().is_socket() || existing.uid() != uid() {
                return Err(denied("unexpected object at the local endpoint"));
            }
            fs::remove_file(&path)?;
        }
        let (address, directory) = socket_address(&path)?;
        let socket = UnixListener::bind(address)?;
        drop(directory);
        let listener = Self {
            socket,
            path,
            _lease: lease,
        };
        fs::set_permissions(&listener.path, fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    }

    pub async fn serve<F, Work>(self, peer_limit: usize, handler: F) -> io::Result<()>
    where
        F: Fn(UnixStream) -> Work,
        Work: Future<Output = io::Result<()>> + Send + 'static,
    {
        let mut peers = JoinSet::new();
        loop {
            tokio::select! {
                accepted = self.socket.accept(), if peers.len() < peer_limit => {
                    let (peer, _) = accepted?;
                    if peer.peer_cred().is_ok_and(|credential| credential.uid() == uid()) {
                        peers.spawn(handler(peer));
                    }
                }
                _ = peers.join_next(), if !peers.is_empty() => {}
            }
        }
    }
}

impl Drop for UserListener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

pub async fn connect(endpoint: &str) -> io::Result<UnixStream> {
    let path = endpoint_path(endpoint)?;
    let (address, directory) = socket_address(&path)?;
    let pipe = UnixStream::connect(address).await?;
    drop(directory);
    if pipe.peer_cred()?.uid() != uid() {
        return Err(denied("local endpoint has a different user"));
    }
    Ok(pipe)
}

fn socket_address(path: &Path) -> io::Result<(PathBuf, Option<File>)> {
    // sockaddr_un has a 108-byte pathname on Linux. Resolve long graphical
    // runtime paths through a live directory descriptor rather than using /tmp.
    if path.as_os_str().as_bytes().len() < 108 {
        return Ok((path.to_owned(), None));
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing socket directory"))?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("missing socket name"))?;
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(parent)?;
    let address = PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd())).join(name);
    Ok((address, Some(directory)))
}

fn endpoint_path(name: &str) -> io::Result<PathBuf> {
    crate::validate_endpoint(name)?;
    if !name.starts_with(PREFIX) {
        return Ok(std::env::temp_dir().join(name));
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .ok_or_else(|| io::Error::other("XDG_RUNTIME_DIR is unavailable"))?;
    check_directory(&runtime)?;
    let owned = runtime.join("koba-pc-manager");
    match DirBuilder::new().mode(0o700).create(&owned) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    check_directory(&owned)?;
    Ok(owned.join(name))
}

fn check_directory(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.uid() != uid() || metadata.mode() & 0o077 != 0 {
        return Err(denied("session runtime directory must be private"));
    }
    Ok(())
}

#[allow(unsafe_code)]
fn uid() -> u32 {
    // Effective credentials match the kernel's local socket identity.
    unsafe { libc::geteuid() }
}

fn denied(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}
