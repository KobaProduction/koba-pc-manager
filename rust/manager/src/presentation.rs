use crate::integrations::{Integrations, Section};
use crate::nfc::NfcPanel;
use eframe::egui::{self, RichText, Ui};
use koba_domain::{
    BatteryTelemetry, DeviceSnapshot, Observation, PerformanceProfile, RefreshResult,
    RuntimeHealth,
    preferences::{
        LanguagePreference, OsdMonitor, OsdPosition, PreferenceChange, PreferenceSnapshot,
        RefreshCycle, ThemePreference,
    },
    shortcuts::{Binding, InputState},
};
use koba_local_ipc::{
    Observer, RefreshState, Session, ViewState,
    battery::BatteryView,
    preferences::{PreferenceChannel, PreferenceObserver, PreferenceView},
};
use std::sync::LazyLock;

static LICENSE_TEXT: LazyLock<String> = LazyLock::new(|| {
    include_str!("../../../LICENSE")
        .replace("\r\n", "\n")
        .trim_end()
        .split("\n\n")
        .map(|paragraph| paragraph.replace('\n', " "))
        .collect::<Vec<_>>()
        .join("\n\n")
});

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Page {
    Overview,
    Device,
    Hotkeys,
    HomeAssistant,
    Mcp,
    Settings,
    About,
}

#[derive(Clone, Copy)]
pub(crate) enum PreviewDialog {
    NfcRecords,
    NfcEdit,
    Presets,
    License,
    ResetSettings,
    Integration(crate::integrations::Preview),
}

#[derive(Clone, Copy)]
pub(crate) struct Locale(bool);

impl Locale {
    pub(crate) fn system() -> Self {
        Self(sys_locale::get_locale().is_some_and(|locale| {
            locale
                .split(['-', '_'])
                .next()
                .is_some_and(|tag| tag.eq_ignore_ascii_case("ru"))
        }))
    }

    pub(crate) fn text<'a>(self, en: &'a str, ru: &'a str) -> &'a str {
        if self.0 { ru } else { en }
    }

    pub(crate) fn with_preference(self, preference: LanguagePreference) -> Self {
        match preference {
            LanguagePreference::System => self,
            LanguagePreference::English => Self(false),
            LanguagePreference::Russian => Self(true),
        }
    }
}

pub struct Manager {
    locale: Locale,
    system_locale: Locale,
    page: Page,
    capture_layout: bool,
    preview_dialog: Option<PreviewDialog>,
    session: Option<Session>,
    observer: Option<Observer>,
    connection_error: Option<String>,
    preference_config: Option<PreferenceChannel>,
    preferences: Option<PreferenceObserver>,
    applied_preferences: Option<PreferenceSnapshot>,
    nfc: Option<NfcPanel>,
    integrations: Option<Integrations>,
    controls: Option<crate::controls::Controls>,
    presets: crate::presets::Editor,
    reset_requested: bool,
    license_open: bool,
    #[cfg(any(windows, target_os = "linux"))]
    activation: Option<crate::activation::Instance>,
    #[cfg(any(windows, target_os = "linux"))]
    updates: Option<crate::update::Panel>,
    #[cfg(windows)]
    reveal: Option<crate::window_windows::Reveal>,
}

impl Manager {
    pub fn new(
        context: &egui::Context,
        session: Option<Session>,
        preferences: Option<PreferenceChannel>,
    ) -> Self {
        apply_appearance(context);
        let system_locale = Locale::system();
        #[cfg(any(windows, target_os = "linux"))]
        let updates = session
            .as_ref()
            .and_then(|session| crate::update::Panel::new(&session.expected_identity().version));
        let mut manager = Self {
            locale: system_locale,
            system_locale,
            page: Page::Overview,
            capture_layout: false,
            preview_dialog: None,
            session,
            observer: None,
            connection_error: None,
            preference_config: preferences,
            preferences: None,
            applied_preferences: None,
            nfc: None,
            integrations: None,
            controls: None,
            presets: crate::presets::Editor::default(),
            reset_requested: false,
            license_open: false,
            #[cfg(any(windows, target_os = "linux"))]
            activation: None,
            #[cfg(any(windows, target_os = "linux"))]
            updates,
            #[cfg(windows)]
            reveal: None,
        };
        manager.connect(context);
        manager.connect_preferences(context);
        manager
    }

    pub fn ready(&self) -> bool {
        #[cfg(windows)]
        if self.reveal.is_some() {
            return false;
        }
        if self.preview_dialog.is_some() {
            return false;
        }
        if matches!(self.page, Page::HomeAssistant | Page::Mcp)
            && !self
                .integrations
                .as_ref()
                .is_some_and(Integrations::has_state)
        {
            return false;
        }
        self.observer
            .as_ref()
            .is_some_and(|observer| matches!(observer.current(), ViewState::Observing { .. }))
    }

    pub(crate) fn at_page(mut self, page: Page, preview: Option<PreviewDialog>) -> Self {
        self.page = page;
        self.capture_layout = true;
        self.preview_dialog = preview;
        self
    }

    #[cfg(windows)]
    pub(crate) fn prepare_window(&mut self, creation: &eframe::CreationContext<'_>) {
        self.reveal = crate::window_windows::Reveal::prepare(creation);
    }

    #[cfg(any(windows, target_os = "linux"))]
    pub fn set_activation(&mut self, activation: crate::activation::Instance) {
        self.activation = Some(activation);
    }

