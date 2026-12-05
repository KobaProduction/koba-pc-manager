use std::{io, time::Duration};

use koba_domain::{
    DeviceSnapshot, Observation, PerformanceProfile,
    controls::{Control, FirmwareCommand, Outcome, Percent, Playback},
    integrations::{DevicePermission, Permissions},
    presets::Catalog,
};
use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, watch},
    time::{MissedTickBehavior, interval},
};

#[cfg(target_os = "linux")]
use crate::linux::desktop;
use crate::telemetry;
#[cfg(windows)]
use crate::{audio, brightness, energy_saver, power_schemes};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Projection {
    pub revision: u64,
    brightness: Option<u8>,
    output: Option<(u8, bool)>,
    scheme: Option<String>,
    schemes: Vec<(String, String)>,
    saver_control: bool,
    media: bool,
    playback: Option<&'static str>,
    lock: bool,
    shutdown: bool,
    system: telemetry::Snapshot,
}

pub async fn sample(
    mut invalidate: mpsc::Receiver<()>,
    state: watch::Sender<Projection>,
) -> io::Result<()> {
    let mut system = telemetry::SystemTelemetry::default();
    let mut tick = interval(Duration::from_secs(10));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            Some(()) = invalidate.recv() => {}
        }
        let (worker, mut observed) = observe(system).await?;
        system = worker;
        state.send_if_modified(|previous| {
            observed.revision = previous.revision;
            if observed == *previous {
                return false;
            }
            observed.revision += 1;
            *previous = observed;
            true
        });
    }
}

#[cfg(windows)]
async fn observe(
    mut system: telemetry::SystemTelemetry,
) -> io::Result<(telemetry::SystemTelemetry, Projection)> {
    tokio::task::spawn_blocking(move || {
        let output = audio::volume()
            .ok()
            .map(|value| (value.percent.get(), value.muted));
        let (scheme, schemes) = power_schemes::observe().ok().map_or_else(
            || (None, Vec::new()),
            |value| (Some(value.active), value.entries),
        );
        let saver = energy_saver::observe().ok();
        let value = Projection {
            output,
            scheme,
            schemes,
            brightness: brightness::observe().ok().map(Percent::get),
            saver_control: saver.as_ref().is_some_and(|value| value.controllable),
            system: system.sample(),
            media: true,
            lock: true,
            shutdown: true,
            ..Default::default()
        };
        (system, value)
    })
    .await
    .map_err(io::Error::other)
}

#[cfg(target_os = "linux")]
async fn observe(
    mut system: telemetry::SystemTelemetry,
) -> io::Result<(telemetry::SystemTelemetry, Projection)> {
    let task = tokio::task::spawn_blocking(move || {
        let sample = system.sample();
        (system, sample)
    });
    let (observed, sample) = tokio::join!(desktop::observe(), task);
    let (system, sample) = sample.map_err(io::Error::other)?;
    Ok((
        system,
        Projection {
            output: observed.volume,
            playback: observed.playback,
            media: observed.playback.is_some(),
            lock: observed.lock,
            shutdown: observed.shutdown,
            system: sample,
            ..Default::default()
        },
    ))
}

pub async fn catalog(
    mut metrics: watch::Receiver<Projection>,
    mut devices: watch::Receiver<DeviceSnapshot>,
    result: watch::Sender<Catalog>,
) -> io::Result<()> {
    loop {
        let value = {
            let metrics = metrics.borrow_and_update();
            let devices = devices.borrow_and_update();
            Catalog {
                performance: matches!(devices.performance, Observation::Ready(_)),
                refresh_rates: devices.display_modes.clone(),
                power_schemes: metrics.schemes.clone(),
                energy_saver: metrics.saver_control,
                brightness: metrics.brightness.is_some(),
            }
        };
        result.send_if_modified(|previous| {
            if *previous == value {
                return false;
            }
            *previous = value;
            true
        });
        tokio::select! {
            changed = metrics.changed() => changed.map_err(io::Error::other)?,
            changed = devices.changed() => changed.map_err(io::Error::other)?,
        }
    }
}

