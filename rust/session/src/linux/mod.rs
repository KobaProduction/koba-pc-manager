pub mod desktop;

use std::{io, path::PathBuf, time::Duration};

use koba_domain::{BuildIdentity, DeviceSnapshot, Observation, controls::Outcome};
use koba_local_ipc::{
    controls::{ControlJob, ControlServer},
    device_server::{DeviceServer, RefreshRequest},
    installed::InstalledRuntime,
    machine::MachineClient,
    preference_server::PreferenceServer,
};
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::{mpsc, watch},
    time::{MissedTickBehavior, interval},
};

use crate::{
    authority::Authority, battery_sampling::BatterySampling, nfc, remote, store::Store, telemetry,
};

pub async fn run() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mode = args.next().ok_or_else(usage)?;
    let runtime = InstalledRuntime::locate()?;
    if mode == "--probe-installed" && args.next().is_none() {
        return probe(&runtime).await;
    }
    if (mode == "--with-tray" || mode == "--resident") && args.next().is_none() {
        return serve(runtime, mode == "--with-tray").await;
    }
    Err(usage())
}

async fn probe(runtime: &InstalledRuntime) -> io::Result<()> {
    let health = runtime.session()?.check_health().await?;
    let preferences = runtime.preferences()?.read().await?;
    println!("{health:?} {:?}", preferences.snapshot);
    if health != koba_domain::RuntimeHealth::Ready {
        return Err(io::Error::other("installed runtime is not ready"));
    }
    Ok(())
}

struct Resident {
    authority: Authority,
    preferences: PreferenceServer,
    devices: DeviceServer,
    observations: Observations,
    control: ControlServer,
    actor: Actions,
    remote: remote::Host,
    nfc: nfc::host::Host,
    metrics: watch::Sender<remote::projection::Projection>,
    catalog: watch::Sender<remote::projection::PresetContext>,
    projected: watch::Receiver<remote::projection::Projection>,
    invalidations: mpsc::Receiver<()>,
    update_program: PathBuf,
    update_preferences: watch::Receiver<koba_local_ipc::preference_server::PreferencePublication>,
}

impl Resident {
    fn bind(runtime: &InstalledRuntime, store: Store) -> io::Result<Self> {
        let (mut authority, state, requests) = Authority::new(store);
        let (catalog, selections) = watch::channel(remote::projection::PresetContext::default());
        authority.attach_catalog(selections);
        let (integrations, updates) = authority.attach_integrations();
        let (metrics, projected) = watch::channel(remote::projection::Projection::default());
        let (invalidate, invalidations) = mpsc::channel(1);
        let (observed, device_view) = watch::channel(empty_snapshot());
        let (refresh, pending) = mpsc::channel(16);
        let (commands, jobs) = mpsc::channel(8);
        let identity = &runtime.identity;
        let endpoint = &runtime.session_endpoint;
        let devices = DeviceServer::bind(endpoint, identity.clone(), device_view.clone(), refresh)?
            .with_machine(MachineClient::Installed);
        let mut sampling = BatterySampling::new(devices.battery_demand());
        sampling.preferences(state.clone());
        let update_preferences = state.clone();
        let control = ControlServer::bind(endpoint, identity.clone(), commands.clone())?;
        let nfc = nfc::host::Host::bind(endpoint, identity.clone())?;
        let remote = remote::Host::bind(remote::Binding {
            endpoint: endpoint.clone(),
            directory: runtime.settings_directory.clone(),
            identity: identity.clone(),
            settings: integrations,
            devices: device_view,
            projected: projected.clone(),
            preferences: state.clone(),
            nfc: Some(nfc.presence()),
            invalidate: invalidate.clone(),
            commands,
            updates,
        })?;
        let preferences = PreferenceServer::bind(
            &runtime.preferences_endpoint,
            identity.clone(),
            state,
            requests,
        )?;
        Ok(Self {
            authority,
            preferences,
            devices,
            observations: Observations {
                published: observed,
                pending,
                sampling,
                identity: identity.clone(),
            },
            control,
            actor: Actions {
                jobs,
                identity: identity.clone(),
                invalidate,
            },
            remote,
            nfc,
            metrics,
            catalog,
            projected,
            invalidations,
            update_program: runtime.bin.join("koba-manager"),
            update_preferences,
        })
    }

    async fn run(self) -> io::Result<()> {
        let mut terminate = signal(SignalKind::terminate())?;
        let mut hangup = signal(SignalKind::hangup())?;
        let writer = tokio::spawn(self.authority.run());
        let device_view = self.observations.published.subscribe();
        let result = tokio::select! {
            result = self.preferences.run() => result,
            result = self.devices.run() => result,
            result = self.observations.run() => result,
            result = self.control.run() => result,
            result = self.actor.run() => result,
            result = self.remote.run() => result,
            result = self.nfc.run() => result,
            result = remote::projection::sample(self.invalidations, self.metrics) => result,
            result = remote::projection::catalog(self.projected, device_view, self.catalog) => result,
            () = crate::update_schedule::run(Some(self.update_program), self.update_preferences) => Ok(()),
            _ = terminate.recv() => Ok(()),
            _ = hangup.recv() => Ok(()),
            signal = tokio::signal::ctrl_c() => signal,
        };
        writer.await.map_err(io::Error::other)??;
        result
    }
}

