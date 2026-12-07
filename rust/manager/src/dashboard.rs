#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::{path::PathBuf, process::Command};

use eframe::egui::{self, Context, Ui};
use koba_domain::{
    RuntimeHealth,
    preferences::{PreferenceSnapshot, TraySections},
};
use koba_local_ipc::{
    Observer, Session, ViewState,
    battery::BatteryView,
    preferences::{PreferenceChannel, PreferenceObserver},
};

use crate::presentation::{Locale, apply_appearance, apply_style, apply_theme, connection_label};

pub(crate) const WIDTH: f32 = 420.0;
const SIDE_PADDING: i8 = 14;

pub struct Dashboard {
    devices: Option<Observer>,
    controls: Option<crate::controls::Controls>,
    preferences: Option<PreferenceObserver>,
    applied: Option<PreferenceSnapshot>,
    executable: PathBuf,
    system_locale: Locale,
    version: String,
    was_focused: bool,
    capture: Option<crate::capture::Capture>,
    #[cfg(windows)]
    anchor: Option<[i32; 2]>,
    #[cfg(windows)]
    popup: Option<crate::dashboard_windows::Popup>,
    dimensions: Option<(f32, f32)>,
}

impl Dashboard {
    pub fn connect(
        context: &Context,
        session: &Session,
        preferences: &PreferenceChannel,
        executable: PathBuf,
        capture: Option<crate::capture::Capture>,
        anchor: Option<[i32; 2]>,
    ) -> Self {
        apply_appearance(context);
        let device_repaint = context.clone();
        let prefs_repaint = context.clone();
        #[cfg(not(windows))]
        let _ = anchor;
        Self {
            devices: session
                .observe(move || device_repaint.request_repaint())
                .ok(),
            controls: session.controls().ok().and_then(|client| {
                crate::controls::Controls::connect(client, context.clone()).ok()
            }),
            preferences: preferences
                .observe(move || prefs_repaint.request_repaint())
                .ok(),
            applied: None,
            executable,
            system_locale: Locale::system(),
            version: session.expected_identity().version.clone(),
            was_focused: false,
            capture,
            #[cfg(windows)]
            anchor,
            #[cfg(windows)]
            popup: None,
            dimensions: None,
        }
    }

    #[cfg(windows)]
    pub(crate) fn with_popup(mut self, popup: crate::dashboard_windows::Popup) -> Self {
        self.popup = Some(popup);
        self
    }