pub fn state(
    epoch: &str,
    observed: &Projection,
    devices: &DeviceSnapshot,
    access: Permissions,
) -> Value {
    let battery = match &devices.telemetry {
        Observation::Ready(telemetry) => Some(telemetry),
        _ => None,
    };
    let profile = match devices.performance {
        Observation::Ready(profile) => profile_name(profile),
        _ => None,
    };
    let memory = observed.system.memory;
    let access_json = json!({
        "enabled": true, "read": access.read, "control": access.devices != 0,
        "allow_lock": access.lock, "allow_shutdown": access.shutdown,
        "device_permissions": access.devices,
    });
    let telemetry = [
        "cpu_percent",
        "memory_used_bytes",
        "memory_total_bytes",
        "battery_percent",
        "battery_power_watts",
        "ac_online",
        "battery_charging",
    ];
    let capabilities = json!({
        "status": "confirmed",
        "brightness": observed.brightness.is_some() && access.device(DevicePermission::Brightness),
        "volume": observed.output.is_some() && access.device(DevicePermission::Volume),
        "mute": observed.output.is_some() && access.device(DevicePermission::Volume),
        "media_play": observed.media && access.device(DevicePermission::Playback),
        "media_pause": observed.media && access.device(DevicePermission::Playback),
        "media_next": observed.media && access.device(DevicePermission::Playback),
        "media_previous": observed.media && access.device(DevicePermission::Playback),
        "lock": observed.lock && access.lock, "shutdown": observed.shutdown && access.shutdown,
        "firmware_profile": profile.is_some() && access.device(DevicePermission::Performance),
        "power_scheme": observed.scheme.is_some() && access.device(DevicePermission::PowerScheme),
        "power_schemes": observed.schemes.iter().map(|(id, _)| id).collect::<Vec<_>>(),
        "power_scheme_names": observed.schemes.iter().map(|(id, name)| (id.clone(), json!(name)))
            .collect::<serde_json::Map<String, Value>>(),
        "telemetry": telemetry,
    });
    let data = json!({
        "status": "confirmed",
        "brightness": observed.brightness,
        "volume": observed.output.map(|pair| pair.0),
        "muted": observed.output.map(|pair| pair.1),
        "playback": observed.playback,
        "firmware_profile": profile,
        "power_scheme": observed.scheme,
        "cpu_percent": observed.system.cpu_percent,
        "memory_used_bytes": memory.map(|memory| memory.total_bytes - memory.available_bytes),
        "memory_total_bytes": memory.map(|memory| memory.total_bytes),
        "battery_percent": battery.and_then(|sample| sample.percent),
        "battery_power_watts": battery.and_then(|sample| sample.rate_w),
        "battery_charging": battery.and_then(|sample| sample.charging),
        "battery_discharging": battery.and_then(|sample| sample.discharging),
        "ac_online": battery.and_then(|sample| sample.online),
    });
    json!({
        "type": "state", "status": "confirmed", "epoch": epoch,
        "revision": observed.revision.saturating_add(devices.revision).min(i64::MAX as u64),
        "data": data, "capabilities": capabilities, "access": access_json,
    })
}

pub fn command(action: &str, parameters: &Value) -> Option<Control> {
    let keys = parameters.as_object()?;
    if keys.is_empty() {
        return match action {
            "session.lock" => Some(Control::Lock),
            "system.shutdown" => Some(Control::Shutdown),
            "media.play" => Some(Control::Media(Playback::Play)),
            "media.pause" => Some(Control::Media(Playback::Pause)),
            "media.next" => Some(Control::Media(Playback::Next)),
            "media.previous" => Some(Control::Media(Playback::Previous)),
            _ => None,
        };
    }
    if keys.len() != 1 {
        return None;
    }
    let percent = |value: &Value| Percent::new(u8::try_from(value.as_u64()?).ok()?);
    match action {
        "brightness.set" => percent(keys.get("percent")?).map(Control::Brightness),
        "volume.set" => percent(keys.get("percent")?).map(Control::Volume),
        "volume.mute" => keys.get("muted")?.as_bool().map(Control::PlaybackMuted),
        "firmware_profile.set" => {
            let profile = match keys.get("profile")?.as_str()? {
                "quiet" => PerformanceProfile::Quiet,
                "balanced" => PerformanceProfile::Balanced,
                "performance" => PerformanceProfile::Performance,
                _ => return None,
            };
            Some(Control::Firmware(FirmwareCommand::Performance(profile)))
        }
        "power_scheme.set" => {
            let scheme = keys.get("id")?.as_str()?;
            if scheme.len() != 38 || scheme.contains('\0') {
                return None;
            }
            Some(Control::PowerScheme(scheme.into()))
        }
        _ => None,
    }
}

fn profile_name(profile: PerformanceProfile) -> Option<&'static str> {
    match profile {
        PerformanceProfile::Quiet => Some("quiet"),
        PerformanceProfile::Balanced => Some("balanced"),
        PerformanceProfile::Performance => Some("performance"),
        PerformanceProfile::FullSpeed => None,
    }
}

pub fn outcome(value: Outcome) -> &'static str {
    match value {
        Outcome::Confirmed => "confirmed",
        Outcome::Accepted => "accepted",
        Outcome::Unconfirmed | Outcome::Unknown | Outcome::Failed => "unknown_outcome",
        Outcome::Unavailable => "unavailable",
        Outcome::Unsupported | Outcome::Unverified => "unsupported",
        Outcome::Invalid => "invalid_request",
        Outcome::Denied => "denied",
        Outcome::Incompatible => "incompatible",
        Outcome::Busy => "busy",
        Outcome::TimedOut => "timed_out",
    }
}
