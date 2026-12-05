use std::{io, time::Duration};

use koba_domain::{BuildIdentity, DeviceSnapshot, Observation, firmware::FirmwareObservations};
use koba_local_ipc::device_server::{DeviceServer, RefreshRequest};
use koba_local_ipc::{machine::MachineClient, preference_server::PreferencePublication};
use koba_windows_native::battery::Battery;
use tokio::{
    sync::{mpsc, watch},
    time::{MissedTickBehavior, interval, timeout},
};

use crate::{
    audio, battery_sampling::BatterySampling, display, energy_saver, power_watch::PowerWatch,
};

const RECONCILIATION: Duration = Duration::from_secs(10);
const FIRMWARE_REFRESH_DEADLINE: Duration = Duration::from_secs(12);
const MAX_REFRESHERS: usize = 16;

pub struct DeviceHost {
    server: DeviceServer,
    sampler: Sampler,
    _watch: Option<PowerWatch>,
    invalidate: mpsc::Sender<()>,
}

impl DeviceHost {
    pub fn bind(
        endpoint: &str,
        identity: BuildIdentity,
        machine: Option<MachineClient>,
    ) -> io::Result<Self> {
        let (publisher, state) = watch::channel(DeviceSnapshot {
            revision: 0,
            profile: None,
            telemetry: Observation::Unavailable,
            charge_limit: Observation::Unavailable,
            performance: Observation::Unavailable,
            microphone_muted: Observation::Unavailable,
            internal_display_hz: Observation::Unavailable,
            display_modes: Vec::new(),
            monitors: Vec::new(),
            energy_saver: Observation::NotImplemented,
            vendor_input: koba_domain::shortcuts::InputState::Stopped,
        });
        let (refresh, requests) = mpsc::channel(MAX_REFRESHERS);
        let (notify_power_change, power) = mpsc::channel(1);
        let (invalidate, invalidations) = mpsc::channel(1);
        let server = DeviceServer::bind(endpoint, identity.clone(), state, refresh)?;
        let server = if let Some(machine) = machine {
            server.with_machine(machine)
        } else {
            server
        };
        let power_watch = match PowerWatch::subscribe(notify_power_change) {
            Ok(watch) => Some(watch),
            Err(error) => {
                eprintln!("Windows power notifications unavailable: {error}");
                None
            }
        };
        let sampling = BatterySampling::new(server.battery_demand());
        Ok(Self {
            server,
            sampler: Sampler {
                publisher,
                requests,
                power,
                invalidations,
                firmware: machine.map(|client| FirmwareSource { client, identity }),
                sampling,
            },
            _watch: power_watch,
            invalidate,
        })
    }

    pub fn invalidate(&self) -> mpsc::Sender<()> {
        self.invalidate.clone()
    }

    pub fn with_preferences(mut self, state: watch::Receiver<PreferencePublication>) -> Self {
        self.sampler.sampling.preferences(state);
        self
    }

    pub fn publisher(&self) -> watch::Sender<DeviceSnapshot> {
        self.sampler.publisher.clone()
    }

    pub async fn run(self) -> io::Result<()> {
        let Self {
            server,
            sampler,
            _watch,
            invalidate: _keep_open,
        } = self;
        tokio::try_join!(server.run(), sampler.run())?;
        Ok(())
    }
}

struct Sampler {
    publisher: watch::Sender<DeviceSnapshot>,
    requests: mpsc::Receiver<RefreshRequest>,
    power: mpsc::Receiver<()>,
    invalidations: mpsc::Receiver<()>,
    firmware: Option<FirmwareSource>,
    sampling: BatterySampling,
}

struct FirmwareSource {
    client: MachineClient,
    identity: BuildIdentity,
}

impl Sampler {
    async fn run(mut self) -> io::Result<()> {
        let mut timer = interval(RECONCILIATION);
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut battery = Battery::default();
        let mut initial = true;
        loop {
            let (first, clock_or_native) = tokio::select! {
                _ = timer.tick() => (None, true),
                () = self.sampling.tick() => (None, false),
                Some(()) = self.power.recv() => (None, false),
                Some(()) = self.invalidations.recv() => (None, true),
                request = self.requests.recv() => {
                    if request.is_none() {
                        return Ok(());
                    }
                    (request, false)
                }
            };
            let pending = self.pending(first);
            let _ = self.power.try_recv();
            // Power notifications are a battery trigger. Sample the other ports on
            // startup or full refresh until their native notifications are wired.
            let full = std::mem::take(&mut initial) || !pending.is_empty() || clock_or_native;
            let profile =
                full && (self.publisher.borrow().profile.is_none() || !pending.is_empty());
            let (local_result, firmware_ok, ()) = tokio::join!(
                self.sample_local(battery, full),
                self.sample_firmware(full),
                self.sample_profile(profile),
            );
            let (reusable, local_ok) = local_result?;
            battery = reusable;

            for request in pending {
                let _ = request.done.send(local_ok && firmware_ok);
            }
        }
    }