    fn connect(&mut self, context: &egui::Context) {
        let Some(session) = &self.session else {
            return;
        };
        let context = context.clone();
        let repaint = context.clone();
        match session.observe(move || repaint.request_repaint()) {
            Ok(observer) => {
                self.connection_error = None;
                self.observer = Some(observer);
                self.nfc = session
                    .nfc()
                    .ok()
                    .and_then(|channel| NfcPanel::connect(channel, context.clone()).ok());
                self.integrations = session
                    .integrations()
                    .ok()
                    .and_then(|channel| Integrations::connect(channel, context.clone()).ok());
                self.controls = session.controls().ok().and_then(|client| {
                    crate::controls::Controls::connect(client, context.clone()).ok()
                });
            }
            Err(error) => self.connection_error = Some(error.to_string()),
        }
    }

    fn connect_preferences(&mut self, context: &egui::Context) {
        let Some(config) = &self.preference_config else {
            return;
        };
        let repaint = context.clone();
        match config.observe(move || repaint.request_repaint()) {
            Ok(observer) => self.preferences = Some(observer),
            Err(error) => self.connection_error = Some(error.to_string()),
        }
    }

    fn apply_preferences(&mut self, context: &egui::Context, snapshot: PreferenceSnapshot) {
        if self.applied_preferences == Some(snapshot) {
            return;
        }
        self.locale = self.system_locale.with_preference(snapshot.language);
        apply_theme(context, snapshot.theme);
        apply_style(context, snapshot.classic_design);
        self.applied_preferences = Some(snapshot);
    }

    fn navigation(&mut self, ui: &mut Ui, shortcuts: bool) {
        ui.add_space(4.0);
        for (page, label) in self.pages(shortcuts) {
            let button = egui::Button::selectable(self.page == page, label)
                .min_size(egui::vec2(ui.available_width(), 31.0));
            if ui.add(button).clicked() {
                self.page = page;
            }
        }
    }

    fn pages(&self, shortcuts: bool) -> Vec<(Page, &'static str)> {
        [
            (Page::Overview, self.locale.text("Overview", "Обзор")),
            (Page::Device, self.locale.text("Device", "Устройство")),
            (Page::Hotkeys, self.locale.text("Hotkeys", "Хоткеи")),
            (Page::Mcp, "MCP"),
            (Page::HomeAssistant, "Home Assistant"),
            (Page::Settings, self.locale.text("Settings", "Настройки")),
            (Page::About, self.locale.text("About", "О программе")),
        ]
        .into_iter()
        .filter(|(page, _)| match page {
            Page::Settings => self.preference_config.is_some(),
            Page::Hotkeys => shortcuts,
            Page::HomeAssistant | Page::Mcp => self.integrations.is_some(),
            _ => true,
        })
        .collect()
    }

    fn compact_navigation(&mut self, ui: &mut Ui, shortcuts: bool) {
        let pages = self.pages(shortcuts);
        let current = pages.iter().find(|(page, _)| *page == self.page);
        egui::ComboBox::from_id_salt("koba-pages")
            .width(112.0)
            .truncate()
            .selected_text(current.map_or("", |(_, label)| *label))
            .show_ui(ui, |ui| {
                for (page, label) in pages {
                    ui.selectable_value(&mut self.page, page, label);
                }
            });
    }

    fn navigation_panel(&mut self, ui: &mut Ui, shortcuts: bool, compact: bool) {
        if compact {
            #[cfg(not(windows))]
            egui::Panel::top("koba-compact-navigation").show(ui, |ui| {
                self.compact_navigation(ui, shortcuts);
            });
        } else {
            egui::Panel::left("koba-navigation")
                .resizable(false)
                .exact_size(166.0)
                .frame(
                    egui::Frame::new()
                        .fill(ui.visuals().extreme_bg_color)
                        .inner_margin(10.0),
                )
                .show(ui, |ui| self.navigation(ui, shortcuts));
        }
    }

    fn settings(
        &mut self,
        ui: &mut Ui,
        state: Option<&PreferenceView>,
        devices: Option<&DeviceSnapshot>,
    ) {
        let locale = self.locale;
        page_header(ui, locale.text("Settings", "Настройки"), |_| ());
        let Some(state) = state.filter(|state| state.connected) else {
            ui.label(locale.text("Preferences unavailable", "Настройки недоступны"));
            if ui.button(locale.text("Retry", "Повторить")).clicked() {
                self.connect_preferences(ui.ctx());
            }
            if let Some((state, observer)) = state.zip(self.preferences.as_ref()) {
                self.presets.show_draft(ui, locale, state, observer);
            }
            return;
        };
        if let (Some(snapshot), Some(observer)) = (state.snapshot, &self.preferences) {
            let content = |ui: &mut Ui| {
                render_preference_choices(ui, self.locale, observer, snapshot);
                render_osd_settings(ui, self.locale, observer, snapshot);
                if snapshot.osd_enabled
                    && let Some(devices) = devices
                    && !devices.monitors.is_empty()
                {
                    monitor_settings(
                        ui,
                        self.locale,
                        observer,
                        snapshot.osd_monitor,
                        &devices.monitors,
                    );
                }
                #[cfg(windows)]
                if snapshot.osd_enabled
                    && devices.is_some()
                    && let Some(controls) = &mut self.controls
                {
                    render_osd_test(ui, self.locale, controls);
                }
                render_runtime_settings(ui, self.locale, observer, snapshot);
                tray_settings(ui, self.locale, observer, snapshot);
            };
            ui.add_enabled_ui(!state.pending, content);
            if matches!(self.preview_dialog, Some(PreviewDialog::Presets)) {
                self.presets.open(state, snapshot.revision);
                self.preview_dialog = None;
            }
            if matches!(self.preview_dialog, Some(PreviewDialog::ResetSettings)) {
                self.reset_requested = true;
                self.preview_dialog = None;
            }
            self.presets.show(ui, locale, state, observer);
            self.reset_requested = reset_settings(
                ui,
                locale,
                observer,
                snapshot,
                self.reset_requested,
                state.pending,
            );
        }
        if let Some(error) = &state.error {
            ui.weak(locale.text("Could not save settings", "Не удалось сохранить настройки"))
                .on_hover_text(error);
        }
    }