    fn dismiss(&mut self, context: &Context) {
        self.was_focused = false;
        #[cfg(windows)]
        if let Some(popup) = &mut self.popup {
            popup.hide(context);
            return;
        }
        context.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

impl eframe::App for Dashboard {
    fn logic(&mut self, context: &Context, _frame: &mut eframe::Frame) {
        #[cfg(windows)]
        let visible = if let Some(popup) = &mut self.popup {
            popup.update(context, _frame);
            popup.is_open()
        } else {
            true
        };
        #[cfg(not(windows))]
        let visible = true;
        if !visible {
            self.was_focused = false;
        }
        if let Some(controls) = &mut self.controls {
            controls.receive();
        }
        if let Some(devices) = &self.devices {
            let sections = self
                .preferences
                .as_ref()
                .and_then(|prefs| prefs.current().snapshot)
                .map_or_else(TraySections::default, |state| state.tray_sections);
            devices.battery_view(if visible && (sections.has(2) || sections.has(3)) {
                BatteryView::Dashboard
            } else {
                BatteryView::Background
            });
        }
        let _ = context;
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        if self.capture.is_none()
            && let Some(focused) = ui.input(|input| input.viewport().focused)
        {
            #[cfg(windows)]
            let icon_owns_click = self
                .popup
                .as_ref()
                .is_some_and(|popup| popup.pointer_on_icon());
            #[cfg(not(windows))]
            let icon_owns_click = false;
            if self.was_focused && !focused && !icon_owns_click {
                self.dismiss(ui.ctx());
            }
            self.was_focused = focused;
        }
        let view = self.preferences.as_ref().map(PreferenceObserver::current);
        let preferences = view.as_ref().and_then(|view| view.snapshot);
        let locale = preferences.map_or(self.system_locale, |state| {
            self.system_locale.with_preference(state.language)
        });
        if self.applied != preferences {
            if let Some(state) = preferences {
                apply_theme(ui.ctx(), state.theme);
                apply_style(ui.ctx(), state.classic_design);
            }
            self.applied = preferences;
        }
        let state = self.devices.as_ref().map(Observer::current);
        let sections = preferences
            .map(|settings| settings.tray_sections)
            .unwrap_or_default();
        let desired = egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(ui.style())
                    .inner_margin(egui::Margin::symmetric(SIDE_PADDING, 11)),
            )
            .show(ui, |ui| {
                let top = ui.cursor().top();
                let feedback = ui
                    .horizontal(|ui| {
                        ui.label(egui::RichText::new("Koba PC Manager").size(14.0).strong());
                        ui.label(egui::RichText::new(&self.version).size(11.0).weak());
                        let (_, feedback) =
                            ui.allocate_exact_size(egui::vec2(18.0, 20.0), egui::Sense::hover());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            crate::dashboard_indicators::show(ui, locale, state.as_ref(), sections);
                        });
                        feedback
                    })
                    .inner;
                ui.add(egui::Separator::default().grow(f32::from(SIDE_PADDING)));
                let body_top = ui.cursor().top();
                let footer = 36.0 + ui.spacing().item_spacing.y;
                let body = egui::ScrollArea::vertical()
                    .max_height((ui.available_height() - footer).clamp(0.0, 280.0))
                    .show(ui, |ui| match &state {
                        Some(ViewState::Observing {
                            snapshot, health, ..
                        }) => {
                            if let (Some(controls), Some(settings)) =
                                (&mut self.controls, preferences)
                            {
                                if let Some(view) = &view {
                                    crate::presets::dashboard(
                                        ui,
                                        locale,
                                        view,
                                        controls,
                                        *health == RuntimeHealth::Ready,
                                    );
                                }
                                controls.show_dashboard(
                                    ui,
                                    locale,
                                    snapshot,
                                    *health == RuntimeHealth::Ready,
                                    settings,
                                );
                            }
                            if *health != RuntimeHealth::Ready {
                                ui.label(connection_label(locale, state.as_ref()));
                            }
                        }
                        _ => {
                            ui.label(connection_label(locale, state.as_ref()));
                        }
                    });
                if let Some(controls) = &self.controls {
                    controls.paint_feedback(ui, feedback, locale);
                }
                ui.add_space(6.0);
                if ui
                    .add_sized(
                        [ui.available_width(), 28.0],
                        egui::Button::new(locale.text("Open manager", "Открыть менеджер")),
                    )
                    .clicked()
                    && open_manager(&self.executable)
                {
                    self.dismiss(ui.ctx());
                }
                (body_top - top + body.content_size.y.min(280.0) + footer + 24.0)
                    .clamp(94.0, 378.0)
                    .ceil()
            })
            .inner;
        let dimensions = (desired, ui.ctx().pixels_per_point());
        let layout_stable = self.dimensions == Some(dimensions);
        if !layout_stable {
            self.dimensions = Some(dimensions);
            self.resize(ui.ctx(), frame, desired);
            ui.ctx().request_repaint();
        }
        if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.dismiss(ui.ctx());
        }
        #[cfg(windows)]
        if let Some(popup) = &mut self.popup {
            popup.after_ui(ui.ctx(), layout_stable);
        }
        if let Some(capture) = &mut self.capture {
            capture.frame(
                ui.ctx(),
                layout_stable
                    && preferences.is_some()
                    && matches!(state, Some(ViewState::Observing { .. })),
            );
        }
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }
}

impl Dashboard {
    fn resize(&self, context: &Context, frame: &eframe::Frame, height: f32) {
        #[cfg(windows)]
        if let Some(anchor) = self
            .popup
            .as_ref()
            .and_then(|popup| popup.anchor())
            .or(self.anchor)
        {
            let scale = context.pixels_per_point();
            crate::dashboard_windows::place(
                frame,
                anchor,
                Some((WIDTH * scale).round() as i32),
                Some((height * scale).round() as i32),
            );
            return;
        }
        #[cfg(not(windows))]
        let _ = frame;
        context.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(WIDTH, height)));
    }
}

fn open_manager(path: &std::path::Path) -> bool {
    let mut command = Command::new(path);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command.spawn().is_ok()
}
