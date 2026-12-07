use std::{
    io,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use koba_domain::{
    BuildIdentity, DeviceSnapshot,
    controls::{Control, Outcome},
    integrations::Permissions,
};
use koba_local_ipc::{
    controls::{ControlJob, dispatch_guarded},
    integrations::PairingGate,
    preference_server::PreferencePublication,
};
use serde_json::{Value, json};
use tokio::sync::{Semaphore, mpsc, oneshot, watch};

use crate::authority::{IntegrationMutation, IntegrationUpdate};

use super::{
    config::{self, Settings},
    identity::Device,
    interfaces::Link,
    projection::{self, Projection},
    requests::{Requests, Scope},
};

#[derive(Clone)]
pub struct Gateway {
    pub build: BuildIdentity,
    pub device: Arc<Device>,
    pub gate: PairingGate,
    pub settings: watch::Receiver<Arc<Settings>>,
    pub projected: watch::Receiver<Projection>,
    pub devices: watch::Receiver<DeviceSnapshot>,
    pub preferences: watch::Receiver<PreferencePublication>,
    pub nfc: Option<watch::Receiver<Option<bool>>>,
    pub connected: Arc<Semaphore>,
    pub links: watch::Receiver<Vec<Link>>,
    epoch: String,
    commands: mpsc::Sender<ControlJob>,
    updates: mpsc::Sender<IntegrationUpdate>,
    invalidate: mpsc::Sender<()>,
    pairing: Arc<Mutex<Option<PendingCode>>>,
    fingerprint: Arc<Mutex<Option<String>>>,
    requests: Arc<Requests>,
}

#[derive(Clone, Copy)]
pub struct Peer {
    pub remote: SocketAddr,
    pub local: SocketAddr,
}

#[derive(Clone)]
pub enum Caller {
    HomeAssistant { digest: String, peer: Peer },
    Mcp { digest: String, peer: Peer },
    Anonymous(Peer),
}

pub(super) enum HomeAssistantAuthError {
    InvalidCredential,
    Unavailable,
}

struct PendingCode {
    digest: String,
    expires: Instant,
    ticket: u64,
}

pub struct Setup {
    pub build: BuildIdentity,
    pub device: Device,
    pub gate: PairingGate,
    pub settings: watch::Receiver<Arc<Settings>>,
    pub projected: watch::Receiver<Projection>,
    pub devices: watch::Receiver<DeviceSnapshot>,
    pub preferences: watch::Receiver<PreferencePublication>,
    pub nfc: Option<watch::Receiver<Option<bool>>>,
    pub links: watch::Receiver<Vec<Link>>,
    pub commands: mpsc::Sender<ControlJob>,
    pub updates: mpsc::Sender<IntegrationUpdate>,
    pub invalidate: mpsc::Sender<()>,
}

impl Gateway {
    pub fn new(setup: Setup) -> io::Result<Self> {
        Ok(Self {
            build: setup.build,
            device: Arc::new(setup.device),
            gate: setup.gate,
            settings: setup.settings,
            projected: setup.projected,
            devices: setup.devices,
            preferences: setup.preferences,
            nfc: setup.nfc,
            connected: Arc::new(Semaphore::new(8)),
            links: setup.links,
            epoch: config::credential()?,
            commands: setup.commands,
            updates: setup.updates,
            invalidate: setup.invalidate,
            pairing: Arc::new(Mutex::new(None)),
            fingerprint: Arc::new(Mutex::new(None)),
            requests: Arc::new(Requests::default()),
        })
    }

    pub fn view(&self, permissions: Permissions) -> Value {
        projection::state(
            &self.epoch,
            &self.projected.borrow(),
            &self.devices.borrow(),
            permissions,
        )
    }

    pub fn home_assistant_view(&self, permissions: Permissions) -> Value {
        let projected = self.projected.borrow();
        let devices = self.devices.borrow();
        let mut frame = projection::state(&self.epoch, &projected, &devices, permissions);
        projection::home_assistant(
            &mut frame,
            &projected,
            &devices,
            &self.preferences.borrow(),
            self.nfc.as_ref().and_then(|presence| *presence.borrow()),
            permissions,
        );
        frame
    }

    pub fn grant(&self, caller: &Caller) -> Option<Permissions> {
        let current = self.settings.borrow();
        match caller {
            Caller::HomeAssistant { digest, peer } => {
                home_assistant_access(&current.home_assistant, digest, *peer).ok()
            }
            Caller::Mcp { digest, peer }
                if !current.mcp.anonymous
                    && self.mcp_origin(*peer, current.mcp.port, current.mcp.lan) =>
            {
                current.mcp.accesses(digest)
            }
            Caller::Anonymous(peer)
                if current.mcp.enabled
                    && current.mcp.anonymous
                    && !current.mcp.lan
                    && self.mcp_origin(*peer, current.mcp.port, false) =>
            {
                Some(Permissions {
                    read: true,
                    ..Default::default()
                })
            }
            _ => None,
        }
    }

    pub(super) fn authenticate_home_assistant(
        &self,
        token: &str,
        peer: Peer,
    ) -> Result<Caller, HomeAssistantAuthError> {
        let current = self.settings.borrow();
        let digest = config::token_digest(token).unwrap_or_default();
        home_assistant_access(&current.home_assistant, &digest, peer)?;
        Ok(Caller::HomeAssistant { digest, peer })
    }

    pub fn mcp_origin(&self, peer: Peer, port: u16, lan: bool) -> bool {
        if peer.local.port() != port {
            return false;
        }
        if peer.local.ip().is_loopback() {
            return peer.remote.ip().is_loopback();
        }
        matches!(peer.local.ip(), IpAddr::V4(local)
            if lan && self.links.borrow().iter().any(|link| link.ip == local))
    }

    fn permits(&self, caller: &Caller, command: &Control) -> bool {
        self.grant(caller).is_some_and(|access| {
            if let Control::Preset {
                preset_id,
                button_id,
            } = command
            {
                if !matches!(caller, Caller::HomeAssistant { .. }) {
                    return false;
                }
                let current = self.preferences.borrow();
                return current
                    .catalog
                    .find_plan(&current.presets, preset_id, button_id)
                    .is_ok_and(|plan| plan.iter().all(|action| access.grants(action)));
            }
            access.grants(command)
        })
    }

    pub async fn control(
        &self,
        caller: Caller,
        session: Option<String>,
        id: String,
        command: Control,
    ) -> Outcome {
        let preset_revision = matches!(command, Control::Preset { .. })
            .then(|| self.preferences.borrow().snapshot.revision);
        if !self.permits(&caller, &command) {
            return Outcome::Denied;
        }
        let scope = match &caller {
            Caller::HomeAssistant { digest, .. } => Scope::HomeAssistant(digest.clone()),
            Caller::Mcp { digest, .. } => {
                let Some(session) = session else {
                    return Outcome::Denied;
                };
                Scope::Mcp {
                    digest: digest.clone(),
                    session,
                }
            }
            Caller::Anonymous(_) => return Outcome::Denied,
        };
        let mut admission = match self.requests.admit(scope, id, &command) {
            Ok(admission) => admission,
            Err(outcome) => return outcome,
        };
        if let Some(complete) = admission.complete {
            let gateway = self.clone();
            let caller = caller.clone();
            let command = command.clone();
            tokio::spawn(async move {
                let result = gateway.execute(caller, command, preset_revision).await;
                complete.send_replace(Some((Instant::now(), result)));
            });
        }
        let result = match admission.result.wait_for(Option::is_some).await {
            Ok(result) => result.map_or(Outcome::Unknown, |(_, outcome)| outcome),
            Err(_) => Outcome::Unknown,
        };
        if self.permits(&caller, &command) {
            result
        } else {
            Outcome::Denied
        }
    }

    async fn execute(
        &self,
        caller: Caller,
        command: Control,
        preset_revision: Option<u64>,
    ) -> Outcome {
        let guard = self.clone();
        let queued = command.clone();
        let result = dispatch_guarded(command, &self.commands, move || {
            guard.permits(&caller, &queued)
                && preset_revision
                    .is_none_or(|revision| guard.preferences.borrow().snapshot.revision == revision)
        })
        .await;
        if matches!(
            result,
            Outcome::Confirmed | Outcome::Accepted | Outcome::Unconfirmed | Outcome::Unknown
        ) {
            let _ = self.invalidate.try_send(());
        }
        result
    }

    pub async fn change(
        &self,
        mutation: IntegrationMutation,
    ) -> Result<Option<String>, &'static str> {
        let (completed, wait) = oneshot::channel();
        self.updates
            .try_send(IntegrationUpdate {
                mutation,
                completed,
            })
            .map_err(|_| "busy")?;
        wait.await.map_err(|_| "settings-unavailable")?
    }

    pub fn fingerprint(&self, fingerprint: Option<String>) {
        if let Ok(mut active) = self.fingerprint.lock() {
            if *active != fingerprint
                && let Ok(mut code) = self.pairing.lock()
            {
                *code = None;
            }
            *active = fingerprint;
        }
    }

    pub fn issue_pairing_code(&self) -> Result<String, &'static str> {
        if !self.settings.borrow().home_assistant.enabled {
            return Err("pairing-closed");
        }
        let ticket = self.gate.ticket().ok_or("pairing-closed")?;
        let fingerprint = self
            .fingerprint
            .lock()
            .map_err(|_| "tls-unavailable")?
            .clone()
            .ok_or("tls-unavailable")?;
        let secret = config::credential().map_err(|_| "random-source-unavailable")?;
        let digest = config::token_digest(&secret).ok_or("random-source-unavailable")?;
        let code = PendingCode {
            digest,
            expires: Instant::now() + Duration::from_secs(300),
            ticket,
        };
        *self.pairing.lock().map_err(|_| "pairing-closed")? = Some(code);
        Ok(format!("rmb2.{secret}.{fingerprint}"))
    }

    pub async fn pair(&self, observed: &str) -> Option<String> {
        if !self.settings.borrow().home_assistant.enabled {
            return None;
        }
        let ticket = self.gate.ticket()?;
        let digest = config::token_digest(observed)?;
        {
            let mut active = self.pairing.lock().ok()?;
            if !active.as_ref().is_some_and(|code| {
                code.ticket == ticket
                    && code.expires > Instant::now()
                    && config::equal_digest(&code.digest, &digest)
            }) {
                return None;
            }
            *active = None;
        }
        let secret = config::credential().ok()?;
        let digest = config::token_digest(&secret)?;
        self.change(IntegrationMutation::HomeAssistantToken {
            digest,
            gate: self.gate.clone(),
            ticket,
        })
        .await
        .ok()?;
        Some(secret)
    }

    pub fn identity(&self, kind: &str, peer: Peer) -> Value {
        let mac = self
            .links
            .borrow()
            .iter()
            .find(|item| peer.local.ip() == item.ip)
            .and_then(|item| item.mac_text());
        json!({
            "type": kind, "protocol": 1, "device_id": self.device.id,
            "name": self.device.name, "mac_address": mac,
            "model": self.devices.borrow().profile.as_ref().map(|profile| profile.model.as_str()).filter(|model| !model.trim().is_empty()),
        })
    }
}