    fn hotkeys(
        &self,
        ui: &mut Ui,
        state: Option<&PreferenceView>,
        devices: Option<&DeviceSnapshot>,
    ) {
        let locale = self.locale;
        page_header(ui, locale.text("Hotkeys", "Хоткеи"), |ui| {
            let (bounds, indicator) =
                ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
            if state.is_some_and(|view| view.connected && view.pending) {
                let message = locale.text("Saving settings…", "Сохранение настроек…");
                egui::Spinner::new().paint_at(ui, bounds.shrink(2.0));
                indicator.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::Role::ProgressIndicator, true, message)
                });
                indicator.on_hover_text(message);
            }
        });
        let Some((view, observer)) = state.zip(self.preferences.as_ref()) else {
            ui.label(locale.text("Preferences unavailable", "Настройки недоступны"));
            return;
        };
        let qualified = devices.is_some_and(|snapshot| snapshot.vendor_input == InputState::Ready);
        if !view.connected || view.snapshot.is_none() {
            ui.label(locale.text("Preferences unavailable", "Настройки недоступны"));
        } else if !qualified {
            ui.label(locale.text(
                "Hotkeys temporarily unavailable",
                "Хоткеи временно недоступны",
            ));
        }
        if let Some(snapshot) = view.snapshot {
            ui.add_enabled_ui(view.connected && !view.pending && qualified, |ui| {
                hotkey_settings(ui, locale, observer, snapshot, devices);
            });
        }
        if let Some(error) = &view.error {
            ui.weak(locale.text("Could not save settings", "Не удалось сохранить настройки"))
                .on_hover_text(error);
        }
    }

    fn integration(&mut self, ui: &mut Ui, section: Section) {
        if let Some(integrations) = &mut self.integrations {
            if let Some(PreviewDialog::Integration(preview)) = self.preview_dialog
                && integrations.open_preview(section, preview)
            {
                self.preview_dialog = None;
            }
            integrations.show(ui, self.locale, section);
        }
    }

    fn overview(&mut self, ui: &mut Ui, state: Option<&ViewState>) {
        let locale = self.locale;
        let heading = match state {
            Some(ViewState::Observing { snapshot, .. }) => snapshot
                .profile
                .as_ref()
                .map(|profile| profile.model.as_str())
                .filter(|model| !model.is_empty()),
            _ => None,
        };
        page_header(
            ui,
            heading.unwrap_or_else(|| locale.text("Overview", "Обзор")),
            |ui| {
                self.connection_action(ui, state, locale.text("Refresh", "Обновить"));
            },
        );
        render_device_status(ui, locale, state);
        if let Some(ViewState::Observing {
            snapshot, health, ..
        }) = state
        {
            render_snapshot(ui, locale, snapshot, self.controls.is_some());
            if let Some(controls) = &mut self.controls {
                controls.show(ui, locale, snapshot, *health == RuntimeHealth::Ready, false);
            }
        }
    }

    fn device(
        &mut self,
        ui: &mut Ui,
        state: Option<&ViewState>,
        preferences: Option<&PreferenceView>,
    ) {
        let locale = self.locale;
        page_header(ui, locale.text("Device", "Устройство"), |ui| {
            self.connection_action(ui, state, locale.text("Refresh", "Обновить"));
        });
        render_device_status(ui, locale, state);
        let Some(ViewState::Observing {
            snapshot, health, ..
        }) = state
        else {
            return;
        };
        let settings = self.preferences.as_ref().zip(preferences);
        crate::device_page::battery(ui, locale, &snapshot.telemetry, settings);
        if let Some(controls) = &mut self.controls {
            let ready = *health == RuntimeHealth::Ready;
            controls.show(ui, locale, snapshot, ready, true);
        }
        if let Some(nfc) = &mut self.nfc {
            if let Some(preview @ (PreviewDialog::NfcRecords | PreviewDialog::NfcEdit)) =
                self.preview_dialog
                && nfc.open_preview(matches!(preview, PreviewDialog::NfcEdit))
            {
                self.preview_dialog = None;
            }
            nfc.show(ui, locale);
        }
        if let Some(profile) = &snapshot.profile {
            crate::device_page::profile(ui, locale, profile);
        }
    }

    fn connection_action(&mut self, ui: &mut Ui, state: Option<&ViewState>, refresh_label: &str) {
        let locale = self.locale;
        match state {
            Some(ViewState::Observing { refresh, .. }) => {
                let ready = *refresh != RefreshState::Pending;
                let button = egui::Button::new(refresh_label);
                if ui.add_enabled(ready, button).clicked()
                    && let Some(observer) = &self.observer
                {
                    observer.refresh();
                }
                let (bounds, feedback) =
                    ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                if !ready {
                    egui::Spinner::new().paint_at(ui, bounds.shrink(2.0));
                } else if matches!(self.page, Page::Overview | Page::Device)
                    && let Some(controls) = &self.controls
                {
                    controls.paint_feedback(ui, feedback, locale);
                }
            }
            Some(ViewState::Connecting) => {
                ui.spinner();
            }
            _ if self.session.is_some()
                && ui.button(locale.text("Retry", "Повторить")).clicked() =>
            {
                self.connect(ui.ctx());
            }
            _ => {}
        }
    }

    fn about(&mut self, ui: &mut Ui, state: Option<&ViewState>) {
        let locale = self.locale;
        if matches!(self.preview_dialog, Some(PreviewDialog::License)) {
            self.license_open = true;
            self.preview_dialog = None;
        }
        self.license_open |= page_header(ui, locale.text("About", "О программе"), |ui| {
            ui.button(locale.text("License", "Лицензия")).clicked()
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(locale.text(
                "Developed by Koba Production",
                "Разработчик Koba Production",
            ));
            ui.hyperlink_to(
                locale.text("GitHub repository", "Репозиторий GitHub"),
                "https://github.com/KobaProduction/koba-pc-manager",
            );
        });
        #[cfg(any(windows, target_os = "linux"))]
        if let Some(updates) = &mut self.updates {
            updates.show(ui, locale);
        }
        if let Some(session) = &self.session {
            let identity = session.expected_identity();
            ui.label(format!(
                "{} {}",
                locale.text("Version", "Версия"),
                identity.version
            ));
        }
        egui::Sides::new().shrink_left().wrap().show(
            ui,
            |ui| ui.label(connection_label(locale, state)),
            |ui| {
                self.connection_action(
                    ui,
                    state,
                    locale.text("Check connection", "Проверить связь"),
                );
            },
        );
        if let Some(ViewState::Failed(error)) = state {
            ui.weak(error);
        }
        if let Some(error) = &self.connection_error {
            ui.weak(error);
        }
        if self.license_open {
            let modal = dialog(ui.ctx(), "koba-license", 560.0, |ui| {
                ui.heading(locale.text("MIT license", "Лицензия MIT"));
                egui::ScrollArea::vertical()
                    .max_height((ui.ctx().content_rect().height() - 150.0).clamp(48.0, 380.0))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(LICENSE_TEXT.as_str())
                                .wrap()
                                .selectable(true),
                        );
                    });
                dialog_footer(ui, |ui| {
                    ui.button(locale.text("Close", "Закрыть")).clicked()
                })
            });
            self.license_open = !modal.inner && !modal.should_close();
        }
    }
}

