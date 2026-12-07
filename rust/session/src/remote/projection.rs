use std::{io, time::Duration};

use koba_domain::{
    ChargeLimit, DeviceSnapshot, Observation, PerformanceProfile,
    controls::{Control, FirmwareCommand, Outcome, Percent, Playback},
    integrations::{DevicePermission, Permissions},
    presets::{Catalog, ObservedPresetControls, STARTER_POWER_ID, identifier},
};
use koba_local_ipc::preference_server::PreferencePublication;
use serde_json::{Map, Value, json};
use tokio::{
    sync::{mpsc, watch},
    time::{MissedTickBehavior, interval},
};

#[cfg(target_os = "linux")]
use crate::linux::desktop;
#[cfg(windows)]
use crate::{audio, brightness, energy_saver, power_schemes};
use crate::{media, telemetry};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Projection {
    pub revision: u64,
    brightness: Option<u8>,
    output: Option<(u8, bool)>,
    scheme: Option<String>,
    schemes: Vec<(String, String)>,
    saver_control: bool,
    media: media::Snapshot,
    lock: bool,
    shutdown: bool,
    system: telemetry::Snapshot,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PresetContext {
    pub catalog: Catalog,
    pub observed: ObservedPresetControls,
}

impl Projection {
    fn observed_controls(&self, devices: &DeviceSnapshot) -> ObservedPresetControls {
        ObservedPresetControls {
            performance: ready(devices.performance),
            refresh_rate: ready(devices.internal_display_hz),
            power_scheme: self.scheme.clone(),
            energy_saver: ready(devices.energy_saver),
            brightness: self.brightness,
        }
    }
}

fn ready<T>(observation: Observation<T>) -> Option<T> {
    match observation {
        Observation::Ready(value) => Some(value),
        _ => None,
    }
}

pub async fn sample(
    mut invalidate: mpsc::Receiver<()>,
    state: watch::Sender<Projection>,
) -> io::Result<()> {
    let mut system = telemetry::SystemTelemetry::default();
    let mut tick = interval(Duration::from_secs(10));
    tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
    #[cfg(windows)]
    let (mut media, mut changes) = media::Observer::new();
    #[cfg(target_os = "linux")]
    let mut changes = std::future::pending::<()>();
    loop {
        #[cfg(windows)]
        let media_changed = changes.recv();
        #[cfg(target_os = "linux")]
        let media_changed = &mut changes;
        let refresh_system = tokio::select! {
            _ = tick.tick() => true,
            Some(()) = invalidate.recv() => true,
            _ = media_changed => false,
        };
        let metrics = async {
            if refresh_system {
                observe(system).await
            } else {
                Ok((system, state.borrow().clone()))
            }
        };
        #[cfg(windows)]
        let metrics = async {
            let (metrics, playback) = tokio::join!(metrics, media.reconcile());
            let (worker, snapshot) = playback?;
            let (system, mut observed) = metrics?;
            observed.media = snapshot;
            Ok::<_, io::Error>((system, observed, worker))
        };
        #[cfg(windows)]
        let (worker, mut observed, observer) = metrics.await?;
        #[cfg(target_os = "linux")]
        let (worker, mut observed) = metrics.await?;
        system = worker;
        #[cfg(windows)]
        {
            media = observer;
        }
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
            media: media::Snapshot {
                playback: observed.playback,
                play: observed.playback.is_some(),
                pause: observed.playback.is_some(),
                next: observed.playback.is_some(),
                previous: observed.playback.is_some(),
            },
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
    result: watch::Sender<PresetContext>,
) -> io::Result<()> {
    // The preference authority persists starter presets on the first catalog.
    // Wait for both sources so a partial startup read cannot omit available actions.
    drop(
        metrics
            .wait_for(|value| value.revision != 0)
            .await
            .map_err(io::Error::other)?,
    );
    drop(
        devices
            .wait_for(|value| value.performance != Observation::Unavailable)
            .await
            .map_err(io::Error::other)?,
    );
    loop {
        let value = {
            let metrics = metrics.borrow_and_update();
            let devices = devices.borrow_and_update();
            let catalog = Catalog {
                performance: matches!(devices.performance, Observation::Ready(_)),
                refresh_rates: devices.display_modes.clone(),
                power_schemes: metrics.schemes.clone(),
                energy_saver: metrics.saver_control,
                brightness: metrics.brightness.is_some(),
            };
            PresetContext {
                catalog,
                observed: metrics.observed_controls(&devices),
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
    let playback_allowed = access.device(DevicePermission::Playback);
    let capabilities = json!({
        "status": "confirmed",
        "brightness": observed.brightness.is_some() && access.device(DevicePermission::Brightness),
        "volume": observed.output.is_some() && access.device(DevicePermission::Volume),
        "mute": observed.output.is_some() && access.device(DevicePermission::Volume),
        "media_play": observed.media.play && playback_allowed,
        "media_pause": observed.media.pause && playback_allowed,
        "media_next": observed.media.next && playback_allowed,
        "media_previous": observed.media.previous && playback_allowed,
        "lock": observed.lock && access.lock, "shutdown": observed.shutdown && access.shutdown,
        "firmware_profile": profile.is_some() && access.device(DevicePermission::Performance),
        "power_scheme": observed.scheme.is_some() && access.device(DevicePermission::PowerScheme),
        "power_schemes": observed.schemes.iter().map(|(id, _)| id).collect::<Vec<_>>(),
        "power_scheme_names": observed.schemes.iter().map(|(id, name)| (id.clone(), json!(name)))
            .collect::<serde_json::Map<String, Value>>(),
        "telemetry": telemetry,
    });
    let mut data = json!({
        "brightness": observed.brightness,
        "volume": observed.output.map(|pair| pair.0),
        "muted": observed.output.map(|pair| pair.1),
        "playback": observed.media.playback,
        "firmware_profile": profile,
        "power_scheme": observed.scheme,
        "cpu_percent": observed.system.cpu_percent,
        "memory_used_bytes": memory.map(|memory| memory.total_bytes - memory.available_bytes),
        "memory_total_bytes": memory.map(|memory| memory.total_bytes),
        "battery_percent": battery.and_then(|sample| sample.percent),
        "battery_power_watts": battery.and_then(|sample| sample.rate_w)
            .map(|watts| if watts == 0.0 { 0.0 } else { -watts }),
        "battery_charging": battery.and_then(|sample| sample.charging),
        "battery_discharging": battery.and_then(|sample| sample.discharging),
        "ac_online": battery.and_then(|sample| sample.online),
    });
    // Home Assistant protocol v1 reads values only when the matching
    // observation is available. False and zero are valid observations.
    let observations: Map<String, Value> = data
        .as_object()
        .into_iter()
        .flatten()
        .map(|(field, value)| (field.clone(), json!({"available": !value.is_null()})))
        .collect();
    data["_observations"] = Value::Object(observations);
    data["status"] = json!("confirmed");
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

pub fn home_assistant(
    frame: &mut Value,
    observed: &Projection,
    devices: &DeviceSnapshot,
    preferences: &PreferencePublication,
    nfc: Option<bool>,
    access: Permissions,
) {
    let wear = match &devices.telemetry {
        Observation::Ready(battery) => battery.wear_percent(),
        _ => None,
    };
    let limit = match devices.charge_limit {
        Observation::Ready(value) => Some(value.percent()),
        _ => None,
    };
    let saver = match devices.energy_saver {
        Observation::Ready(value) => Some(value),
        _ => None,
    };
    frame["capabilities"]["charge_limit"] =
        json!(limit.is_some() && access.device(DevicePermission::ChargeLimit));
    frame["capabilities"]["energy_saver"] = json!(
        saver.is_some() && observed.saver_control && access.device(DevicePermission::EnergySaver)
    );
    if let Some(fields) = frame["capabilities"]["telemetry"].as_array_mut() {
        if wear.is_some() {
            fields.push(json!("battery_wear_percent"));
        }
        if nfc.is_some() {
            fields.push(json!("nfc_field"));
        }
    }
    record(frame, "battery_wear_percent", json!(wear));
    record(frame, "nfc_field", json!(nfc));
    record(frame, "charge_limit", json!(limit));
    record(frame, "energy_saver", json!(saver));

    let mut options = Vec::new();
    let mut selected = None;
    let controls = observed.observed_controls(devices);
    for preset in preferences.presets.iter() {
        for button in &preset.buttons {
            let Some(plan) = preferences.catalog.plan(button) else {
                continue;
            };
            if !plan.iter().all(|action| access.grants(action)) {
                continue;
            }
            let id = format!("{}/{}", preset.id, button.id);
            if selected.is_none() && plan.iter().all(|action| controls.matches(action)) {
                selected = Some(id.clone());
            }
            let label: String = button
                .title
                .chars()
                .filter(|ch| !ch.is_control())
                .take(64)
                .collect();
            options.push(json!({
                "id": id, "name": label,
                "default_title": if preset.id == STARTER_POWER_ID { button.default_title } else { 0 },
            }));
        }
    }
    frame["capabilities"]["preset"] = json!(!options.is_empty());
    frame["capabilities"]["presets"] = json!(options);
    record(frame, "preset", json!(selected));
}

fn record(frame: &mut Value, field: &str, value: Value) {
    frame["data"]["_observations"][field] = json!({"available": !value.is_null()});
    frame["data"][field] = value;
}

pub fn home_assistant_command(action: &str, parameters: &Value) -> Option<Control> {
    let keys = parameters.as_object()?;
    match action {
        "charge_limit.set" if keys.len() == 1 => {
            let limit = match keys.get("percent")?.as_u64()? {
                80 => ChargeLimit::Protection80,
                100 => ChargeLimit::Full,
                _ => return None,
            };
            Some(Control::Firmware(FirmwareCommand::ChargeLimit(limit)))
        }
        "energy_saver.set" if keys.len() == 1 => {
            keys.get("enabled")?.as_bool().map(Control::EnergySaver)
        }
        "preset.apply" if keys.len() == 1 => {
            let (preset_id, button_id) = keys.get("id")?.as_str()?.split_once('/')?;
            (identifier(preset_id) && identifier(button_id)).then(|| Control::Preset {
                preset_id: preset_id.into(),
                button_id: button_id.into(),
            })
        }
        _ => command(action, parameters),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn observed_device() -> DeviceSnapshot {
        DeviceSnapshot {
            revision: 1,
            profile: None,
            telemetry: Observation::Unavailable,
            charge_limit: Observation::Unavailable,
            performance: Observation::Ready(PerformanceProfile::Quiet),
            microphone_muted: Observation::Unavailable,
            internal_display_hz: Observation::Unavailable,
            display_modes: Vec::new(),
            monitors: Vec::new(),
            energy_saver: Observation::Unavailable,
            vendor_input: Default::default(),
        }
    }

    #[test]
    fn media_frame_exposes_only_native_controls_with_playback_permission() {
        let device = observed_device();
        let laptop = Projection {
            output: Some((30, false)),
            media: media::Snapshot {
                playback: Some("paused"),
                play: true,
                previous: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut permissions = Permissions::DEFAULT_CONNECTION;
        let frame = state("test", &laptop, &device, permissions);
        assert_eq!(frame["data"]["playback"], "paused");
        let caps = &frame["capabilities"];
        assert_eq!(caps["media_play"], true);
        assert_eq!(caps["media_pause"], false);
        assert_eq!(caps["media_next"], false);
        assert_eq!(caps["media_previous"], true);

        permissions.set_device(DevicePermission::Playback, false);
        let frame = state("test", &laptop, &device, permissions);
        let caps = &frame["capabilities"];
        assert_eq!(caps["media_play"], false);
        assert_eq!(caps["media_previous"], false);
        assert_eq!(caps["volume"], true);
    }

    #[test]
    fn battery_power_frames_keep_discharge_positive_without_negative_zero() {
        let mut device = observed_device();
        for (rate, expected) in [(0.0, 0.0), (-0.0, 0.0), (-3.5, 3.5), (2.5, -2.5)] {
            device.telemetry = Observation::Ready(koba_domain::BatteryTelemetry {
                online: None,
                charging: None,
                discharging: None,
                percent: None,
                remaining_wh: None,
                full_wh: None,
                design_wh: None,
                voltage: None,
                rate_w: Some(rate),
            });
            let frame = state(
                "test",
                &Projection::default(),
                &device,
                Permissions::default(),
            );
            let actual = frame["data"]["battery_power_watts"].as_f64().unwrap();
            assert_eq!(actual, expected);
            assert_eq!(actual.is_sign_negative(), expected.is_sign_negative());
        }
    }

    #[tokio::test]
    async fn first_catalog_waits_for_windows_power_settings_after_firmware() {
        let (metrics, projected) = watch::channel(Projection::default());
        let (_devices, observed) = watch::channel(observed_device());
        let (publish, mut published) = watch::channel(PresetContext::default());
        let catalog = tokio::spawn(catalog(projected, observed, publish));
        assert!(
            tokio::time::timeout(Duration::from_millis(25), published.changed())
                .await
                .is_err()
        );

        metrics.send_replace(Projection {
            revision: 1,
            schemes: vec![(
                "{381b4222-f694-41f0-9685-ff5bb260df2e}".into(),
                "Balanced".into(),
            )],
            saver_control: true,
            ..Default::default()
        });
        tokio::time::timeout(Duration::from_secs(2), published.changed())
            .await
            .unwrap()
            .unwrap();
        let first = published.borrow_and_update();
        assert!(first.catalog.performance && first.catalog.energy_saver);
        assert_eq!(first.catalog.power_schemes.len(), 1);
        catalog.abort();
    }
}
