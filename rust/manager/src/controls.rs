use std::{io, sync::mpsc as desktop, thread};

use eframe::egui::{self, Context, Ui};
use koba_domain::{
    ChargeLimit, DeviceSnapshot, Observation, PerformanceProfile,
    controls::{Control, FirmwareCommand, Outcome, RefreshRate},
    preferences::PreferenceSnapshot,
    shortcuts::InputState,
};
use koba_local_ipc::controls::ControlClient;
use tokio::sync::mpsc;

use crate::{
    icons::{icon, performance_icon},
    presentation::{Locale, compact_layout, device_card},
};

pub struct Controls {
    requests: mpsc::Sender<Control>,
    completed: desktop::Receiver<Outcome>,
    pending: bool,
    outcome: Option<Outcome>,
}

impl Controls {
    pub fn connect(client: ControlClient, context: Context) -> io::Result<Self> {
        let (requests, mut commands) = mpsc::channel(1);
        let (reply, completed) = desktop::channel();
        thread::Builder::new()
            .name("koba-device-actions".into())
            .spawn(move || {
                if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    runtime.block_on(async move {
                        while let Some(command) = commands.recv().await {
                            let outcome = client.execute(command).await.unwrap_or_else(|error| {
                                if error.kind() == io::ErrorKind::TimedOut {
                                    Outcome::Unknown
                                } else {
                                    Outcome::Unavailable
                                }
                            });
                            if reply.send(outcome).is_err() {
                                break;
                            }
                            context.request_repaint();
                        }
                    });
                }
            })?;
        Ok(Self {
            requests,
            completed,
            pending: false,
            outcome: None,
        })
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        locale: Locale,
        snapshot: &DeviceSnapshot,
        ready: bool,
        energy_saver: bool,
    ) {
        let show_saver = energy_saver && matches!(snapshot.energy_saver, Observation::Ready(_));
        if !has_device_controls(snapshot) && !show_saver {
            return;
        }
        device_card(ui, |ui| {
            ui.spacing_mut().item_spacing.y = if compact_layout(ui.ctx()) { 5.0 } else { 7.0 };
            self.interactive(ui, ready, |ui| {
                desktop_controls(ui, locale, snapshot, energy_saver)
            });
        });
    }

    pub fn show_dashboard(
        &mut self,
        ui: &mut Ui,
        locale: Locale,
        snapshot: &DeviceSnapshot,
        ready: bool,
        settings: PreferenceSnapshot,
    ) {
        let sections = settings.tray_sections;
        self.interactive(ui, ready, |ui| {
            let mut command = None;
            if sections.has(0)
                && let Observation::Ready(current) = snapshot.performance
            {
                command = performance(ui, locale, current, true);
            }
            if sections.has(1)
                && let Some((current, rates)) = display_state(snapshot)
            {
                command =
                    dashboard_refresh(ui, locale, current, rates, settings.refresh_cycle.values())
                        .or(command);
            }
            if sections.has(2)
                && let Observation::Ready(current) = snapshot.charge_limit
            {
                command = ui
                    .horizontal_wrapped(|ui| {
                        ui.strong(locale.text("Charge limit", "Порог заряда"));
                        charge(ui, current)
                    })
                    .inner
                    .or(command);
            }
            command
        });
    }

    fn interactive(
        &mut self,
        ui: &mut Ui,
        ready: bool,
        draw: impl FnOnce(&mut Ui) -> Option<Control>,
    ) {
        let command = ui
            .scope(|ui| {
                if ready && self.pending {
                    ui.visuals_mut().disabled_alpha = 1.0;
                }
                if !ready || self.pending {
                    ui.disable();
                }
                draw(ui)
            })
            .inner;
        if let Some(command) = command {
            self.apply(command);
            ui.request_repaint();
        }
    }

    pub(crate) fn receive(&mut self) {
        while let Ok(outcome) = self.completed.try_recv() {
            self.pending = false;
            self.outcome = Some(outcome);
        }
    }

    pub(crate) fn paint_feedback(&self, ui: &Ui, slot: egui::Response, locale: Locale) {
        let (role, label) = if self.pending {
            let area = egui::Rect::from_center_size(slot.rect.center(), egui::Vec2::splat(13.0));
            egui::Spinner::new().paint_at(ui, area);
            (
                egui::Role::ProgressIndicator,
                locale.text("Applying change", "Применяется изменение"),
            )
        } else if let Some(error) = self.error_text(locale) {
            ui.painter().text(
                slot.rect.center(),
                egui::Align2::CENTER_CENTER,
                "!",
                egui::FontId::proportional(14.0),
                ui.visuals().warn_fg_color,
            );
            (egui::Role::Label, error)
        } else {
            return;
        };
        slot.widget_info(|| egui::WidgetInfo::labeled(role, true, label));
        slot.on_hover_text(label);
    }

    fn error_text(&self, locale: Locale) -> Option<&'static str> {
        Some(match self.outcome? {
            Outcome::Accepted | Outcome::Confirmed => return None,
            Outcome::Denied => locale.text("Access denied", "Доступ запрещён"),
            Outcome::Incompatible => {
                locale.text("Incompatible components", "Несовместимые компоненты")
            }
            Outcome::Unknown | Outcome::Unconfirmed => {
                locale.text("Change not confirmed", "Изменение не подтверждено")
            }
            _ => locale.text(
                "Could not change the setting",
                "Не удалось изменить настройку",
            ),
        })
    }

    pub(crate) fn available(&self) -> bool {
        !self.pending
    }

    pub(crate) fn apply(&mut self, command: Control) {
        if self.pending {
            return;
        }
        self.pending = self.requests.try_send(command).is_ok();
        self.outcome = (!self.pending).then_some(Outcome::Busy);
    }
}