impl eframe::App for Manager {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        #[cfg(any(windows, target_os = "linux"))]
        if let Some(target) = self
            .activation
            .as_ref()
            .and_then(|instance| instance.next(ui.ctx(), _frame))
        {
            use koba_local_ipc::activation::Target;
            self.page = match target {
                Target::Current => self.page,
                Target::Overview => Page::Overview,
                Target::Updates => {
                    if let Some(updates) = &mut self.updates {
                        updates.start_check(ui.ctx());
                    }
                    Page::About
                }
            };
        }
        if let Some(controls) = &mut self.controls {
            controls.receive();
        }
        let state = self.observer.as_ref().map(Observer::current);
        let preferences = self.preferences.as_ref().map(PreferenceObserver::current);
        let snapshot = match &state {
            Some(ViewState::Observing { snapshot, .. }) => Some(snapshot),
            _ => None,
        };
        let shortcuts = self.page == Page::Hotkeys
            || snapshot.is_some_and(|snapshot| snapshot.vendor_input == InputState::Ready);
        if let Some(snapshot) = preferences.as_ref().and_then(|state| state.snapshot) {
            self.apply_preferences(ui.ctx(), snapshot);
        }
        let compact = compact_layout(ui.ctx());
        #[cfg(windows)]
        crate::window_windows::caption(ui, self.locale, |ui| {
            if compact {
                ui.add_space(10.0);
                self.compact_navigation(ui, shortcuts);
            }
        });
        self.navigation_panel(ui, shortcuts, compact);
        if let Some(observer) = &self.observer {
            observer.battery_view(
                if self.page == Page::Device
                    && ui.input(|input| input.viewport().minimized) != Some(true)
                {
                    BatteryView::Detail
                } else {
                    BatteryView::Background
                },
            );
        }
        if let Some(integrations) = &mut self.integrations {
            let visible =
                !self.capture_layout && ui.input(|input| input.viewport().minimized) != Some(true);
            let current = match self.page {
                Page::HomeAssistant => Some(Section::HomeAssistant),
                Page::Mcp => Some(Section::Mcp),
                _ => None,
            };
            integrations.select(current, visible);
        }
        let (horizontal, vertical) = if compact { (16, 11) } else { (20, 16) };
        egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(ui.style())
                    .inner_margin(egui::Margin::symmetric(0, vertical)),
            )
            .show(ui, |ui| {
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                egui::ScrollArea::vertical()
                    .id_salt(self.page)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(horizontal, 0))
                            .show(ui, |ui| match self.page {
                                Page::Overview => self.overview(ui, state.as_ref()),
                                Page::Device => {
                                    self.device(ui, state.as_ref(), preferences.as_ref())
                                }
                                Page::Hotkeys => self.hotkeys(ui, preferences.as_ref(), snapshot),
                                Page::HomeAssistant => self.integration(ui, Section::HomeAssistant),
                                Page::Mcp => self.integration(ui, Section::Mcp),
                                Page::Settings => self.settings(ui, preferences.as_ref(), snapshot),
                                Page::About => self.about(ui, state.as_ref()),
                            });
                    });
            });
        #[cfg(windows)]
        {
            let appearance_ready =
                self.preference_config.is_none() || self.applied_preferences.is_some();
            if self
                .reveal
                .as_mut()
                .is_some_and(|reveal| reveal.after_ui(ui.ctx(), appearance_ready))
            {
                self.reveal = None;
            }
        }
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }
}

fn monitor_settings(
    ui: &mut Ui,
    locale: Locale,
    observer: &PreferenceObserver,
    current: OsdMonitor,
    monitors: &[u8],
) {
    let default = locale.text("Automatic", "Автоматически");
    let label = |index: u8| format!("{} {index}", locale.text("Display", "Экран"));
    let mut choice = current;
    settings_row(
        ui,
        locale.text("Notification display", "Экран уведомлений"),
        |ui| {
            egui::ComboBox::from_id_salt("osd-monitor")
                .selected_text(current.0.map_or_else(|| default.to_owned(), label))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut choice, OsdMonitor(None), default);
                    for &index in monitors {
                        ui.selectable_value(&mut choice, OsdMonitor(Some(index)), label(index));
                    }
                });
        },
    );
    if choice != current {
        observer.change(PreferenceChange::OsdMonitor(choice));
    }
}

