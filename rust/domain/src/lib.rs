//! Device observations and component compatibility independent of UI and transport.

pub mod controls;
pub mod device_profile;
pub mod firmware;
pub mod integrations;
pub mod nfc;
pub mod preferences;
pub mod presets;
pub mod shortcuts;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BuildIdentity {
    pub version: String,
    pub build: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuntimeHealth {
    Ready,
    SessionUnavailable,
    CoreUnavailable,
    VersionMismatch,
}

pub fn connection_health(
    expected: &BuildIdentity,
    session: Option<&BuildIdentity>,
    core: Option<&BuildIdentity>,
) -> RuntimeHealth {
    match (session, core) {
        (None, _) => RuntimeHealth::SessionUnavailable,
        (Some(session), _) if session != expected => RuntimeHealth::VersionMismatch,
        (Some(_), None) => RuntimeHealth::CoreUnavailable,
        (Some(_), Some(core)) if core == expected => RuntimeHealth::Ready,
        _ => RuntimeHealth::VersionMismatch,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Observation<T> {
    NotImplemented,
    Unsupported,
    Unverified,
    Denied,
    Unavailable,
    Failed,
    Unconfirmed,
    OutcomeUnknown,
    Ready(T),
}

impl<T> Observation<T> {
    pub fn from_value(value: Option<T>) -> Self {
        match value {
            Some(value) => Self::Ready(value),
            None => Self::Unavailable,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChargeLimit {
    Protection80,
    Full,
}

impl ChargeLimit {
    pub const fn percent(self) -> u8 {
        match self {
            Self::Protection80 => 80,
            Self::Full => 100,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PerformanceProfile {
    Balanced,
    Quiet,
    Performance,
    FullSpeed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BatteryTelemetry {
    pub online: Option<bool>,
    pub charging: Option<bool>,
    pub discharging: Option<bool>,
    pub percent: Option<u8>,
    pub remaining_wh: Option<f64>,
    pub full_wh: Option<f64>,
    pub design_wh: Option<f64>,
    pub voltage: Option<f64>,
    pub rate_w: Option<f64>,
}

impl BatteryTelemetry {
    pub fn wear_percent(&self) -> Option<f64> {
        let (full, design) = self.full_wh.zip(self.design_wh)?;
        (full.is_finite() && full > 0.0 && design.is_finite() && design > 0.0)
            .then(|| ((1.0 - full / design) * 100.0).clamp(0.0, 100.0))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeviceSnapshot {
    pub revision: u64,
    pub profile: Option<std::sync::Arc<device_profile::DeviceProfile>>,
    pub telemetry: Observation<BatteryTelemetry>,
    pub charge_limit: Observation<ChargeLimit>,
    pub performance: Observation<PerformanceProfile>,
    pub microphone_muted: Observation<bool>,
    pub internal_display_hz: Observation<u16>,
    pub display_modes: Vec<u16>,
    pub monitors: Vec<u8>,
    pub energy_saver: Observation<bool>,
    pub vendor_input: shortcuts::InputState,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RefreshResult {
    Completed,
    Failed,
    TimedOut,
}
