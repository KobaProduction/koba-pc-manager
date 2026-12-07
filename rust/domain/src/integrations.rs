use crate::controls::{Control, FirmwareCommand};

pub const HOME_ASSISTANT_PORT: u16 = 9171;
pub const MCP_PORT: u16 = 9172;
pub const MAX_MCP_TOKENS: usize = 32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Permissions {
    pub read: bool,
    pub lock: bool,
    pub shutdown: bool,
    pub devices: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevicePermission {
    Brightness,
    Volume,
    Playback,
    Performance,
    PowerScheme,
    ChargeLimit,
    EnergySaver,
}

impl DevicePermission {
    pub const ALL: [Self; 7] = [
        Self::Brightness,
        Self::Volume,
        Self::Playback,
        Self::Performance,
        Self::PowerScheme,
        Self::ChargeLimit,
        Self::EnergySaver,
    ];

    fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

impl Permissions {
    pub const LEGACY_DEVICES: u8 = 31;
    pub const ALL_DEVICES: u8 = 127;
    pub const DEFAULT_CONNECTION: Self = Self {
        read: true,
        lock: true,
        shutdown: false,
        devices: Self::LEGACY_DEVICES,
    };

    pub fn device(self, permission: DevicePermission) -> bool {
        self.devices & permission.bit() != 0
    }

    pub fn set_device(&mut self, permission: DevicePermission, enabled: bool) {
        if enabled {
            self.devices |= permission.bit();
        } else {
            self.devices &= !permission.bit();
        }
    }

    pub fn grants(self, command: &Control) -> bool {
        match command {
            Control::Brightness(_) => self.device(DevicePermission::Brightness),
            Control::Volume(_) | Control::PlaybackMuted(_) => self.device(DevicePermission::Volume),
            Control::Media(_) => self.device(DevicePermission::Playback),
            Control::Firmware(FirmwareCommand::Performance(_)) => {
                self.device(DevicePermission::Performance)
            }
            Control::PowerScheme(_) => self.device(DevicePermission::PowerScheme),
            Control::Firmware(FirmwareCommand::ChargeLimit(_)) => {
                self.device(DevicePermission::ChargeLimit)
            }
            Control::EnergySaver(_) => self.device(DevicePermission::EnergySaver),
            Control::Lock => self.lock,
            Control::Shutdown => self.shutdown,
            _ => false,
        }
    }

    pub fn valid(self) -> bool {
        self.devices <= Self::ALL_DEVICES
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpConnection {
    pub id: String,
    pub name: String,
    pub permissions: Permissions,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntegrationSettings {
    pub home_assistant_enabled: bool,
    pub home_assistant_port: u16,
    pub home_assistant_permissions: Permissions,
    pub mcp_enabled: bool,
    pub mcp_port: u16,
    pub mcp_lan: bool,
    pub mcp_anonymous: bool,
    pub mcp_connections: Vec<McpConnection>,
}

impl Default for IntegrationSettings {
    fn default() -> Self {
        Self {
            home_assistant_enabled: false,
            home_assistant_port: HOME_ASSISTANT_PORT,
            home_assistant_permissions: Permissions::DEFAULT_CONNECTION,
            mcp_enabled: false,
            mcp_port: MCP_PORT,
            mcp_lan: false,
            mcp_anonymous: false,
            mcp_connections: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    EnableHomeAssistant(bool),
    HomeAssistantPort(u16),
    HomeAssistantPermissions(Permissions),
    EnableMcp(bool),
    McpPort(u16),
    McpLan(bool),
    McpAnonymous(bool),
    CreateMcpConnection(String),
    EditMcpConnection(McpConnection),
    RotateMcpConnection(String),
    DeleteMcpConnection(String),
}