fn reset_settings(
    ui: &mut Ui,
    locale: Locale,
    observer: &PreferenceObserver,
    snapshot: PreferenceSnapshot,
    open: bool,
    busy: bool,
) -> bool {
    ui.separator();
    let requested = ui
        .add_enabled(
            !busy,
            egui::Button::new(locale.text("Restore default settings", "Восстановить настройки")),
        )
        .clicked();
    if !open && !requested {
        return false;
    }
    let modal = dialog(ui.ctx(), "reset-preferences", 420.0, |ui| {
        ui.heading(locale.text("Restore default settings?", "Восстановить настройки?"));
        ui.add(egui::Label::new(locale.text(
            "Restores appearance, shortcuts, tray settings and presets. On supported hardware, the current charge limit returns to 100% first.",
            "Сбрасывает оформление, действия клавиш, настройки трея и пресеты. Если ноутбук поддерживает ограничение заряда, сначала нужно подтвердить предел 100%.",
        )).wrap());
        dialog_footer(ui, |ui| {
            let restore = ui
                .add_enabled(
                    !busy,
                    egui::Button::new(locale.text("Restore", "Восстановить")),
                )
                .clicked();
            let cancel = ui.button(locale.text("Cancel", "Отмена")).clicked();
            !(cancel || restore && observer.reset_preferences(snapshot.revision))
        })
    });
    modal.inner && !modal.should_close()
}

fn render_osd_settings(
    ui: &mut Ui,
    locale: Locale,
    observer: &PreferenceObserver,
    snapshot: PreferenceSnapshot,
) {
    ui.separator();
    ui.strong(locale.text("On-screen display", "Экранные уведомления"));
    let mut enabled = snapshot.osd_enabled;
    if ui
        .checkbox(
            &mut enabled,
            locale.text("Show notifications", "Показывать уведомления"),
        )
        .changed()
    {
        observer.change(PreferenceChange::OsdEnabled(enabled));
    }
    if snapshot.osd_enabled {
        let mut position = snapshot.osd_position;
        settings_row(ui, locale.text("Position", "Положение"), |ui| {
            egui::ComboBox::from_id_salt("osd-position")
                .selected_text(position_label(locale, position))
                .show_ui(ui, |ui| {
                    for choice in OsdPosition::ALL {
                        ui.selectable_value(&mut position, choice, position_label(locale, choice));
                    }
                });
        });
        if position != snapshot.osd_position {
            observer.change(PreferenceChange::OsdPosition(position));
        }
    }
    let mut sound = snapshot.osd_sound;
    if ui
        .checkbox(
            &mut sound,
            locale.text("Play notification sound", "Звук уведомлений"),
        )
        .changed()
    {
        observer.change(PreferenceChange::OsdSound(sound));
    }
}

fn render_runtime_settings(
    ui: &mut Ui,
    locale: Locale,
    observer: &PreferenceObserver,
    snapshot: PreferenceSnapshot,
) {
    ui.separator();
    let mut tray = snapshot.tray_autostart;
    if ui
        .checkbox(
            &mut tray,
            locale.text("Start tray at sign-in", "Показывать трей при входе"),
        )
        .changed()
    {
        observer.change(PreferenceChange::TrayAutostart(tray));
    }
    let mut updates = snapshot.check_updates;
    if ui
        .checkbox(
            &mut updates,
            locale.text("Check for updates daily", "Проверять обновления ежедневно"),
        )
        .changed()
    {
        observer.change(PreferenceChange::CheckUpdates(updates));
    }
}

#[cfg(windows)]
fn render_osd_test(ui: &mut Ui, locale: Locale, controls: &mut crate::controls::Controls) {
    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                controls.available(),
                egui::Button::new(locale.text(
                    "Test on-screen notification",
                    "Проверить экранное уведомление",
                )),
            )
            .clicked()
        {
            controls.apply(koba_domain::controls::Control::PreviewOsd);
        }
        let (_, slot) = ui.allocate_exact_size(egui::vec2(18.0, 20.0), egui::Sense::hover());
        controls.paint_feedback(ui, slot, locale);
    });
}

fn tray_settings(
    ui: &mut Ui,
    locale: Locale,
    observer: &PreferenceObserver,
    snapshot: PreferenceSnapshot,
) {
    ui.separator();
    ui.strong(locale.text("Tray sections", "Разделы трея"));
    let rows = [
        ("Performance mode", "Производительность"),
        ("Internal display", "Встроенный дисплей"),
        ("Charge limit", "Порог заряда"),
        ("Battery power", "Мощность батареи"),
        ("Microphone", "Микрофон"),
        ("Connection status", "Состояние подключения"),
    ];
    egui::Grid::new("tray-sections").show(ui, |ui| {
        for (index, (en, ru)) in rows.into_iter().enumerate() {
            let mut active = snapshot.tray_sections.has(index);
            if ui.checkbox(&mut active, locale.text(en, ru)).changed() {
                observer.change(PreferenceChange::TraySections(
                    snapshot.tray_sections.with(index, active),
                ));
            }
            if index % 2 == 1 {
                ui.end_row();
            }
        }
    });
}

fn position_label(locale: Locale, position: OsdPosition) -> &'static str {
    let (en, ru) = [
        ("Top left", "Сверху слева"),
        ("Top center", "Сверху по центру"),
        ("Top right", "Сверху справа"),
        ("Center left", "Слева"),
        ("Center", "По центру"),
        ("Center right", "Справа"),
        ("Bottom left", "Снизу слева"),
        ("Bottom center", "Снизу по центру"),
        ("Bottom right", "Снизу справа"),
    ][position as usize];
    locale.text(en, ru)
}

