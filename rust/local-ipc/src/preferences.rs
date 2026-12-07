//! Per-user preference channel. The session remains the only persistence owner.

use std::{collections::BTreeMap, io, path::Path, sync::Arc, thread};

use koba_domain::{
    BuildIdentity,
    preferences::{
        LanguagePreference, OsdMonitor, OsdPosition, PreferenceChange, PreferenceSnapshot,
        RefreshCycle, ThemePreference, TraySections, battery_interval,
    },
    presets::{Catalog, Preset},
    shortcuts::Binding,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    io::{ReadHalf, WriteHalf},
    sync::{mpsc, oneshot, watch},
    time::Instant,
};
use tokio_util::codec::FramedRead;

use crate::{
    START_DEADLINE, Socket, bounded, local_connect, next_frame, validate_endpoint,
    wait_for_reconciliation, wait_until,
    wire::{self, FrameCodec, WireIdentity, send_json as send},
};

pub(crate) const PREFERENCE_FRAME_LIMIT: usize = 131_072;
pub(crate) const RESET_DEADLINE: std::time::Duration = std::time::Duration::from_secs(18);

#[derive(Clone)]
pub struct PreferenceChannel {
    endpoint: String,
    identity: BuildIdentity,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreferenceView {
    pub connected: bool,
    pub snapshot: Option<PreferenceSnapshot>,
    pub pending: bool,
    pub error: Option<String>,
    pub presets: Arc<Vec<Preset>>,
    pub catalog: Arc<Catalog>,
    pub active_presets: Arc<BTreeMap<String, String>>,
}

pub struct PreferenceObserver {
    changes: mpsc::Sender<PreferenceRequest>,
    state: watch::Receiver<PreferenceView>,
}

/// `true` acknowledges acceptance by the session, `false` reports rejection.
/// A closed receiver indicates that the connection ended before acknowledging the request.
pub type PresetReceipt = oneshot::Receiver<bool>;

impl PreferenceObserver {
    pub fn current(&self) -> PreferenceView {
        self.state.borrow().clone()
    }

    pub fn change(&self, change: PreferenceChange) -> bool {
        self.enqueue(Command::Setting(change), None)
    }

    pub fn save_presets(&self, revision: u64, presets: Vec<Preset>) -> Option<PresetReceipt> {
        self.preset_request(Command::SavePresets { revision, presets })
    }

    pub fn reset_presets(&self, revision: u64) -> Option<PresetReceipt> {
        self.preset_request(Command::ResetPresets { revision })
    }

    fn preset_request(&self, command: Command) -> Option<PresetReceipt> {
        let (receipt, result) = oneshot::channel();
        self.enqueue(command, Some(receipt)).then_some(result)
    }

    fn enqueue(&self, command: Command, receipt: Option<oneshot::Sender<bool>>) -> bool {
        self.changes
            .try_send(PreferenceRequest { command, receipt })
            .is_ok()
    }

    pub fn reset_preferences(&self, revision: u64) -> bool {
        self.enqueue(Command::ResetPreferences { revision }, None)
    }

    pub async fn changed(&mut self) -> io::Result<PreferenceView> {
        self.state.changed().await.map_err(io::Error::other)?;
        Ok(self.state.borrow_and_update().clone())
    }
}

impl PreferenceChannel {
    pub fn new(endpoint: String, identity: BuildIdentity) -> io::Result<Self> {
        validate_endpoint(&endpoint)?;
        Ok(Self { endpoint, identity })
    }

    pub fn from_legacy_build(endpoint: String, path: &Path) -> io::Result<Self> {
        Self::new(endpoint, crate::read_build_identity(path)?)
    }

    pub async fn read(&self) -> io::Result<PreferenceView> {
        bounded(self.handshake())
            .await
            .map(|(_, snapshot)| snapshot)
    }

