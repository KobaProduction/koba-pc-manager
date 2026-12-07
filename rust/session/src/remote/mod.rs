pub mod config;
mod discovery;
mod gateway;
mod identity;
#[cfg(windows)]
mod interfaces;
#[cfg(target_os = "linux")]
#[path = "linux_interfaces.rs"]
mod interfaces;
mod link;
mod listener;
mod mcp;
pub(crate) mod projection;
mod requests;
mod websocket;

use std::{
    io,
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use koba_domain::{BuildIdentity, DeviceSnapshot};
use koba_local_ipc::{
    controls::ControlJob,
    integrations::{
        AdminJob, AdminOperation, AdminReply, AdminState, IntegrationServer, PairingGate,
    },
    preference_server::PreferencePublication,
};
use tokio::{
    sync::{mpsc, watch},
    task::JoinHandle,
    time::{MissedTickBehavior, interval},
};

use crate::authority::{IntegrationMutation, IntegrationUpdate};

use self::{
    config::Settings,
    gateway::{Gateway, Setup},
    listener::Listener,
};

pub struct Host {
    gateway: Gateway,
    server: IntegrationServer,
    jobs: mpsc::Receiver<AdminJob>,
    public: watch::Sender<Arc<AdminState>>,
    links: watch::Sender<Vec<interfaces::Link>>,
    directory: PathBuf,
}

pub struct Binding {
    pub endpoint: String,
    pub directory: PathBuf,
    pub identity: BuildIdentity,
    pub settings: watch::Receiver<Arc<Settings>>,
    pub devices: watch::Receiver<DeviceSnapshot>,
    pub projected: watch::Receiver<projection::Projection>,
    pub preferences: watch::Receiver<PreferencePublication>,
    pub nfc: Option<watch::Receiver<Option<bool>>>,
    pub invalidate: mpsc::Sender<()>,
    pub commands: mpsc::Sender<ControlJob>,
    pub updates: mpsc::Sender<IntegrationUpdate>,
}

impl Host {
    pub fn bind(input: Binding) -> io::Result<Self> {
        let (links, interfaces) = watch::channel(Vec::new());
        let gate = PairingGate::default();
        let (jobs, commands) = mpsc::channel(8);
        let settings = input.settings.borrow().public();
        let (public, state) = watch::channel(Arc::new(AdminState {
            settings,
            addresses: Vec::new(),
            home_assistant_ready: false,
            mcp_ready: false,
            mcp_authority: None,
        }));
        let server = IntegrationServer::bind(
            &input.endpoint,
            input.identity.clone(),
            state,
            gate.clone(),
            jobs,
        )?;
        let gateway = Gateway::new(Setup {
            build: input.identity,
            device: identity::Device::from_settings_path(&input.directory),
            gate,
            settings: input.settings,
            projected: input.projected,
            preferences: input.preferences,
            nfc: input.nfc,
            devices: input.devices,
            links: interfaces,
            commands: input.commands,
            updates: input.updates,
            invalidate: input.invalidate,
        })?;
        Ok(Self {
            gateway,
            server,
            jobs: commands,
            public,
            links,
            directory: input.directory,
        })
    }

    pub async fn run(self) -> io::Result<()> {
        let Self {
            gateway,
            server,
            jobs,
            public,
            links,
            directory,
        } = self;
        tokio::try_join!(
            server.run(),
            admin(gateway.clone(), public.subscribe(), jobs),
            network(gateway, public, links, directory),
        )?;
        Ok(())
    }
}

async fn admin(
    gateway: Gateway,
    state: watch::Receiver<Arc<AdminState>>,
    mut jobs: mpsc::Receiver<AdminJob>,
) -> io::Result<()> {
    while let Some(job) = jobs.recv().await {
        if job.complete.is_closed() {
            continue;
        }
        let output = match job.op {
            AdminOperation::Change(change) => {
                gateway.change(IntegrationMutation::Change(change)).await
            }
            AdminOperation::PairingCode => gateway.issue_pairing_code().map(Some),
        };
        let current = state.borrow();
        let (issued_credential, error) = match output {
            Ok(value) => (value, None),
            Err(error) => (None, Some(error.to_owned())),
        };
        let reply = AdminReply {
            state: AdminState {
                settings: gateway.settings.borrow().public(),
                addresses: current.addresses.clone(),
                home_assistant_ready: current.home_assistant_ready,
                mcp_ready: current.mcp_ready,
                mcp_authority: current.mcp_authority.clone(),
            },
            error,
            issued_credential,
        };
        let _ = job.complete.send(reply);
    }
    Ok(())
}

struct Endpoints {
    home_assistant: Option<ActiveHomeAssistant>,
    mcp: Option<ActiveMcp>,
}

struct ActiveHomeAssistant {
    listener: Listener,
    port: u16,
    legacy_certificate: String,
    legacy_key: String,
    discovery: JoinHandle<()>,
    links: Vec<interfaces::Link>,
}

impl Drop for ActiveHomeAssistant {
    fn drop(&mut self) {
        self.discovery.abort();
    }
}

struct ActiveMcp {
    listener: Listener,
    port: u16,
    lan: bool,
    addresses: Vec<Ipv4Addr>,
    authority: Option<String>,
}

async fn network(
    gateway: Gateway,
    public: watch::Sender<Arc<AdminState>>,
    links: watch::Sender<Vec<interfaces::Link>>,
    directory: PathBuf,
) -> io::Result<()> {
    let mut config = gateway.settings.clone();
    let mut schedule = interval(Duration::from_secs(10));
    schedule.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut endpoints = Endpoints {
        home_assistant: None,
        mcp: None,
    };
    loop {
        tokio::select! {
            changed = config.changed() => changed.map_err(io::Error::other)?,
            _ = schedule.tick() => {}
        }
        let settings = config.borrow_and_update().clone();
        let observed = tokio::task::spawn_blocking(interfaces::links)
            .await
            .map_err(io::Error::other)?
            .unwrap_or_default();
        if *links.borrow() != observed {
            links.send_replace(observed.clone());
        }
        endpoints
            .home_assistant(&gateway, &settings.home_assistant, &directory, &observed)
            .await;
        endpoints
            .mcp(&gateway, &settings.mcp, &directory, &observed)
            .await;
        let observed = AdminState {
            settings: settings.public(),
            addresses: observed.iter().map(|link| link.ip.to_string()).collect(),
            home_assistant_ready: endpoints
                .home_assistant
                .as_ref()
                .is_some_and(|active| active.listener.running()),
            mcp_ready: endpoints
                .mcp
                .as_ref()
                .is_some_and(|active| active.listener.running()),
            mcp_authority: endpoints
                .mcp
                .as_ref()
                .and_then(|active| active.authority.clone()),
        };
        public.send_if_modified(|previous| {
            if **previous == observed {
                return false;
            }
            *previous = Arc::new(observed);
            true
        });
    }
}

impl Endpoints {
    async fn home_assistant(
        &mut self,
        gateway: &Gateway,
        settings: &config::Listener,
        directory: &std::path::Path,
        links: &[interfaces::Link],
    ) {
        if !settings.enabled {
            gateway.fingerprint(None);
            self.home_assistant = None;
            return;
        }
        if let Some(active) = &mut self.home_assistant
            && active.listener.running()
            && active.port == settings.port
            && active.legacy_certificate == settings.certificate
            && active.legacy_key == settings.private_key
        {
            if active.links != links {
                active.discovery.abort();
                active.links = links.to_vec();
                active.discovery = spawn_discovery(gateway, settings.port, links);
            }
            return;
        }
        gateway.fingerprint(None);
        self.home_assistant = None;
        let result = start_home_assistant(gateway, settings, directory, links).await;
        match result {
            Ok((active, fingerprint)) => {
                gateway.fingerprint(Some(fingerprint));
                self.home_assistant = Some(active);
            }
            Err(error) => eprintln!("Koba Home Assistant listener: {error}"),
        }
    }

    async fn mcp(
        &mut self,
        gateway: &Gateway,
        settings: &config::Listener,
        directory: &std::path::Path,
        links: &[interfaces::Link],
    ) {
        if !settings.enabled {
            self.mcp = None;
            return;
        }
        let addresses: Vec<_> = if settings.lan {
            links.iter().map(|entry| entry.ip).collect()
        } else {
            Vec::new()
        };
        if self.mcp.as_ref().is_some_and(|active| {
            active.listener.running()
                && active.port == settings.port
                && active.lan == settings.lan
                && active.addresses == addresses
        }) {
            return;
        }
        self.mcp = None;
        match start_mcp(gateway, settings, directory, addresses).await {
            Ok(active) => self.mcp = Some(active),
            Err(error) => eprintln!("Koba MCP listener: {error}"),
        }
    }
}

async fn start_home_assistant(
    gateway: &Gateway,
    settings: &config::Listener,
    directory: &std::path::Path,
    links: &[interfaces::Link],
) -> io::Result<(ActiveHomeAssistant, String)> {
    let legacy = settings.clone();
    let path = directory.to_owned();
    let identity = tokio::task::spawn_blocking(move || identity::home_assistant(&legacy, &path))
        .await
        .map_err(io::Error::other)??;
    let address = SocketAddr::from((Ipv4Addr::UNSPECIFIED, settings.port));
    let listener = Listener::start(
        address,
        websocket::router(gateway.clone()),
        Some(identity.config),
    )
    .await?;
    let active = ActiveHomeAssistant {
        listener,
        port: settings.port,
        legacy_certificate: settings.certificate.clone(),
        legacy_key: settings.private_key.clone(),
        discovery: spawn_discovery(gateway, settings.port, links),
        links: links.to_vec(),
    };
    Ok((active, identity.fingerprint))
}

async fn start_mcp(
    gateway: &Gateway,
    settings: &config::Listener,
    directory: &std::path::Path,
    addresses: Vec<Ipv4Addr>,
) -> io::Result<ActiveMcp> {
    let (tls, authority) = if settings.lan {
        let ips = addresses.clone();
        let path = directory.to_owned();
        let identity = tokio::task::spawn_blocking(move || identity::mcp(&path, &ips))
            .await
            .map_err(io::Error::other)??;
        (Some(identity.config), identity.authority_pem)
    } else {
        (None, None)
    };
    let scope = if settings.lan {
        Ipv4Addr::UNSPECIFIED
    } else {
        Ipv4Addr::LOCALHOST
    };
    let address = SocketAddr::from((scope, settings.port));
    let listener = Listener::start(address, mcp::router(gateway.clone()), tls).await?;
    Ok(ActiveMcp {
        listener,
        port: settings.port,
        lan: settings.lan,
        addresses,
        authority,
    })
}

fn spawn_discovery(gateway: &Gateway, port: u16, addresses: &[interfaces::Link]) -> JoinHandle<()> {
    tokio::spawn(discovery::publish(
        gateway.device.clone(),
        port,
        addresses.to_vec(),
        gateway.gate.subscribe(),
    ))
}