fn has_device_controls(snapshot: &DeviceSnapshot) -> bool {
    matches!(snapshot.charge_limit, Observation::Ready(_))
        || matches!(snapshot.performance, Observation::Ready(_))
        || display_state(snapshot).is_some()
        || microphone_state(snapshot).is_some()
}

fn display_state(snapshot: &DeviceSnapshot) -> Option<(u16, &[u16])> {
    match snapshot.internal_display_hz {
        Observation::Ready(rate) if !snapshot.display_modes.is_empty() => {
            Some((rate, &snapshot.display_modes))
        }
        _ => None,
    }
}

fn microphone_state(snapshot: &DeviceSnapshot) -> Option<bool> {
    match snapshot.microphone_muted {
        Observation::Ready(muted) if snapshot.vendor_input == InputState::Ready => Some(muted),
        _ => None,
    }
}

fn desktop_controls(
    ui: &mut Ui,
    locale: Locale,
    snapshot: &DeviceSnapshot,
    energy_saver: bool,
) -> Option<Control> {
    let labels = [
        locale.text("Charge limit", "Порог заряда"),
        locale.text("Performance mode", "Производительность"),
        locale.text("Display refresh rate", "Частота экрана"),
        locale.text("Microphone", "Микрофон"),
        locale.text("Energy saver", "Энергосбережение"),
    ];
    let [
        charge_label,
        performance_label,
        display_label,
        microphone_label,
        saver_label,
    ] = labels;
    let font = egui::TextStyle::Body.resolve(ui.style());
    let color = ui.visuals().text_color();
    let label_width = ui
        .fonts_mut(|fonts| {
            labels.iter().fold(0.0_f32, |width, label| {
                width.max(
                    fonts
                        .layout_no_wrap((*label).into(), font.clone(), color)
                        .size()
                        .x,
                )
            })
        })
        .ceil()
        .min(ui.available_width() * 0.45);
    let mut command = None;
    if let Observation::Ready(current) = snapshot.charge_limit {
        command = setting_row(ui, charge_label, label_width, |ui| charge(ui, current));
    }
    if let Observation::Ready(current) = snapshot.performance {
        command = setting_row(ui, performance_label, label_width, |ui| {
            performance(ui, locale, current, false)
        })
        .or(command);
    }
    if let Some((current, rates)) = display_state(snapshot) {
        command = setting_row(ui, display_label, label_width, |ui| {
            refresh(ui, locale, current, rates)
        })
        .or(command);
    }
    if let Some(muted) = microphone_state(snapshot) {
        let changed = setting_row(ui, microphone_label, label_width, |ui| {
            toggle(
                ui,
                microphone_label,
                !muted,
                locale.text("On", "Включён"),
                locale.text("Off", "Отключён"),
            )
        });
        command = changed
            .map(|enabled| Control::Firmware(FirmwareCommand::MicrophoneMuted(!enabled)))
            .or(command);
    }
    if energy_saver && let Observation::Ready(enabled) = snapshot.energy_saver {
        let changed = setting_row(ui, saver_label, label_width, |ui| {
            toggle(
                ui,
                saver_label,
                enabled,
                locale.text("On", "Включено"),
                locale.text("Off", "Отключено"),
            )
        });
        command = changed.map(Control::EnergySaver).or(command);
    }
    command
}

