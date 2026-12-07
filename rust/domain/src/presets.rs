use std::collections::{BTreeMap, BTreeSet};

use crate::{
    PerformanceProfile,
    controls::{Control, FirmwareCommand, Outcome, Percent, RefreshRate},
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

pub const STARTER_POWER_ID: &str = "starter-power";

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

pub fn find_button<'a>(
    presets: &'a [Preset],
    preset_id: &str,
    button_id: &str,
) -> Option<&'a Button> {
    presets
        .iter()
        .find(|preset| preset.id == preset_id)?
        .buttons
        .iter()
        .find(|button| button.id == button_id)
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
    !text.is_empty() && text.len() <= 256 && default <= 4
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Catalog {
    pub performance: bool,
    pub refresh_rates: Vec<u16>,
    pub power_schemes: Vec<(String, String)>,
    pub energy_saver: bool,
    pub brightness: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObservedPresetControls {
    pub performance: Option<PerformanceProfile>,
    pub refresh_rate: Option<u16>,
    pub power_scheme: Option<String>,
    pub energy_saver: Option<bool>,
    pub brightness: Option<u8>,
}

impl ObservedPresetControls {
    pub fn matches(&self, control: &Control) -> bool {
        match control {
            Control::Firmware(FirmwareCommand::Performance(profile)) => {
                self.performance == Some(*profile)
            }
            Control::PowerScheme(scheme) => self
                .power_scheme
                .as_ref()
                .is_some_and(|active| active.eq_ignore_ascii_case(scheme)),
            Control::EnergySaver(enabled) => self.energy_saver == Some(*enabled),
            Control::Brightness(value) => self.brightness == Some(value.get()),
            Control::DisplayRefresh(rate) => self.refresh_rate == Some(rate.get()),
            _ => false,
        }
    }

    pub fn active_presets(
        &self,
        catalog: &Catalog,
        presets: &[Preset],
    ) -> BTreeMap<String, String> {
        presets
            .iter()
            .filter_map(|preset| {
                let button = preset.buttons.iter().find(|button| {
                    catalog
                        .plan(button)
                        .is_some_and(|actions| actions.iter().all(|action| self.matches(action)))
                })?;
                Some((preset.id.clone(), button.id.clone()))
            })
            .collect()
    }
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

    pub fn find_plan(
        &self,
        presets: &[Preset],
        preset_id: &str,
        button_id: &str,
    ) -> Result<Vec<Control>, Outcome> {
        let button = find_button(presets, preset_id, button_id).ok_or(Outcome::Invalid)?;
        self.plan(button).ok_or(Outcome::Unsupported)
    }

    pub fn starter(&self) -> Preset {
        // Use the canonical schemes only if the OS actually enumerated them.
        const BALANCED: &str = "{381b4222-f694-41f0-9685-ff5bb260df2e}";
        const HIGH_PERFORMANCE: &str = "{8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c}";
        let canonical = self
            .power_schemes
            .iter()
            .find(|(id, _)| id.eq_ignore_ascii_case(HIGH_PERFORMANCE));
        let mut maximum = self.power_schemes.iter().filter(|(_, name)| {
            matches!(name.trim().to_lowercase().as_str(), "максимум" | "maximum")
        });
        let named = maximum.next().filter(|_| maximum.next().is_none());
        let maximum = canonical
            .or(named)
            .map_or(HIGH_PERFORMANCE, |(id, _)| id.as_str());
        let supported = |action: &Action| {
            action
                .control()
                .is_some_and(|command| self.allows(&command))
        };
        let button =
            |id: &str, title: &str, icon: &str, default_title, profile, scheme, saver| Button {
                id: id.into(),
                title: title.into(),
                icon: icon.into(),
                default_title,
                actions: [
                    Action::new(0, profile),
                    Action::new(2, scheme),
                    Action::new(3, saver),
                ]
                .into_iter()
                .filter(supported)
                .collect(),
            };
        Preset {
            id: STARTER_POWER_ID.into(),
            title: "Preset".into(),
            visible: true,
            default_title: 1,
            buttons: vec![
                button("economy", "Minimum", "quiet", 2, 2, BALANCED, 1),
                button("balanced", "Main", "balanced", 4, 1, BALANCED, 0),
                button("maximum", "Maximum", "turbo", 3, 3, maximum, 0),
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
    fn active_profile_requires_every_observed_action_to_match() {
        let balanced = "{381b4222-f694-41f0-9685-ff5bb260df2e}";
        let catalog = Catalog {
            performance: true,
            energy_saver: true,
            power_schemes: vec![(balanced.into(), "Balanced".into())],
            ..Default::default()
        };
        let presets = [catalog.starter()];
        let mut observed = ObservedPresetControls {
            performance: Some(PerformanceProfile::Balanced),
            power_scheme: Some(balanced.to_ascii_uppercase()),
            energy_saver: Some(false),
            ..Default::default()
        };
        assert_eq!(
            observed
                .active_presets(&catalog, &presets)
                .get(STARTER_POWER_ID)
                .map(String::as_str),
            Some("balanced")
        );
        observed.energy_saver = None;
        assert!(observed.active_presets(&catalog, &presets).is_empty());
        observed.energy_saver = Some(true);
        assert!(observed.active_presets(&catalog, &presets).is_empty());
        observed.performance = Some(PerformanceProfile::Quiet);
        assert_eq!(
            observed
                .active_presets(&catalog, &presets)
                .get(STARTER_POWER_ID)
                .map(String::as_str),
            Some("economy")
        );
    }

    #[test]
    fn new_power_presets_keep_display_settings_and_select_only_enumerated_schemes() {
        let balanced = "{381b4222-f694-41f0-9685-ff5bb260df2e}";
        let high = "{8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c}";
        let catalog = Catalog {
            performance: true,
            energy_saver: true,
            brightness: true,
            refresh_rates: vec![60, 120, 165],
            power_schemes: vec![
                (balanced.into(), "Balanced".into()),
                (high.into(), "High".into()),
            ],
        };
        let preset = catalog.starter();
        assert!(preset.visible && valid(std::slice::from_ref(&preset)));
        for (button, (profile, scheme, saver)) in preset.buttons.iter().zip([
            (PerformanceProfile::Quiet, balanced, true),
            (PerformanceProfile::Balanced, balanced, false),
            (PerformanceProfile::Performance, high, false),
        ]) {
            assert_eq!(
                catalog.plan(button).unwrap(),
                [
                    Control::Firmware(FirmwareCommand::Performance(profile)),
                    Control::PowerScheme(scheme.into()),
                    Control::EnergySaver(saver),
                ]
            );
        }
        let mut single_scheme = catalog;
        single_scheme.power_schemes.truncate(1);
        let starter = single_scheme.starter();
        assert!(
            !starter.buttons[2]
                .actions
                .iter()
                .any(|action| action.kind == 2)
        );
        let custom = "{4dab3c80-52be-4c7a-89b7-533faebc3660}";
        single_scheme
            .power_schemes
            .push((custom.into(), "Максимум".into()));
        let starter = single_scheme.starter();
        assert!(starter.buttons[2].actions.contains(&Action::new(2, custom)));
    }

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
