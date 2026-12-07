use std::{future, io, sync::Arc, time::Duration};

use koba_domain::{integrations::Change, presets::Catalog};
use koba_local_ipc::preference_server::{Mutation, PreferenceMutation, PreferencePublication};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time::{Instant, sleep_until},
};

use crate::remote::{config::Settings, projection::PresetContext};
use crate::store::{Store, write_document};

const COALESCE: Duration = Duration::from_millis(250);
const SAVE_RETRY: Duration = Duration::from_secs(10);

pub struct Authority {
    store: Store,
    changes: mpsc::Receiver<PreferenceMutation>,
    publisher: watch::Sender<PreferencePublication>,
    save_at: Option<Instant>,
    saving: Option<JoinHandle<(u64, io::Result<()>)>>,
    durable_revision: u64,
    integrations: Option<Integrations>,
    catalog: Option<watch::Receiver<PresetContext>>,
    preset_context: PresetContext,
    #[cfg(windows)]
    reset_charge: Option<ChargeReset>,
}

#[cfg(windows)]
struct ChargeReset {
    devices: watch::Receiver<koba_domain::DeviceSnapshot>,
    commands: mpsc::Sender<koba_local_ipc::controls::ControlJob>,
}

pub enum IntegrationMutation {
    Change(Change),
    HomeAssistantToken {
        digest: String,
        gate: koba_local_ipc::integrations::PairingGate,
        ticket: u64,
    },
}

pub struct IntegrationUpdate {
    pub mutation: IntegrationMutation,
    pub completed: oneshot::Sender<Result<Option<String>, &'static str>>,
}

struct Integrations {
    receiver: mpsc::Receiver<IntegrationUpdate>,
    publisher: watch::Sender<Arc<Settings>>,
}

impl Authority {
    pub fn new(
        store: Store,
    ) -> (
        Self,
        watch::Receiver<PreferencePublication>,
        mpsc::Sender<PreferenceMutation>,
    ) {
        let snapshot = store.snapshot();
        let (publisher, state) = watch::channel(PreferencePublication {
            snapshot,
            save_failed: false,
            presets: Arc::new(store.presets()),
            catalog: Arc::new(Catalog::default()),
            active_presets: Arc::default(),
        });
        let (publish_changes, changes) = mpsc::channel(16);
        let result = Self {
            store,
            changes,
            publisher,
            save_at: None,
            saving: None,
            durable_revision: snapshot.revision,
            integrations: None,
            catalog: None,
            preset_context: PresetContext::default(),
            #[cfg(windows)]
            reset_charge: None,
        };
        (result, state, publish_changes)
    }

    pub fn attach_catalog(&mut self, catalog: watch::Receiver<PresetContext>) {
        self.catalog = Some(catalog);
    }

    #[cfg(windows)]
    pub fn attach_charge_reset(
        &mut self,
        devices: watch::Receiver<koba_domain::DeviceSnapshot>,
        commands: mpsc::Sender<koba_local_ipc::controls::ControlJob>,
    ) {
        self.reset_charge = Some(ChargeReset { devices, commands });
    }

    pub fn attach_integrations(
        &mut self,
    ) -> (
        watch::Receiver<Arc<Settings>>,
        mpsc::Sender<IntegrationUpdate>,
    ) {
        let (publisher, settings) = watch::channel(Arc::new(self.store.integrations()));
        let (sender, receiver) = mpsc::channel(8);
        self.integrations = Some(Integrations {
            receiver,
            publisher,
        });
        (settings, sender)
    }

