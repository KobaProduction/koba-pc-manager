use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use koba_domain::integrations::{
    Change, HOME_ASSISTANT_PORT, IntegrationSettings, MAX_MCP_TOKENS, MCP_PORT, McpConnection,
    Permissions,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io;

#[derive(Clone)]
pub struct Settings {
    pub home_assistant: Listener,
    pub mcp: Listener,
}

#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Listener {
    pub enabled: bool,
    pub port: u16,
    pub read: bool,
    pub control: bool,
    pub allow_lock: bool,
    pub allow_shutdown: bool,
    pub device_permissions: Option<u8>,
    pub lan: bool,
    pub anonymous: bool,
    pub token_digest: String,
    pub certificate: String,
    pub private_key: String,
    pub tokens: Vec<Token>,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Token {
    pub id: String,
    pub name: String,
    digest: String,
    read: bool,
    control: bool,
    allow_lock: bool,
    allow_shutdown: bool,
    #[serde(default)]
    device_permissions: Option<u8>,
}

impl Settings {
    pub fn from_document(document: &Value) -> Self {
        let ui = &document["ui"];
        let mut home_assistant = read_listener(&ui["homeAssistant"], default_home_assistant());
        home_assistant.lan = false;
        home_assistant.anonymous = false;
        home_assistant.tokens.clear();
        if !valid_digest(&home_assistant.token_digest) {
            home_assistant.token_digest.clear();
        }
        let mut mcp = read_listener(
            &ui["mcp"],
            Listener {
                port: MCP_PORT,
                read: true,
                ..Default::default()
            },
        );
        if valid_digest(&mcp.token_digest) && mcp.tokens.is_empty() {
            let digest = std::mem::take(&mut mcp.token_digest);
            let connection = McpConnection {
                id: "legacy".into(),
                name: "Legacy connection".into(),
                permissions: Permissions {
                    lock: mcp.control && mcp.allow_lock,
                    shutdown: mcp.control && mcp.allow_shutdown,
                    ..mcp.permissions()
                },
            };
            mcp.tokens.push(Token::new(connection, digest));
        }
        mcp.token_digest.clear();
        if mcp.lan {
            mcp.anonymous = false;
        }
        if home_assistant.enabled && mcp.enabled && home_assistant.port == mcp.port {
            mcp.enabled = false;
        }
        Self {
            home_assistant,
            mcp,
        }
    }

    pub fn public(&self) -> IntegrationSettings {
        IntegrationSettings {
            home_assistant_enabled: self.home_assistant.enabled,
            home_assistant_port: self.home_assistant.port,
            home_assistant_permissions: self.home_assistant.permissions(),
            mcp_enabled: self.mcp.enabled,
            mcp_port: self.mcp.port,
            mcp_lan: self.mcp.lan,
            mcp_anonymous: self.mcp.anonymous,
            mcp_connections: self.mcp.tokens.iter().map(Token::public).collect(),
        }
    }

    pub fn apply(&mut self, change: Change) -> Result<Option<String>, &'static str> {
        let mut issued = None;
        match change {
            Change::EnableHomeAssistant(enabled) => {
                if enabled && self.home_assistant.token_digest.is_empty() {
                    let secret = credential().map_err(|_| "random-source-unavailable")?;
                    self.home_assistant.token_digest =
                        token_digest(&secret).ok_or("random-source-unavailable")?;
                }
                self.home_assistant.enabled = enabled;
            }
            Change::HomeAssistantPort(port) => self.home_assistant.port = valid_port(port)?,
            Change::HomeAssistantPermissions(permissions)
                if permissions.valid() && permissions.read =>
            {
                self.home_assistant.set_permissions(permissions);
            }
            Change::EnableMcp(enabled) => self.mcp.enabled = enabled,
            Change::McpPort(port) => self.mcp.port = valid_port(port)?,
            Change::McpLan(enabled) => self.mcp.lan = enabled,
            Change::McpAnonymous(enabled) => {
                self.mcp.anonymous = enabled;
                if enabled {
                    self.mcp.lan = false;
                }
            }
            Change::CreateMcpConnection(name) => issued = Some(self.create_token(name)?),
            Change::EditMcpConnection(connection)
                if connection.permissions.valid() && valid_name(&connection.name) =>
            {
                let entry = self
                    .mcp
                    .tokens
                    .iter_mut()
                    .find(|token| token.id == connection.id)
                    .ok_or("missing-connection")?;
                *entry = Token::new(connection, entry.digest.clone());
            }
            Change::RotateMcpConnection(id) => {
                let entry = self
                    .mcp
                    .tokens
                    .iter_mut()
                    .find(|token| token.id == id)
                    .ok_or("missing-connection")?;
                let credential = credential().map_err(|_| "random-source-unavailable")?;
                let digest = token_digest(&credential).ok_or("random-source-unavailable")?;
                entry.digest = digest;
                issued = Some(credential);
            }
            Change::DeleteMcpConnection(id) => {
                let previous = self.mcp.tokens.len();
                self.mcp.tokens.retain(|entry| entry.id != id);
                if self.mcp.tokens.len() == previous {
                    return Err("missing-connection");
                }
            }
            _ => return Err("invalid-settings"),
        }
        if self.mcp.lan && self.mcp.anonymous {
            return Err("anonymous-requires-local");
        }
        if self.home_assistant.enabled
            && self.mcp.enabled
            && self.home_assistant.port == self.mcp.port
        {
            return Err("shared-port");
        }
        Ok(issued)
    }

    pub fn document(&self, document: &mut Value) {
        document["ui"]["homeAssistant"] = legacy_fields(&self.home_assistant, true);
        document["ui"]["mcp"] = legacy_fields(&self.mcp, false);
    }

    fn create_token(&mut self, name: String) -> Result<String, &'static str> {
        if !valid_name(&name) || self.mcp.tokens.len() >= MAX_MCP_TOKENS {
            return Err("invalid-connection");
        }
        let mut id = [0; 16];
        getrandom::fill(&mut id).map_err(|_| "random-source-unavailable")?;
        let id: String = id.iter().map(|byte| format!("{byte:02x}")).collect();
        let value = credential().map_err(|_| "random-source-unavailable")?;
        self.mcp.tokens.push(Token::new(
            McpConnection {
                id,
                name,
                permissions: Permissions::DEFAULT_CONNECTION,
            },
            token_digest(&value).ok_or("invalid-connection")?,
        ));
        Ok(value)
    }
}