async fn serve(runtime: InstalledRuntime, start_tray: bool) -> io::Result<()> {
    std::fs::create_dir_all(&runtime.settings_directory)?;
    let store = Store::open(&runtime.settings_directory, None)?;
    let should_launch = start_tray && store.tray_autostart();
    let resident = Resident::bind(&runtime, store)?;
    let mut tray = if should_launch {
        spawn_tray(runtime.bin.join("koba-tray"))
    } else {
        None
    };
    let result = resident.run().await;
    if let Some(tray) = &mut tray {
        let _ = tray.kill().await;
    }
    result
}

fn spawn_tray(path: PathBuf) -> Option<tokio::process::Child> {
    match tokio::process::Command::new(path)
        .kill_on_drop(true)
        .spawn()
    {
        Ok(process) => Some(process),
        Err(error) => {
            eprintln!("Koba tray: {error}");
            None
        }
    }
}

struct Actions {
    jobs: mpsc::Receiver<ControlJob>,
    identity: BuildIdentity,
    invalidate: mpsc::Sender<()>,
}

impl Actions {
    async fn run(mut self) -> io::Result<()> {
        while let Some(job) = self.jobs.recv().await {
            if job.complete.is_closed() {
                continue;
            }
            let outcome = match MachineClient::Installed.identity().await {
                Err(_) => Outcome::Unavailable,
                Ok(identity) if identity.build != self.identity => Outcome::Incompatible,
                Ok(_) if job.complete.is_closed() => Outcome::TimedOut,
                Ok(_)
                    if job
                        .authorized
                        .as_ref()
                        .is_some_and(|authorized| !authorized()) =>
                {
                    Outcome::Denied
                }
                Ok(_) => {
                    desktop::apply(job.command, || {
                        !job.complete.is_closed()
                            && job.authorized.as_ref().is_none_or(|check| check())
                    })
                    .await
                }
            };
            if matches!(
                outcome,
                Outcome::Accepted | Outcome::Confirmed | Outcome::Unconfirmed | Outcome::Unknown
            ) {
                let _ = self.invalidate.try_send(());
            }
            let _ = job.complete.send(outcome);
        }
        Ok(())
    }
}

struct Observations {
    published: watch::Sender<DeviceSnapshot>,
    pending: mpsc::Receiver<RefreshRequest>,
    sampling: BatterySampling,
    identity: BuildIdentity,
}

impl Observations {
    async fn run(mut self) -> io::Result<()> {
        let mut reconcile = interval(Duration::from_secs(10));
        reconcile.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            let (request, reconciliation) = tokio::select! {
                _ = reconcile.tick() => (None, true),
                () = self.sampling.tick() => (None, false),
                request = self.pending.recv() => {
                    if request.is_none() { return Ok(()); }
                    (request, false)
                }
            };
            let requests: Vec<_> = request
                .into_iter()
                .chain(std::iter::from_fn(|| self.pending.try_recv().ok()).take(15))
                .collect();
            let refresh_profile = !requests.is_empty()
                || (reconciliation && self.published.borrow().profile.is_none());
            let sample = tokio::task::spawn_blocking(telemetry::battery)
                .await
                .map_err(io::Error::other)?;
            let profile = if refresh_profile {
                MachineClient::Installed
                    .profile(&self.identity)
                    .await
                    .ok()
                    .map(std::sync::Arc::new)
            } else {
                None
            };
            let refreshed = profile.is_some()
                && matches!(sample, Observation::Ready(_) | Observation::Unsupported);
            self.published.send_if_modified(|previous| {
                let new_profile = profile.or_else(|| previous.profile.clone());
                if previous.telemetry == sample && previous.profile == new_profile {
                    return false;
                }
                previous.telemetry = sample;
                previous.profile = new_profile;
                previous.revision += 1;
                true
            });
            for request in requests {
                let _ = request.done.send(refreshed);
            }
        }
    }
}

fn empty_snapshot() -> DeviceSnapshot {
    DeviceSnapshot {
        revision: 0,
        profile: None,
        telemetry: Observation::Unavailable,
        charge_limit: Observation::NotImplemented,
        performance: Observation::NotImplemented,
        microphone_muted: Observation::NotImplemented,
        internal_display_hz: Observation::NotImplemented,
        display_modes: Vec::new(),
        monitors: Vec::new(),
        energy_saver: Observation::NotImplemented,
        vendor_input: koba_domain::shortcuts::InputState::NotImplemented,
    }
}

fn usage() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "expected --resident, --with-tray or --probe-installed",
    )
}