fn home_assistant_access(
    settings: &config::Listener,
    digest: &str,
    peer: Peer,
) -> Result<Permissions, HomeAssistantAuthError> {
    if !settings.enabled || !settings.read || settings.port != peer.local.port() {
        return Err(HomeAssistantAuthError::Unavailable);
    }
    if digest.is_empty() || !config::equal_digest(&settings.token_digest, digest) {
        return Err(HomeAssistantAuthError::InvalidCredential);
    }
    Ok(settings.permissions())
}

#[cfg(test)]
mod tests {
    use super::*;
    use koba_domain::{Observation, integrations::Change};
    use tokio::time::timeout;

    const DEADLINE: Duration = Duration::from_secs(3);

    fn fixture() -> (
        Settings,
        Caller,
        Gateway,
        watch::Sender<Arc<Settings>>,
        mpsc::Receiver<ControlJob>,
    ) {
        let mut scoped =
            Settings::from_document(&json!({"ui": {"mcp": {"enabled": true, "lan": true}}}));
        let credential = scoped
            .apply(Change::CreateMcpConnection("Fixture".into()))
            .unwrap()
            .unwrap();
        let caller = Caller::Mcp {
            digest: config::token_digest(&credential).unwrap(),
            peer: Peer {
                remote: "192.0.2.2:12345".parse().unwrap(),
                local: format!("192.0.2.1:{}", scoped.mcp.port).parse().unwrap(),
            },
        };
        let (settings, current) = watch::channel(Arc::new(scoped.clone()));
        let (_projection, projected) = watch::channel(Projection::default());
        let (_device, devices) = watch::channel(DeviceSnapshot {
            revision: 1,
            profile: None,
            telemetry: Observation::NotImplemented,
            charge_limit: Observation::NotImplemented,
            performance: Observation::NotImplemented,
            microphone_muted: Observation::NotImplemented,
            internal_display_hz: Observation::NotImplemented,
            display_modes: Vec::new(),
            monitors: Vec::new(),
            energy_saver: Observation::NotImplemented,
            vendor_input: Default::default(),
        });
        let (_links, links) = watch::channel(vec![Link {
            ip: "192.0.2.1".parse().unwrap(),
            prefix_length: 24,
            mac: None,
        }]);
        let (commands, jobs) = mpsc::channel(1);
        let (updates, _changes) = mpsc::channel(1);
        let (invalidate, _invalidations) = mpsc::channel(1);
        let (_preferences, preferences) = watch::channel(PreferencePublication {
            snapshot: koba_local_ipc::preferences::project_document(
                &json!({"schema": 1, "revision": 0, "ui": {}}),
            )
            .unwrap(),
            save_failed: false,
            presets: Arc::default(),
            catalog: Arc::default(),
            active_presets: Arc::default(),
        });
        let gateway = Gateway::new(Setup {
            build: BuildIdentity {
                version: "1.2.11".into(),
                build: "gtest".into(),
            },
            device: Device {
                id: "fixture".into(),
                name: "Fixture".into(),
            },
            gate: Default::default(),
            settings: current,
            projected,
            devices,
            preferences,
            nfc: None,
            links,
            commands,
            updates,
            invalidate,
        })
        .unwrap();
        (scoped, caller, gateway, settings, jobs)
    }

