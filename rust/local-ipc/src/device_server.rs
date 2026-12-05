//! User-session state distribution and correlated read-only refreshes.

use std::{future, io, sync::Arc, time::Duration};

use koba_domain::{BatteryTelemetry, BuildIdentity, DeviceSnapshot, Observation};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    sync::{mpsc, oneshot, watch},
    time::{Instant, MissedTickBehavior, interval_at, timeout},
};
use tokio_util::codec::FramedRead;

use crate::{
    REFRESH_DEADLINE, UserListener,
    battery::{BatteryDemand, BatteryLease, BatteryView},
    bounded,
    machine::{MachineClient, MachineIdentity},
    next_frame,
    wire::{
        FrameCodec, STATUS_FRAME_LIMIT, WireProfile, firmware_status, invalid, observed,
        performance_code, send_json,
    },
};

pub struct RefreshRequest {
    pub done: oneshot::Sender<bool>,
}

pub struct DeviceServer {
    status: UserListener,
    stream: UserListener,
    peer: Peer,
    machine: Option<MachineClient>,
}

impl DeviceServer {
    pub fn bind(
        endpoint: &str,
        identity: BuildIdentity,
        state: watch::Receiver<DeviceSnapshot>,
        refresh: mpsc::Sender<RefreshRequest>,
    ) -> io::Result<Self> {
        let status = UserListener::bind(endpoint)?;
        let stream = UserListener::bind(&format!("{endpoint}.DeviceState.v1"))?;
        Ok(Self {
            status,
            stream,
            peer: Peer {
                identity: Arc::new(identity),
                state,
                refresh,
                battery: Arc::new(watch::channel(BatteryDemand::default()).0),
            },
            machine: None,
        })
    }

    pub fn battery_demand(&self) -> watch::Receiver<BatteryDemand> {
        self.peer.battery.subscribe()
    }

    pub fn with_machine(mut self, machine: MachineClient) -> Self {
        self.machine = Some(machine);
        self
    }

    pub async fn run(self) -> io::Result<()> {
        let health_identity = self.peer.identity.clone();
        let machine = self.machine;
        let (status_feed, latest) = watch::channel(machine_status(machine).await);
        let peer = self.peer;
        let stream_status = latest.clone();
        tokio::try_join!(
            self.status.serve(8, move |pipe| status(
                pipe,
                health_identity.clone(),
                latest.clone(),
            )),
            self.stream.serve(16, move |pipe| peer
                .clone()
                .serve(pipe, stream_status.clone())),
            reconcile_machine(machine, status_feed),
        )?;
        Ok(())
    }
}

async fn machine_status(machine: Option<MachineClient>) -> Option<MachineIdentity> {
    match machine {
        Some(machine) => bounded(machine.identity()).await.ok(),
        None => None,
    }
}

async fn reconcile_machine(
    machine: Option<MachineClient>,
    status: watch::Sender<Option<MachineIdentity>>,
) -> io::Result<()> {
    if machine.is_none() {
        return future::pending().await;
    }
    let period = Duration::from_secs(10);
    let mut timer = interval_at(Instant::now() + period, period);
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        timer.tick().await;
        let observed = machine_status(machine).await;
        status.send_if_modified(|previous| {
            if *previous == observed {
                return false;
            }
            *previous = observed;
            true
        });
    }
}

async fn status(
    connection: impl AsyncRead + AsyncWrite + Unpin,
    identity: Arc<BuildIdentity>,
    latest: watch::Receiver<Option<MachineIdentity>>,
) -> io::Result<()> {
    let mut frames = FramedRead::new(connection, FrameCodec(STATUS_FRAME_LIMIT));
    if bounded(next_frame(&mut frames)).await? != "RMB/1 status" {
        return Err(invalid("expected a session status request"));
    }
    let frame = status_frame(&identity, latest.borrow().as_ref());
    bounded(frames.get_mut().write_all(frame.as_bytes())).await
}

fn status_frame(identity: &BuildIdentity, machine: Option<&MachineIdentity>) -> String {
    let core = match machine {
        Some(value) => format!(
            "up {} {} {}",
            value.pid, value.build.version, value.build.build
        ),
        None => "down 0 - -".into(),
    };
    format!(
        "RMB/1 OK {} {core} {} {}\n",
        std::process::id(),
        identity.version,
        identity.build
    )
}

#[derive(Clone)]
struct Peer {
    identity: Arc<BuildIdentity>,
    state: watch::Receiver<DeviceSnapshot>,
    refresh: mpsc::Sender<RefreshRequest>,
    battery: Arc<watch::Sender<BatteryDemand>>,
}

