use std::{
    collections::HashMap,
    net::Ipv4Addr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Extension, Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use koba_domain::controls::Outcome;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::timeout;

use super::{
    config,
    gateway::{Caller, Gateway, Peer},
    projection,
};

const PROTOCOL: &str = "2025-11-25";
const SESSION: &str = "mcp-session-id";
const SESSION_IDLE: Duration = Duration::from_secs(60 * 60);
const MAX_SESSIONS: usize = 64;

#[derive(Clone)]
struct Server {
    gateway: Gateway,
    sessions: Arc<Mutex<HashMap<String, Session>>>,
}

struct Session {
    digest: String,
    last_seen: Instant,
}

impl Server {
    fn open(&self, digest: &str) -> Option<String> {
        let mut sessions = self.sessions.lock().ok()?;
        sessions.retain(|_, session| session.last_seen.elapsed() < SESSION_IDLE);
        if sessions.len() >= MAX_SESSIONS {
            return None;
        }
        let id = config::credential().ok()?;
        sessions.insert(
            id.clone(),
            Session {
                digest: digest.to_owned(),
                last_seen: Instant::now(),
            },
        );
        Some(id)
    }

    fn resume(&self, digest: &str, id: &str) -> bool {
        let Ok(mut sessions) = self.sessions.lock() else {
            return false;
        };
        let Some(session) = sessions.get_mut(id) else {
            return false;
        };
        if session.last_seen.elapsed() >= SESSION_IDLE
            || !config::equal_digest(&session.digest, digest)
        {
            return false;
        }
        session.last_seen = Instant::now();
        true
    }
}

pub fn router(gateway: Gateway) -> Router {
    Router::new()
        .route("/mcp", post(handle))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .with_state(Server {
            gateway,
            sessions: Default::default(),
        })
}

async fn handle(
    State(server): State<Server>,
    Extension(peer): Extension<Peer>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let response = request(&server, peer, &headers, &body).await;
    let mut response = response;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

async fn request(server: &Server, peer: Peer, headers: &HeaderMap, body: &[u8]) -> Response {
    let gateway = &server.gateway;
    if headers.contains_key(header::ORIGIN) || !valid_host(gateway, peer, headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(caller) = caller(gateway, peer, headers) else {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer realm=\"Koba PC Manager\"")],
        )
            .into_response();
    };
    if headers.get_all(header::CONTENT_TYPE).iter().count() != 1
        || headers.contains_key(header::CONTENT_ENCODING)
        || !headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(json_type)
    {
        return StatusCode::UNSUPPORTED_MEDIA_TYPE.into_response();
    }
    let accepts = |kind| {
        headers
            .get_all(header::ACCEPT)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .any(|value| accepts_type(value, kind))
    };
    if !accepts("application/json") || !accepts("text/event-stream") {
        return StatusCode::NOT_ACCEPTABLE.into_response();
    }
    let rpc: Rpc = match serde_json::from_slice(body) {
        Ok(rpc) => rpc,
        Err(_) => {
            return Json(error(Value::Null, -32700, "Invalid JSON-RPC request")).into_response();
        }
    };
    let versions = headers.get_all("mcp-protocol-version");
    let count = versions.iter().count();
    if (count == 0 && rpc.method != "initialize")
        || (count != 0
            && (count != 1
                || headers
                    .get("mcp-protocol-version")
                    .and_then(|value| value.to_str().ok())
                    != Some(PROTOCOL)))
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let mut session = None;
    let mut issue_session = None;
    if let Caller::Mcp { digest, .. } = &caller {
        if rpc.method == "initialize" {
            if headers.contains_key(SESSION) {
                return StatusCode::BAD_REQUEST.into_response();
            }
            issue_session = Some(digest.clone());
        } else {
            let Some(id) = headers
                .get(SESSION)
                .and_then(|value| value.to_str().ok())
                .filter(|id| id.len() <= 128 && headers.get_all(SESSION).iter().count() == 1)
            else {
                return StatusCode::BAD_REQUEST.into_response();
            };
            if !server.resume(digest, id) {
                return StatusCode::NOT_FOUND.into_response();
            }
            session = Some(id.to_owned());
        }
    } else if headers.contains_key(SESSION) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(result) = dispatch(gateway, caller, session, rpc).await else {
        return StatusCode::FORBIDDEN.into_response();
    };
    match result {
        Some(result) if result.get("result").is_some() && issue_session.is_some() => {
            let Some(id) = issue_session.and_then(|digest| server.open(&digest)) else {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            };
            ([(SESSION, id)], Json(result)).into_response()
        }
        Some(result) => Json(result).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

fn valid_host(gateway: &Gateway, peer: Peer, headers: &HeaderMap) -> bool {
    if headers.get_all(header::HOST).iter().count() != 1 {
        return false;
    }
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let config = gateway.settings.borrow();
    let port = config.mcp.port;
    if !gateway.mcp_origin(peer, port, config.mcp.lan) {
        return false;
    }
    if host.eq_ignore_ascii_case(&format!("localhost:{port}")) {
        return peer.remote.ip().is_loopback() && peer.local.ip().is_loopback();
    }
    let Some((ip, source_port)) = host.rsplit_once(':') else {
        return false;
    };
    let Ok(ip) = ip.parse::<Ipv4Addr>() else {
        return false;
    };
    source_port.parse::<u16>() == Ok(port) && peer.local.ip() == ip
}

fn caller(gateway: &Gateway, peer: Peer, headers: &HeaderMap) -> Option<Caller> {
    let count = headers.get_all(header::AUTHORIZATION).iter().count();
    let caller = if count == 0 {
        Caller::Anonymous(peer)
    } else if count == 1 {
        let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
        let (scheme, token) = value.split_once(' ')?;
        if !scheme.eq_ignore_ascii_case("Bearer") {
            return None;
        }
        Caller::Mcp {
            digest: config::token_digest(token)?,
            peer,
        }
    } else {
        return None;
    };
    gateway.grant(&caller)?;
    Some(caller)
}

fn json_type(header: &str) -> bool {
    let mut parts = header.split(';').map(str::trim);
    parts
        .next()
        .is_some_and(|kind| kind.eq_ignore_ascii_case("application/json"))
        && parts
            .next()
            .is_none_or(|encoding| encoding.eq_ignore_ascii_case("charset=utf-8"))
        && parts.next().is_none()
}

fn accepts_type(header: &str, expected: &str) -> bool {
    let mut parts = header.split(';').map(str::trim);
    parts
        .next()
        .is_some_and(|value| value.eq_ignore_ascii_case(expected))
        && parts.next().is_none_or(|quality| {
            quality
                .strip_prefix("q=")
                .and_then(|value| value.parse::<f32>().ok())
                .is_some_and(|value| value > 0.0 && value <= 1.0)
        })
        && parts.next().is_none()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rpc {
    jsonrpc: String,
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

async fn dispatch(
    gateway: &Gateway,
    caller: Caller,
    session: Option<String>,
    rpc: Rpc,
) -> Result<Option<Value>, ()> {
    let policy = gateway.grant(&caller).ok_or(())?;
    let id = rpc.id.clone().unwrap_or(Value::Null);
    if rpc.jsonrpc != "2.0"
        || rpc.method.is_empty()
        || rpc.method.len() > 128
        || rpc.id.as_ref().is_some_and(|id| !rpc_id(id))
        || (!rpc.params.is_null() && !rpc.params.is_object())
    {
        return Ok(Some(error(id, -32600, "Invalid Request")));
    }
    if rpc.id.is_none() {
        return Ok(None);
    }
    let payload = match rpc.method.as_str() {
        "initialize" => {
            if !initialize_valid(&rpc.params) {
                return Ok(Some(error(id, -32602, "Invalid params")));
            }
            response(
                id,
                json!({
                    "protocolVersion": PROTOCOL,
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "koba-pc-manager", "version": gateway.build.version},
                }),
            )
        }
        "ping" => response(id, json!({})),
        "tools/list" => {
            let view = gateway.view(policy);
            let tools: Vec<_> = TOOLS
                .iter()
                .filter(|tool| tool.allowed(&view, policy.read))
                .map(Tool::schema)
                .collect();
            response(id, json!({"tools": tools}))
        }
        "tools/call" => invoke(gateway, caller, session, id, rpc.params).await?,
        _ => error(id, -32601, "Method not found"),
    };
    Ok(Some(payload))
}

async fn invoke(
    gateway: &Gateway,
    caller: Caller,
    session: Option<String>,
    id: Value,
    params: Value,
) -> Result<Value, ()> {
    let policy = gateway.grant(&caller).ok_or(())?;
    let name = params.get("name").and_then(Value::as_str);
    let Some(tool) = TOOLS.iter().find(|tool| Some(tool.name) == name) else {
        return Ok(error(id, -32602, "Invalid tool"));
    };
    let view = gateway.view(policy);
    if !tool.allowed(&view, policy.read) {
        return Ok(result(id, json!({"status": "denied"}), false));
    }
    let default = json!({});
    let args = params.get("arguments").unwrap_or(&default);
    if tool.name == "koba_pc_status" {
        if !args.as_object().is_some_and(|values| values.is_empty()) {
            return Ok(error(id, -32602, "Invalid params"));
        }
        return Ok(result(id, view, true));
    }
    let Some(command) = projection::command(tool.action, args) else {
        return Ok(error(id, -32602, "Invalid params"));
    };
    let outcome = timeout(
        Duration::from_secs(10),
        gateway.control(caller, session, id.to_string(), command),
    )
    .await
    .unwrap_or(Outcome::Unknown);
    Ok(result(
        id,
        json!({"status": projection::outcome(outcome)}),
        matches!(outcome, Outcome::Accepted | Outcome::Confirmed),
    ))
}

fn rpc_id(value: &Value) -> bool {
    value.as_str().is_some_and(|value| value.len() <= 128)
        || value
            .as_i64()
            .is_some_and(|id| id.unsigned_abs() <= 9_007_199_254_740_991)
}

fn initialize_valid(params: &Value) -> bool {
    let bounded = |value: &Value| {
        value
            .as_str()
            .is_some_and(|value| !value.is_empty() && value.len() <= 128)
    };
    params.is_object()
        && bounded(&params["protocolVersion"])
        && bounded(&params["clientInfo"]["name"])
        && bounded(&params["clientInfo"]["version"])
        && params["capabilities"].is_object()
}

fn response(id: Value, payload: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": payload})
}

fn error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn result(id: Value, data: Value, success: bool) -> Value {
    response(
        id,
        json!({
            "content": [{"type": "text", "text": data.to_string()}],
            "structuredContent": data, "isError": !success,
        }),
    )
}

struct Tool {
    name: &'static str,
    action: &'static str,
    capability: &'static str,
    description: &'static str,
    property: &'static str,
}

impl Tool {
    fn allowed(&self, view: &Value, read: bool) -> bool {
        if self.capability.is_empty() {
            read
        } else {
            view["capabilities"][self.capability] == true
        }
    }

    fn schema(&self) -> Value {
        let kind = match self.property {
            "percent" => Some(json!({"type": "integer", "minimum": 0, "maximum": 100})),
            "muted" => Some(json!({"type": "boolean"})),
            "profile" => {
                Some(json!({"type": "string", "enum": ["balanced", "quiet", "performance"]}))
            }
            "id" => Some(json!({"type": "string", "minLength": 38, "maxLength": 38})),
            _ => None,
        };
        let input = match kind {
            Some(kind) => {
                json!({"type": "object", "properties": {(self.property): kind}, "required": [self.property], "additionalProperties": false})
            }
            None => json!({"type": "object", "properties": {}, "additionalProperties": false}),
        };
        json!({
            "name": self.name, "description": self.description, "inputSchema": input,
            "annotations": {"readOnlyHint": self.action.is_empty(), "destructiveHint": self.capability == "shutdown",
                "idempotentHint": self.action.ends_with(".set"), "openWorldHint": false},
        })
    }
}

const TOOLS: [Tool; 12] = [
    Tool {
        name: "koba_pc_status",
        action: "",
        capability: "",
        description: "Read device state and available controls.",
        property: "",
    },
    Tool {
        name: "koba_pc_set_brightness",
        action: "brightness.set",
        capability: "brightness",
        description: "Set internal display brightness.",
        property: "percent",
    },
    Tool {
        name: "koba_pc_set_volume",
        action: "volume.set",
        capability: "volume",
        description: "Set playback volume.",
        property: "percent",
    },
    Tool {
        name: "koba_pc_set_mute",
        action: "volume.mute",
        capability: "mute",
        description: "Mute or unmute audio output.",
        property: "muted",
    },
    Tool {
        name: "koba_pc_media_play",
        action: "media.play",
        capability: "media_play",
        description: "Start media playback.",
        property: "",
    },
    Tool {
        name: "koba_pc_media_pause",
        action: "media.pause",
        capability: "media_pause",
        description: "Pause media playback.",
        property: "",
    },
    Tool {
        name: "koba_pc_media_next",
        action: "media.next",
        capability: "media_next",
        description: "Play the next track.",
        property: "",
    },
    Tool {
        name: "koba_pc_media_previous",
        action: "media.previous",
        capability: "media_previous",
        description: "Play the previous track.",
        property: "",
    },
    Tool {
        name: "koba_pc_set_firmware_profile",
        action: "firmware_profile.set",
        capability: "firmware_profile",
        description: "Select a firmware performance mode.",
        property: "profile",
    },
    Tool {
        name: "koba_pc_set_power_scheme",
        action: "power_scheme.set",
        capability: "power_scheme",
        description: "Select a Windows power scheme by ID.",
        property: "id",
    },
    Tool {
        name: "koba_pc_lock",
        action: "session.lock",
        capability: "lock",
        description: "Lock the active Windows session.",
        property: "",
    },
    Tool {
        name: "koba_pc_shutdown",
        action: "system.shutdown",
        capability: "shutdown",
        description: "Request an orderly shutdown.",
        property: "",
    },
];
