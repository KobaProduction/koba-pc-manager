//! Bounded local session protocol and its clients and servers.

#[cfg(any(windows, target_os = "linux"))]
pub mod activation;
pub mod battery;
pub mod controls;
#[cfg(any(windows, target_os = "linux"))]
pub mod device_server;
#[cfg(windows)]
pub mod installed;
#[cfg(target_os = "linux")]
#[path = "linux_installed.rs"]
pub mod installed;
pub mod integrations;
#[cfg(windows)]
pub mod machine;
#[cfg(target_os = "linux")]
#[path = "linux_machine.rs"]
pub mod machine;
pub mod nfc;
#[cfg(any(windows, target_os = "linux"))]
pub mod preference_server;
pub mod preferences;
pub mod presets;
#[cfg(windows)]
mod windows_pipe;
#[cfg(windows)]
use windows_pipe::UserPipeListener as UserListener;
#[cfg(target_os = "linux")]
mod unix_socket;
#[cfg(target_os = "linux")]
use unix_socket::UserListener;
mod wire;

use std::{future, io, path::Path, thread, time::Duration};

use battery::BatteryView;
use futures_util::StreamExt;
use koba_domain::{BuildIdentity, DeviceSnapshot, RefreshResult, RuntimeHealth};
use tokio::{
    io::{AsyncWriteExt, ReadHalf, WriteHalf},
    sync::{mpsc, watch},
    time::{Instant, sleep_until, timeout},
};
use tokio_util::codec::FramedRead;
use wire::FrameCodec;

#[cfg(unix)]
use tokio::net::UnixStream as Socket;
#[cfg(windows)]
use tokio::net::windows::named_pipe::NamedPipeClient as Socket;

const START_DEADLINE: Duration = Duration::from_secs(3);
const REFRESH_DEADLINE: Duration = Duration::from_secs(15);

pub fn read_build_identity(path: &Path) -> io::Result<BuildIdentity> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(4_097)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 4_096 {
        return Err(wire::invalid("build identity file exceeds size limit"));
    }
    wire::parse_identity(&bytes)
}

#[derive(Clone)]
pub struct Session {
    endpoint: String,
    identity: BuildIdentity,
}

impl Session {
    pub fn from_legacy_build(endpoint: String, identity_path: &Path) -> io::Result<Self> {
        Self::new(endpoint, read_build_identity(identity_path)?)
    }

    pub fn new(endpoint: String, identity: BuildIdentity) -> io::Result<Self> {
        validate_endpoint(&endpoint)?;
        Ok(Self { endpoint, identity })
    }

    pub async fn check_health(&self) -> io::Result<RuntimeHealth> {
        bounded(self.health()).await
    }

    pub fn expected_identity(&self) -> &BuildIdentity {
        &self.identity
    }

    pub fn nfc(&self) -> io::Result<nfc::NfcChannel> {
        nfc::NfcChannel::from_session(&self.endpoint, self.identity.clone())
    }

    pub fn controls(&self) -> io::Result<controls::ControlClient> {
        controls::ControlClient::from_session(&self.endpoint, self.identity.clone())
    }

    pub fn integrations(&self) -> io::Result<integrations::IntegrationClient> {
        integrations::IntegrationClient::from_session(&self.endpoint, self.identity.clone())
    }

