use std::{
    fs, io,
    num::NonZeroU32,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};

use koba_domain::{BuildIdentity, device_profile::DeviceProfile};
use serde::{Deserialize, Serialize};
use tokio::{
    io::AsyncWriteExt,
    net::{UnixListener, UnixStream},
    task::JoinSet,
};
use tokio_util::codec::FramedRead;

use crate::{
    bounded, next_frame,
    wire::{FrameCodec, WireIdentity, invalid, send_json},
};

const ENDPOINT: &str = "/run/koba-pc-manager/core.sock";
const LIMIT: usize = 8_192;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MachineIdentity {
    pub build: BuildIdentity,
    pub pid: NonZeroU32,
}

#[derive(Clone, Copy)]
pub enum MachineClient {
    Installed,
}

impl MachineClient {
    pub async fn identity(self) -> io::Result<MachineIdentity> {
        bounded(request("identity", None)).await.map(From::from)
    }

    pub async fn profile(self, expected: &BuildIdentity) -> io::Result<DeviceProfile> {
        let reply = bounded(request("profile", Some(expected))).await?;
        reply
            .profile
            .map(From::from)
            .ok_or_else(|| invalid("machine profile is unavailable"))
    }
}

async fn request(operation: &str, expected: Option<&BuildIdentity>) -> io::Result<Reply> {
    let pipe = UnixStream::connect(ENDPOINT).await?;
    let server = pipe.peer_cred()?;
    if server.uid() != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "machine socket is not owned by the system service",
        ));
    }
    let mut frames = FramedRead::new(pipe, FrameCodec(LIMIT));
    let message = Request {
        schema: 1,
        operation,
        expected: expected.map(WireIdentity::from),
    };
    send_json(
        frames.get_mut(),
        serde_json::to_value(message).map_err(invalid)?,
    )
    .await?;
    let reply: Reply = serde_json::from_str(&next_frame(&mut frames).await?).map_err(invalid)?;
    if reply.schema != 1
        || server.pid().and_then(|pid| u32::try_from(pid).ok()) != Some(reply.pid.get())
    {
        return Err(invalid("unexpected machine identity"));
    }
    if expected.is_some_and(|expected| !reply.identity.matches(expected)) {
        return Err(invalid("incompatible machine build"));
    }
    Ok(reply)
}

pub struct MachineServer {
    socket: UnixListener,
    path: PathBuf,
    identity: BuildIdentity,
}

impl MachineServer {
    pub fn bind(identity: BuildIdentity) -> io::Result<Self> {
        let path = PathBuf::from(ENDPOINT);
        let parent = Path::new("/run/koba-pc-manager");
        let metadata = fs::symlink_metadata(parent)?;
        if !metadata.is_dir() || metadata.uid() != 0 || metadata.mode() & 0o022 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unsafe machine runtime directory",
            ));
        }
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_socket() && metadata.uid() == 0 => {
                fs::remove_file(&path)?
            }
            Ok(_) => return Err(invalid("unexpected machine endpoint")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let socket = UnixListener::bind(&path)?;
        let server = Self {
            socket,
            path,
            identity,
        };
        fs::set_permissions(&server.path, fs::Permissions::from_mode(0o666))?;
        Ok(server)
    }

    pub async fn run(self, profile: DeviceProfile) -> io::Result<()> {
        let peer = Arc::new(Peer {
            identity: self.identity.clone(),
            profile,
        });
        let mut clients = JoinSet::new();
        loop {
            tokio::select! {
                connection = self.socket.accept(), if clients.len() < 8 => {
                    let (connection, _) = connection?;
                    clients.spawn(peer.clone().serve(connection));
                }
                _ = clients.join_next(), if !clients.is_empty() => {}
            }
        }
    }
}

impl Drop for MachineServer {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct Peer {
    identity: BuildIdentity,
    profile: DeviceProfile,
}

impl Peer {
    async fn serve(self: Arc<Self>, pipe: UnixStream) -> io::Result<()> {
        bounded(async move {
            let mut frames = FramedRead::new(pipe, FrameCodec(LIMIT));
            let line = next_frame(&mut frames).await?;
            let request: Request<'_> = serde_json::from_str(&line).map_err(invalid)?;
            if request.schema != 1 || !matches!(request.operation, "identity" | "profile") {
                return Err(invalid("unsupported machine diagnostics command"));
            }
            let profile = (request.operation == "profile"
                && request
                    .expected
                    .is_some_and(|identity| identity.matches(&self.identity)))
            .then(|| Profile::from(&self.profile));
            let pid = NonZeroU32::new(std::process::id())
                .ok_or_else(|| invalid("invalid machine PID"))?;
            let reply = Reply {
                schema: 1,
                pid,
                identity: WireIdentity::from(&self.identity),
                profile,
            };
            send_json(
                frames.get_mut(),
                serde_json::to_value(reply).map_err(invalid)?,
            )
            .await?;
            frames.get_mut().shutdown().await
        })
        .await
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request<'a> {
    schema: u8,
    operation: &'a str,
    expected: Option<WireIdentity>,
}

#[derive(Deserialize, Serialize)]
struct Reply {
    schema: u8,
    pid: NonZeroU32,
    identity: WireIdentity,
    profile: Option<Profile>,
}

impl From<Reply> for MachineIdentity {
    fn from(value: Reply) -> Self {
        Self {
            build: value.identity.into(),
            pid: value.pid,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(remote = "DeviceProfile")]
struct WireProfile {
    manufacturer: String,
    model: String,
    board_model: String,
    bios_vendor: String,
    bios_version: String,
    bios_date: String,
    controller_version: String,
}

#[derive(Deserialize, Serialize)]
#[serde(transparent)]
struct Profile(#[serde(with = "WireProfile")] DeviceProfile);

impl From<&DeviceProfile> for Profile {
    fn from(profile: &DeviceProfile) -> Self {
        Self(profile.clone())
    }
}

impl From<Profile> for DeviceProfile {
    fn from(profile: Profile) -> Self {
        profile.0
    }
}
