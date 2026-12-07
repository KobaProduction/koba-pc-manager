//! Local transport for the session-owned preference authority.

use std::{collections::BTreeMap, io, sync::Arc};

use koba_domain::{
    BuildIdentity,
    preferences::{PreferenceChange, PreferenceSnapshot},
    presets::{Catalog, Preset},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt},
    sync::{mpsc, oneshot, watch},
};
use tokio_util::codec::FramedRead;

use crate::{
    START_DEADLINE, UserListener, bounded, next_frame,
    preferences::{CatalogDto, PREFERENCE_FRAME_LIMIT, RESET_DEADLINE},
    wire::{FrameCodec, WireIdentity, invalid, send_json as send},
};

#[derive(Clone, PartialEq, Eq)]
pub struct PreferencePublication {
    pub snapshot: PreferenceSnapshot,
    pub save_failed: bool,
    pub presets: Arc<Vec<Preset>>,
    pub catalog: Arc<Catalog>,
    pub active_presets: Arc<BTreeMap<String, String>>,
}

pub struct PreferenceMutation {
    pub command: Mutation,
    pub done: oneshot::Sender<bool>,
}

pub enum Mutation {
    Setting(PreferenceChange),
    SavePresets { revision: u64, presets: Vec<Preset> },
    ResetPresets { revision: u64 },
    ResetPreferences { revision: u64 },
}

const PEER_LIMIT: usize = 16;

pub struct PreferenceServer {
    listener: UserListener,
    peer: Peer,
}

impl PreferenceServer {
    pub fn bind(
        endpoint: &str,
        identity: BuildIdentity,
        state: watch::Receiver<PreferencePublication>,
        mutations: mpsc::Sender<PreferenceMutation>,
    ) -> io::Result<Self> {
        Ok(Self {
            listener: UserListener::bind(endpoint)?,
            peer: Peer {
                identity: Arc::new(identity),
                state,
                mutations,
            },
        })
    }

    pub async fn run(self) -> io::Result<()> {
        let peer = self.peer;
        self.listener
            .serve(PEER_LIMIT, move |connection| peer.clone().serve(connection))
            .await
    }
}

#[derive(Clone)]
struct Peer {
    identity: Arc<BuildIdentity>,
    state: watch::Receiver<PreferencePublication>,
    mutations: mpsc::Sender<PreferenceMutation>,
}

impl Peer {
    async fn serve(mut self, connection: impl AsyncRead + AsyncWrite + Unpin) -> io::Result<()> {
        let (reader, mut writer) = tokio::io::split(connection);
        let mut reader = FramedRead::new(reader, FrameCodec(PREFERENCE_FRAME_LIMIT));
        let hello = self.parse(&bounded(next_frame(&mut reader)).await?)?;
        if hello.op != "hello" {
            return Err(invalid("expected preference handshake"));
        }
        let first = self.state.borrow_and_update().clone();
        self.push(&mut writer, hello.id, true, first).await?;
        loop {
            tokio::select! {
                frame = next_frame(&mut reader) => {
                    let message = self.parse(&frame?)?;
                    let ok = self.apply(&message).await?;
                    let state = self.state.borrow_and_update().clone();
                    self.push(&mut writer, message.id, ok, state).await?;
                }
                change = self.state.changed() => {
                    change.map_err(io::Error::other)?;
                    let state = self.state.borrow_and_update().clone();
                    self.push(&mut writer, 0, true, state).await?;
                }
            }
        }
    }

    async fn apply(&self, message: &Request) -> io::Result<bool> {
        let Some(command) = message.command() else {
            return Ok(false);
        };
        let deadline = if matches!(command, Mutation::ResetPreferences { .. }) {
            RESET_DEADLINE
        } else {
            START_DEADLINE
        };
        let (done, reply) = oneshot::channel();
        tokio::time::timeout(deadline, async {
            self.mutations
                .send(PreferenceMutation { command, done })
                .await
                .map_err(io::Error::other)?;
            reply.await.map_err(io::Error::other)
        })
        .await?
    }

    fn parse(&self, bytes: &str) -> io::Result<Request> {
        let request: Request = serde_json::from_str(bytes).map_err(invalid)?;
        if request.protocol != 1 || request.identity != *self.identity {
            return Err(invalid("incompatible preference client"));
        }
        Ok(request)
    }

