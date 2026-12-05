use std::io;

use koba_domain::{
    BatteryTelemetry, BuildIdentity, ChargeLimit, DeviceSnapshot, Observation, PerformanceProfile,
    RefreshResult, RuntimeHealth, connection_health, device_profile::DeviceProfile,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio_util::{bytes::BytesMut, codec::Decoder};

pub const STATUS_FRAME_LIMIT: usize = 512;
pub const DEVICE_FRAME_LIMIT: usize = 65_536;

pub struct FrameCodec(pub usize);

impl Decoder for FrameCodec {
    type Item = String;
    type Error = io::Error;

    fn decode(&mut self, input: &mut BytesMut) -> io::Result<Option<String>> {
        let visible = &input[..input.len().min(self.0)];
        if let Some(end) = visible.iter().position(|byte| *byte == b'\n') {
            let frame = input.split_to(end + 1);
            let line = std::str::from_utf8(&frame[..end]).map_err(invalid)?;
            return Ok(Some(line.trim_end_matches('\r').to_owned()));
        }
        if input.len() >= self.0 {
            return Err(invalid("frame exceeds size limit"));
        }
        Ok(None)
    }
}

#[derive(Deserialize, Serialize)]
pub(crate) struct WireIdentity {
    version: String,
    build: String,
}

impl WireIdentity {
    pub(crate) fn matches(&self, expected: &BuildIdentity) -> bool {
        self.version == expected.version && self.build == expected.build
    }
}

impl From<WireIdentity> for BuildIdentity {
    fn from(identity: WireIdentity) -> Self {
        Self {
            version: identity.version,
            build: identity.build,
        }
    }
}

#[cfg(target_os = "linux")]
impl From<&BuildIdentity> for WireIdentity {
    fn from(identity: &BuildIdentity) -> Self {
        Self {
            version: identity.version.clone(),
            build: identity.build.clone(),
        }
    }
}

pub fn parse_identity(bytes: &[u8]) -> io::Result<BuildIdentity> {
    let identity: WireIdentity = serde_json::from_slice(bytes).map_err(invalid)?;
    if !valid_version(&identity.version) || !valid_payload(&identity.build) {
        return Err(invalid("invalid Git build identity"));
    }
    Ok(identity.into())
}

fn valid_version(version: &str) -> bool {
    let components: Vec<_> = version.split('.').collect();
    components.len() == 3
        && components.iter().all(|value| {
            value.bytes().all(|byte| byte.is_ascii_digit()) && value.parse::<u32>().is_ok()
        })
}

fn valid_payload(payload: &str) -> bool {
    let Some(payload) = payload.strip_prefix('g') else {
        return false;
    };
    match payload.split_once(".dirty.") {
        None => hex(payload, 40),
        Some((commit, dirty)) => hex(commit, 40) && hex(dirty, 32),
    }
}

fn hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn parse_status(line: &str, expected: &BuildIdentity) -> io::Result<RuntimeHealth> {
    let fields: Vec<_> = line.split(' ').collect();
    match fields.as_slice() {
        [
            "RMB/1",
            "OK",
            pid,
            status,
            core_pid,
            core_version,
            core_build,
            session_version,
            session_build,
        ] if pid.parse::<u32>().is_ok_and(|pid| pid != 0) && core_pid.parse::<u32>().is_ok() => {
            let session = field_identity(session_version, session_build);
            let core = match *status {
                "up" => Some(field_identity(core_version, core_build)),
                "down" => None,
                _ => return Err(invalid("invalid core state")),
            };
            Ok(connection_health(expected, Some(&session), core.as_ref()))
        }
        ["RMB/1", "OK", pid, status, core_pid, _, _]
            if pid.parse::<u32>().is_ok_and(|pid| pid != 0) && core_pid.parse::<u32>().is_ok() =>
        {
            match *status {
                "up" | "down" => Ok(RuntimeHealth::VersionMismatch),
                _ => Err(invalid("invalid core state")),
            }
        }
        _ => Err(invalid("invalid session status frame")),
    }
}

fn field_identity(version: &str, build: &str) -> BuildIdentity {
    BuildIdentity {
        version: version.into(),
        build: build.into(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSnapshot {
    schema: u8,
    #[serde(flatten)]
    identity: WireIdentity,
    revision: String,
    device_profile: Option<WireProfile>,
    microphone: WireMicrophone,
    display: WireDisplayTopology,
    battery: WireBattery,
    battery_telemetry: WireTelemetry,
    performance: WirePerformance,
    vendor_input: Option<WireVendorInput>,
    energy_saver: Option<WireEnergySaver>,
    #[serde(default)]
    monitors: Vec<u8>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireProfile {
    manufacturer: String,
    model: String,
    board_model: String,
    bios_vendor: String,
    bios_version: String,
    bios_date: String,
    controller_version: String,
}

impl From<WireProfile> for DeviceProfile {
    fn from(value: WireProfile) -> Self {
        Self {
            manufacturer: value.manufacturer,
            model: value.model,
            board_model: value.board_model,
            bios_vendor: value.bios_vendor,
            bios_version: value.bios_version,
            bios_date: value.bios_date,
            controller_version: value.controller_version,
        }
    }
}

impl From<DeviceProfile> for WireProfile {
    fn from(value: DeviceProfile) -> Self {
        Self {
            manufacturer: value.manufacturer,
            model: value.model,
            board_model: value.board_model,
            bios_vendor: value.bios_vendor,
            bios_version: value.bios_version,
            bios_date: value.bios_date,
            controller_version: value.controller_version,
        }
    }
}

#[derive(Deserialize)]
struct WireEnergySaver {
    status: u8,
    enabled: Option<bool>,
}

#[derive(Deserialize)]
struct WireMicrophone {
    status: u8,
    muted: Option<bool>,
}

#[derive(Deserialize)]
struct WireBattery {
    status: u8,
    limit: Option<u16>,
}

#[derive(Deserialize)]
struct WirePerformance {
    status: u8,
    profile: Option<u8>,
}

#[derive(Deserialize)]
struct WireVendorInput {
    status: u8,
}

#[derive(Deserialize)]
struct WireDisplayTopology {
    status: u8,
    items: Vec<WireDisplay>,
}

#[derive(Deserialize)]
struct WireDisplay {
    internal: bool,
    hz: u16,
    #[serde(default)]
    rates: Vec<u16>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireTelemetry {
    status: u8,
    online: Option<bool>,
    charging: Option<bool>,
    discharging: Option<bool>,
    percent: Option<f64>,
    remaining_wh: Option<f64>,
    full_wh: Option<f64>,
    design_wh: Option<f64>,
    voltage: Option<f64>,
    rate_w: Option<f64>,
}

pub fn parse_snapshot(line: &str, expected: &BuildIdentity) -> io::Result<DeviceSnapshot> {
    let wire: WireSnapshot = serde_json::from_str(line).map_err(invalid)?;
    if wire.schema != 1 || BuildIdentity::from(wire.identity) != *expected {
        return Err(invalid("incompatible device state frame"));
    }
    let (internal_display_hz, display_modes) = internal_display(wire.display)?;
    Ok(DeviceSnapshot {
        revision: wire.revision.parse().map_err(invalid)?,
        profile: wire
            .device_profile
            .map(|profile| std::sync::Arc::new(profile.into())),
        telemetry: telemetry(wire.battery_telemetry),
        charge_limit: firmware_observation(wire.battery.status, charge_limit(wire.battery.limit)),
        performance: firmware_observation(
            wire.performance.status,
            performance(wire.performance.profile),
        ),
        microphone_muted: match wire.microphone.status {
            0 => Observation::from_value(wire.microphone.muted),
            1 => Observation::NotImplemented,
            3 => Observation::Denied,
            4 => Observation::Failed,
            _ => Observation::Unavailable,
        },
        internal_display_hz,
        display_modes,
        monitors: wire.monitors,
        energy_saver: wire
            .energy_saver
            .map_or(Observation::NotImplemented, |value| {
                firmware_observation(value.status, value.enabled)
            }),
        vendor_input: wire
            .vendor_input
            .map(|input| koba_domain::shortcuts::InputState::from_code(input.status))
            .unwrap_or_default(),
    })
}

pub(crate) fn charge_limit(value: Option<u16>) -> Option<ChargeLimit> {
    match value {
        Some(80) => Some(ChargeLimit::Protection80),
        Some(100) => Some(ChargeLimit::Full),
        _ => None,
    }
}

pub(crate) fn performance(value: Option<u8>) -> Option<PerformanceProfile> {
    match value {
        Some(1) => Some(PerformanceProfile::Balanced),
        Some(2) => Some(PerformanceProfile::Quiet),
        Some(3) => Some(PerformanceProfile::Performance),
        Some(4) => Some(PerformanceProfile::FullSpeed),
        _ => None,
    }
}

pub(crate) fn firmware_observation<T>(status: u8, value: Option<T>) -> Observation<T> {
    match status {
        0 | 9 => Observation::from_value(value),
        1 => Observation::NotImplemented,
        2 => Observation::Unsupported,
        3 => Observation::Unverified,
        4 => Observation::Denied,
        6 | 7 => Observation::Failed,
        8 => Observation::Unconfirmed,
        10 => Observation::OutcomeUnknown,
        _ => Observation::Unavailable,
    }
}

#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn firmware_status<T>(state: &Observation<T>) -> u8 {
    match state {
        Observation::Ready(_) => 0,
        Observation::NotImplemented => 1,
        Observation::Unsupported => 2,
        Observation::Unverified => 3,
        Observation::Denied => 4,
        Observation::Unavailable => 5,
        Observation::Failed => 6,
        Observation::Unconfirmed => 8,
        Observation::OutcomeUnknown => 10,
    }
}

#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn performance_code(profile: PerformanceProfile) -> u8 {
    match profile {
        PerformanceProfile::Balanced => 1,
        PerformanceProfile::Quiet => 2,
        PerformanceProfile::Performance => 3,
        PerformanceProfile::FullSpeed => 4,
    }
}

#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn observed<T: Copy>(state: &Observation<T>) -> Option<T> {
    if let Observation::Ready(value) = state {
        Some(*value)
    } else {
        None
    }
}

fn telemetry(wire: WireTelemetry) -> Observation<BatteryTelemetry> {
    match wire.status {
        0 => Observation::Ready(BatteryTelemetry {
            online: wire.online,
            charging: wire.charging,
            discharging: wire.discharging,
            percent: in_range(wire.percent, 0.0, 100.0).map(|value| value as u8),
            remaining_wh: in_range(wire.remaining_wh, 0.0, 10_000.0),
            full_wh: in_range(wire.full_wh, 0.0, 10_000.0),
            design_wh: in_range(wire.design_wh, 0.0, 10_000.0),
            voltage: in_range(wire.voltage, 0.0, 1_000.0),
            rate_w: in_range(wire.rate_w, -10_000.0, 10_000.0),
        }),
        1 => Observation::NotImplemented,
        3 => Observation::Failed,
        4 => Observation::Denied,
        _ => Observation::Unavailable,
    }
}

fn in_range(value: Option<f64>, min: f64, max: f64) -> Option<f64> {
    value.filter(|value| (min..=max).contains(value))
}

fn internal_display(wire: WireDisplayTopology) -> io::Result<(Observation<u16>, Vec<u16>)> {
    if wire.items.len() > 32 {
        return Err(invalid("too many displays"));
    }
    let mut internal = wire.items.into_iter().filter(|display| display.internal);
    let (rate, mut modes) = match (internal.next(), internal.next()) {
        (Some(display), None) => (
            Some(display.hz).filter(|hz| (2..=1000).contains(hz)),
            display
                .rates
                .into_iter()
                .filter(|rate| (2..=1000).contains(rate))
                .take(256)
                .collect::<Vec<_>>(),
        ),
        _ => (None, Vec::new()),
    };
    modes.sort_unstable();
    modes.dedup();
    let reading = match wire.status {
        0 => Observation::from_value(rate),
        1 => Observation::NotImplemented,
        4 => Observation::Denied,
        5 => Observation::Failed,
        6 => Observation::Unconfirmed,
        _ => Observation::Unavailable,
    };
    Ok((reading, modes))
}

pub fn parse_refresh(line: &str) -> Option<(u64, RefreshResult)> {
    let (result, nonce) = line.split_once(' ')?;
    let result = match result {
        "refreshed" => RefreshResult::Completed,
        "refresh-failed" => RefreshResult::Failed,
        _ => return None,
    };
    Some((nonce.parse().ok()?, result))
}

pub fn invalid(error: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

pub async fn send_json(writer: &mut (impl AsyncWrite + Unpin), message: Value) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(&message).map_err(invalid)?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await
}

#[cfg(test)]
mod tests {
    use koba_domain::{BuildIdentity, ChargeLimit, Observation, RuntimeHealth};
    use tokio_util::{bytes::BytesMut, codec::Decoder};

    use super::{FrameCodec, parse_snapshot, parse_status};

    #[test]
    fn frame_preserves_fragments_and_requires_newline() {
        let mut codec = FrameCodec(10);
        let mut input = BytesMut::from(&b"rea"[..]);
        assert!(codec.decode(&mut input).unwrap().is_none());
        input.extend_from_slice(b"dy\r\nnext\n");
        assert_eq!(codec.decode(&mut input).unwrap().as_deref(), Some("ready"));
        assert_eq!(codec.decode(&mut input).unwrap().as_deref(), Some("next"));

        assert!(
            codec
                .decode(&mut BytesMut::from(&b"0123456789\n"[..]))
                .is_err()
        );
        assert!(
            codec
                .decode_eof(&mut BytesMut::from(&b"truncated"[..]))
                .is_err()
        );
    }

    #[test]
    fn status_requires_both_builds_even_with_the_same_version() {
        let expected = BuildIdentity {
            version: "1.2.11".into(),
            build: "gexpected".into(),
        };
        assert_eq!(
            parse_status(
                "RMB/1 OK 100 up 22 1.2.11 gexpected 1.2.11 gexpected",
                &expected
            )
            .unwrap(),
            RuntimeHealth::Ready
        );
        assert_eq!(
            parse_status(
                "RMB/1 OK 100 up 22 1.2.11 gother 1.2.11 gexpected",
                &expected
            )
            .unwrap(),
            RuntimeHealth::VersionMismatch
        );
        assert_eq!(
            parse_status("RMB/1 OK 100 up 22 1.2.11 gexpected", &expected).unwrap(),
            RuntimeHealth::VersionMismatch
        );
        assert_eq!(
            parse_status("RMB/1 OK 100 down 0 - - 1.2.11 gexpected", &expected).unwrap(),
            RuntimeHealth::CoreUnavailable
        );
        assert_eq!(
            parse_status("RMB/1 OK 100 down 0 - - 1.2.11 gother", &expected).unwrap(),
            RuntimeHealth::VersionMismatch
        );
        assert_eq!(
            parse_status("RMB/1 OK 100 down 0 - -", &expected).unwrap(),
            RuntimeHealth::VersionMismatch
        );
    }

    #[test]
    fn snapshot_preserves_unknowns_and_refuses_ambiguous_display() {
        let expected = BuildIdentity {
            version: "1.2.11".into(),
            build: "gexpected".into(),
        };
        let frame = r#"{
          "schema": 1, "version": "1.2.11", "build": "gexpected", "revision": "17",
          "microphone": {"status": 1, "muted": null},
          "display": {"status": 0, "items": [{"internal": true, "hz": 120}, {"internal": true, "hz": 60}]},
          "battery": {"status": 0, "limit": 80},
          "batteryTelemetry": {"status": 0, "percent": 101, "rateW": null},
          "performance": {"status": 10, "profile": null}
        }"#;
        let snapshot = parse_snapshot(frame, &expected).unwrap();
        assert_eq!(snapshot.revision, 17);
        assert_eq!(
            snapshot.charge_limit,
            Observation::Ready(ChargeLimit::Protection80)
        );
        assert_eq!(snapshot.performance, Observation::OutcomeUnknown);
        assert_eq!(snapshot.microphone_muted, Observation::NotImplemented);
        assert_eq!(snapshot.internal_display_hz, Observation::Unavailable);
        let Observation::Ready(telemetry) = snapshot.telemetry else {
            panic!("expected available telemetry frame");
        };
        assert_eq!(telemetry.percent, None);
        assert_eq!(telemetry.rate_w, None);
        assert!(parse_snapshot(&frame.replace("gexpected", "gother"), &expected).is_err());
    }
}
