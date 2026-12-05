use std::io;

use koba_domain::{
    BuildIdentity, Observation,
    controls::{Control, FirmwareCommand, Outcome},
};
use koba_local_ipc::{
    controls::{Authorization, ControlJob, ControlServer},
    machine::MachineClient,
    preference_server::PreferencePublication,
};
use tokio::sync::{mpsc, watch};

use crate::{audio, brightness, display, energy_saver, power_schemes, system_actions};

pub struct Host {
    server: ControlServer,
    actor: Actor,
    sender: mpsc::Sender<ControlJob>,
    microphone: mpsc::Sender<()>,
}

impl Host {
    pub fn bind(
        endpoint: &str,
        identity: BuildIdentity,
        machine: Option<MachineClient>,
        invalidate: mpsc::Sender<()>,
        metadata: mpsc::Sender<()>,
        preferences: watch::Receiver<PreferencePublication>,
    ) -> io::Result<Self> {
        let (sender, jobs) = mpsc::channel(8);
        let (microphone, reconcile_microphone) = mpsc::channel(1);
        let server = ControlServer::bind(endpoint, identity.clone(), sender.clone())?;
        Ok(Self {
            server,
            actor: Actor {
                controller: Controller {
                    identity,
                    machine,
                    preferences,
                },
                jobs,
                reconcile_microphone,
                invalidate,
                metadata,
                preview: None,
            },
            sender,
            microphone,
        })
    }

    pub fn sender(&self) -> mpsc::Sender<ControlJob> {
        self.sender.clone()
    }

    pub fn microphone(&self) -> mpsc::Sender<()> {
        self.microphone.clone()
    }

    pub fn with_osd_preview(mut self, sender: mpsc::Sender<()>) -> Self {
        self.actor.preview = Some(sender);
        self
    }

    pub async fn run(self) -> io::Result<()> {
        tokio::try_join!(self.server.run(), self.actor.run())?;
        Ok(())
    }
}

struct Actor {
    controller: Controller,
    jobs: mpsc::Receiver<ControlJob>,
    reconcile_microphone: mpsc::Receiver<()>,
    invalidate: mpsc::Sender<()>,
    metadata: mpsc::Sender<()>,
    preview: Option<mpsc::Sender<()>>,
}

impl Actor {
    async fn run(mut self) -> io::Result<()> {
        loop {
            let job = tokio::select! {
                job = self.jobs.recv() => job,
                Some(()) = self.reconcile_microphone.recv() => {
                    if let Some(machine) = self.controller.machine.as_ref() {
                        let _ = self.controller.sync_microphone(machine).await;
                        let _ = self.invalidate.try_send(());
                    }
                    continue;
                }
            };
            let Some(job) = job else { return Ok(()) };
            if job.complete.is_closed() {
                continue;
            }
            let preset = matches!(job.command, Control::Preset { .. });
            let result = if job.authorized.as_ref().is_some_and(|check| !check()) {
                Outcome::Denied
            } else if job.command == Control::PreviewOsd {
                let accepted = self
                    .preview
                    .as_ref()
                    .is_some_and(|sender| sender.try_send(()).is_ok());
                let _ = job.complete.send(if accepted {
                    Outcome::Accepted
                } else {
                    Outcome::Unavailable
                });
                continue;
            } else {
                self.controller.execute(&job).await
            };
            if preset
                || matches!(
                    result,
                    Outcome::Confirmed
                        | Outcome::Accepted
                        | Outcome::Unconfirmed
                        | Outcome::Unknown
                )
            {
                let _ = self.invalidate.try_send(());
                let _ = self.metadata.try_send(());
            }
            let _ = job.complete.send(result);
        }
    }
}

struct Controller {
    machine: Option<MachineClient>,
    identity: BuildIdentity,
    preferences: watch::Receiver<PreferencePublication>,
}

impl Controller {
    async fn execute(&self, job: &ControlJob) -> Outcome {
        let Some(machine) = self.machine else {
            return Outcome::Unavailable;
        };
        let identity = match machine.identity().await {
            Ok(identity) => identity,
            Err(_) => return Outcome::Unavailable,
        };
        if identity.build != self.identity {
            return Outcome::Incompatible;
        }
        if job.complete.is_closed() {
            return Outcome::TimedOut;
        }
        if !allowed(job.authorized.as_deref()) {
            return Outcome::Denied;
        }
        if let Control::Preset {
            preset_id,
            button_id,
        } = &job.command
        {
            return self
                .execute_preset(&machine, preset_id, button_id, &job.complete)
                .await;
        }
        self.apply(&machine, job.command.clone(), job.authorized.clone())
            .await
    }