    async fn push(
        &self,
        writer: &mut (impl AsyncWrite + Unpin),
        id: u64,
        ok: bool,
        state: PreferencePublication,
    ) -> io::Result<()> {
        let mut reply = self.frame(id, ok);
        reply["snapshot"] = json!({
            "schema": 1,
            "revision": state.snapshot.revision,
            "ui": {
                "language": state.snapshot.language.setting(),
                "theme": state.snapshot.theme.setting(),
                "osdEnabled": state.snapshot.osd_enabled,
                "osdSound": state.snapshot.osd_sound,
                "osdPosition": state.snapshot.osd_position.setting(),
                "osdScreen": state.snapshot.osd_monitor.setting(),
                "autoUpdates": state.snapshot.check_updates,
                "trayAutostart": state.snapshot.tray_autostart,
                "fnSAction": state.snapshot.fn_s.code(),
                "vendorKeyAction": state.snapshot.mi_key.code(),
                "refreshCycleRates": state.snapshot.refresh_cycle.values(),
                "traySections": state.snapshot.tray_sections.ids().collect::<Vec<_>>(),
                "batteryIntervalMs": state.snapshot.battery_interval_ms,
                "design": if state.snapshot.classic_design { "classic" } else { "fluent" },
                "trayPresets": crate::presets::encode(&state.presets)?,
            },
            "presetCatalog": CatalogDto((*state.catalog).clone()),
            "activePresets": state.active_presets.as_ref(),
        });
        bounded(send(writer, reply)).await?;
        if state.save_failed {
            let mut failed = self.frame(0, false);
            failed["error"] = json!("save-failed");
            bounded(send(writer, failed)).await?;
        }
        bounded(writer.flush()).await
    }

    fn frame(&self, id: u64, ok: bool) -> Value {
        json!({
            "protocol": 1, "version": self.identity.version, "build": self.identity.build, "id": id, "ok": ok
        })
    }
}

#[derive(Deserialize)]
struct Request {
    protocol: u8,
    #[serde(flatten, deserialize_with = "wire_identity")]
    identity: BuildIdentity,
    op: String,
    id: u64,
    key: Option<String>,
    value: Option<String>,
    revision: Option<u64>,
    presets: Option<Value>,
}

fn wire_identity<'de, D: serde::Deserializer<'de>>(data: D) -> Result<BuildIdentity, D::Error> {
    WireIdentity::deserialize(data).map(BuildIdentity::from)
}

impl Request {
    fn command(&self) -> Option<Mutation> {
        if self.id == 0 {
            return None;
        }
        match self.op.as_str() {
            "savePresets" => Some(Mutation::SavePresets {
                revision: self.revision?,
                presets: crate::presets::decode(self.presets.as_ref()?).ok()?,
            }),
            "resetPresets" => Some(Mutation::ResetPresets {
                revision: self.revision?,
            }),
            "resetPreferences" => Some(Mutation::ResetPreferences {
                revision: self.revision?,
            }),
            _ => self.allowed_change().map(Mutation::Setting),
        }
    }

    fn allowed_change(&self) -> Option<PreferenceChange> {
        if self.op != "update" || self.id == 0 {
            return None;
        }
        PreferenceChange::from_setting(self.key.as_deref()?, self.value.as_deref()?)
    }
}

#[cfg(test)]
mod tests {
    use koba_domain::preferences::{LanguagePreference, PreferenceChange};

    use super::Request;

    #[test]
    fn refuses_whole_document_replacements_and_unsupported_commands() {
        let frame = r#"{"protocol":1,"version":"1.2.11","build":"gfixture","id":1,"op":"update","key":"language","value":"ru"}"#;
        let allowed: Request = serde_json::from_str(frame).unwrap();
        assert_eq!(
            allowed.allowed_change(),
            Some(PreferenceChange::Language(LanguagePreference::Russian))
        );
        for invalid in [
            frame.replace("language", "trayPresets"),
            frame.replace("language", "homeAssistant"),
            frame.replace("update", "reset"),
            frame.replace("\"id\":1", "\"id\":0"),
        ] {
            let request: Request = serde_json::from_str(&invalid).unwrap();
            assert_eq!(request.allowed_change(), None);
        }
    }
}
