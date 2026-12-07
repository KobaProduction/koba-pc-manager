#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LanguagePreference {
    #[default]
    System,
    English,
    Russian,
}

impl LanguagePreference {
    pub fn from_setting(value: &str) -> Option<Self> {
        match value {
            "system" => Some(Self::System),
            "en" => Some(Self::English),
            "ru" => Some(Self::Russian),
            _ => None,
        }
    }

    pub fn setting(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::English => "en",
            Self::Russian => "ru",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePreference {
    pub fn from_setting(value: &str) -> Option<Self> {
        match value {
            "system" => Some(Self::System),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    pub fn setting(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreferenceSnapshot {
    pub revision: u64,
    pub language: LanguagePreference,
    pub theme: ThemePreference,
    pub osd_enabled: bool,
    pub osd_sound: bool,
    pub osd_position: OsdPosition,
    pub osd_monitor: OsdMonitor,
    pub check_updates: bool,
    pub tray_autostart: bool,
    pub fn_s: Binding,
    pub mi_key: Binding,
    pub refresh_cycle: RefreshCycle,
    pub tray_sections: TraySections,
    pub battery_interval_ms: u16,
    pub classic_design: bool,
}

impl PreferenceSnapshot {
    pub fn contains(self, change: PreferenceChange) -> bool {
        match change {
            PreferenceChange::Language(value) => self.language == value,
            PreferenceChange::Theme(value) => self.theme == value,
            PreferenceChange::OsdEnabled(value) => self.osd_enabled == value,
            PreferenceChange::OsdSound(value) => self.osd_sound == value,
            PreferenceChange::OsdPosition(value) => self.osd_position == value,
            PreferenceChange::OsdMonitor(value) => self.osd_monitor == value,
            PreferenceChange::CheckUpdates(value) => self.check_updates == value,
            PreferenceChange::TrayAutostart(value) => self.tray_autostart == value,
            PreferenceChange::FnS(value) => self.fn_s == value,
            PreferenceChange::MiKey(value) => self.mi_key == value,
            PreferenceChange::RefreshCycle(value) => self.refresh_cycle == value,
            PreferenceChange::TraySections(value) => self.tray_sections == value,
            PreferenceChange::BatteryIntervalMs(value) => self.battery_interval_ms == value,
            PreferenceChange::ClassicDesign(value) => self.classic_design == value,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OsdMonitor(pub Option<u8>);

impl OsdMonitor {
    pub fn from_setting(value: &str) -> Option<Self> {
        if value == "auto" {
            return Some(Self(None));
        }
        let index = value.strip_prefix("windows-display-")?.parse::<u8>().ok()?;
        (index > 0).then_some(Self(Some(index)))
    }

    pub fn setting(self) -> String {
        self.0
            .map_or_else(|| "auto".into(), |index| format!("windows-display-{index}"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TraySections(u8);

impl TraySections {
    pub const IDS: [&str; 6] = [
        "performance",
        "refresh",
        "battery",
        "batteryPower",
        "microphone",
        "connection",
    ];

    pub fn from_ids(ids: &[impl AsRef<str>]) -> Option<Self> {
        let mut sections = Self(0);
        for id in ids {
            let index = Self::IDS.iter().position(|choice| *choice == id.as_ref())?;
            if sections.has(index) {
                return None;
            }
            sections = sections.with(index, true);
        }
        Some(sections)
    }

    pub fn ids(self) -> impl Iterator<Item = &'static str> {
        Self::IDS
            .into_iter()
            .enumerate()
            .filter_map(move |(index, id)| self.has(index).then_some(id))
    }

    pub fn has(self, index: usize) -> bool {
        self.0 & (1 << index) != 0
    }

    pub fn with(self, index: usize, active: bool) -> Self {
        let mask = 1 << index;
        if active {
            Self(self.0 | mask)
        } else {
            Self(self.0 & !mask)
        }
    }
}

impl Default for TraySections {
    fn default() -> Self {
        Self(0b11_1100)
    }
}

pub fn battery_interval(value: u16) -> Option<u16> {
    match value {
        5 => Some(5000),
        100 | 1000 | 5000 => Some(value),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OsdPosition {
    #[default]
    TopLeft,
    TopCenter,
    TopRight,
    CenterLeft,
    Center,
    CenterRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

impl OsdPosition {
    pub const ALL: [Self; 9] = [
        Self::TopLeft,
        Self::TopCenter,
        Self::TopRight,
        Self::CenterLeft,
        Self::Center,
        Self::CenterRight,
        Self::BottomLeft,
        Self::BottomCenter,
        Self::BottomRight,
    ];

    pub fn setting(self) -> &'static str {
        [
            "top-left",
            "top-center",
            "top-right",
            "center-left",
            "center",
            "center-right",
            "bottom-left",
            "bottom-center",
            "bottom-right",
        ][self as usize]
    }

    pub fn from_setting(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|position| position.setting() == value)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RefreshCycle {
    values: [u16; 32],
    count: usize,
}

impl RefreshCycle {
    pub fn from_values(values: &[u16]) -> Option<Self> {
        let mut cycle = Self::default();
        if values.len() > cycle.values.len()
            || values.iter().any(|value| !(2..=1000).contains(value))
        {
            return None;
        }
        cycle.count = values.len();
        cycle.values[..cycle.count].copy_from_slice(values);
        cycle.values[..cycle.count].sort_unstable();
        if cycle.values[..cycle.count]
            .windows(2)
            .any(|pair| pair[0] == pair[1])
        {
            return None;
        }
        Some(cycle)
    }

    pub fn values(&self) -> &[u16] {
        &self.values[..self.count]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreferenceChange {
    Language(LanguagePreference),
    Theme(ThemePreference),
    OsdEnabled(bool),
    OsdSound(bool),
    OsdPosition(OsdPosition),
    OsdMonitor(OsdMonitor),
    CheckUpdates(bool),
    TrayAutostart(bool),
    FnS(Binding),
    MiKey(Binding),
    RefreshCycle(RefreshCycle),
    TraySections(TraySections),
    BatteryIntervalMs(u16),
    ClassicDesign(bool),
}

impl PreferenceChange {
    pub fn from_setting(key: &str, value: &str) -> Option<Self> {
        match key {
            "language" => LanguagePreference::from_setting(value).map(Self::Language),
            "theme" => ThemePreference::from_setting(value).map(Self::Theme),
            "osdEnabled" => parse_bool(value).map(Self::OsdEnabled),
            "osdSound" => parse_bool(value).map(Self::OsdSound),
            "osdPosition" => OsdPosition::from_setting(value).map(Self::OsdPosition),
            "osdScreen" => OsdMonitor::from_setting(value).map(Self::OsdMonitor),
            "autoUpdates" => parse_bool(value).map(Self::CheckUpdates),
            "trayAutostart" => parse_bool(value).map(Self::TrayAutostart),
            "fnSAction" => value
                .parse()
                .ok()
                .and_then(Binding::from_code)
                .map(Self::FnS),
            "vendorKeyAction" => value
                .parse()
                .ok()
                .and_then(Binding::from_code)
                .map(Self::MiKey),
            "traySections" => {
                let ids = if value.is_empty() {
                    Vec::new()
                } else {
                    value.split(',').collect()
                };
                TraySections::from_ids(&ids).map(Self::TraySections)
            }
            "batteryIntervalMs" => {
                battery_interval(value.parse().ok()?).map(Self::BatteryIntervalMs)
            }
            "design" => match value {
                "fluent" => Some(Self::ClassicDesign(false)),
                "classic" => Some(Self::ClassicDesign(true)),
                _ => None,
            },
            "refreshCycleRates" => {
                let rates = if value.is_empty() {
                    Vec::new()
                } else {
                    value
                        .split(',')
                        .map(str::parse::<u16>)
                        .collect::<Result<Vec<_>, _>>()
                        .ok()?
                };
                RefreshCycle::from_values(&rates).map(Self::RefreshCycle)
            }
            _ => None,
        }
    }

    pub fn setting(self) -> (&'static str, String) {
        match self {
            Self::Language(value) => ("language", value.setting().into()),
            Self::Theme(value) => ("theme", value.setting().into()),
            Self::OsdEnabled(value) => ("osdEnabled", value.to_string()),
            Self::OsdSound(value) => ("osdSound", value.to_string()),
            Self::OsdPosition(value) => ("osdPosition", value.setting().into()),
            Self::OsdMonitor(value) => ("osdScreen", value.setting()),
            Self::CheckUpdates(value) => ("autoUpdates", value.to_string()),
            Self::TrayAutostart(value) => ("trayAutostart", value.to_string()),
            Self::FnS(value) => ("fnSAction", value.code().to_string()),
            Self::MiKey(value) => ("vendorKeyAction", value.code().to_string()),
            Self::RefreshCycle(value) => (
                "refreshCycleRates",
                value
                    .values()
                    .iter()
                    .map(u16::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            ),
            Self::TraySections(value) => {
                ("traySections", value.ids().collect::<Vec<_>>().join(","))
            }
            Self::BatteryIntervalMs(value) => ("batteryIntervalMs", value.to_string()),
            Self::ClassicDesign(value) => {
                ("design", if value { "classic" } else { "fluent" }.into())
            }
        }
    }
}
use crate::shortcuts::Binding;

fn parse_bool(value: &str) -> Option<bool> {
    match value {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}