fn hotkey_settings(
    ui: &mut Ui,
    locale: Locale,
    observer: &PreferenceObserver,
    snapshot: PreferenceSnapshot,
    devices: Option<&DeviceSnapshot>,
) {
    let mut fn_s = snapshot.fn_s;
    let mut mi_key = snapshot.mi_key;
    egui::Grid::new("vendor-hotkey-actions")
        .num_columns(2)
        .spacing([16.0, 8.0])
        .show(ui, |ui| {
            ui.label("Fn + S");
            binding_combo(
                ui,
                locale,
                "fn-s",
                &mut fn_s,
                locale.text("Cycle refresh rate", "Переключать частоту экрана"),
            );
            ui.end_row();
            ui.label(locale.text("Mi key", "Кнопка Mi"));
            binding_combo(
                ui,
                locale,
                "mi-key",
                &mut mi_key,
                locale.text("Open manager", "Открывать менеджер"),
            );
            ui.end_row();
            if devices.is_some_and(|snapshot| matches!(snapshot.performance, Observation::Ready(_)))
            {
                ui.label("Fn + K");
                ui.label(locale.text(
                    "Switch performance mode",
                    "Переключать режим производительности",
                ))
                .on_hover_text(locale.text(
                    "Handled by the firmware",
                    "Сочетание обрабатывается прошивкой",
                ));
                ui.end_row();
            }
        });
    if fn_s != snapshot.fn_s {
        observer.change(PreferenceChange::FnS(fn_s));
    } else if mi_key != snapshot.mi_key {
        observer.change(PreferenceChange::MiKey(mi_key));
    }
    if snapshot.fn_s == Binding::Default
        && let Some(devices) = devices
    {
        refresh_cycle(
            ui,
            locale,
            observer,
            snapshot.refresh_cycle,
            &devices.display_modes,
        );
    }
}

fn binding_combo(ui: &mut Ui, locale: Locale, id: &str, action: &mut Binding, default: &str) {
    let options = [
        (Binding::Default, default),
        (
            Binding::OpenManager,
            locale.text("Open manager", "Открывать менеджер"),
        ),
        (
            Binding::OpenTray,
            locale.text("Open tray", "Открывать трей"),
        ),
        (Binding::Disabled, locale.text("Disabled", "Отключено")),
    ];
    let active = options
        .iter()
        .find(|(value, _)| value == action)
        .map_or(default, |(_, label)| *label);
    egui::ComboBox::from_id_salt(id)
        .selected_text(active)
        .show_ui(ui, |ui| {
            for (binding, text) in options {
                if binding != Binding::Default && text == default {
                    continue;
                }
                ui.selectable_value(action, binding, text);
            }
        });
}

fn refresh_cycle(
    ui: &mut Ui,
    locale: Locale,
    observer: &PreferenceObserver,
    configuration: RefreshCycle,
    modes: &[u16],
) {
    if modes.is_empty() {
        return;
    }
    ui.strong(locale.text("Refresh rates in the cycle", "Частоты в цикле"));
    let defaults = [60, 120, 165];
    let mut rates = configuration.values().to_vec();
    if rates.is_empty() {
        rates = modes
            .iter()
            .copied()
            .filter(|rate| defaults.contains(rate))
            .collect();
    }
    ui.horizontal_wrapped(|ui| {
        for &rate in modes {
            let mut selected = rates.contains(&rate);
            if ui
                .checkbox(&mut selected, format!("{rate} {}", locale.text("Hz", "Гц")))
                .changed()
            {
                if selected {
                    rates.push(rate);
                } else {
                    rates.retain(|chosen| *chosen != rate);
                }
                if let Some(selection) = RefreshCycle::from_values(&rates) {
                    observer.change(PreferenceChange::RefreshCycle(selection));
                }
            }
        }
    });
}

fn render_preference_choices(
    ui: &mut Ui,
    locale: Locale,
    observer: &PreferenceObserver,
    snapshot: PreferenceSnapshot,
) {
    let mut language = snapshot.language;
    let mut theme = snapshot.theme;
    settings_row(ui, locale.text("Language", "Язык"), |ui| {
        let system = locale.text("System", "Системный");
        let language_choices = [
            (LanguagePreference::System, system),
            (LanguagePreference::English, "English"),
            (LanguagePreference::Russian, "Русский"),
        ];
        let (choices, selected) = (
            &language_choices,
            language_choices
                .iter()
                .find(|(value, _)| *value == language),
        );
        egui::ComboBox::from_id_salt("language-choice")
            .selected_text(selected.map_or(system, |(_, label)| *label))
            .show_ui(ui, |ui| {
                for &(value, label) in choices {
                    ui.selectable_value(&mut language, value, label);
                }
            });
    });
    settings_row(ui, locale.text("Appearance", "Оформление"), |ui| {
        let theme_choices = [
            (ThemePreference::System, locale.text("System", "Системное")),
            (ThemePreference::Light, locale.text("Light", "Светлое")),
            (ThemePreference::Dark, locale.text("Dark", "Тёмное")),
        ];
        let selected = theme_choices.iter().find(|(value, _)| *value == theme);
        egui::ComboBox::from_id_salt("theme-choice")
            .selected_text(selected.map_or(theme_choices[0].1, |(_, label)| *label))
            .show_ui(ui, |ui| {
                for (value, label) in theme_choices {
                    ui.selectable_value(&mut theme, value, label);
                }
            });
    });
    settings_row(
        ui,
        locale.text("Visual style", "Стиль интерфейса"),
        |ui| {
            let mut classic = snapshot.classic_design;
            egui::ComboBox::from_id_salt("visual-style")
                .selected_text(if classic {
                    locale.text("Classic", "Классический")
                } else {
                    locale.text("Modern", "Современный")
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut classic, false, locale.text("Modern", "Современный"));
                    ui.selectable_value(&mut classic, true, locale.text("Classic", "Классический"));
                });
            if classic != snapshot.classic_design {
                observer.change(PreferenceChange::ClassicDesign(classic));
            }
        },
    );
    if language != snapshot.language {
        observer.change(PreferenceChange::Language(language));
    } else if theme != snapshot.theme {
        observer.change(PreferenceChange::Theme(theme));
    }
}

