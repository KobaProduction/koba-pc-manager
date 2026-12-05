use std::io;

use koba_domain::{
    BuildIdentity,
    nfc::{Snapshot, Status, WriteRequest, ndef::MAX_MESSAGE_BYTES},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncWriteExt, ReadHalf},
    time::timeout,
};
use tokio_util::codec::FramedRead;

use crate::{
    REFRESH_DEADLINE, Socket, bounded, local_connect, next_frame, validate_endpoint,
    wire::{FrameCodec, WireIdentity, invalid},
};

const LIMIT: usize = 20_000;

#[derive(Clone)]
pub struct NfcChannel {
    endpoint: String,
    identity: BuildIdentity,
}

impl NfcChannel {
    pub fn from_session(endpoint: &str, identity: BuildIdentity) -> io::Result<Self> {
        let endpoint = format!("{endpoint}.Nfc.v1");
        validate_endpoint(&endpoint)?;
        Ok(Self { endpoint, identity })
    }

    pub async fn subscribe(&self) -> io::Result<NfcSubscription> {
        let mut socket = bounded(local_connect(&self.endpoint)).await?;
        let frame = self.frame(json!({"action": "watch"}))?;
        bounded(socket.write_all(&frame)).await?;
        let (reader, keep_open) = tokio::io::split(socket);
        Ok(NfcSubscription {
            frames: FramedRead::new(reader, FrameCodec(LIMIT)),
            _writer: keep_open,
            identity: self.identity.clone(),
        })
    }

    pub async fn write(&self, request: WriteRequest) -> io::Result<Status> {
        check_size(&request.expected, &request.content)?;
        let frame = self.frame(json!({
            "action": "write", "expected": request.expected, "content": request.content
        }))?;
        let socket = bounded(local_connect(&self.endpoint)).await?;
        Ok(match self.exchange(socket, &frame).await {
            Ok(Reply::Written { status }) => status.into(),
            _ => Status::UnknownOutcome,
        })
    }

    pub async fn refresh(&self) -> io::Result<Snapshot> {
        let frame = self.frame(json!({"action": "refresh"}))?;
        let socket = bounded(local_connect(&self.endpoint)).await?;
        snapshot(self.exchange(socket, &frame).await?)
    }

    async fn exchange(&self, mut socket: Socket, request: &[u8]) -> io::Result<Reply> {
        bounded(socket.write_all(request)).await?;
        let mut frames = FramedRead::new(socket, FrameCodec(LIMIT));
        let frame = timeout(REFRESH_DEADLINE, next_frame(&mut frames)).await??;
        decode_reply(&frame, &self.identity)
    }

    fn frame(&self, mut payload: Value) -> io::Result<Vec<u8>> {
        payload["schema"] = json!(1);
        payload["version"] = json!(self.identity.version);
        payload["build"] = json!(self.identity.build);
        let mut bytes = serde_json::to_vec(&payload).map_err(invalid)?;
        bytes.push(b'\n');
        if bytes.len() > LIMIT {
            return Err(invalid("NFC request exceeds frame limit"));
        }
        Ok(bytes)
    }
}

pub struct NfcSubscription {
    frames: FramedRead<ReadHalf<Socket>, FrameCodec>,
    _writer: tokio::io::WriteHalf<Socket>,
    identity: BuildIdentity,
}

impl NfcSubscription {
    pub async fn changed(&mut self) -> io::Result<Snapshot> {
        snapshot(decode_reply(
            &next_frame(&mut self.frames).await?,
            &self.identity,
        )?)
    }
}

fn snapshot(reply: Reply) -> io::Result<Snapshot> {
    match reply {
        Reply::Observed { state } if state.content.len() <= MAX_MESSAGE_BYTES => Ok(state.into()),
        _ => Err(invalid("expected a bounded NFC snapshot")),
    }
}

#[derive(Deserialize)]
struct Envelope<P> {
    schema: u8,
    #[serde(flatten)]
    identity: WireIdentity,
    #[serde(flatten)]
    body: P,
}

impl<P: serde::de::DeserializeOwned> Envelope<P> {
    fn decode(frame: &str, expected: &BuildIdentity) -> io::Result<P> {
        let envelope: Self = serde_json::from_str(frame).map_err(invalid)?;
        if envelope.schema != 1 || BuildIdentity::from(envelope.identity) != *expected {
            return Err(invalid("incompatible NFC transport"));
        }
        Ok(envelope.body)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "camelCase")]
enum Reply {
    Observed { state: WireSnapshot },
    Written { status: WireStatus },
}

