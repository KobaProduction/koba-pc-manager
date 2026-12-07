use std::{
    io,
    time::{Duration, Instant},
};

use axum::{
    Extension, Router,
    extract::{
        State, WebSocketUpgrade,
        ws::{CloseFrame, Message, WebSocket, close_code},
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
};
use koba_domain::controls::{Control, Outcome};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{task::JoinSet, time::timeout};

use super::{
    gateway::{Caller, Gateway, HomeAssistantAuthError, Peer},
    projection,
};

const MAX_FRAME: usize = 64 * 1024;
const AUTH_DEADLINE: Duration = Duration::from_secs(5);
const REQUEST_DEADLINE: Duration = Duration::from_secs(10);
const PRESET_DEADLINE: Duration = Duration::from_secs(45);

pub fn router(gateway: Gateway) -> Router {
    Router::new()
        .route("/redmibook/v1", get(controls))
        .route("/redmibook/v1/pair", get(pairing))
        .with_state(gateway)
}

async fn controls(
    State(gateway): State<Gateway>,
    Extension(peer): Extension<Peer>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    upgrade_connection(gateway, peer, headers, upgrade, false)
}

async fn pairing(
    State(gateway): State<Gateway>,
    Extension(peer): Extension<Peer>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    upgrade_connection(gateway, peer, headers, upgrade, true)
}

fn upgrade_connection(
    gateway: Gateway,
    peer: Peer,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
    pair: bool,
) -> Response {
    if headers.contains_key("Origin")
        || !gateway.settings.borrow().home_assistant.enabled
        || (pair && !gateway.gate.open())
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(slot) = gateway.connected.clone().try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    upgrade
        .max_frame_size(MAX_FRAME)
        .max_message_size(MAX_FRAME)
        .write_buffer_size(8 * 1024)
        .max_write_buffer_size(MAX_FRAME * 2)
        .on_upgrade(move |mut socket| async move {
            let _slot = slot;
            let result = if pair {
                pair_once(&mut socket, &gateway, peer).await
            } else {
                control_connection(&mut socket, &gateway, peer).await
            };
            if result.is_err() {
                let _ = timeout(
                    Duration::from_secs(1),
                    socket.send(Message::Close(Some(CloseFrame {
                        code: if pair {
                            close_code::POLICY
                        } else {
                            close_code::ERROR
                        },
                        reason: "Connection interrupted".into(),
                    }))),
                )
                .await;
            }
        })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairRequest {
    #[serde(rename = "type")]
    kind: String,
    protocol: u8,
    device_id: String,
    code: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthRequest {
    #[serde(rename = "type")]
    kind: String,
    protocol: u8,
    token: String,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Subscribe { id: String },
    Command { id: String, command: Command },
    Ping { id: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Command {
    action: String,
    parameters: Value,
}

async fn pair_once(socket: &mut WebSocket, gateway: &Gateway, peer: Peer) -> io::Result<()> {
    let pair: PairRequest = timeout(AUTH_DEADLINE, read(socket)).await??;
    if pair.kind != "pair"
        || pair.protocol != 1
        || (!pair.device_id.is_empty() && pair.device_id != gateway.device.id)
    {
        return Err(rejected());
    }
    let token = timeout(AUTH_DEADLINE, gateway.pair(&pair.code))
        .await?
        .ok_or_else(rejected)?;
    let mut reply = gateway.identity("pair_ok", peer);
    reply["token"] = json!(token);
    send(socket, reply).await
}

async fn control_connection(
    socket: &mut WebSocket,
    gateway: &Gateway,
    peer: Peer,
) -> io::Result<()> {
    let auth: AuthRequest = timeout(AUTH_DEADLINE, read(socket)).await??;
    if auth.kind != "auth" || auth.protocol != 1 {
        return Err(rejected());
    }
    let caller = match gateway.authenticate_home_assistant(&auth.token, peer) {
        Ok(caller) => caller,
        Err(HomeAssistantAuthError::InvalidCredential) => {
            return send(socket, json!({"type": "auth_error", "status": "denied"})).await;
        }
        Err(HomeAssistantAuthError::Unavailable) => return Err(rejected()),
    };
    send(socket, gateway.identity("auth_ok", peer)).await?;
    let Request::Subscribe { id } = timeout(AUTH_DEADLINE, read::<Request>(socket)).await?? else {
        return Err(rejected());
    };
    if !valid_id(&id) {
        return Err(rejected());
    }
    let mut stream = Stream::new(gateway, caller, peer.local.port());
    stream.publish(socket, Some(id)).await?;
    stream.follow(socket).await
}

struct Stream<'a> {
    gateway: &'a Gateway,
    caller: Caller,
    port: u16,
    revision: u64,
    last_frame: Option<Value>,
    period: Instant,
    requests: u8,
    command: JoinSet<Outcome>,
    in_flight: Option<(String, Control)>,
}

impl<'a> Stream<'a> {
    fn new(gateway: &'a Gateway, caller: Caller, port: u16) -> Self {
        Self {
            gateway,
            caller,
            port,
            revision: 0,
            last_frame: None,
            period: Instant::now(),
            requests: 0,
            command: JoinSet::new(),
            in_flight: None,
        }
    }

    async fn publish(&mut self, socket: &mut WebSocket, initial: Option<String>) -> io::Result<()> {
        if self.gateway.settings.borrow().home_assistant.port != self.port {
            return Err(rejected());
        }
        let access = self
            .gateway
            .grant(&self.caller)
            .filter(|grant| grant.read)
            .ok_or_else(rejected)?;
        let mut frame = self.gateway.home_assistant_view(access);
        frame["revision"] = Value::Null;
        if initial.is_none() && self.last_frame.as_ref() == Some(&frame) {
            return Ok(());
        }
        self.last_frame = Some(frame.clone());
        frame["revision"] = json!(self.revision);
        if let Some(id) = initial {
            frame["id"] = json!(id);
        }
        self.revision = self.revision.saturating_add(1).min(i64::MAX as u64);
        send(socket, frame).await
    }

    async fn follow(&mut self, socket: &mut WebSocket) -> io::Result<()> {
        let mut settings = self.gateway.settings.clone();
        let mut devices = self.gateway.devices.clone();
        let mut metrics = self.gateway.projected.clone();
        let mut preferences = self.gateway.preferences.clone();
        let mut nfc = self.gateway.nfc.clone();
        loop {
            tokio::select! {
                event = read::<Request>(socket) => self.receive(socket, event?).await?,
                result = self.command.join_next(), if !self.command.is_empty() => {
                    if let (Some(result), Some((id, _))) = (result, self.in_flight.take()) {
                        send_result(socket, &id, result.map_err(io::Error::other)?).await?;
                    }
                },
                update = settings.changed() => {
                    update.map_err(io::Error::other)?;
                    self.publish(socket, None).await?;
                },
                update = devices.changed() => {
                    update.map_err(io::Error::other)?;
                    self.publish(socket, None).await?;
                },
                update = metrics.changed() => {
                    update.map_err(io::Error::other)?;
                    self.publish(socket, None).await?;
                },
                update = preferences.changed() => {
                    update.map_err(io::Error::other)?;
                    self.publish(socket, None).await?;
                },
                update = async {
                    match &mut nfc {
                        Some(presence) => presence.changed().await,
                        None => std::future::pending().await,
                    }
                } => {
                    update.map_err(io::Error::other)?;
                    self.publish(socket, None).await?;
                },
            }
        }
    }

    async fn receive(&mut self, socket: &mut WebSocket, request: Request) -> io::Result<()> {
        if self.period.elapsed() >= Duration::from_secs(1) {
            self.period = Instant::now();
            self.requests = 0;
        }
        self.requests += 1;
        if self.requests > 10 {
            return Err(rejected());
        }
        match request {
            Request::Ping { id } if valid_id(&id) => {
                send(socket, json!({"type": "pong", "id": id})).await
            }
            Request::Subscribe { id } if valid_id(&id) => self.publish(socket, Some(id)).await,
            Request::Command { id, command } if valid_id(&id) => {
                let Some(control) =
                    projection::home_assistant_command(&command.action, &command.parameters)
                else {
                    return send_result(socket, &id, Outcome::Invalid).await;
                };
                if let Some((running_id, running_control)) = &self.in_flight {
                    if &id == running_id {
                        return if &control == running_control {
                            Ok(())
                        } else {
                            Err(rejected())
                        };
                    }
                    return send_result(socket, &id, Outcome::Busy).await;
                }
                let deadline = if command.action == "preset.apply" {
                    PRESET_DEADLINE
                } else {
                    REQUEST_DEADLINE
                };
                let gateway = self.gateway.clone();
                let caller = self.caller.clone();
                self.in_flight = Some((id.clone(), control.clone()));
                // Keep state and liveness frames flowing while native work finishes.
                self.command.spawn(async move {
                    timeout(deadline, gateway.control(caller, None, id, control))
                        .await
                        .unwrap_or(Outcome::Unknown)
                });
                Ok(())
            }
            _ => Err(rejected()),
        }
    }
}

async fn send_result(socket: &mut WebSocket, id: &str, outcome: Outcome) -> io::Result<()> {
    send(
        socket,
        json!({
            "type": "result", "id": id, "status": projection::outcome(outcome), "operation_id": id,
        }),
    )
    .await
}

async fn read<T: serde::de::DeserializeOwned>(socket: &mut WebSocket) -> io::Result<T> {
    loop {
        match socket.recv().await {
            Some(Ok(Message::Text(message))) if message.len() <= MAX_FRAME => {
                return serde_json::from_str(message.as_str()).map_err(io::Error::other);
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
            _ => return Err(rejected()),
        }
    }
}

async fn send(socket: &mut WebSocket, frame: Value) -> io::Result<()> {
    let formatted = serde_json::to_string(&frame).map_err(io::Error::other)?;
    if formatted.len() > MAX_FRAME {
        return Err(rejected());
    }
    timeout(
        Duration::from_secs(3),
        socket.send(Message::Text(formatted.into())),
    )
    .await?
    .map_err(io::Error::other)
}

pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn rejected() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "rejected Home Assistant connection",
    )
}
