use std::collections::BTreeSet;

use crate::{
    PerformanceProfile,
    controls::{Control, FirmwareCommand, Percent, RefreshRate},
};

pub const ICONS: [&str; 25] = [
    "balanced",
    "quiet",
    "turbo",
    "display",
    "battery-limit",
    "manager",
    "microphone-active",
    "microphone-muted",
    "battery",
    "plug",
    "power",
    "moon",
    "sun",
    "fan",
    "volume",
    "headphones",
    "keyboard",
    "wifi",
    "bluetooth",
    "lock",
    "gamepad",
    "video",
    "code",
    "briefcase",
    "coffee",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preset {
    pub id: String,
    pub title: String,
    pub visible: bool,
    pub buttons: Vec<Button>,
    pub default_title: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Button {
    pub id: String,
    pub title: String,
    pub icon: String,
    pub actions: Vec<Action>,
    pub default_title: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub kind: u8,
    pub value: String,
}

impl Action {
    pub fn control(&self) -> Option<Control> {
        let value = self.value.as_str();
        match (self.kind, value) {
            (0, "1") => Some(Control::Firmware(FirmwareCommand::Performance(
                PerformanceProfile::Balanced,
            ))),
            (0, "2") => Some(Control::Firmware(FirmwareCommand::Performance(
                PerformanceProfile::Quiet,
            ))),
            (0, "3") => Some(Control::Firmware(FirmwareCommand::Performance(
                PerformanceProfile::Performance,
            ))),
            (1, _) => RefreshRate::new(value.parse().ok()?).map(Control::DisplayRefresh),
            (2, _) if valid_scheme(value) => Some(Control::PowerScheme(value.into())),
            (3, "0") => Some(Control::EnergySaver(false)),
            (3, "1") => Some(Control::EnergySaver(true)),
            (4, _) => Percent::new(value.parse().ok()?).map(Control::Brightness),
            _ => None,
        }
    }

    fn new(kind: u8, value: impl ToString) -> Self {
        Self {
            kind,
            value: value.to_string(),
        }
    }
}

pub fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

pub fn valid_scheme(value: &str) -> bool {
    value.len() == 38 && value.starts_with('{') && value.ends_with('}')
}

pub fn valid(presets: &[Preset]) -> bool {
    if presets.len() > 16 {
        return false;
    }
    let mut ids = BTreeSet::new();
    presets.iter().all(|preset| {
        identifier(&preset.id)
            && ids.insert(preset.id.as_str())
            && title(&preset.title, preset.default_title)
            && (2..=8).contains(&preset.buttons.len())
            && valid_buttons(&preset.buttons)
    })
}

fn valid_buttons(buttons: &[Button]) -> bool {
    let mut ids = BTreeSet::new();
    buttons.iter().all(|button| {
        identifier(&button.id)
            && ids.insert(button.id.as_str())
            && title(&button.title, button.default_title)
            && ICONS.contains(&button.icon.as_str())
            && button.actions.len() <= 8
            && button
                .actions
                .iter()
                .all(|action| action.control().is_some())
    })
}

fn title(text: &str, default: u8) -> bool {
    !text.is_empty() && text.len() <= 256 && default <= 3
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Catalog {
    pub performance: bool,
    pub refresh_rates: Vec<u16>,
    pub power_schemes: Vec<(String, String)>,
    pub energy_saver: bool,
    pub brightness: bool,
}

impl Catalog {
    pub fn allows(&self, control: &Control) -> bool {
        match control {
            Control::Firmware(FirmwareCommand::Performance(_)) => self.performance,
            Control::DisplayRefresh(rate) => self.refresh_rates.contains(&rate.get()),
            Control::PowerScheme(value) => self
                .power_schemes
                .iter()
                .any(|(id, _)| id.eq_ignore_ascii_case(value)),
            Control::EnergySaver(_) => self.energy_saver,
            Control::Brightness(_) => self.brightness,
            _ => false,
        }
    }

    pub fn plan(&self, button: &Button) -> Option<Vec<Control>> {
        if button.actions.is_empty() {
            return None;
        }
        let plan: Vec<_> = button
            .actions
            .iter()
            .map(Action::control)
            .collect::<Option<_>>()?;
        plan.iter()
            .all(|command| self.allows(command))
            .then_some(plan)
    }

    pub fn starter(&self, selected: &[u16]) -> Preset {
        let min = [
            Action::new(1, 60),
            Action::new(3, 1),
            Action::new(0, 2),
            Action::new(4, 50),
        ];
        let max_refresh = [165, 120, 60].into_iter().find(|rate| {
            (selected.is_empty() || selected.contains(rate)) && self.refresh_rates.contains(rate)
        });
        let max = max_refresh
            .into_iter()
            .map(|rate| Action::new(1, rate))
            .chain([Action::new(3, 0), Action::new(0, 3), Action::new(4, 100)]);
        let supported = |action: &Action| {
            action
                .control()
                .is_some_and(|command| self.allows(&command))
        };
        Preset {
            id: "starter-energy".into(),
            title: "Power".into(),
            visible: false,
            default_title: 1,
            buttons: vec![
                Button {
                    id: "starter-min".into(),
                    title: "Economy".into(),
                    icon: "quiet".into(),
                    default_title: 2,
                    actions: min.into_iter().filter(supported).collect(),
                },
                Button {
                    id: "starter-max".into(),
                    title: "Performance".into(),
                    icon: "turbo".into(),
                    default_title: 3,
                    actions: max.filter(supported).collect(),
                },
            ],
        }
    }
}

pub fn migrate_starter(preset: &mut Preset) {
    if preset.id != "starter-energy" {
        return;
    }
    preset.visible = false;
    if preset.title == "Energy" && preset.default_title == 0 {
        preset.title = "Power".into();
        preset.default_title = 1;
    }
    for button in &mut preset.buttons {
        if button.default_title != 0 {
            continue;
        }
        match (button.id.as_str(), button.title.as_str()) {
            ("starter-min", "Min") => {
                button.title = "Economy".into();
                button.default_title = 2;
            }
            ("starter-max", "Max") => {
                button.title = "Performance".into();
                button.default_title = 3;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod execution_tests {
    use super::*;

    #[test]
    fn preflight_preserves_order_and_rejects_partial_or_empty_execution() {
        let catalog = Catalog {
            refresh_rates: vec![60, 120],
            brightness: true,
            ..Default::default()
        };
        let mut button = Button {
            id: "economy".into(),
            title: "Economy".into(),
            icon: "quiet".into(),
            default_title: 0,
            actions: vec![Action::new(1, 60), Action::new(4, 45)],
        };
        assert_eq!(
            catalog.plan(&button),
            Some(vec![
                Control::DisplayRefresh(RefreshRate::new(60).unwrap()),
                Control::Brightness(Percent::new(45).unwrap()),
            ])
        );
        button.actions.push(Action::new(1, 165));
        assert_eq!(catalog.plan(&button), None);
        button.actions.clear();
        assert_eq!(catalog.plan(&button), None);
    }
}