    pub fn observe(&self, notify: impl Fn() + Send + 'static) -> io::Result<PreferenceObserver> {
        let channel = self.clone();
        let (changes, commands) = mpsc::channel(1);
        let (publisher, state) = watch::channel(PreferenceView::default());
        thread::Builder::new()
            .name("koba-preference-client".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .and_then(|runtime| {
                        runtime.block_on(channel.follow(commands, &publisher, &notify))
                    });
                if let Err(error) = result {
                    publisher.send_modify(|current| {
                        current.connected = false;
                        current.pending = false;
                        current.error = Some(error.to_string());
                    });
                    notify();
                }
            })?;
        Ok(PreferenceObserver { changes, state })
    }

    async fn handshake(&self) -> io::Result<(PreferenceConnection<'_>, PreferenceView)> {
        let (reader, writer) = tokio::io::split(local_connect(&self.endpoint).await?);
        let mut connection = PreferenceConnection {
            frames: FramedRead::new(reader, FrameCodec(PREFERENCE_FRAME_LIMIT)),
            writer,
            identity: &self.identity,
            id: 0,
            deadline: None,
            receipt: None,
        };
        send(&mut connection.writer, request(&self.identity, 0, None)?).await?;
        let reply = decode_reply(&next_frame(&mut connection.frames).await?, &self.identity)?;
        if !reply.ok || reply.id != Some(0) {
            return Err(wire::invalid("preference handshake rejected"));
        }
        if reply.snapshot.is_none() {
            return Err(wire::invalid("missing preference snapshot"));
        }
        Ok((
            connection,
            PreferenceView {
                connected: true,
                snapshot: reply.snapshot,
                presets: reply.presets,
                catalog: reply.catalog,
                active_presets: reply.active_presets,
                ..Default::default()
            },
        ))
    }

    async fn follow(
        &self,
        mut commands: mpsc::Receiver<PreferenceRequest>,
        publisher: &watch::Sender<PreferenceView>,
        notify: &impl Fn(),
    ) -> io::Result<()> {
        loop {
            let result = match bounded(self.handshake()).await {
                Ok((connection, snapshot)) => {
                    connection
                        .follow(&mut commands, publisher, notify, snapshot)
                        .await
                }
                Err(error) => Err(error),
            };
            let Err(error) = result else { return Ok(()) };
            let mut view = publisher.borrow().clone();
            view.connected = false;
            view.pending = false;
            view.error = Some(error.to_string());
            super::publish(publisher, notify, view);
            if !wait_for_reconciliation(&mut commands).await {
                return Ok(());
            }
        }
    }
}

struct PreferenceConnection<'a> {
    frames: FramedRead<ReadHalf<Socket>, FrameCodec>,
    writer: WriteHalf<Socket>,
    identity: &'a BuildIdentity,
    id: u64,
    deadline: Option<Instant>,
    receipt: Option<oneshot::Sender<bool>>,
}

impl PreferenceConnection<'_> {
    async fn follow(
        mut self,
        commands: &mut mpsc::Receiver<PreferenceRequest>,
        publisher: &watch::Sender<PreferenceView>,
        notify: &impl Fn(),
        mut view: PreferenceView,
    ) -> io::Result<()> {
        loop {
            super::publish(publisher, notify, view.clone());
            tokio::select! {
                queued = commands.recv(), if self.deadline.is_none() => {
                    let Some(PreferenceRequest { command, receipt }) = queued else { return Ok(()) };
                    let timeout = if matches!(command, Command::ResetPreferences { .. }) { RESET_DEADLINE } else { START_DEADLINE };
                    self.id = self.id.wrapping_add(1).max(1);
                    bounded(send(&mut self.writer, request(self.identity, self.id, Some(command))?)).await?;
                    self.deadline = Some(Instant::now() + timeout);
                    self.receipt = receipt;
                    view.error = None;
                    view.pending = true;
                }
                frame = next_frame(&mut self.frames) => {
                    self.accept_frame(&frame?, &mut view)?;
                }
                () = wait_until(self.deadline) => {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "preference update was not acknowledged"));
                }
            }
        }
    }

    fn accept_frame(&mut self, frame: &str, view: &mut PreferenceView) -> io::Result<()> {
        let reply = decode_reply(frame, self.identity)?;
        if let Some(snapshot) = reply.snapshot
            && view
                .snapshot
                .is_none_or(|current| current.revision <= snapshot.revision)
        {
            view.snapshot = Some(snapshot);
            view.presets = reply.presets;
            view.catalog = reply.catalog;
            view.active_presets = reply.active_presets;
        }
        if self.deadline.is_some() && reply.id == Some(self.id) {
            self.deadline = None;
            view.pending = false;
            let accepted = reply.ok && reply.snapshot.is_some();
            if !accepted {
                view.error = Some("preference update rejected".into());
            }
            if let Some(receipt) = self.receipt.take() {
                let _ = receipt.send(accepted);
            }
        }
        if reply.error.as_deref() == Some("save-failed") {
            view.error = Some("preference persistence failed".into());
        }
        Ok(())
    }
}