fn setting_row<R>(ui: &mut Ui, label: &str, width: f32, actions: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal_top(|ui| {
        let size = egui::vec2(width + 8.0, ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(
            size,
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_size(size);
                ui.add(egui::Label::new(label).wrap());
            },
        );
        ui.horizontal_wrapped(actions).inner
    })
    .inner
}

fn toggle(ui: &mut Ui, name: &str, mut enabled: bool, on: &str, off: &str) -> Option<bool> {
    let label = if enabled { on } else { off };
    let response = ui.checkbox(&mut enabled, label);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), enabled, name)
    });
    response.changed().then_some(enabled)
}

fn charge(ui: &mut Ui, current: ChargeLimit) -> Option<Control> {
    let mut value = current;
    for choice in [ChargeLimit::Protection80, ChargeLimit::Full] {
        ui.selectable_value(&mut value, choice, format!("{}%", choice.percent()));
    }
    (value != current).then_some(Control::Firmware(FirmwareCommand::ChargeLimit(value)))
}

fn performance(
    ui: &mut Ui,
    locale: Locale,
    current: PerformanceProfile,
    dashboard: bool,
) -> Option<Control> {
    let mut value = current;
    let choices = [
        PerformanceProfile::Quiet,
        PerformanceProfile::Balanced,
        PerformanceProfile::Performance,
    ];
    let labels = choices.map(|choice| crate::presentation::profile_text(locale, choice));
    let font = egui::TextStyle::Button.resolve(ui.style());
    let color = ui.visuals().text_color();
    let padding = if dashboard {
        2.0 * 4.0 + 16.0 + 4.0 + 2.0
    } else {
        ui.spacing().button_padding.x * 2.0 + 2.0
    };
    let widths = ui.fonts_mut(|fonts| {
        labels.map(|label| {
            fonts
                .layout_no_wrap(label.into(), font.clone(), color)
                .size()
                .x
                + padding
        })
    });
    let gap = if dashboard {
        5.0
    } else {
        ui.spacing().item_spacing.x
    };
    let spare = ui.available_width() - widths.iter().sum::<f32>() - 2.0 * gap;
    if dashboard {
        ui.strong(locale.text("Performance mode", "Производительность"));
        let extra = (spare - 1.0) / 3.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.spacing_mut().button_padding.x = 4.0;
            ui.spacing_mut().icon_spacing = 4.0;
            for ((choice, label), width) in choices.into_iter().zip(labels).zip(widths) {
                let button = egui::Button::selectable(
                    value == choice,
                    (icon(performance_icon(choice)), label),
                )
                .frame_when_inactive(true)
                .truncate();
                if ui
                    .add_sized(
                        [(width + extra).max(0.0), ui.spacing().interact_size.y],
                        button,
                    )
                    .on_hover_text(label)
                    .clicked()
                {
                    value = choice;
                }
            }
        });
    } else if spare >= 0.0 {
        for (choice, label) in choices.into_iter().zip(labels) {
            ui.selectable_value(&mut value, choice, label);
        }
    } else {
        let minimum = widths.into_iter().fold(0.0_f32, f32::max) + 22.0;
        egui::ComboBox::from_id_salt("performance-mode-control")
            .width(minimum.min(ui.available_width()))
            .truncate()
            .selected_text(crate::presentation::profile_text(locale, current))
            .show_ui(ui, |ui| {
                for (choice, label) in choices.into_iter().zip(labels) {
                    ui.selectable_value(&mut value, choice, label);
                }
            });
    }
    (value != current).then_some(Control::Firmware(FirmwareCommand::Performance(value)))
}