fn legacy_fields(listener: &Listener, home_assistant: bool) -> Value {
    let mut value = json!(listener);
    if let Some(fields) = value.as_object_mut() {
        if home_assistant {
            fields.remove("anonymous");
            fields.remove("tokens");
        }
        if listener.device_permissions.is_none() {
            fields.remove("device_permissions");
        }
    }
    if let Some(tokens) = value.get_mut("tokens").and_then(Value::as_array_mut) {
        for token in tokens {
            if token["device_permissions"].is_null()
                && let Some(fields) = token.as_object_mut()
            {
                fields.remove("device_permissions");
            }
        }
    }
    value
}

impl Listener {
    pub fn permissions(&self) -> Permissions {
        permissions(
            self.read,
            self.control,
            self.allow_lock,
            self.allow_shutdown,
            self.device_permissions,
        )
    }

    fn set_permissions(&mut self, permissions: Permissions) {
        self.read = permissions.read;
        self.control = permissions.devices != 0;
        self.allow_lock = permissions.lock;
        self.allow_shutdown = permissions.shutdown;
        self.device_permissions = Some(permissions.devices);
    }

    pub fn accesses(&self, digest: &str) -> Option<Permissions> {
        if !self.enabled {
            return None;
        }
        self.tokens
            .iter()
            .find(|token| equal_digest(&token.digest, digest))
            .map(Token::permissions)
    }
}

impl Token {
    fn new(connection: McpConnection, digest: String) -> Self {
        Self {
            id: connection.id,
            name: connection.name,
            digest,
            read: connection.permissions.read,
            control: connection.permissions.devices != 0,
            allow_lock: connection.permissions.lock,
            allow_shutdown: connection.permissions.shutdown,
            device_permissions: Some(connection.permissions.devices),
        }
    }

    fn permissions(&self) -> Permissions {
        permissions(
            self.read,
            self.control,
            self.allow_lock,
            self.allow_shutdown,
            self.device_permissions,
        )
    }