fn settings_row<R>(ui: &mut Ui, label: &str, control: impl FnOnce(&mut Ui) -> R) -> R {
    let label_width = (ui.available_width() * 0.43).min(160.0);
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(label_width, ui.spacing().interact_size.y),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_width(label_width);
                ui.add(egui::Label::new(label).wrap());
            },
        );
        control(ui)
    })
    .inner
}

pub(crate) fn apply_appearance(context: &egui::Context) {
    use egui::{Color32, Theme, Visuals};
    let mut dark = Visuals::dark();
    dark.panel_fill = Color32::from_gray(27);
    dark.extreme_bg_color = Color32::from_gray(19);
    dark.weak_text_color = Some(Color32::from_gray(172));
    dark.widgets.noninteractive.bg_fill = Color32::from_gray(34);
    dark.widgets.noninteractive.bg_stroke.color = Color32::from_gray(71);
    dark.widgets.noninteractive.fg_stroke.color = Color32::from_gray(224);
    dark.widgets.inactive.bg_fill = Color32::from_gray(51);
    dark.widgets.inactive.weak_bg_fill = Color32::from_gray(51);
    dark.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, Color32::from_gray(91));
    dark.widgets.inactive.fg_stroke.color = Color32::from_gray(241);
    dark.selection.bg_fill = Color32::from_gray(221);
    dark.selection.stroke.color = Color32::from_gray(21);
    let mut light = Visuals::light();
    light.panel_fill = Color32::from_gray(246);
    light.extreme_bg_color = Color32::from_gray(235);
    light.weak_text_color = Some(Color32::from_gray(83));
    light.widgets.noninteractive.fg_stroke.color = Color32::from_gray(46);
    light.widgets.inactive.fg_stroke.color = Color32::from_gray(30);
    light.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, Color32::from_gray(155));
    light.selection.bg_fill = Color32::from_gray(32);
    light.selection.stroke.color = Color32::from_gray(249);
    context.set_visuals_of(Theme::Dark, dark);
    context.set_visuals_of(Theme::Light, light);
    context.all_styles_mut(|style| {
        let widgets = &mut style.visuals.widgets;
        for widget in [
            &mut widgets.noninteractive,
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
            &mut widgets.open,
        ] {
            widget.corner_radius = egui::CornerRadius::same(6);
        }
    });
    apply_style(context, false);
}

pub(crate) fn apply_theme(context: &egui::Context, preference: ThemePreference) {
    let theme = match preference {
        ThemePreference::System => egui::ThemePreference::System,
        ThemePreference::Light => egui::ThemePreference::Light,
        ThemePreference::Dark => egui::ThemePreference::Dark,
    };
    context.set_theme(theme);
}

pub(crate) fn apply_style(context: &egui::Context, classic: bool) {
    context.all_styles_mut(|style| {
        style.spacing.interact_size.y = if classic { 28.0 } else { 32.0 };
        style.spacing.item_spacing.y = if classic { 5.0 } else { 8.0 };
        style.spacing.combo_width = 148.0;
    });
}

pub(crate) fn connection_label(locale: Locale, state: Option<&ViewState>) -> &str {
    match state {
        Some(ViewState::Connecting) => {
            locale.text("Connecting to session…", "Подключение к сеансу…")
        }
        Some(
            ViewState::Observing {
                health: RuntimeHealth::CoreUnavailable,
                ..
            }
            | ViewState::Offline(RuntimeHealth::CoreUnavailable),
        ) => locale.text("Machine service unavailable", "Системная служба недоступна"),
        Some(
            ViewState::Observing {
                health: RuntimeHealth::VersionMismatch,
                ..
            }
            | ViewState::Offline(RuntimeHealth::VersionMismatch),
        ) => locale.text("Incompatible components", "Несовместимые компоненты"),
        Some(ViewState::Observing {
            health: RuntimeHealth::Ready,
            ..
        }) => locale.text("Connected", "Подключено"),
        Some(ViewState::Failed(_)) => {
            locale.text("Connection lost or invalid", "Ошибка подключения к сеансу")
        }
        _ => locale.text("Session unavailable", "Сеанс недоступен"),
    }
}

fn render_device_status(ui: &mut Ui, locale: Locale, state: Option<&ViewState>) {
    let Some(ViewState::Observing {
        refresh, health, ..
    }) = state
    else {
        ui.label(connection_label(locale, state));
        return;
    };
    if *health != RuntimeHealth::Ready {
        ui.weak(connection_label(locale, state));
    }
    match *refresh {
        RefreshState::Finished(RefreshResult::Failed) => {
            ui.weak(locale.text("Refresh failed", "Не удалось обновить данные"));
        }
        RefreshState::Finished(RefreshResult::TimedOut) => {
            ui.weak(locale.text("Refresh timed out", "Истекло время ожидания обновления"));
        }
        _ => {}
    }
}

fn render_snapshot(ui: &mut Ui, locale: Locale, snapshot: &DeviceSnapshot, interactive: bool) {
    let rows = observations(locale, snapshot, interactive);
    if !rows.is_empty() {
        device_card(ui, |ui| detail_rows(ui, "observed-devices", rows));
    }
}

pub(crate) fn page_header<R>(ui: &mut Ui, title: &str, action: impl FnOnce(&mut Ui) -> R) -> R {
    let (_, action) = egui::Sides::new().shrink_left().truncate().show(
        ui,
        |ui| {
            ui.add(egui::Label::new(RichText::new(title).size(25.0).strong()).truncate())
                .on_hover_text(title)
        },
        action,
    );
    ui.add_space((12.0 - ui.spacing().item_spacing.y).max(0.0));
    action
}