    pub fn observe(&self, notify: impl Fn() + Send + 'static) -> io::Result<Observer> {
        let session = self.clone();
        let (sender, receiver) = mpsc::channel(1);
        let (battery, view) = watch::channel(BatteryView::Background);
        let (publisher, state) = watch::channel(ViewState::Connecting);
        thread::Builder::new()
            .name("koba-session-client".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .and_then(|runtime| {
                        runtime.block_on(session.follow(
                            ObserverRequests {
                                refresh: receiver,
                                battery: view,
                            },
                            &publisher,
                            &notify,
                        ))
                    });
                if let Err(error) = result {
                    publish(&publisher, &notify, ViewState::Failed(error.to_string()));
                }
            })?;
        Ok(Observer {
            sender,
            battery,
            state,
        })
    }

    async fn health(&self) -> io::Result<RuntimeHealth> {
        let mut socket = match local_connect(&self.endpoint).await {
            Ok(socket) => socket,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                return Ok(RuntimeHealth::SessionUnavailable);
            }
            Err(error) => return Err(error),
        };
        socket.write_all(b"RMB/1 status\n").await?;
        let mut frames = FramedRead::new(socket, FrameCodec(wire::STATUS_FRAME_LIMIT));
        wire::parse_status(&next_frame(&mut frames).await?, &self.identity)
    }

    async fn connect(&self) -> io::Result<(DeviceConnection<'_>, DeviceSnapshot)> {
        let socket = local_connect(&format!("{}.DeviceState.v1", self.endpoint)).await?;
        let (reader, writer) = tokio::io::split(socket);
        let mut connection = DeviceConnection {
            frames: FramedRead::new(reader, FrameCodec(wire::DEVICE_FRAME_LIMIT)),
            writer,
            identity: &self.identity,
            nonce: 0,
            pending: None,
        };
        let first = next_frame(&mut connection.frames).await?;
        let snapshot = wire::parse_snapshot(&first, &self.identity)?;
        Ok((connection, snapshot))
    }

    async fn follow(
        &self,
        mut commands: ObserverRequests,
        publisher: &watch::Sender<ViewState>,
        notify: &impl Fn(),
    ) -> io::Result<()> {
        loop {
            match self.follow_session(&mut commands, publisher, notify).await {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                Err(error) => publish(publisher, notify, ViewState::Failed(error.to_string())),
            }
            if !wait_for_reconciliation(&mut commands.refresh).await {
                return Ok(());
            }
        }
    }

    async fn follow_session(
        &self,
        commands: &mut ObserverRequests,
        publisher: &watch::Sender<ViewState>,
        notify: &impl Fn(),
    ) -> io::Result<bool> {
        let health = bounded(self.health()).await?;
        if !matches!(
            health,
            RuntimeHealth::Ready | RuntimeHealth::CoreUnavailable
        ) {
            publish(publisher, notify, ViewState::Offline(health));
            return Ok(false);
        }
        let (connection, snapshot) = bounded(self.connect()).await?;
        connection
            .follow(commands, publisher, notify, snapshot, health)
            .await?;
        Ok(true)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RefreshState {
    #[default]
    Idle,
    Pending,
    Finished(RefreshResult),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ViewState {
    Connecting,
    Offline(RuntimeHealth),
    Observing {
        snapshot: DeviceSnapshot,
        refresh: RefreshState,
        health: RuntimeHealth,
    },
    Failed(String),
}

pub struct Observer {
    sender: mpsc::Sender<()>,
    battery: watch::Sender<BatteryView>,
    state: watch::Receiver<ViewState>,
}

struct ObserverRequests {
    refresh: mpsc::Receiver<()>,
    battery: watch::Receiver<BatteryView>,
}

impl Observer {
    pub fn current(&self) -> ViewState {
        self.state.borrow().clone()
    }

    pub fn refresh(&self) -> bool {
        self.sender.try_send(()).is_ok()
    }

    pub fn battery_view(&self, view: BatteryView) {
        self.battery.send_if_modified(|previous| {
            if *previous == view {
                return false;
            }
            *previous = view;
            true
        });
    }

    pub async fn changed(&mut self) -> io::Result<ViewState> {
        self.state.changed().await.map_err(io::Error::other)?;
        Ok(self.state.borrow_and_update().clone())
    }
}

struct DeviceConnection<'a> {
    frames: FramedRead<ReadHalf<Socket>, FrameCodec>,
    writer: WriteHalf<Socket>,
    identity: &'a BuildIdentity,
    nonce: u64,
    pending: Option<Instant>,
}

impl DeviceConnection<'_> {
    async fn follow(
        mut self,
        commands: &mut ObserverRequests,
        publisher: &watch::Sender<ViewState>,
        notify: &impl Fn(),
        mut snapshot: DeviceSnapshot,
        mut health: RuntimeHealth,
    ) -> io::Result<()> {
        let mut refresh = RefreshState::Idle;
        let battery = *commands.battery.borrow_and_update();
        if battery != BatteryView::Background {
            bounded(self.writer.write_all(battery.frame())).await?;
        }
        loop {
            publish(
                publisher,
                notify,
                ViewState::Observing {
                    snapshot: snapshot.clone(),
                    refresh,
                    health,
                },
            );
            tokio::select! {
                    command = commands.refresh.recv() => {
                    if command.is_none() {
                        return Ok(());
                    }
                    if self.pending.is_none() {
                        self.start_refresh().await?;
                        refresh = RefreshState::Pending;
                    }
                }
                change = commands.battery.changed() => {
                    if change.is_err() { return Ok(()); }
                    let view = *commands.battery.borrow_and_update();
                    bounded(self.writer.write_all(view.frame())).await?;
                }
                frame = next_frame(&mut self.frames) => {
                    let frame = frame?;
                    if frame.starts_with("RMB/1 OK ") {
                        health = wire::parse_status(&frame, self.identity)?;
                    } else if let Some(result) = self.handle_frame(&frame, &mut snapshot)? {
                        refresh = RefreshState::Finished(result);
                    }
                }
                () = wait_until(self.pending) => {
                    self.pending = None;
                    refresh = RefreshState::Finished(RefreshResult::TimedOut);
                }
            }
        }
    }

    async fn start_refresh(&mut self) -> io::Result<()> {
        self.nonce = self.nonce.wrapping_add(1).max(1);
        let request = format!("refresh {}\n", self.nonce);
        bounded(self.writer.write_all(request.as_bytes())).await?;
        self.pending = Some(Instant::now() + REFRESH_DEADLINE);
        Ok(())
    }

    fn handle_frame(
        &mut self,
        frame: &str,
        snapshot: &mut DeviceSnapshot,
    ) -> io::Result<Option<RefreshResult>> {
        if let Some((nonce, result)) = wire::parse_refresh(frame) {
            if self.pending.is_some() && self.nonce == nonce {
                self.pending = None;
                return Ok(Some(result));
            }
        } else {
            let candidate = wire::parse_snapshot(frame, self.identity)?;
            if candidate.revision > snapshot.revision {
                *snapshot = candidate;
            }
        }
        Ok(None)
    }
}