    async fn sample_local(&self, mut battery: Battery, full: bool) -> io::Result<(Battery, bool)> {
        let (battery, sample, display, microphone, monitors, saver) =
            tokio::task::spawn_blocking(move || {
                let sample = battery.read();
                (
                    battery,
                    sample,
                    full.then(display::snapshot),
                    full.then(audio::microphone_muted),
                    full.then(crate::osd::monitors),
                    full.then(saver_observation),
                )
            })
            .await
            .map_err(io::Error::other)?;
        let local_ok = !read_failed(&sample)
            && !display.as_ref().is_some_and(|(mode, _)| read_failed(mode))
            && !microphone.as_ref().is_some_and(read_failed);
        self.publisher.send_if_modified(|state| {
            let (display, modes) =
                display.unwrap_or_else(|| (state.internal_display_hz, state.display_modes.clone()));
            let microphone = microphone.unwrap_or(state.microphone_muted);
            let monitors = monitors.unwrap_or_else(|| state.monitors.clone());
            let saver = saver.unwrap_or(state.energy_saver);
            if state.telemetry == sample
                && state.internal_display_hz == display
                && state.display_modes == modes
                && state.microphone_muted == microphone
                && state.monitors == monitors
                && state.energy_saver == saver
            {
                return false;
            }
            state.telemetry = sample;
            state.internal_display_hz = display;
            state.display_modes = modes;
            state.monitors = monitors;
            state.energy_saver = saver;
            state.microphone_muted = microphone;
            state.revision += 1;
            true
        });
        Ok((battery, local_ok))
    }

    async fn sample_profile(&self, requested: bool) {
        let Some(source) = self.firmware.as_ref().filter(|_| requested) else {
            return;
        };
        if let Ok(Ok(profile)) = timeout(
            Duration::from_secs(3),
            source.client.profile(&source.identity),
        )
        .await
        {
            self.publisher.send_if_modified(|state| {
                if state.profile.as_deref() == Some(&profile) {
                    return false;
                }
                state.profile = Some(std::sync::Arc::new(profile));
                state.revision += 1;
                true
            });
        }
    }

    async fn sample_firmware(&self, requested: bool) -> bool {
        let Some(source) = self.firmware.as_ref().filter(|_| requested) else {
            return true;
        };
        let observed = timeout(
            FIRMWARE_REFRESH_DEADLINE,
            source.client.firmware(&source.identity),
        )
        .await;
        publish_firmware(
            &self.publisher,
            observed.unwrap_or_else(|error| Err(error.into())),
        )
    }

    fn pending(&mut self, earliest: Option<RefreshRequest>) -> Vec<RefreshRequest> {
        let mut pending = Vec::from_iter(earliest);
        while pending.len() < MAX_REFRESHERS {
            match self.requests.try_recv() {
                Ok(request) => pending.push(request),
                Err(_) => break,
            }
        }
        pending
    }
}

fn publish_firmware(
    publisher: &watch::Sender<DeviceSnapshot>,
    sample: io::Result<FirmwareObservations>,
) -> bool {
    let (charge, performance, ok) = match sample {
        Ok(value) => (
            value.charge_limit,
            value.performance,
            !read_failed(&value.charge_limit) && !read_failed(&value.performance),
        ),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => return false,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            (Observation::Denied, Observation::Denied, false)
        }
        Err(_) => (Observation::Unavailable, Observation::Unavailable, false),
    };
    publisher.send_if_modified(|state| {
        if state.charge_limit == charge && state.performance == performance {
            return false;
        }
        state.charge_limit = charge;
        state.performance = performance;
        state.revision += 1;
        true
    });
    ok
}

fn saver_observation() -> Observation<bool> {
    use koba_domain::controls::Outcome;
    match energy_saver::observe() {
        Ok(saver) if saver.controllable => Observation::Ready(saver.enabled),
        Ok(_) | Err(Outcome::Unsupported) => Observation::NotImplemented,
        Err(Outcome::Denied) => Observation::Denied,
        Err(Outcome::Failed) => Observation::Failed,
        Err(_) => Observation::Unavailable,
    }
}

fn read_failed<T>(sample: &Observation<T>) -> bool {
    matches!(sample, Observation::Denied | Observation::Failed)
}

#[cfg(test)]
mod tests {
    use koba_domain::{ChargeLimit, PerformanceProfile, shortcuts::InputState};

    use super::*;

    #[test]
    fn busy_firmware_read_keeps_controls_until_readback() {
        let (publisher, mut subscriber) = watch::channel(DeviceSnapshot {
            revision: 1,
            profile: None,
            telemetry: Observation::Unsupported,
            charge_limit: Observation::Ready(ChargeLimit::Full),
            performance: Observation::Ready(PerformanceProfile::Balanced),
            microphone_muted: Observation::Unsupported,
            internal_display_hz: Observation::Unsupported,
            display_modes: Vec::new(),
            monitors: Vec::new(),
            energy_saver: Observation::Unsupported,
            vendor_input: InputState::Stopped,
        });
        assert!(!publish_firmware(
            &publisher,
            Err(io::ErrorKind::WouldBlock.into())
        ));
        assert!(!subscriber.has_changed().unwrap());

        assert!(publish_firmware(
            &publisher,
            Ok(FirmwareObservations {
                charge_limit: Observation::Ready(ChargeLimit::Protection80),
                performance: Observation::Ready(PerformanceProfile::Quiet),
                microphone_desired_muted: Observation::Unsupported,
            })
        ));
        assert!(subscriber.has_changed().unwrap());
        {
            let state = subscriber.borrow_and_update();
            assert_eq!(
                state.charge_limit,
                Observation::Ready(ChargeLimit::Protection80)
            );
            assert_eq!(
                state.performance,
                Observation::Ready(PerformanceProfile::Quiet)
            );
        }

        assert!(!publish_firmware(
            &publisher,
            Err(io::ErrorKind::NotConnected.into())
        ));
        assert!(subscriber.has_changed().unwrap());
        let state = subscriber.borrow();
        assert_eq!(state.charge_limit, Observation::Unavailable);
        assert_eq!(state.performance, Observation::Unavailable);
    }
}
