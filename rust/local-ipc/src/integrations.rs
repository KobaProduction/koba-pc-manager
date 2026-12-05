use std::io;

use koba_domain::{
    BuildIdentity,
    integrations::{Change, IntegrationSettings, McpConnection, Permissions},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio_util::codec::FramedRead;

use crate::{
    Socket, bounded, local_connect, next_frame, validate_endpoint,
    wire::{FrameCodec, WireIdentity, invalid},
};

const LIMIT: usize = 32_768;

#[derive(Clone)]
pub struct IntegrationClient {
    endpoint: String,
    identity: BuildIdentity,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdminState {
    pub settings: IntegrationSettings,
    pub addresses: Vec<String>,
    pub home_assistant_ready: bool,
    pub mcp_ready: bool,
    pub mcp_authority: Option<String>,
}

pub struct AdminReply {
    pub state: AdminState,
    pub error: Option<String>,
    pub issued_credential: Option<String>,
}

pub struct PairingLease {
    _connection: Socket,
}

impl IntegrationClient {
    pub fn from_session(endpoint: &str, identity: BuildIdentity) -> io::Result<Self> {
        let endpoint = format!("{endpoint}.Integration.v1");
        validate_endpoint(&endpoint)?;
        Ok(Self { endpoint, identity })
    }

    pub async fn read(&self) -> io::Result<AdminReply> {
        self.request(WireRequest::Read).await
    }

    pub async fn subscribe(&self) -> io::Result<Subscription> {
        let frames = bounded(self.send(WireRequest::Watch)).await?;
        Ok(Subscription {
            frames,
            identity: self.identity.clone(),
        })
    }

    pub async fn change(&self, change: Change) -> io::Result<AdminReply> {
        self.request(WireRequest::Change(ChangeDto(change))).await
    }

    pub async fn pairing_code(&self) -> io::Result<AdminReply> {
        self.request(WireRequest::PairingCode).await
    }

    pub async fn pairing_lease(&self) -> io::Result<PairingLease> {
        let mut frames = bounded(self.send(WireRequest::HoldPairing)).await?;
        let reply = bounded(receive(&mut frames, &self.identity)).await?;
        if let Some(error) = reply.error {
            return Err(io::Error::other(error));
        }
        Ok(PairingLease {
            _connection: frames.into_inner(),
        })
    }

    async fn request(&self, request: WireRequest) -> io::Result<AdminReply> {
        bounded(async {
            let mut frames = self.send(request).await?;
            receive(&mut frames, &self.identity).await
        })
        .await
    }

    async fn send(&self, request: WireRequest) -> io::Result<FramedRead<Socket, FrameCodec>> {
        let mut message = serde_json::to_value(request).map_err(invalid)?;
        stamp(&mut message, &self.identity);
        let mut bytes = serde_json::to_vec(&message).map_err(invalid)?;
        bytes.push(b'\n');
        if bytes.len() > LIMIT {
            return Err(invalid("integration request exceeds frame limit"));
        }
        let mut socket = local_connect(&self.endpoint).await?;
        socket.write_all(&bytes).await?;
        Ok(FramedRead::new(socket, FrameCodec(LIMIT)))
    }
}

pub struct Subscription {
    frames: FramedRead<Socket, FrameCodec>,
    identity: BuildIdentity,
}

impl Subscription {
    pub async fn changed(&mut self) -> io::Result<AdminReply> {
        receive(&mut self.frames, &self.identity).await
    }
}

fn stamp(message: &mut Value, identity: &BuildIdentity) {
    message["schema"] = json!(1);
    message["version"] = json!(identity.version);
    message["build"] = json!(identity.build);
}

async fn receive(
    frames: &mut FramedRead<Socket, FrameCodec>,
    identity: &BuildIdentity,
) -> io::Result<AdminReply> {
    let reply: Envelope<WireReply> =
        serde_json::from_str(&next_frame(frames).await?).map_err(invalid)?;
    let reply = reply.validate(identity)?;
    Ok(AdminReply {
        state: reply.state,
        error: reply.error,
        issued_credential: reply.issued_credential,
    })
}

#[derive(Deserialize)]
struct Envelope<T> {
    schema: u8,
    #[serde(flatten)]
    identity: WireIdentity,
    #[serde(flatten)]
    body: T,
}

impl<T> Envelope<T> {
    fn validate(self, expected: &BuildIdentity) -> io::Result<T> {
        if self.schema != 1 || !self.identity.matches(expected) {
            return Err(invalid("incompatible integration components"));
        }
        Ok(self.body)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", content = "value", rename_all = "camelCase")]
enum WireRequest {
    Read,
    Watch,
    Change(ChangeDto),
    HoldPairing,
    PairingCode,
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct ChangeDto(#[serde(with = "WireChange")] Change);

#[derive(Serialize, Deserialize)]
#[serde(remote = "Change", rename_all = "camelCase")]
enum WireChange {
    EnableHomeAssistant(bool),
    HomeAssistantPort(u16),
    HomeAssistantPermissions(#[serde(with = "WirePermissions")] Permissions),
    EnableMcp(bool),
    McpPort(u16),
    McpLan(bool),
    McpAnonymous(bool),
    CreateMcpConnection(String),
    EditMcpConnection(#[serde(with = "WireConnection")] McpConnection),
    RotateMcpConnection(String),
    DeleteMcpConnection(String),
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireReply {
    #[serde(with = "WireState")]
    state: AdminState,
    error: Option<String>,
    issued_credential: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "AdminState", rename_all = "camelCase")]
struct WireState {
    #[serde(with = "WireSettings")]
    settings: IntegrationSettings,
    addresses: Vec<String>,
    home_assistant_ready: bool,
    mcp_ready: bool,
    mcp_authority: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "IntegrationSettings", rename_all = "camelCase")]
struct WireSettings {
    home_assistant_enabled: bool,
    home_assistant_port: u16,
    #[serde(with = "WirePermissions")]
    home_assistant_permissions: Permissions,
    mcp_enabled: bool,
    mcp_port: u16,
    mcp_lan: bool,
    mcp_anonymous: bool,
    #[serde(with = "connections")]
    mcp_connections: Vec<McpConnection>,
}

mod connections {
    use super::*;

    #[derive(Serialize, Deserialize)]
    #[serde(transparent)]
    struct Connection(#[serde(with = "WireConnection")] McpConnection);

    pub fn serialize<S: serde::Serializer>(
        connections: &[McpConnection],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        connections
            .iter()
            .cloned()
            .map(Connection)
            .collect::<Vec<_>>()
            .serialize(serializer)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<McpConnection>, D::Error> {
        Vec::<Connection>::deserialize(deserializer)
            .map(|items| items.into_iter().map(|item| item.0).collect())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "McpConnection")]
struct WireConnection {
    id: String,
    name: String,
    #[serde(with = "WirePermissions")]
    permissions: Permissions,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Permissions")]
struct WirePermissions {
    read: bool,
    lock: bool,
    shutdown: bool,
    devices: u8,
}

#[cfg(any(windows, target_os = "linux"))]
mod host {
    use std::sync::Arc;
    use tokio::sync::{mpsc, oneshot, watch};

    use super::*;
    use crate::{UserListener, wire::send_json};
    #[cfg(target_os = "linux")]
    use tokio::net::UnixStream as ServerSocket;
    #[cfg(windows)]
    use tokio::net::windows::named_pipe::NamedPipeServer as ServerSocket;

    pub enum AdminOperation {
        Change(Change),
        PairingCode,
    }

    pub struct AdminJob {
        pub op: AdminOperation,
        pub complete: oneshot::Sender<AdminReply>,
    }

    #[derive(Clone, Default)]
    pub struct PairingGate(Arc<watch::Sender<PairingState>>);

    #[derive(Clone, Copy, Default)]
    pub struct PairingState {
        leases: usize,
        epoch: u64,
    }

    impl PairingState {
        pub fn open(self) -> bool {
            self.leases != 0
        }
    }

    impl PairingGate {
        pub fn open(&self) -> bool {
            self.0.borrow().open()
        }

        pub fn ticket(&self) -> Option<u64> {
            let state = self.0.borrow();
            state.open().then_some(state.epoch)
        }

        pub fn subscribe(&self) -> watch::Receiver<PairingState> {
            self.0.subscribe()
        }

        fn lease(&self) -> Lease {
            self.0.send_if_modified(|state| {
                state.leases += 1;
                state.leases == 1
            });
            Lease(self.clone())
        }
    }

    struct Lease(PairingGate);

    impl Drop for Lease {
        fn drop(&mut self) {
            self.0.0.send_if_modified(|state| {
                state.leases -= 1;
                if state.open() {
                    return false;
                }
                state.epoch = state.epoch.wrapping_add(1);
                true
            });
        }
    }

    #[cfg(test)]
    #[test]
    fn closing_last_pairing_page_invalidates_that_open_interval() {
        let gate = PairingGate::default();
        assert_eq!(gate.ticket(), None);
        let first = gate.lease();
        let opened = gate.ticket().unwrap();
        let second = gate.lease();
        drop(first);
        assert_eq!(gate.ticket(), Some(opened));
        drop(second);
        assert_eq!(gate.ticket(), None);
        let _reopened = gate.lease();
        assert_ne!(gate.ticket(), Some(opened));
    }

    pub struct IntegrationServer {
        listener: UserListener,
        peer: Peer,
    }

    impl IntegrationServer {
        pub fn bind(
            endpoint: &str,
            identity: BuildIdentity,
            state: watch::Receiver<Arc<AdminState>>,
            gate: PairingGate,
            jobs: mpsc::Sender<AdminJob>,
        ) -> io::Result<Self> {
            let client = IntegrationClient::from_session(endpoint, identity)?;
            Ok(Self {
                listener: UserListener::bind(&client.endpoint)?,
                peer: Peer {
                    identity: Arc::new(client.identity),
                    state,
                    gate,
                    jobs,
                },
            })
        }

        pub async fn run(self) -> io::Result<()> {
            let peer = self.peer;
            self.listener
                .serve(8, move |pipe| peer.clone().serve(pipe))
                .await
        }
    }

    #[derive(Clone)]
    struct Peer {
        identity: Arc<BuildIdentity>,
        state: watch::Receiver<Arc<AdminState>>,
        gate: PairingGate,
        jobs: mpsc::Sender<AdminJob>,
    }

    impl Peer {
        async fn serve(mut self, pipe: ServerSocket) -> io::Result<()> {
            let mut frames = FramedRead::new(pipe, FrameCodec(LIMIT));
            let frame = bounded(next_frame(&mut frames)).await?;
            let envelope: Envelope<WireRequest> = serde_json::from_str(&frame).map_err(invalid)?;
            match envelope.validate(&self.identity)? {
                WireRequest::Read => self.send(&mut frames, self.public_reply(None)).await,
                WireRequest::Watch => loop {
                    self.state.borrow_and_update();
                    self.send(&mut frames, self.public_reply(None)).await?;
                    tokio::select! {
                        changed = self.state.changed() => changed.map_err(io::Error::other)?,
                        message = next_frame(&mut frames) => {
                            message?;
                            return Err(invalid("unexpected integration observation frame"));
                        }
                    }
                },
                WireRequest::HoldPairing => {
                    let _lease = self.gate.lease();
                    self.send(&mut frames, self.public_reply(None)).await?;
                    let _ = next_frame(&mut frames).await;
                    Ok(())
                }
                WireRequest::Change(ChangeDto(change)) => {
                    self.submit(&mut frames, AdminOperation::Change(change))
                        .await
                }
                WireRequest::PairingCode if self.gate.open() => {
                    self.submit(&mut frames, AdminOperation::PairingCode).await
                }
                WireRequest::PairingCode => {
                    self.send(&mut frames, self.public_reply(Some("pairing-closed")))
                        .await
                }
            }
        }

        async fn submit(
            &self,
            frames: &mut FramedRead<ServerSocket, FrameCodec>,
            op: AdminOperation,
        ) -> io::Result<()> {
            let (complete, wait) = oneshot::channel();
            if self.jobs.try_send(AdminJob { op, complete }).is_err() {
                return self.send(frames, self.public_reply(Some("busy"))).await;
            }
            let reply = bounded(async { wait.await.map_err(io::Error::other) }).await?;
            self.send(frames, reply).await
        }

        async fn send(
            &self,
            pipe: &mut FramedRead<ServerSocket, FrameCodec>,
            reply: AdminReply,
        ) -> io::Result<()> {
            let wire = WireReply {
                state: reply.state,
                error: reply.error,
                issued_credential: reply.issued_credential,
            };
            let mut output = serde_json::to_value(wire).map_err(invalid)?;
            stamp(&mut output, &self.identity);
            bounded(send_json(pipe.get_mut(), output)).await
        }

        fn public_reply(&self, error: Option<&str>) -> AdminReply {
            let state = self.state.borrow();
            AdminReply {
                state: (**state).clone(),
                error: error.map(str::to_owned),
                issued_credential: None,
            }
        }
    }
}

#[cfg(any(windows, target_os = "linux"))]
pub use host::{AdminJob, AdminOperation, IntegrationServer, PairingGate, PairingState};