pub(crate) fn detail_rows<'a>(
    ui: &mut Ui,
    id: &str,
    rows: impl IntoIterator<Item = (&'a str, impl Into<egui::WidgetText>)>,
) {
    egui::Grid::new(id)
        .num_columns(2)
        .min_col_width(0.0)
        .min_row_height(0.0)
        .max_col_width((ui.available_width() - 16.0).max(0.0) / 2.0)
        .spacing([16.0, 6.0])
        .show(ui, |ui| {
            for (label, value) in rows {
                ui.add(egui::Label::new(label).wrap());
                ui.add(egui::Label::new(value.into()).wrap());
                ui.end_row();
            }
        });
}

pub(crate) fn device_card<R>(ui: &mut Ui, content: impl FnOnce(&mut Ui) -> R) -> R {
    let padding = if compact_layout(ui.ctx()) { 12.0 } else { 14.0 };
    egui::Frame::group(ui.style())
        .inner_margin(padding)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            content(ui)
        })
        .inner
}

fn dialog_footer<R>(ui: &mut Ui, content: impl FnOnce(&mut Ui) -> R) -> R {
    ui.separator();
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), content)
        .inner
}

pub(crate) fn dialog<R>(
    context: &egui::Context,
    id: &str,
    width: f32,
    content: impl FnOnce(&mut Ui) -> R,
) -> egui::ModalResponse<R> {
    let id = egui::Id::unique(id);
    egui::Modal::new(id)
        .area(egui::Modal::default_area(id).fade_in(false))
        .frame(egui::Frame::popup(&context.global_style()).inner_margin(16))
        .show(context, |ui| {
            ui.set_width(width.min((context.content_rect().width() - 56.0).max(0.0)));
            ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
            content(ui)
        })
}

pub(crate) fn compact_layout(context: &egui::Context) -> bool {
    context.content_rect().width() < 650.0
}

fn observations(
    locale: Locale,
    snapshot: &DeviceSnapshot,
    interactive: bool,
) -> Vec<(&str, RichText)> {
    let mut rows = Vec::with_capacity(5);
    observation(
        &mut rows,
        locale,
        locale.text("Battery", "Батарея"),
        &snapshot.telemetry,
        |value| battery_summary(locale, value),
    );
    if !interactive || !matches!(snapshot.charge_limit, Observation::Ready(_)) {
        observation(
            &mut rows,
            locale,
            locale.text("Charge limit", "Порог заряда"),
            &snapshot.charge_limit,
            |limit| format!("{}%", limit.percent()),
        );
    }
    if !interactive || !matches!(snapshot.performance, Observation::Ready(_)) {
        observation(
            &mut rows,
            locale,
            locale.text("Performance mode", "Производительность"),
            &snapshot.performance,
            |profile| profile_text(locale, *profile).into(),
        );
    }
    if !interactive
        || snapshot.display_modes.is_empty()
        || !matches!(snapshot.internal_display_hz, Observation::Ready(_))
    {
        observation(
            &mut rows,
            locale,
            locale.text("Internal display", "Встроенный дисплей"),
            &snapshot.internal_display_hz,
            |hz| format!("{hz} {}", locale.text("Hz", "Гц")),
        );
    }
    if !interactive
        || snapshot.vendor_input != InputState::Ready
        || !matches!(snapshot.microphone_muted, Observation::Ready(_))
    {
        observation(
            &mut rows,
            locale,
            locale.text("Microphone", "Микрофон"),
            &snapshot.microphone_muted,
            |muted| {
                if *muted {
                    locale.text("Muted", "Отключён").into()
                } else {
                    locale.text("On", "Включён").into()
                }
            },
        );
    }
    rows
}

fn observation<'a, T>(
    rows: &mut Vec<(&'a str, RichText)>,
    locale: Locale,
    label: &'a str,
    observed: &Observation<T>,
    format: impl FnOnce(&T) -> String,
) {
    let value = match observed {
        Observation::Ready(value) => format(value),
        Observation::Failed => locale.text("Read failed", "Ошибка чтения").into(),
        Observation::Denied => locale.text("Access denied", "Доступ запрещён").into(),
        Observation::Unconfirmed | Observation::OutcomeUnknown => {
            locale.text("Unconfirmed", "Не подтверждено").into()
        }
        _ => return,
    };
    rows.push((label, RichText::new(value).strong()));
}

pub(crate) fn profile_text(locale: Locale, profile: PerformanceProfile) -> &'static str {
    match profile {
        PerformanceProfile::Balanced => locale.text("Balanced", "Сбалансированный"),
        PerformanceProfile::Quiet => locale.text("Quiet", "Тихий"),
        PerformanceProfile::Performance => locale.text("Performance", "Производительный"),
        PerformanceProfile::FullSpeed => locale.text("Full speed", "Полная скорость"),
    }
}

fn battery_summary(locale: Locale, telemetry: &BatteryTelemetry) -> String {
    let mut parts = Vec::new();
    if let Some(value) = telemetry.percent {
        parts.push(format!("{value}%"));
    }
    if telemetry.charging == Some(true) {
        parts.push(locale.text("Charging", "Заряжается").into());
    } else if telemetry.discharging == Some(true) {
        parts.push(locale.text("On battery", "Работа от батареи").into());
    } else if telemetry.online == Some(true) {
        parts.push(locale.text("Plugged in", "Подключено к питанию").into());
    }
    if let Some(watts) = telemetry.rate_w.filter(|watts| watts.abs() >= 0.05) {
        parts.push(format!("{watts:.1} {}", locale.text("W", "Вт")));
    }
    if parts.is_empty() {
        locale.text("Charge unknown", "Заряд неизвестен").into()
    } else {
        parts.join(" · ")
    }
}