fn publish<T: PartialEq>(publisher: &watch::Sender<T>, notify: &impl Fn(), state: T) {
    if publisher.send_if_modified(|previous| {
        if *previous == state {
            return false;
        }
        *previous = state;
        true
    }) {
        notify();
    }
}

async fn bounded<T>(operation: impl Future<Output = io::Result<T>>) -> io::Result<T> {
    timeout(START_DEADLINE, operation).await?
}

async fn wait_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => sleep_until(deadline).await,
        None => future::pending().await,
    }
}

/// Wait for the next offline reconciliation or for the listener to close.
/// Commands submitted while disconnected are discarded.
pub async fn wait_for_reconciliation<T>(commands: &mut mpsc::Receiver<T>) -> bool {
    let reopen = Instant::now() + Duration::from_secs(10);
    loop {
        tokio::select! {
            () = sleep_until(reopen) => return true,
            command = commands.recv() => {
                if command.is_none() { return false; }
            }
        }
    }
}

async fn next_frame<R: tokio::io::AsyncRead + Unpin>(
    frames: &mut FramedRead<R, FrameCodec>,
) -> io::Result<String> {
    frames
        .next()
        .await
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "session disconnected"))?
}

fn validate_endpoint(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.len() > 80
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        || matches!(name, "." | "..")
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a local endpoint name",
        ));
    }
    Ok(())
}

#[cfg(unix)]
#[cfg(not(target_os = "linux"))]
async fn local_connect(endpoint: &str) -> io::Result<Socket> {
    Socket::connect(std::env::temp_dir().join(endpoint)).await
}

#[cfg(target_os = "linux")]
async fn local_connect(endpoint: &str) -> io::Result<Socket> {
    unix_socket::connect(endpoint).await
}

#[cfg(windows)]
async fn local_connect(endpoint: &str) -> io::Result<Socket> {
    windows_pipe::connect(endpoint).await
}