    async fn execute_preset(
        &self,
        machine: &MachineClient,
        preset_id: &str,
        button_id: &str,
        waiting: &tokio::sync::oneshot::Sender<Outcome>,
    ) -> Outcome {
        let plan = {
            let current = self.preferences.borrow();
            let button = current
                .presets
                .iter()
                .find(|preset| preset.id == preset_id)
                .and_then(|preset| preset.buttons.iter().find(|button| button.id == button_id));
            let Some(button) = button else {
                return Outcome::Invalid;
            };
            current.catalog.plan(button)
        };
        let Some(plan) = plan else {
            return Outcome::Unsupported;
        };
        for command in plan {
            if waiting.is_closed() {
                return Outcome::TimedOut;
            }
            let result = self.apply(machine, command, None).await;
            if result != Outcome::Confirmed {
                return result;
            }
        }
        Outcome::Confirmed
    }

    async fn apply(
        &self,
        machine: &MachineClient,
        command: Control,
        authorization: Option<Authorization>,
    ) -> Outcome {
        if let Control::Firmware(command) = command {
            let result = match machine
                .change_guarded(&self.identity, command, || {
                    allowed(authorization.as_deref())
                })
                .await
            {
                Ok(result) => result,
                Err(error) if error.kind() == io::ErrorKind::TimedOut => Outcome::Unknown,
                Err(_) => Outcome::Unavailable,
            };
            if result == Outcome::Confirmed
                && matches!(command, FirmwareCommand::MicrophoneMuted(_))
            {
                return self.sync_microphone(machine).await;
            }
            return result;
        }
        run_native(command, authorization).await
    }

    async fn sync_microphone(&self, machine: &MachineClient) -> Outcome {
        let Ok(state) = machine.firmware(&self.identity).await else {
            return Outcome::Unconfirmed;
        };
        let Observation::Ready(muted) = state.microphone_desired_muted else {
            return Outcome::Unconfirmed;
        };
        // The action actor owns this operation until native readback finishes. Firmware
        // events arriving in the meantime enqueue another read, never a stale mute value.
        tokio::task::spawn_blocking(move || {
            if audio::microphone_muted() == Observation::Ready(muted) {
                Outcome::Confirmed
            } else {
                audio::set_microphone_muted(muted)
            }
        })
        .await
        .unwrap_or(Outcome::Failed)
    }
}

fn allowed(check: Option<&(dyn Fn() -> bool + Send + Sync)>) -> bool {
    check.is_none_or(|check| check())
}

async fn run_native(command: Control, authorization: Option<Authorization>) -> Outcome {
    tokio::task::spawn_blocking(move || {
        if allowed(authorization.as_deref()) {
            native(command)
        } else {
            Outcome::Denied
        }
    })
    .await
    .unwrap_or(Outcome::Failed)
}

fn native(command: Control) -> Outcome {
    match command {
        Control::DisplayRefresh(rate) => display::set_refresh(rate),
        Control::Brightness(value) => brightness::set(value),
        Control::Volume(value) => audio::set_volume(value),
        Control::PlaybackMuted(muted) => audio::set_playback_muted(muted),
        Control::Media(command) => system_actions::media(command),
        Control::PowerScheme(scheme) => power_schemes::select(&scheme),
        Control::EnergySaver(enabled) => energy_saver::set(enabled),
        Control::Lock => system_actions::lock(),
        Control::Shutdown => system_actions::shutdown(),
        Control::Firmware(_) | Control::Preset { .. } | Control::PreviewOsd => Outcome::Invalid,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    use super::*;

    #[tokio::test]
    async fn native_worker_checks_current_grant_at_dispatch() {
        let current = Arc::new(AtomicBool::new(true));
        let observed = current.clone();
        let authorized: Authorization = Arc::new(move || observed.load(Ordering::Acquire));
        assert!(authorized());
        current.store(false, Ordering::Release);
        assert_eq!(
            run_native(Control::PreviewOsd, Some(authorized)).await,
            Outcome::Denied
        );
    }
}