    pub async fn run(mut self) -> io::Result<()> {
        loop {
            let due = self.save_at.filter(|_| self.saving.is_none());
            tokio::select! {
                command = self.changes.recv() => {
                    if let Some(command) = command {
                        self.apply(command).await;
                    } else {
                        return self.flush().await;
                    }
                }
                update = await_update(self.integrations.as_mut()) => {
                    if let Some(update) = update {
                        self.apply_integration(update).await;
                    } else {
                        self.integrations = None;
                    }
                }
                catalog = await_catalog(self.catalog.as_mut()) => {
                    if let Some(catalog) = catalog {
                        self.apply_catalog(catalog);
                    } else {
                        self.catalog = None;
                    }
                }
                () = wait_until(due) => self.start_save()?,
                result = await_save(self.saving.as_mut()) => {
                    self.saving = None;
                    let (revision, saved) = result?;
                    self.complete_save(revision, saved);
                }
            }
        }
    }

    async fn apply(&mut self, mutation: PreferenceMutation) {
        if mutation.done.is_closed() {
            return;
        }
        let result = match mutation.command {
            Mutation::Setting(change) => self.store.apply(change),
            Mutation::SavePresets { revision, presets } => {
                self.store.save_presets(revision, presets)
            }
            Mutation::ResetPresets { revision } => self
                .store
                .reset_presets(revision, &self.publisher.borrow().catalog),
            Mutation::ResetPreferences { revision } => self.reset(revision).await,
        };
        if matches!(result, Ok(true)) {
            self.changed();
        }
        let _ = mutation.done.send(result.is_ok());
    }

    async fn reset(&mut self, revision: u64) -> io::Result<bool> {
        if self.store.snapshot().revision != revision {
            return Err(io::Error::other("settings changed before reset"));
        }
        #[cfg(windows)]
        if let Some(reset) = &self.reset_charge {
            reset.confirm().await?;
        }
        self.store
            .reset_preferences(revision, &self.publisher.borrow().catalog)
    }

    fn apply_catalog(&mut self, context: PresetContext) {
        let result = self.store.init_presets(&context.catalog);
        self.preset_context = context;
        if matches!(result, Ok(true)) {
            self.changed();
        } else {
            self.publish_preferences();
        }
    }

    async fn apply_integration(&mut self, update: IntegrationUpdate) {
        if update.completed.is_closed() {
            return;
        }
        let result = match update.mutation {
            IntegrationMutation::Change(change) => self.apply_integration_change(change),
            IntegrationMutation::HomeAssistantToken {
                digest,
                gate,
                ticket,
            } => self
                .commit_home_assistant_token(digest, &gate, ticket, &update.completed)
                .await
                .map(|()| None),
        };
        let _ = update.completed.send(result);
    }