fn dashboard_refresh(
    ui: &mut Ui,
    locale: Locale,
    current: u16,
    rates: &[u16],
    cycle: &[u16],
) -> Option<Control> {
    let choices = dashboard_rates(current, rates, cycle);
    ui.add(egui::WidgetAtom::new((
        icon("display"),
        egui::RichText::new(locale.text("Display refresh rate", "Частота обновления экрана"))
            .strong(),
    )));
    if choices.len() > 3 {
        return refresh_picker(ui, locale, current, &choices, Some(ui.available_width()));
    }
    if choices.is_empty() {
        return None;
    }
    let unit = locale.text("Hz", "Гц");
    let mut value = current;
    ui.columns(choices.len(), |columns| {
        for (ui, rate) in columns.iter_mut().zip(choices) {
            let button = egui::Button::selectable(value == rate, format!("{rate} {unit}"))
                .frame_when_inactive(true)
                .truncate();
            if ui
                .add_sized([ui.available_width(), ui.spacing().interact_size.y], button)
                .clicked()
            {
                value = rate;
            }
        }
    });
    (value != current)
        .then(|| RefreshRate::new(value).map(Control::DisplayRefresh))
        .flatten()
}

fn dashboard_rates(current: u16, rates: &[u16], cycle: &[u16]) -> Vec<u16> {
    let preferred = if cycle.is_empty() {
        &[60, 120, 165]
    } else {
        cycle
    };
    let supported = |rate: &u16| RefreshRate::new(*rate).is_some();
    let mut choices: Vec<_> = preferred
        .iter()
        .copied()
        .filter(supported)
        .filter(|rate| rates.contains(rate))
        .collect();
    if choices.is_empty() {
        choices.extend(rates.iter().copied().filter(supported));
    }
    if supported(&current) {
        choices.push(current);
    }
    choices.sort_unstable();
    choices.dedup();
    choices
}

fn refresh(ui: &mut Ui, locale: Locale, current: u16, rates: &[u16]) -> Option<Control> {
    refresh_picker(ui, locale, current, rates, None)
}