    fn public(&self) -> McpConnection {
        McpConnection {
            id: self.id.clone(),
            name: self.name.clone(),
            permissions: self.permissions(),
        }
    }
}

fn permissions(
    read: bool,
    control: bool,
    lock: bool,
    shutdown: bool,
    devices: Option<u8>,
) -> Permissions {
    Permissions {
        read,
        lock,
        shutdown,
        devices: devices
            .filter(|value| *value <= Permissions::ALL_DEVICES)
            .unwrap_or(if control {
                Permissions::LEGACY_DEVICES
            } else {
                0
            }),
    }
}

fn read_listener(value: &Value, mut default: Listener) -> Listener {
    let Some(value) = value.as_object() else {
        return default;
    };
    for (field, value) in value {
        let mut fields = serde_json::to_value(&default).unwrap_or_else(|_| json!({}));
        fields[field] = value.clone();
        if let Ok(updated) = serde_json::from_value(fields) {
            default = updated;
        }
    }
    if default.port < 1024 {
        default.enabled = false;
        default.port = MCP_PORT;
    }
    default.tokens.retain(|entry| {
        valid_name(&entry.name)
            && valid_digest(&entry.digest)
            && (entry.id == "legacy"
                || entry.id.len() == 32 && entry.id.bytes().all(|byte| byte.is_ascii_hexdigit()))
            && entry
                .device_permissions
                .is_none_or(|value| value <= Permissions::ALL_DEVICES)
    });
    default.tokens.truncate(MAX_MCP_TOKENS);
    default
}

fn default_home_assistant() -> Listener {
    Listener {
        port: HOME_ASSISTANT_PORT,
        read: true,
        control: true,
        allow_lock: true,
        ..Default::default()
    }
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
}

fn valid_port(port: u16) -> Result<u16, &'static str> {
    (port >= 1024).then_some(port).ok_or("invalid-port")
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

pub fn equal_digest(expected: &str, observed: &str) -> bool {
    valid_digest(expected)
        && valid_digest(observed)
        && expected
            .bytes()
            .zip(observed.bytes())
            .fold(0, |diff, (a, b)| diff | (a ^ b))
            == 0
}

pub fn token_digest(token: &str) -> Option<String> {
    if !(32..=128).contains(&token.len())
        || !token.bytes().all(|byte| (b'!'..=b'~').contains(&byte))
    {
        return None;
    }
    Some(format!("{:x}", Sha256::digest(token)))
}

pub fn credential() -> io::Result<String> {
    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(io::Error::other)?;
    Ok(URL_SAFE_NO_PAD.encode(random))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_token_keeps_existing_permissions_and_invalidates_only_that_token() {
        let mut settings = Settings::from_document(&json!({"ui": {}}));
        settings.apply(Change::EnableMcp(true)).unwrap();
        let previous = settings
            .apply(Change::CreateMcpConnection("Client".into()))
            .unwrap()
            .unwrap();
        let other = settings
            .apply(Change::CreateMcpConnection("Other client".into()))
            .unwrap()
            .unwrap();
        let connection = settings.public().mcp_connections[0].clone();
        let replacement = settings
            .apply(Change::RotateMcpConnection(connection.id.clone()))
            .unwrap()
            .unwrap();
        assert_eq!(settings.public().mcp_connections[0], connection);
        assert_eq!(
            settings.mcp.accesses(&token_digest(&previous).unwrap()),
            None
        );
        assert_eq!(
            settings.mcp.accesses(&token_digest(&replacement).unwrap()),
            Some(connection.permissions)
        );
        assert!(
            settings
                .mcp
                .accesses(&token_digest(&other).unwrap())
                .is_some()
        );
    }

    #[test]
    fn enabling_anonymous_mcp_closes_lan_access_and_keeps_stored_tokens() {
        let mut settings = Settings::from_document(&json!({"ui": {}}));
        settings
            .apply(Change::CreateMcpConnection("Client".into()))
            .unwrap();
        settings.apply(Change::McpLan(true)).unwrap();
        settings.apply(Change::McpAnonymous(true)).unwrap();
        assert!(settings.mcp.anonymous);
        assert!(!settings.mcp.lan);
        assert_eq!(settings.public().mcp_connections.len(), 1);
    }
}