fn decode_reply(frame: &str, expected: &BuildIdentity) -> io::Result<Reply> {
    Envelope::decode(frame, expected)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSnapshot {
    status: WireStatus,
    present: bool,
    name: String,
    uid: String,
    field: Option<bool>,
    capacity: usize,
    max_content_size: usize,
    writable: bool,
    event_driven: bool,
    content: Vec<u8>,
}

impl From<WireSnapshot> for Snapshot {
    fn from(state: WireSnapshot) -> Self {
        Self {
            status: state.status.into(),
            present: state.present,
            name: state.name,
            uid: state.uid,
            field: state.field,
            capacity: state.capacity,
            max_content_size: state.max_content_size,
            writable: state.writable,
            event_driven: state.event_driven,
            content: state.content,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Status", rename_all = "camelCase")]
enum WireStatusValue {
    Ready,
    Absent,
    Unavailable,
    Denied,
    Failed,
    TimedOut,
    Busy,
    Conflict,
    ReadOnly,
    InvalidData,
    UnknownOutcome,
    Incompatible,
    DriverMissing,
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
struct WireStatus(#[serde(with = "WireStatusValue")] Status);

impl From<WireStatus> for Status {
    fn from(status: WireStatus) -> Self {
        status.0
    }
}

fn check_size(expected: &[u8], content: &[u8]) -> io::Result<()> {
    if expected.len() > MAX_MESSAGE_BYTES || content.len() > MAX_MESSAGE_BYTES {
        return Err(invalid("NFC message exceeds memory limit"));
    }
    Ok(())
}

#[cfg(any(windows, target_os = "linux"))]
mod server {
    use std::sync::Arc;

    use tokio::{
        io::{AsyncRead, AsyncWrite},
        sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch},
    };

    use super::*;
    use crate::{UserListener, wire::send_json};

    pub struct AccessJob {
        pub operation: Access,
        pub slot: OwnedSemaphorePermit,
    }

    pub enum Access {
        Write(WriteRequest, oneshot::Sender<Status>),
        Refresh(oneshot::Sender<Snapshot>),
    }

    impl Access {
        pub fn abandoned(&self) -> bool {
            match self {
                Self::Write(_, response) => response.is_closed(),
                Self::Refresh(response) => response.is_closed(),
            }
        }
    }

    pub struct NfcServer {
        listener: UserListener,
        peer: Peer,
    }

    impl NfcServer {
        pub fn bind(
            endpoint: &str,
            identity: BuildIdentity,
            state: watch::Receiver<Snapshot>,
            access: mpsc::Sender<AccessJob>,
        ) -> io::Result<Self> {
            let channel = NfcChannel::from_session(endpoint, identity)?;
            Ok(Self {
                listener: UserListener::bind(&channel.endpoint)?,
                peer: Peer {
                    identity: Arc::new(channel.identity),
                    state,
                    access,
                    slot: Arc::new(Semaphore::new(1)),
                },
            })
        }

        pub async fn run(self) -> io::Result<()> {
            self.listener
                .serve(8, move |pipe| self.peer.clone().serve(pipe))
                .await
        }
    }

    #[derive(Deserialize)]
    #[serde(tag = "action", rename_all = "camelCase")]
    enum Request {
        Watch,
        Refresh,
        Write { expected: Vec<u8>, content: Vec<u8> },
    }

    #[derive(Clone)]
    struct Peer {
        identity: Arc<BuildIdentity>,
        state: watch::Receiver<Snapshot>,
        access: mpsc::Sender<AccessJob>,
        slot: Arc<Semaphore>,
    }

    impl Peer {
        async fn serve(
            mut self,
            connection: impl AsyncRead + AsyncWrite + Unpin,
        ) -> io::Result<()> {
            let (read, mut write) = tokio::io::split(connection);
            let mut frames = FramedRead::new(read, FrameCodec(LIMIT));
            let first = bounded(next_frame(&mut frames)).await?;
            match Envelope::decode(&first, &self.identity)? {
                Request::Watch => loop {
                    let state = self.state.borrow_and_update().clone();
                    self.reply(
                        &mut write,
                        Reply::Observed {
                            state: state.into(),
                        },
                    )
                    .await?;
                    tokio::select! {
                        change = self.state.changed() => change.map_err(io::Error::other)?,
                        message = next_frame(&mut frames) => {
                            message?;
                            return Err(invalid("NFC observer accepts no more requests"));
                        }
                    }
                },
                Request::Refresh => {
                    let state = match self.slot.clone().try_acquire_owned() {
                        Ok(slot) => self.refresh(slot).await,
                        Err(_) => Snapshot {
                            status: Status::Busy,
                            ..Default::default()
                        },
                    };
                    self.reply(
                        &mut write,
                        Reply::Observed {
                            state: state.into(),
                        },
                    )
                    .await
                }
                Request::Write { expected, content } => {
                    check_size(&expected, &content)?;
                    let Ok(slot) = self.slot.clone().try_acquire_owned() else {
                        return self
                            .reply(
                                &mut write,
                                Reply::Written {
                                    status: WireStatus(Status::Busy),
                                },
                            )
                            .await;
                    };
                    let (done, completion) = oneshot::channel();
                    let job = AccessJob {
                        operation: Access::Write(WriteRequest { expected, content }, done),
                        slot,
                    };
                    let status = match self.access.try_send(job) {
                        Ok(()) => match timeout(REFRESH_DEADLINE, completion).await {
                            Ok(Ok(status)) => status,
                            Ok(Err(_)) => Status::UnknownOutcome,
                            Err(_) => Status::UnknownOutcome,
                        },
                        Err(mpsc::error::TrySendError::Full(_)) => Status::Busy,
                        Err(mpsc::error::TrySendError::Closed(_)) => Status::Unavailable,
                    };
                    self.reply(
                        &mut write,
                        Reply::Written {
                            status: WireStatus(status),
                        },
                    )
                    .await
                }
            }
        }

        async fn refresh(&self, slot: OwnedSemaphorePermit) -> Snapshot {
            let (done, completion) = oneshot::channel();
            if self
                .access
                .try_send(AccessJob {
                    operation: Access::Refresh(done),
                    slot,
                })
                .is_err()
            {
                return Snapshot::default();
            }
            match timeout(REFRESH_DEADLINE, completion).await {
                Ok(Ok(snapshot)) => snapshot,
                Ok(Err(_)) => Snapshot::default(),
                Err(_) => Snapshot {
                    status: Status::TimedOut,
                    ..Default::default()
                },
            }
        }

        async fn reply(
            &self,
            writer: &mut (impl AsyncWrite + Unpin),
            reply: Reply,
        ) -> io::Result<()> {
            let mut frame = serde_json::to_value(reply).map_err(invalid)?;
            frame["schema"] = json!(1);
            frame["version"] = json!(self.identity.version);
            frame["build"] = json!(self.identity.build);
            bounded(send_json(writer, frame)).await
        }
    }

    impl From<Snapshot> for WireSnapshot {
        fn from(state: Snapshot) -> Self {
            Self {
                status: WireStatus(state.status),
                present: state.present,
                name: state.name,
                uid: state.uid,
                field: state.field,
                capacity: state.capacity,
                max_content_size: state.max_content_size,
                writable: state.writable,
                event_driven: state.event_driven,
                content: state.content,
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[tokio::test]
        async fn write_lease_serializes_clients_and_incompatible_requests_never_get_a_job()
        -> io::Result<()> {
            let identity = Arc::new(BuildIdentity {
                version: "1.2.11".into(),
                build: "gtest".into(),
            });
            let (_snapshot, state) = watch::channel(Snapshot::default());
            let (access, mut jobs) = mpsc::channel(1);
            let peer = Peer {
                identity,
                state,
                access,
                slot: Arc::new(Semaphore::new(1)),
            };
            let connect = |build: &str| {
                let (client, server) = tokio::io::duplex(1024);
                let serving = tokio::spawn(peer.clone().serve(server));
                let request = json!({
                    "schema": 1, "version": "1.2.11", "build": build, "action": "write",
                    "expected": [208, 0, 0], "content": []
                });
                async move {
                    let mut client = client;
                    bounded(send_json(&mut client, request)).await.unwrap();
                    (FramedRead::new(client, FrameCodec(LIMIT)), serving)
                }
            };
            let (_forged, rejected) = connect("gother").await;
            assert!(
                bounded(async { rejected.await.map_err(io::Error::other) })
                    .await?
                    .is_err()
            );
            assert!(jobs.try_recv().is_err());

            let (mut first, first_server) = connect("gtest").await;
            let job =
                bounded(async { jobs.recv().await.ok_or_else(|| invalid("missing NFC job")) })
                    .await?;
            let Access::Write(request, done) = job.operation else {
                panic!("expected an NFC write");
            };
            assert_eq!(request.expected, [208, 0, 0]);
            let (mut second, second_server) = connect("gtest").await;
            let outcome = |reply: String| match decode_reply(&reply, &peer.identity).unwrap() {
                Reply::Written { status } => Status::from(status),
                _ => panic!("expected a write outcome"),
            };
            assert_eq!(
                outcome(bounded(next_frame(&mut second)).await?),
                Status::Busy
            );
            assert!(jobs.try_recv().is_err());
            done.send(Status::Conflict).unwrap();
            drop(job.slot);
            assert_eq!(
                outcome(bounded(next_frame(&mut first)).await?),
                Status::Conflict
            );
            for server in [first_server, second_server] {
                bounded(async { server.await.map_err(io::Error::other)? }).await?;
            }
            Ok(())
        }
    }
}

#[cfg(any(windows, target_os = "linux"))]
pub use server::{Access, AccessJob, NfcServer};
