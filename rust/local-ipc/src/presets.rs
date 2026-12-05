use std::io;

use koba_domain::presets::{Action, Button, Catalog, Preset, valid};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::wire::invalid;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WirePreset {
    id: String,
    title: String,
    visible: bool,
    buttons: Vec<WireButton>,
    #[serde(default, skip_serializing_if = "is_zero")]
    default_title: u8,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireButton {
    id: String,
    title: String,
    icon: String,
    actions: Vec<WireAction>,
    #[serde(default, skip_serializing_if = "is_zero")]
    default_title: u8,
}

#[derive(Serialize, Deserialize)]
struct WireAction {
    kind: u8,
    value: String,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Catalog", rename_all = "camelCase")]
pub(crate) struct WireCatalog {
    performance: bool,
    refresh_rates: Vec<u16>,
    power_schemes: Vec<(String, String)>,
    energy_saver: bool,
    brightness: bool,
}

pub fn decode(value: &Value) -> io::Result<Vec<Preset>> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    let rows = Vec::<WirePreset>::deserialize(value).map_err(invalid)?;
    let expanded: Vec<_> = rows
        .into_iter()
        .map(|preset| Preset {
            id: preset.id,
            title: preset.title,
            visible: preset.visible,
            default_title: preset.default_title,
            buttons: preset
                .buttons
                .into_iter()
                .map(|button| Button {
                    id: button.id,
                    title: button.title,
                    icon: button.icon,
                    default_title: button.default_title,
                    actions: button
                        .actions
                        .into_iter()
                        .map(|action| Action {
                            kind: action.kind,
                            value: action.value,
                        })
                        .collect(),
                })
                .collect(),
        })
        .collect();
    if !valid(&expanded) {
        return Err(invalid("invalid tray presets"));
    }
    Ok(expanded)
}

pub fn encode(presets: &[Preset]) -> io::Result<Value> {
    if !valid(presets) {
        return Err(invalid("invalid tray presets"));
    }
    let rows: Vec<_> = presets
        .iter()
        .map(|preset| WirePreset {
            id: preset.id.clone(),
            title: preset.title.clone(),
            visible: preset.visible,
            default_title: preset.default_title,
            buttons: preset
                .buttons
                .iter()
                .map(|button| WireButton {
                    id: button.id.clone(),
                    title: button.title.clone(),
                    icon: button.icon.clone(),
                    default_title: button.default_title,
                    actions: button
                        .actions
                        .iter()
                        .map(|action| WireAction {
                            kind: action.kind,
                            value: action.value.clone(),
                        })
                        .collect(),
                })
                .collect(),
        })
        .collect();
    let value = serde_json::to_value(rows).map_err(invalid)?;
    if value.to_string().len() > 48_000 {
        return Err(invalid("tray presets exceed settings limit"));
    }
    Ok(value)
}

fn is_zero(number: &u8) -> bool {
    *number == 0
}