struct PreferenceRequest {
    command: Command,
    receipt: Option<oneshot::Sender<bool>>,
}

pub(crate) enum Command {
    Setting(PreferenceChange),
    SavePresets { revision: u64, presets: Vec<Preset> },
    ResetPresets { revision: u64 },
    ResetPreferences { revision: u64 },
}

fn request(identity: &BuildIdentity, id: u64, change: Option<Command>) -> io::Result<Value> {
    let mut message = json!({
        "protocol": 1,
        "version": identity.version,
        "build": identity.build,
        "id": id,
        "op": "hello"
    });
    match change {
        Some(Command::Setting(change)) => {
            let (key, value) = change.setting();
            message["op"] = json!("update");
            message["key"] = json!(key);
            message["value"] = json!(value);
        }
        Some(Command::SavePresets { revision, presets }) => {
            message["op"] = json!("savePresets");
            message["revision"] = json!(revision);
            message["presets"] = crate::presets::encode(&presets)?;
        }
        Some(Command::ResetPresets { revision }) => {
            message["op"] = json!("resetPresets");
            message["revision"] = json!(revision);
        }
        Some(Command::ResetPreferences { revision }) => {
            message["op"] = json!("resetPreferences");
            message["revision"] = json!(revision);
        }
        None => {}
    }
    Ok(message)
}