fn refresh_picker(
    ui: &mut Ui,
    locale: Locale,
    current: u16,
    rates: &[u16],
    width: Option<f32>,
) -> Option<Control> {
    let unit = locale.text("Hz", "Гц");
    let mut value = current;
    let mut picker = egui::ComboBox::from_id_salt("refresh-rate-control");
    if let Some(width) = width {
        picker = picker.width(width).height(190.0).truncate();
    }
    picker
        .selected_text(format!("{current} {unit}"))
        .show_ui(ui, |ui| {
            for &rate in rates {
                ui.selectable_value(&mut value, rate, format!("{rate} {unit}"));
            }
        });
    (value != current)
        .then(|| RefreshRate::new(value).map(Control::DisplayRefresh))
        .flatten()
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests {
    use super::*;

    #[test]
    fn tray_refresh_picker_fits_and_displays_the_observed_rate_outside_the_cycle() {
        use koba_domain::preferences::LanguagePreference;

        fn contains_current_rate(shape: &egui::Shape) -> bool {
            match shape {
                egui::Shape::Text(text) => text.galley.text() == "144 Hz",
                egui::Shape::Vec(shapes) => shapes.iter().any(contains_current_rate),
                _ => false,
            }
        }

        let rates: Vec<_> = (60..92).chain([144]).collect();
        for cycle in [&rates[..3], &rates[..32]] {
            let choices = dashboard_rates(144, &rates, cycle);
            assert_eq!(choices.len(), cycle.len() + 1);
            assert_eq!(choices.last(), Some(&144));

            let context = Context::default();
            crate::presentation::apply_appearance(&context);
            let output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(crate::dashboard::WIDTH, 240.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let available = ui.available_width();
                        let row = ui.scope(|ui| {
                            dashboard_refresh(
                                ui,
                                Locale::system().with_preference(LanguagePreference::English),
                                144,
                                &rates,
                                cycle,
                            )
                        });
                        assert!(row.inner.is_none());
                        assert!(row.response.rect.width() <= available + 0.5);
                    });
                },
            );
            let current_visible = output
                .shapes
                .iter()
                .any(|entry| contains_current_rate(&entry.shape));
            output.drop_without_applying_deltas();
            assert!(current_visible);
        }
    }

    #[test]
    fn command_feedback_preserves_tray_and_device_geometry() {
        let (requests, mut commands) = mpsc::channel(1);
        let (reply, completed) = desktop::channel();
        let mut controls = Controls {
            requests,
            completed,
            pending: false,
            outcome: None,
        };
        let snapshot = DeviceSnapshot {
            revision: 1,
            profile: None,
            telemetry: Observation::Unsupported,
            charge_limit: Observation::Ready(ChargeLimit::Full),
            performance: Observation::Ready(PerformanceProfile::Balanced),
            microphone_muted: Observation::Unsupported,
            internal_display_hz: Observation::Ready(60),
            display_modes: vec![60, 120],
            monitors: Vec::new(),
            energy_saver: Observation::Unsupported,
            vendor_input: InputState::Stopped,
        };
        let settings = koba_local_ipc::preferences::project_document(&serde_json::json!({
            "schema": 1,
            "revision": 0,
            "ui": {"traySections": ["performance", "refresh"]}
        }))
        .unwrap();
        let context = Context::default();
        let render = |controls: &mut Controls, tray: bool| {
            let mut geometry = None;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(crate::dashboard::WIDTH, 300.0),
                )),
                ..Default::default()
            };
            let output = context.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let locale = Locale::system();
                    let (_, slot) =
                        ui.allocate_exact_size(egui::vec2(18.0, 20.0), egui::Sense::hover());
                    let body = egui::ScrollArea::vertical().show(ui, |ui| {
                        if tray {
                            controls.show_dashboard(ui, locale, &snapshot, true, settings);
                        } else {
                            controls.show(ui, locale, &snapshot, true, true);
                        }
                    });
                    controls.paint_feedback(ui, slot, locale);
                    geometry = Some((body.content_size, ui.button("Open manager").rect));
                });
            });
            output.drop_without_applying_deltas();
            geometry.unwrap()
        };

        for (tray, command) in [
            (
                true,
                FirmwareCommand::Performance(PerformanceProfile::Quiet),
            ),
            (
                false,
                FirmwareCommand::ChargeLimit(ChargeLimit::Protection80),
            ),
        ] {
            controls.outcome = None;
            let idle = render(&mut controls, tray);
            let command = Control::Firmware(command);
            controls.apply(command.clone());
            assert_eq!(commands.try_recv().unwrap(), command);
            assert_eq!(render(&mut controls, tray), idle);
            reply.send(Outcome::Unconfirmed).unwrap();
            controls.receive();
            assert_eq!(render(&mut controls, tray), idle);
        }
    }
}