    fn apply_integration_change(&mut self, change: Change) -> Result<Option<String>, &'static str> {
        let mut settings = self.store.integrations();
        let issued = settings.apply(change)?;
        self.store
            .save_integrations(&settings)
            .map_err(|_| "save-failed")?;
        self.publish_integrations(settings);
        Ok(issued)
    }

    async fn commit_home_assistant_token(
        &mut self,
        digest: String,
        gate: &koba_local_ipc::integrations::PairingGate,
        ticket: u64,
        reply: &oneshot::Sender<Result<Option<String>, &'static str>>,
    ) -> Result<(), &'static str> {
        // An older queued write must never overwrite the newly issued credential.
        if let Some(task) = self.saving.take() {
            match task.await {
                Ok((revision, saved)) => self.complete_save(revision, saved),
                Err(error) => {
                    self.complete_save(self.durable_revision, Err(io::Error::other(error)))
                }
            }
        }
        let mut settings = self.store.integrations();
        if reply.is_closed() || !settings.home_assistant.enabled || gate.ticket() != Some(ticket) {
            return Err("pairing-closed");
        }
        settings.home_assistant.token_digest = digest;
        let (staged, bytes) = self
            .store
            .stage_integrations(&settings)
            .map_err(|_| "save-failed")?;
        let path = self.store.path().to_owned();
        tokio::task::spawn_blocking(move || write_document(&path, &bytes))
            .await
            .map_err(|_| "save-failed")?
            .map_err(|_| "save-failed")?;
        self.store.commit_integrations(staged);
        self.publish_integrations(settings);
        self.save_at = None;
        self.complete_save(self.store.snapshot().revision, Ok(()));
        Ok(())
    }

    fn publish_integrations(&mut self, settings: Settings) {
        if let Some(integrations) = &self.integrations {
            integrations.publisher.send_replace(Arc::new(settings));
        }
        self.changed();
    }

    fn changed(&mut self) {
        self.publish_preferences();
        self.save_at
            .get_or_insert_with(|| Instant::now() + COALESCE);
    }

    fn publish_preferences(&self) {
        let snapshot = self.store.snapshot();
        let context = &self.preset_context;
        self.publisher.send_if_modified(|current| {
            let mut changed = current.snapshot != snapshot;
            if changed {
                current.snapshot = snapshot;
                current.presets = Arc::new(self.store.presets());
            }
            if *current.catalog != context.catalog {
                current.catalog = Arc::new(context.catalog.clone());
                changed = true;
            }
            let active = context
                .observed
                .active_presets(&context.catalog, &current.presets);
            if *current.active_presets != active {
                current.active_presets = Arc::new(active);
                changed = true;
            }
            changed
        });
    }

    fn start_save(&mut self) -> io::Result<()> {
        let (path, bytes) = self.store.persisted_bytes()?;
        let revision = self.store.snapshot().revision;
        self.saving = Some(tokio::task::spawn_blocking(move || {
            (revision, write_document(&path, &bytes))
        }));
        self.save_at = None;
        Ok(())
    }

    fn complete_save(&mut self, revision: u64, saved: io::Result<()>) {
        let failed = saved.is_err();
        if failed {
            self.save_at = Some(Instant::now() + SAVE_RETRY);
        } else {
            self.durable_revision = revision;
        }
        self.publisher.send_if_modified(|current| {
            if current.save_failed == failed {
                return false;
            }
            current.save_failed = failed;
            true
        });
    }

    async fn flush(mut self) -> io::Result<()> {
        if let Some(task) = self.saving.take() {
            let (revision, saved) = task.await.map_err(io::Error::other)?;
            self.complete_save(revision, saved);
        }
        if self.store.snapshot().revision != self.durable_revision {
            self.start_save()?;
            await_save(self.saving.as_mut()).await?.1?;
        }
        Ok(())
    }
}

#[cfg(windows)]
impl ChargeReset {
    async fn confirm(&self) -> io::Result<()> {
        use koba_domain::{
            ChargeLimit, Observation,
            controls::{Control, FirmwareCommand, Outcome},
        };

        let charge_limit = self.devices.borrow().charge_limit;
        if matches!(
            charge_limit,
            Observation::NotImplemented | Observation::Unsupported | Observation::Unverified
        ) {
            return Ok(());
        }
        let command = Control::Firmware(FirmwareCommand::ChargeLimit(ChargeLimit::Full));
        if koba_local_ipc::controls::dispatch(command, &self.commands).await == Outcome::Confirmed {
            Ok(())
        } else {
            Err(io::Error::other("full charge could not be confirmed"))
        }
    }
}

async fn await_catalog(
    catalog: Option<&mut watch::Receiver<PresetContext>>,
) -> Option<PresetContext> {
    let Some(catalog) = catalog else {
        return future::pending().await;
    };
    catalog.changed().await.ok()?;
    Some(catalog.borrow_and_update().clone())
}

async fn await_update(integrations: Option<&mut Integrations>) -> Option<IntegrationUpdate> {
    match integrations {
        Some(integrations) => integrations.receiver.recv().await,
        None => future::pending().await,
    }
}

async fn wait_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => sleep_until(deadline).await,
        None => future::pending().await,
    }
}

async fn await_save(
    saving: Option<&mut JoinHandle<(u64, io::Result<()>)>>,
) -> io::Result<(u64, io::Result<()>)> {
    match saving {
        Some(task) => task.await.map_err(io::Error::other),
        None => future::pending().await,
    }
}