#[derive(Deserialize)]
struct WireReply {
    protocol: u8,
    #[serde(flatten)]
    identity: WireIdentity,
    id: Option<u64>,
    ok: bool,
    snapshot: Option<WireSnapshot>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct WireSnapshot {
    schema: Option<u8>,
    #[serde(default)]
    revision: u64,
    #[serde(default)]
    ui: WireUi,
    #[serde(default)]
    #[serde(rename = "presetCatalog")]
    preset_catalog: Option<CatalogDto>,
    #[serde(default, rename = "activePresets")]
    active_presets: BTreeMap<String, String>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(transparent)]
pub(crate) struct CatalogDto(#[serde(with = "crate::presets::WireCatalog")] pub Catalog);

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireUi {
    language: Option<String>,
    theme: Option<String>,
    osd_enabled: Option<bool>,
    osd_sound: Option<bool>,
    osd_position: Option<String>,
    osd_screen: Option<String>,
    auto_updates: Option<bool>,
    tray_autostart: Option<bool>,
    fn_s_action: Option<u64>,
    vendor_key_action: Option<u64>,
    refresh_cycle_rates: Option<Vec<u16>>,
    tray_sections: Option<Vec<String>>,
    battery_interval_ms: Option<u16>,
    design: Option<String>,
    #[serde(default)]
    tray_presets: Value,
}

struct Reply {
    id: Option<u64>,
    ok: bool,
    snapshot: Option<PreferenceSnapshot>,
    error: Option<String>,
    presets: Arc<Vec<Preset>>,
    catalog: Arc<Catalog>,
    active_presets: Arc<BTreeMap<String, String>>,
}

fn decode_reply(frame: &str, identity: &BuildIdentity) -> io::Result<Reply> {
    let wire: WireReply = serde_json::from_str(frame).map_err(wire::invalid)?;
    if wire.protocol != 1 || BuildIdentity::from(wire.identity) != *identity {
        return Err(wire::invalid("incompatible preference authority"));
    }
    if wire.error.as_deref() == Some("invalid-settings") {
        return Err(wire::invalid("invalid preferences at authority"));
    }
    let presets = wire
        .snapshot
        .as_ref()
        .map(|state| crate::presets::decode(&state.ui.tray_presets))
        .transpose()?
        .unwrap_or_default();
    let catalog = wire
        .snapshot
        .as_ref()
        .and_then(|state| {
            state
                .preset_catalog
                .as_ref()
                .map(|catalog| catalog.0.clone())
        })
        .unwrap_or_default();
    let active_presets = wire
        .snapshot
        .as_ref()
        .map(|state| state.active_presets.clone())
        .unwrap_or_default();
    Ok(Reply {
        id: wire.id,
        ok: wire.ok,
        snapshot: wire.snapshot.map(decode_snapshot).transpose()?,
        error: wire.error,
        presets: Arc::new(presets),
        catalog: Arc::new(catalog),
        active_presets: Arc::new(active_presets),
    })
}

fn decode_snapshot(wire: WireSnapshot) -> io::Result<PreferenceSnapshot> {
    if wire.schema.unwrap_or(1) != 1 {
        return Err(wire::invalid("unsupported preferences schema"));
    }
    let language =
        LanguagePreference::from_setting(wire.ui.language.as_deref().unwrap_or("system"))
            .ok_or_else(|| wire::invalid("invalid language preference"))?;
    let theme = ThemePreference::from_setting(wire.ui.theme.as_deref().unwrap_or("system"))
        .ok_or_else(|| wire::invalid("invalid theme preference"))?;
    Ok(PreferenceSnapshot {
        revision: wire.revision,
        language,
        theme,
        osd_enabled: wire.ui.osd_enabled.unwrap_or(true),
        osd_sound: wire.ui.osd_sound.unwrap_or(true),
        osd_position: wire
            .ui
            .osd_position
            .as_deref()
            .and_then(OsdPosition::from_setting)
            .unwrap_or_default(),
        osd_monitor: wire
            .ui
            .osd_screen
            .as_deref()
            .and_then(OsdMonitor::from_setting)
            .unwrap_or_default(),
        check_updates: wire.ui.auto_updates.unwrap_or(true),
        tray_autostart: wire.ui.tray_autostart.unwrap_or(true),
        fn_s: wire
            .ui
            .fn_s_action
            .and_then(Binding::from_code)
            .unwrap_or_default(),
        mi_key: wire
            .ui
            .vendor_key_action
            .and_then(Binding::from_code)
            .unwrap_or_default(),
        refresh_cycle: wire
            .ui
            .refresh_cycle_rates
            .as_deref()
            .and_then(RefreshCycle::from_values)
            .unwrap_or_default(),
        tray_sections: wire
            .ui
            .tray_sections
            .as_deref()
            .and_then(TraySections::from_ids)
            .unwrap_or_default(),
        battery_interval_ms: wire
            .ui
            .battery_interval_ms
            .and_then(battery_interval)
            .unwrap_or(1000),
        classic_design: wire.ui.design.as_deref() == Some("classic"),
    })
}

pub fn project_document(document: &Value) -> io::Result<PreferenceSnapshot> {
    if !document.is_object() {
        return Err(wire::invalid("expected a preference document"));
    }
    let snapshot = decode_snapshot(WireSnapshot::deserialize(document).map_err(wire::invalid)?)?;
    if snapshot.revision > i64::MAX as u64 {
        return Err(wire::invalid(
            "preference revision outside the supported range",
        ));
    }
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use std::{io, path::PathBuf, time::Duration};

    use koba_domain::{
        BuildIdentity,
        preferences::{LanguagePreference, PreferenceChange, ThemePreference},
    };
    use serde_json::json;
    use tokio::{
        io::{AsyncBufReadExt, AsyncRead, AsyncWrite, BufReader},
        time::timeout,
    };

    use super::{PreferenceChannel, decode_reply, send};

    fn identity() -> BuildIdentity {
        BuildIdentity {
            version: "1.2.11".into(),
            build: "gfixture".into(),
        }
    }

    #[test]
    fn reads_legacy_defaults_and_refuses_other_schemas() {
        let frame = r#"{"protocol":1,"version":"1.2.11","build":"gfixture","ok":true,"id":0,"snapshot":{"unowned":17}}"#;
        let reply = decode_reply(frame, &identity()).unwrap();
        let snapshot = reply.snapshot.unwrap();
        assert_eq!(snapshot.language, LanguagePreference::System);
        assert_eq!(snapshot.theme, ThemePreference::System);
        assert!(
            decode_reply(
                &frame.replace("\"unowned\":17", "\"schema\":2"),
                &identity()
            )
            .is_err()
        );
        assert!(decode_reply(&frame.replace("gfixture", "gother"), &identity()).is_err());
    }

    #[tokio::test]
    async fn preference_changes_wait_for_authority_and_touch_one_key() {
        let name = format!("koba-pref-test-{}", std::process::id());
        let path = endpoint_path(&name);
        let (ready, server_started) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(fixture(path.clone(), ready));
        timeout(Duration::from_secs(3), server_started)
            .await
            .unwrap()
            .unwrap();
        let _owned_socket = UnixSocketCleanup(path);
        let channel = PreferenceChannel::new(name, identity()).unwrap();
        let mut observer = channel.observe(|| {}).unwrap();
        let before = timeout(Duration::from_secs(3), observer.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            before.snapshot.unwrap().language,
            LanguagePreference::English
        );
        assert!(observer.change(PreferenceChange::Language(LanguagePreference::Russian)));
        let updated = timeout(Duration::from_secs(3), async {
            loop {
                let state = observer.changed().await.unwrap();
                if !state.pending && state.snapshot.unwrap().revision == 43 {
                    break state;
                }
            }
        })
        .await
        .unwrap();
        let snapshot = updated.snapshot.unwrap();
        assert_eq!(snapshot.language, LanguagePreference::Russian);
        assert_eq!(snapshot.theme, ThemePreference::Dark);
        drop(observer);
        timeout(Duration::from_secs(3), server)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn preset_receipt_distinguishes_rejection_acceptance_and_disconnect() {
        let name = format!("koba-preset-receipt-test-{}", std::process::id());
        let path = endpoint_path(&name);
        let (ready, server_started) = tokio::sync::oneshot::channel();
        let server_path = path.clone();
        let server = tokio::spawn(async move {
            let socket = fixture_socket(server_path, ready).await?;
            verify_preset_receipts(socket).await
        });
        let limit = Duration::from_secs(3);
        timeout(limit, server_started).await.unwrap().unwrap();
        let _owned_socket = UnixSocketCleanup(path);
        let channel = PreferenceChannel::new(name, identity()).unwrap();
        let mut observer = channel.observe(|| {}).unwrap();
        assert!(
            timeout(limit, observer.changed())
                .await
                .unwrap()
                .unwrap()
                .connected
        );

        let rejected = observer.save_presets(42, Vec::new()).unwrap();
        assert!(!timeout(limit, rejected).await.unwrap().unwrap());

        let accepted = observer.save_presets(42, Vec::new()).unwrap();
        assert!(timeout(limit, accepted).await.unwrap().unwrap());

        let disconnected = observer.reset_presets(42).unwrap();
        assert!(timeout(limit, disconnected).await.unwrap().is_err());
        timeout(limit, server).await.unwrap().unwrap().unwrap();
    }

    #[cfg(unix)]
    fn endpoint_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(name)
    }

    #[cfg(windows)]
    fn endpoint_path(name: &str) -> PathBuf {
        PathBuf::from(format!(r"\\.\pipe\{name}"))
    }

    struct UnixSocketCleanup(PathBuf);
    impl Drop for UnixSocketCleanup {
        fn drop(&mut self) {
            #[cfg(unix)]
            let _ = std::fs::remove_file(&self.0);
            #[cfg(windows)]
            let _ = &self.0;
        }
    }

    async fn fixture(path: PathBuf, ready: tokio::sync::oneshot::Sender<()>) -> io::Result<()> {
        verify_handshake_and_change(fixture_socket(path, ready).await?).await
    }

    async fn fixture_socket(
        path: PathBuf,
        ready: tokio::sync::oneshot::Sender<()>,
    ) -> io::Result<impl AsyncRead + AsyncWrite + Unpin> {
        #[cfg(unix)]
        let socket = {
            let listener = tokio::net::UnixListener::bind(path)?;
            let _ = ready.send(());
            listener.accept().await?.0
        };
        #[cfg(windows)]
        let socket = {
            let socket = tokio::net::windows::named_pipe::ServerOptions::new()
                .first_pipe_instance(true)
                .create(path)?;
            let _ = ready.send(());
            socket.connect().await?;
            socket
        };
        Ok(socket)
    }

    async fn verify_handshake_and_change(
        mut socket: impl AsyncRead + AsyncWrite + Unpin,
    ) -> io::Result<()> {
        let (reader, writer) = tokio::io::split(&mut socket);
        let mut client = BufReader::new(reader).lines();
        let mut writer = writer;
        let hello: serde_json::Value =
            serde_json::from_str(&client.next_line().await?.unwrap()).unwrap();
        assert_eq!(hello["op"], "hello");
        send(&mut writer, fixture_snapshot(0, 42, "en")).await?;
        let update: serde_json::Value =
            serde_json::from_str(&client.next_line().await?.unwrap()).unwrap();
        assert_eq!(
            update,
            json!({
                "protocol": 1, "version": "1.2.11", "build": "gfixture",
                "op": "update", "id": 1, "key": "language", "value": "ru"
            })
        );
        // The authority may broadcast before sending the correlated acknowledgement.
        send(&mut writer, fixture_snapshot(0, 43, "ru")).await?;
        send(&mut writer, fixture_snapshot(1, 43, "ru")).await?;
        assert!(client.next_line().await?.is_none());
        Ok(())
    }

    async fn verify_preset_receipts(socket: impl AsyncRead + AsyncWrite + Unpin) -> io::Result<()> {
        let (reader, mut writer) = tokio::io::split(socket);
        let mut client = BufReader::new(reader).lines();
        let hello: serde_json::Value =
            serde_json::from_str(&client.next_line().await?.unwrap()).unwrap();
        assert_eq!(hello["op"], "hello");
        send(&mut writer, fixture_snapshot(0, 42, "en")).await?;
        for id in 1..=3 {
            let request: serde_json::Value =
                serde_json::from_str(&client.next_line().await?.unwrap()).unwrap();
            assert_eq!(request["id"], id);
            assert_eq!(request["revision"], 42);
            if id == 3 {
                break;
            }
            // A broadcast can carry the submitted value before the matching reply.
            send(&mut writer, fixture_snapshot(0, 42, "en")).await?;
            let mut reply = fixture_snapshot(id, 42, "en");
            reply["ok"] = (id == 2).into();
            send(&mut writer, reply).await?;
        }
        Ok(())
    }

    fn fixture_snapshot(id: u64, revision: u64, language: &str) -> serde_json::Value {
        json!({
            "protocol": 1, "version": "1.2.11", "build": "gfixture", "ok": true, "id": id,
            "snapshot": {
                "schema": 1, "revision": revision, "unowned": {"keep": true},
                "ui": {"language": language, "theme": "dark", "homeAssistant": {"enabled": true}, "trayPresets": []}
            }
        })
    }
}