    #[tokio::test]
    async fn disabling_lan_invalidates_a_queued_action_with_a_valid_token() {
        let (mut scoped, caller, gateway, settings, mut jobs) = fixture();
        let request = lock(gateway, caller);
        let queued = timeout(DEADLINE, jobs.recv()).await.unwrap().unwrap();
        assert_eq!(queued.command, Control::Lock);
        let authorized = queued.authorized.unwrap();
        assert!(authorized());

        scoped.apply(Change::McpLan(false)).unwrap();
        settings.send_replace(Arc::new(scoped));
        assert!(!authorized());
        queued.complete.send(Outcome::Denied).unwrap();
        assert_eq!(
            timeout(DEADLINE, request).await.unwrap().unwrap(),
            Outcome::Denied
        );
    }

    #[tokio::test]
    async fn home_assistant_preset_requires_each_grant_and_rejects_a_stale_plan() {
        use koba_domain::{integrations::DevicePermission, presets::Catalog};

        let (mut scoped, _, mut gateway, settings, mut jobs) = fixture();
        let catalog = Catalog {
            performance: true,
            energy_saver: true,
            ..Default::default()
        };
        let preset = catalog.starter();
        let choice = Control::Preset {
            preset_id: preset.id.clone(),
            button_id: "economy".into(),
        };
        let mut publication = gateway.preferences.borrow().clone();
        publication.catalog = Arc::new(catalog);
        publication.presets = Arc::new(vec![preset]);
        let (preferences, current) = watch::channel(publication);
        gateway.preferences = current;

        let digest = config::token_digest(&config::credential().unwrap()).unwrap();
        scoped.home_assistant.enabled = true;
        scoped.home_assistant.token_digest.clone_from(&digest);
        scoped.home_assistant.device_permissions = Some(Permissions::LEGACY_DEVICES);
        let caller = Caller::HomeAssistant {
            digest,
            peer: Peer {
                remote: "192.0.2.2:12345".parse().unwrap(),
                local: format!("192.0.2.1:{}", scoped.home_assistant.port)
                    .parse()
                    .unwrap(),
            },
        };
        settings.send_replace(Arc::new(scoped.clone()));
        assert_eq!(
            gateway
                .control(caller.clone(), None, "no-saver".into(), choice.clone())
                .await,
            Outcome::Denied
        );
        assert!(jobs.try_recv().is_err());

        let mut permissions = scoped.home_assistant.permissions();
        permissions.set_device(DevicePermission::EnergySaver, true);
        scoped.home_assistant.device_permissions = Some(permissions.devices);
        settings.send_replace(Arc::new(scoped));
        let request =
            tokio::spawn(
                async move { gateway.control(caller, None, "preset".into(), choice).await },
            );
        let queued = timeout(DEADLINE, jobs.recv()).await.unwrap().unwrap();
        let authorized = queued.authorized.unwrap();
        assert!(authorized());
        preferences.send_modify(|current| current.snapshot.revision += 1);
        assert!(!authorized());
        queued.complete.send(Outcome::Denied).unwrap();
        assert_eq!(
            timeout(DEADLINE, request).await.unwrap().unwrap(),
            Outcome::Denied
        );
    }

