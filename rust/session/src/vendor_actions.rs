use std::{io, os::windows::process::CommandExt, path::PathBuf, process::Command};

use koba_domain::{
    BuildIdentity, DeviceSnapshot, Observation,
    controls::{Control, RefreshRate},
    preferences::PreferenceSnapshot,
    shortcuts::{Binding, InputState, VendorDecoder, VendorEvent},
};
use koba_local_ipc::{
    controls::{ControlJob, dispatch},
    machine::MachineClient,
    preference_server::PreferencePublication,
};
use tokio::sync::{mpsc, watch};

use crate::{
    actions, display,
    vendor_input::{self, Input},
};

pub struct Host {
    machine: MachineClient,
    build: BuildIdentity,
    preferences: watch::Receiver<PreferencePublication>,
    states: watch::Sender<DeviceSnapshot>,
    actions: mpsc::Sender<ControlJob>,
    microphone: mpsc::Sender<()>,
    invalidate: mpsc::Sender<()>,
    bin: PathBuf,
}

impl Host {
    pub fn new(
        machine: MachineClient,
        build: BuildIdentity,
        preferences: watch::Receiver<PreferencePublication>,
        states: watch::Sender<DeviceSnapshot>,
        controls: &actions::Host,
        invalidate: mpsc::Sender<()>,
        bin: PathBuf,
    ) -> Self {
        Self {
            machine,
            build,
            preferences,
            states,
            actions: controls.sender(),
            microphone: controls.microphone(),
            invalidate,
            bin,
        }
    }

    pub async fn run(self) {
        self.input_status(InputState::Starting);
        let profile = match self.machine.profile(&self.build).await {
            Ok(profile) => profile,
            Err(_) => {
                self.input_status(InputState::Unavailable);
                return;
            }
        };
        if !VendorDecoder::supports(&profile) {
            self.input_status(InputState::Unsupported);
            return;
        }
        let (sender, mut events) = mpsc::channel(128);
        let mut source = tokio::task::spawn_blocking(move || vendor_input::subscribe(sender));
        loop {
            tokio::select! {
                event = events.recv() => {
                    if let Some(event) = event {
                        self.handle(event).await;
                    } else {
                        let result = source.await;
                        self.input_status(source_status(result));
                        return;
                    }
                },
                result = &mut source => {
                    self.input_status(source_status(result));
                    return;
                }
            }
        }
    }

    async fn handle(&self, input: Input) {
        let preferences = self.preferences.borrow().snapshot;
        match input {
            Input::Started => {
                self.input_status(InputState::Ready);
                let _ = self.microphone.try_send(());
            }
            Input::Event(VendorEvent::MiButton) => {
                let action = if preferences.mi_key == Binding::Default {
                    Binding::OpenManager
                } else {
                    preferences.mi_key
                };
                self.launch(action);
            }
            Input::Event(VendorEvent::RefreshKey) => {
                if preferences.fn_s == Binding::Default {
                    self.cycle_refresh(preferences).await;
                } else {
                    self.launch(preferences.fn_s);
                }
            }
            Input::Event(VendorEvent::FirmwarePerformance(_)) => {
                // Firmware already changed the policy. The device sampler confirms it.
                let _ = self.invalidate.try_send(());
            }
            Input::Event(VendorEvent::FirmwareMicrophoneMuted(_)) => {
                let _ = self.microphone.try_send(());
            }
        }
    }

    async fn cycle_refresh(&self, preferences: PreferenceSnapshot) {
        let next = tokio::task::spawn_blocking(move || next_refresh(preferences))
            .await
            .ok()
            .flatten();
        let Some(next) = next else { return };
        let _ = dispatch(Control::DisplayRefresh(next), &self.actions).await;
    }

    fn launch(&self, action: Binding) {
        let (executable, args): (_, &[_]) = match action {
            Binding::OpenManager => ("koba-manager.exe", &["--overview"]),
            Binding::OpenTray => ("koba-tray.exe", &["--open-dashboard"]),
            _ => return,
        };
        let _ = Command::new(self.bin.join(executable))
            .args(args)
            .creation_flags(0x0800_0000)
            .spawn();
    }

    fn input_status(&self, state: InputState) {
        self.states.send_if_modified(|previous| {
            if previous.vendor_input == state {
                return false;
            }
            previous.vendor_input = state;
            previous.revision += 1;
            true
        });
    }
}

fn source_status(result: Result<io::Result<()>, tokio::task::JoinError>) -> InputState {
    match result {
        Ok(Ok(())) => InputState::Stopped,
        Ok(Err(error)) if error.to_string().contains("overflow") => InputState::Overflow,
        Ok(Err(error)) if error.kind() == io::ErrorKind::PermissionDenied => InputState::Denied,
        Ok(Err(error)) => {
            eprintln!("Koba vendor input: {error}");
            InputState::Unavailable
        }
        Err(_) => InputState::Failed,
    }
}

fn next_refresh(preferences: PreferenceSnapshot) -> Option<RefreshRate> {
    let Observation::Ready(current) = display::internal_refresh() else {
        return None;
    };
    let advertised = display::available_refresh().ok()?;
    let configured = preferences.refresh_cycle.values();
    let configured = if configured.is_empty() {
        &[60, 120, 165][..]
    } else {
        configured
    };
    let mut selected = advertised
        .into_iter()
        .filter(|rate| configured.contains(&rate.get()));
    let lowest = selected.next()?;
    if lowest.get() > current {
        return Some(lowest);
    }
    selected.find(|rate| rate.get() > current).or(Some(lowest))
}