impl Peer {
    async fn serve(
        mut self,
        connection: impl AsyncRead + AsyncWrite + Unpin,
        mut machine: watch::Receiver<Option<MachineIdentity>>,
    ) -> io::Result<()> {
        let (reader, mut writer) = tokio::io::split(connection);
        let mut reader = FramedRead::new(reader, FrameCodec(64));
        let battery = self.battery.clone();
        let mut lease = BatteryLease::new(&battery);
        let mut last_revision = self.publish(&mut writer).await?;
        publish_status(&mut writer, &self.identity, &mut machine).await?;
        loop {
            tokio::select! {
                frame = next_frame(&mut reader) => {
                    let frame = frame?;
                    if frame.starts_with("battery ") {
                        lease.set(BatteryView::parse(&frame)?);
                        continue;
                    }
                    let nonce = refresh_nonce(&frame)?;
                    let complete = self.refresh().await?;
                    if self.state.has_changed().map_err(io::Error::other)? {
                        last_revision = self.publish(&mut writer).await?;
                    }
                    let outcome = if complete { "refreshed" } else { "refresh-failed" };
                    bounded(writer.write_all(format!("{outcome} {nonce}\n").as_bytes())).await?;
                }
                change = self.state.changed() => {
                    change.map_err(io::Error::other)?;
                    if self.state.borrow().revision != last_revision {
                        last_revision = self.publish(&mut writer).await?;
                    }
                }
                change = machine.changed() => {
                    change.map_err(io::Error::other)?;
                    publish_status(&mut writer, &self.identity, &mut machine).await?;
                }
            }
        }
    }

    async fn publish(&mut self, writer: &mut (impl AsyncWrite + Unpin)) -> io::Result<u64> {
        let snapshot = self.state.borrow_and_update().clone();
        bounded(send_json(writer, snapshot_frame(&self.identity, &snapshot))).await?;
        Ok(snapshot.revision)
    }

    async fn refresh(&self) -> io::Result<bool> {
        let (done, result) = oneshot::channel();
        timeout(REFRESH_DEADLINE, async {
            self.refresh
                .send(RefreshRequest { done })
                .await
                .map_err(io::Error::other)?;
            result.await.map_err(io::Error::other)
        })
        .await?
    }
}

async fn publish_status(
    writer: &mut (impl AsyncWrite + Unpin),
    identity: &BuildIdentity,
    machine: &mut watch::Receiver<Option<MachineIdentity>>,
) -> io::Result<()> {
    let frame = status_frame(identity, machine.borrow_and_update().as_ref());
    bounded(writer.write_all(frame.as_bytes())).await
}

fn refresh_nonce(frame: &str) -> io::Result<u64> {
    frame
        .strip_prefix("refresh ")
        .and_then(|token| token.parse::<u64>().ok())
        .filter(|nonce| *nonce > 0)
        .ok_or_else(|| invalid("invalid read-only refresh request"))
}

fn snapshot_frame(identity: &BuildIdentity, snapshot: &DeviceSnapshot) -> Value {
    json!({
        "schema": 1,
        "version": identity.version,
        "build": identity.build,
        "revision": snapshot.revision.to_string(),
        "deviceProfile": snapshot.profile.as_deref().cloned().map(WireProfile::from),
        "energySaver": {
            "status": firmware_status(&snapshot.energy_saver),
            "enabled": observed(&snapshot.energy_saver),
        },
        "microphone": {
            "status": observation_status(&snapshot.microphone_muted, [0,1,2,3,4]),
            "muted": observed(&snapshot.microphone_muted),
        },
        "display": {
            "status": observation_status(&snapshot.internal_display_hz, [0,1,2,4,5]),
            "items": observed(&snapshot.internal_display_hz).map(|hz| json!({"internal": true, "hz": hz, "rates": snapshot.display_modes})).into_iter().collect::<Vec<_>>(),
        },
        "battery": {
            "status": firmware_status(&snapshot.charge_limit),
            "limit": observed(&snapshot.charge_limit).map(|limit| limit.percent()),
        },
        "performance": {
            "status": firmware_status(&snapshot.performance),
            "profile": observed(&snapshot.performance).map(performance_code),
        },
        "vendorInput": {"status": snapshot.vendor_input as u8},
        "monitors": snapshot.monitors,
        "batteryTelemetry": telemetry_frame(&snapshot.telemetry),
    })
}

fn telemetry_frame(sample: &Observation<BatteryTelemetry>) -> Value {
    match sample {
        Observation::Ready(telemetry) => json!({
            "status": 0,
            "online": telemetry.online,
            "charging": telemetry.charging,
            "discharging": telemetry.discharging,
            "percent": telemetry.percent,
            "remainingWh": telemetry.remaining_wh,
            "fullWh": telemetry.full_wh,
            "designWh": telemetry.design_wh,
            "voltage": telemetry.voltage,
            "rateW": telemetry.rate_w,
        }),
        _ => json!({"status": observation_status(sample, [0,1,2,4,3])}),
    }
}

fn observation_status<T>(state: &Observation<T>, codes: [u8; 5]) -> u8 {
    let [ready, unimplemented, unavailable, denied, failed] = codes;
    match state {
        Observation::Ready(_) => ready,
        Observation::NotImplemented => unimplemented,
        Observation::Denied => denied,
        Observation::Failed => failed,
        _ => unavailable,
    }
}