    #[tokio::test]
    async fn retry_joins_the_original_job_and_checks_revocation_before_returning_cached_results() {
        let (mut scoped, caller, gateway, settings, mut jobs) = fixture();
        let first = lock(gateway.clone(), caller.clone());
        let queued = timeout(DEADLINE, jobs.recv()).await.unwrap().unwrap();
        first.abort();
        let pending_retry = lock(gateway.clone(), caller.clone());
        queued.complete.send(Outcome::Accepted).unwrap();
        assert_eq!(
            timeout(DEADLINE, pending_retry).await.unwrap().unwrap(),
            Outcome::Accepted
        );
        assert_eq!(
            lock(gateway.clone(), caller.clone()).await.unwrap(),
            Outcome::Accepted
        );
        assert_eq!(
            gateway
                .control(
                    caller.clone(),
                    Some("session".into()),
                    "1".into(),
                    Control::Volume(koba_domain::controls::Percent::new(25).unwrap())
                )
                .await,
            Outcome::Invalid,
        );
        assert!(jobs.try_recv().is_err());
        let connection = scoped.public().mcp_connections[0].id.clone();
        scoped
            .apply(Change::DeleteMcpConnection(connection))
            .unwrap();
        settings.send_replace(Arc::new(scoped));
        assert_eq!(lock(gateway, caller).await.unwrap(), Outcome::Denied);
    }

    fn lock(gateway: Gateway, caller: Caller) -> tokio::task::JoinHandle<Outcome> {
        tokio::spawn(async move {
            gateway
                .control(caller, Some("session".into()), "1".into(), Control::Lock)
                .await
        })
    }
}
