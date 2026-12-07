use std::{io, sync::mpsc as desktop, thread};

use eframe::egui::{self, Context, Ui};
use koba_domain::integrations::{Change, DevicePermission, McpConnection, Permissions};
use koba_local_ipc::integrations::{AdminReply, AdminState, IntegrationClient};
use tokio::sync::{mpsc, watch};

use crate::presentation::{Locale, device_card, dialog, page_header};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Section {
    HomeAssistant,
    Mcp,
}

#[derive(Clone, Copy)]
pub(crate) enum Preview {
    Addresses,
    Pairing,
    Permissions,
}

impl Section {
    pub fn label(self) -> &'static str {
        match self {
            Self::HomeAssistant => "Home Assistant",
            Self::Mcp => "MCP",
        }
    }
}

pub struct Integrations {
    requests: mpsc::Sender<Work>,
    selected: watch::Sender<Option<Section>>,
    section: Option<Section>,
    events: desktop::Receiver<Event>,
    state: Option<AdminState>,
    error: Option<(RequestScope, String)>,
    pending: Option<RequestScope>,
    disconnected: bool,
    ha_port: Option<String>,
    mcp_port: Option<String>,
    dialog: Option<Dialog>,
    mcp_receipt: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RequestScope {
    Page(Section),
    Port(Section),
    Dialog(Section),
}

enum Work {
    Change(Change),
    PairingCode,
}

enum Event {
    Updated(AdminState),
    Complete {
        pairing: bool,
        result: io::Result<AdminReply>,
    },
    Offline,
}

enum Dialog {
    Addresses(Section),
    Credential(String),
    Pairing(Option<String>),
    Permissions(PermissionEdit),
    Create(String),
    ConfirmMode(bool),
    ChangeToken(McpConnection, TokenAction),
}

#[derive(Clone, Copy)]
enum TokenAction {
    Rotate,
    Revoke,
}

struct PermissionEdit {
    connection: Option<McpConnection>,
    values: Permissions,
}

impl Integrations {
    pub fn connect(channel: IntegrationClient, context: Context) -> io::Result<Self> {
        let (events, inbox) = desktop::channel();
        let (requests, jobs) = mpsc::channel(1);
        let (selected, page) = watch::channel(None);
        thread::Builder::new()
            .name("koba-integrations".into())
            .spawn(move || {
                let initialized = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                let result = initialized.and_then(|runtime| {
                    runtime.block_on(follow(channel, jobs, page, &events, &context))
                });
                if result.is_err() {
                    deliver(&events, &context, Event::Offline);
                }
            })?;
        Ok(Self {
            requests,
            selected,
            section: None,
            events: inbox,
            state: None,
            error: None,
            pending: None,
            disconnected: false,
            ha_port: None,
            mcp_port: None,
            dialog: None,
            mcp_receipt: None,
        })
    }

    pub fn select(&mut self, current: Option<Section>, visible: bool) {
        let lease = current.filter(|section| visible && *section == Section::HomeAssistant);
        let changed_lease = self.selected.send_if_modified(|previous| {
            if *previous == lease {
                return false;
            }
            *previous = lease;
            true
        });
        if changed_lease
            && lease.is_none()
            && let Some(Dialog::Pairing(code)) = &mut self.dialog
        {
            *code = None;
            if let Some(RequestScope::Dialog(Section::HomeAssistant)) = self.pending {
                self.pending = Some(RequestScope::Page(Section::HomeAssistant));
            }
        }
        if self.section == current {
            return;
        }
        self.section = current;
        if let Some(Dialog::Credential(receipt)) = self.dialog.take() {
            self.mcp_receipt = Some(receipt);
        }
        if current == Some(Section::Mcp) {
            self.dialog = self.mcp_receipt.take().map(Dialog::Credential);
        }
        if matches!(self.error, Some((RequestScope::Dialog(_), _))) {
            self.error = None;
        }
    }

    pub fn show(&mut self, ui: &mut Ui, locale: Locale, section: Section) {
        self.receive();
        page_header(ui, section.label(), |ui| {
            if self.state.as_ref().is_some_and(|state| match section {
                Section::HomeAssistant => state.settings.home_assistant_enabled,
                Section::Mcp => state.settings.mcp_enabled,
            }) && ui
                .button(locale.text("Connection addresses", "Адреса подключения"))
                .clicked()
            {
                self.clear_error(RequestScope::Dialog(section));
                self.dialog = Some(Dialog::Addresses(section));
            }
            progress_slot(
                ui,
                matches!(self.pending, Some(RequestScope::Page(owner) | RequestScope::Port(owner)) if owner == section),
            );
        });
        device_card(ui, |ui| self.panel(ui, locale, section));
    }

    pub(crate) fn has_state(&self) -> bool {
        self.state.is_some()
    }

    pub(crate) fn open_preview(&mut self, section: Section, preview: Preview) -> bool {
        self.receive();
        let Some(state) = &self.state else {
            return false;
        };
        self.dialog = Some(match preview {
            Preview::Addresses => Dialog::Addresses(section),
            Preview::Pairing => Dialog::Pairing(None),
            Preview::Permissions => {
                let Some(connection) = state.settings.mcp_connections.first().cloned() else {
                    return false;
                };
                Dialog::Permissions(PermissionEdit {
                    values: connection.permissions,
                    connection: Some(connection),
                })
            }
        });
        true
    }

    fn panel(&mut self, ui: &mut Ui, locale: Locale, section: Section) {
        let Some(state) = self.state.clone() else {
            ui.label(if self.disconnected {
                locale.text("Session unavailable", "Сеанс недоступен")
            } else {
                locale.text("Connecting to the session…", "Подключение к сеансу…")
            });
            self.show_dialog(ui.ctx(), locale, section, None);
            return;
        };
        let settings = &state.settings;
        let enabled = match section {
            Section::HomeAssistant => settings.home_assistant_enabled,
            Section::Mcp => settings.mcp_enabled,
        };
        let scope = RequestScope::Page(section);
        ui.scope(|ui| {
            lock_pending(ui, self.pending.is_some());
            let mut active = enabled;
            if ui
                .checkbox(
                    &mut active,
                    locale.text("Enable integration", "Включить интеграцию"),
                )
                .changed()
            {
                let change = match section {
                    Section::HomeAssistant => Change::EnableHomeAssistant(active),
                    Section::Mcp => Change::EnableMcp(active),
                };
                self.submit(scope, Work::Change(change));
            }
            if enabled {
                self.connection_settings(ui, locale, section, &state);
            }
        });
        self.feedback(ui, locale, scope);
        self.show_dialog(ui.ctx(), locale, section, Some(&state));
    }

    fn connection_settings(
        &mut self,
        ui: &mut Ui,
        locale: Locale,
        section: Section,
        state: &AdminState,
    ) {
        let settings = &state.settings;
        let (port, draft, change): (_, _, fn(u16) -> Change) = match section {
            Section::HomeAssistant => (
                settings.home_assistant_port,
                &mut self.ha_port,
                Change::HomeAssistantPort,
            ),
            Section::Mcp => (settings.mcp_port, &mut self.mcp_port, Change::McpPort),
        };
        let scope = RequestScope::Port(section);
        match edit_port(ui, locale, port, draft) {
            PortAction::Apply(port) => self.submit(scope, Work::Change(change(port))),
            PortAction::Edited => self.clear_error(scope),
            PortAction::Idle => {}
        }
        self.feedback(ui, locale, scope);
        match section {
            Section::HomeAssistant => self.home_assistant(ui, locale, state),
            Section::Mcp => self.mcp(ui, locale, state),
        }
    }

    fn home_assistant(&mut self, ui: &mut Ui, locale: Locale, state: &AdminState) {
        let settings = &state.settings;
        ui.weak(if state.home_assistant_ready {
            locale.text(
                "Keep this page open while adding the PC in Home Assistant.",
                "Для подключения оставьте страницу открытой и выберите компьютер в Home Assistant.",
            )
        } else {
            locale.text(
                "Connection is not ready yet.",
                "Подключение пока недоступно.",
            )
        });
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(locale.text("Permissions", "Разрешения"))
                .clicked()
            {
                self.dialog = Some(Dialog::Permissions(PermissionEdit {
                    connection: None,
                    values: settings.home_assistant_permissions,
                }));
            }
            if ui
                .add_enabled(
                    state.home_assistant_ready,
                    egui::Button::new(locale.text("Pairing code", "Код подключения")),
                )
                .clicked()
            {
                self.dialog = Some(Dialog::Pairing(None));
            }
        });
    }

    fn mcp(&mut self, ui: &mut Ui, locale: Locale, state: &AdminState) {
        let settings = &state.settings;
        let mut lan = settings.mcp_lan;
        if ui
            .add_enabled(
                !settings.mcp_anonymous,
                egui::Checkbox::new(
                    &mut lan,
                    locale.text(
                        "Allow access from the local network",
                        "Разрешить доступ из локальной сети",
                    ),
                ),
            )
            .changed()
        {
            self.submit(
                RequestScope::Page(Section::Mcp),
                Work::Change(Change::McpLan(lan)),
            );
        }
        integration_row(ui, locale, authentication_label(locale), |ui, label| {
            egui::ComboBox::from_id_salt("mcp-authentication")
                .selected_text(authentication(locale, settings.mcp_anonymous))
                .show_ui(ui, |ui| {
                    for mode in [false, true] {
                        if ui
                            .selectable_label(
                                settings.mcp_anonymous == mode,
                                authentication(locale, mode),
                            )
                            .clicked()
                            && settings.mcp_anonymous != mode
                        {
                            self.dialog = Some(Dialog::ConfirmMode(mode));
                        }
                    }
                })
                .response
                .labelled_by(label);
        });
        if !state.mcp_ready {
            ui.weak(locale.text(
                "MCP is not ready to accept connections.",
                "MCP пока не принимает подключения.",
            ));
        }
        if settings.mcp_anonymous {
            ui.weak(locale.text(
                "Local read-only access.",
                "Локальный доступ только для чтения.",
            ));
            return;
        }
        ui.separator();
        ui.strong(locale.text("Client connections", "Подключения клиентов"));
        for connection in &settings.mcp_connections {
            self.connection_row(ui, locale, connection);
        }
        if ui
            .button(locale.text("Create connection", "Создать подключение"))
            .clicked()
        {
            self.dialog = Some(Dialog::Create(String::new()));
        }
    }

    fn connection_row(&mut self, ui: &mut Ui, locale: Locale, connection: &McpConnection) {
        ui.add(egui::Label::new(egui::RichText::new(&connection.name).strong()).wrap());
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(locale.text("Permissions", "Разрешения"))
                .clicked()
            {
                self.dialog = Some(Dialog::Permissions(PermissionEdit {
                    connection: Some(connection.clone()),
                    values: connection.permissions,
                }));
            }
            for (name, action) in [
                (
                    locale.text("Replace token", "Заменить токен"),
                    TokenAction::Rotate,
                ),
                (locale.text("Revoke", "Отозвать"), TokenAction::Revoke),
            ] {
                if ui.button(name).clicked() {
                    self.dialog = Some(Dialog::ChangeToken(connection.clone(), action));
                }
            }
        });
        ui.separator();
    }

    fn show_dialog(
        &mut self,
        ctx: &Context,
        locale: Locale,
        section: Section,
        state: Option<&AdminState>,
    ) {
        let Some(mut active) = self.dialog.take() else {
            return;
        };
        let scope = RequestScope::Dialog(section);
        let busy = self.pending == Some(scope);
        let ready = state.is_some() && self.pending.is_none();
        let width = if matches!(active, Dialog::Addresses(_)) {
            510.0
        } else {
            420.0
        };
        let result = dialog(ctx, "integration-dialog", width, |ui| {
            let controls = DialogControls {
                ready,
                busy,
                error: self.request_error(scope),
            };
            lock_pending(ui, busy);
            match &mut active {
                Dialog::Addresses(section) => addresses(ui, locale, state, *section),
                Dialog::Credential(credential) => copy_credential(ui, locale, credential),
                Dialog::Pairing(code) => pairing_dialog(
                    ui,
                    locale,
                    code.as_deref(),
                    state.is_some_and(|state| state.home_assistant_ready),
                    controls,
                ),
                Dialog::Permissions(edit) => permissions(ui, locale, edit, controls),
                Dialog::Create(name) => create_connection(ui, locale, name, controls),
                Dialog::ConfirmMode(mode) => confirm_authentication(ui, locale, *mode, controls),
                Dialog::ChangeToken(connection, action) => {
                    change_token(ui, locale, connection, *action, controls)
                }
            }
        });
        match result.inner {
            DialogAction::Stay if busy || !result.should_close() => self.dialog = Some(active),
            DialogAction::Commit(change) => {
                self.dialog = Some(active);
                self.submit(scope, Work::Change(change));
            }
            DialogAction::GeneratePairing => {
                self.dialog = Some(active);
                self.submit(scope, Work::PairingCode);
            }
            _ => self.clear_error(scope),
        }
    }

    fn receive(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Updated(state) => {
                    self.state = Some(state);
                    self.disconnected = false;
                }
                Event::Complete { pairing, result } => self.finish_request(pairing, result),
                Event::Offline => {
                    self.state = None;
                    self.disconnected = true;
                    if let Some(Dialog::Pairing(code)) = &mut self.dialog {
                        *code = None;
                    }
                    if let Some(scope) = self.pending.take() {
                        self.error = Some((scope, "unavailable".into()));
                    }
                }
            }
        }
    }

    fn finish_request(&mut self, pairing: bool, result: io::Result<AdminReply>) {
        let Some(scope) = self.pending.take() else {
            return;
        };
        let feedback = match scope {
            RequestScope::Dialog(owner) if self.section != Some(owner) || self.dialog.is_none() => {
                RequestScope::Page(owner)
            }
            _ => scope,
        };
        let Ok(reply) = result else {
            self.error = Some((feedback, "unavailable".into()));
            return;
        };
        self.state = Some(reply.state);
        if let Some(error) = reply.error {
            self.error = Some((feedback, error));
            return;
        }
        match scope {
            RequestScope::Port(Section::HomeAssistant) => self.ha_port = None,
            RequestScope::Port(Section::Mcp) => self.mcp_port = None,
            RequestScope::Dialog(section) => {
                self.finish_dialog(section, pairing, reply.issued_credential)
            }
            _ => {}
        }
    }

    fn finish_dialog(&mut self, section: Section, pairing: bool, credential: Option<String>) {
        if section == Section::Mcp
            && let Some(credential) = credential
        {
            if self.section == Some(section) {
                self.dialog = Some(Dialog::Credential(credential));
            } else {
                self.mcp_receipt = Some(credential);
            }
            return;
        }
        if self.section != Some(section) {
            return;
        }
        if pairing && matches!(self.dialog, Some(Dialog::Pairing(_))) {
            if let Some(credential) = credential {
                self.dialog = Some(Dialog::Pairing(Some(credential)));
            } else {
                self.error = Some((RequestScope::Dialog(section), "pairing-closed".into()));
            }
        } else if !pairing {
            self.dialog = None;
        }
    }

    fn submit(&mut self, scope: RequestScope, job: Work) {
        if self.pending.is_some() {
            return;
        }
        if self.requests.try_send(job).is_ok() {
            self.pending = Some(scope);
            self.error = None;
        } else {
            self.error = Some((scope, "unavailable".into()));
        }
    }

    fn request_error(&self, scope: RequestScope) -> Option<&str> {
        self.error
            .as_ref()
            .filter(|(owner, _)| *owner == scope)
            .map(|(_, error)| error.as_str())
    }

    fn feedback(&self, ui: &mut Ui, locale: Locale, scope: RequestScope) {
        if let Some(error) = self.request_error(scope) {
            error_label(ui, admin_error(locale, error));
        }
    }

    fn clear_error(&mut self, scope: RequestScope) {
        if self.request_error(scope).is_some() {
            self.error = None;
        }
    }
}

async fn follow(
    channel: IntegrationClient,
    mut work: mpsc::Receiver<Work>,
    mut page: watch::Receiver<Option<Section>>,
    feedback: &desktop::Sender<Event>,
    context: &Context,
) -> io::Result<()> {
    loop {
        match connect_updates(&channel, &mut work, &mut page, feedback, context).await {
            Ok(()) => return Ok(()),
            Err(_) => deliver(feedback, context, Event::Offline),
        }
        if !koba_local_ipc::wait_for_reconciliation(&mut work).await {
            return Ok(());
        }
    }
}

async fn connect_updates(
    channel: &IntegrationClient,
    work: &mut mpsc::Receiver<Work>,
    page: &mut watch::Receiver<Option<Section>>,
    feedback: &desktop::Sender<Event>,
    context: &Context,
) -> io::Result<()> {
    let mut observation = channel.subscribe().await?;
    let selected = *page.borrow_and_update();
    let mut lease = if selected == Some(Section::HomeAssistant) {
        channel.pairing_lease().await.ok()
    } else {
        None
    };
    loop {
        tokio::select! {
            change = page.changed() => {
                change.map_err(io::Error::other)?;
                let selected = *page.borrow_and_update();
                lease = if selected == Some(Section::HomeAssistant) {
                    channel.pairing_lease().await.ok()
                } else {
                    None
                };
            }
            update = observation.changed() => deliver(feedback, context, Event::Updated(update?.state)),
            request = work.recv() => {
                let Some(request) = request else { return Ok(()) };
                let pairing = matches!(request, Work::PairingCode);
                let result = match request {
                    Work::Change(change) => channel.change(change).await,
                    Work::PairingCode if lease.is_some() => channel.pairing_code().await,
                    Work::PairingCode => Err(io::Error::other("pairing page is closed")),
                };
                deliver(feedback, context, Event::Complete { pairing, result });
            }
        }
    }
}

fn deliver(feedback: &desktop::Sender<Event>, context: &Context, event: Event) {
    if feedback.send(event).is_ok() {
        context.request_repaint();
    }
}

enum PortAction {
    Idle,
    Edited,
    Apply(u16),
}

fn authentication_label(locale: Locale) -> &'static str {
    locale.text("Authentication", "Аутентификация")
}

fn integration_row<R>(
    ui: &mut Ui,
    locale: Locale,
    label: &str,
    content: impl FnOnce(&mut Ui, egui::Id) -> R,
) -> R {
    let title_size = ui
        .painter()
        .layout_no_wrap(
            authentication_label(locale).into(),
            egui::TextStyle::Body.resolve(ui.style()),
            ui.visuals().text_color(),
        )
        .size()
        .x;
    let width = title_size.min(ui.available_width() * 0.38);
    ui.horizontal(|ui| {
        let response = ui.allocate_ui_with_layout(
            egui::vec2(width, ui.spacing().interact_size.y),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_width(width);
                ui.add(egui::Label::new(label).wrap())
            },
        );
        content(ui, response.inner.id)
    })
    .inner
}

fn edit_port(ui: &mut Ui, locale: Locale, actual: u16, draft: &mut Option<String>) -> PortAction {
    let actual = actual.to_string();
    let mut value = draft.clone().unwrap_or_else(|| actual.clone());
    let caption = locale.text("Port", "Порт");
    let action = integration_row(ui, locale, caption, |ui, label| {
        ui.horizontal_wrapped(|ui| {
            let field = ui
                .add(
                    egui::TextEdit::singleline(&mut value)
                        .align(egui::Align2::LEFT_CENTER)
                        .desired_width(76.0)
                        .char_limit(5),
                )
                .labelled_by(label);
            let changed = field.changed();
            if changed {
                *draft = (value != actual).then_some(value.clone());
            }
            if draft.is_some() {
                let port = parse_port(&value);
                let apply = ui.add_enabled(
                    port.is_some(),
                    egui::Button::new(locale.text("Apply", "Применить")),
                );
                if ui.button(locale.text("Cancel", "Отмена")).clicked() {
                    *draft = None;
                    return PortAction::Edited;
                }
                if let Some(port) = port.filter(|_| apply.clicked()) {
                    return PortAction::Apply(port);
                }
            }
            if changed {
                PortAction::Edited
            } else {
                PortAction::Idle
            }
        })
        .inner
    });
    if draft
        .as_deref()
        .is_some_and(|value| parse_port(value).is_none())
    {
        error_label(ui, admin_error(locale, "invalid-port"));
    }
    action
}

fn parse_port(value: &str) -> Option<u16> {
    value.parse::<u16>().ok().filter(|port| *port >= 1024)
}

enum DialogAction {
    Stay,
    Close,
    Commit(Change),
    GeneratePairing,
}

#[derive(Clone, Copy)]
struct DialogControls<'a> {
    ready: bool,
    busy: bool,
    error: Option<&'a str>,
}

fn lock_pending(ui: &mut Ui, busy: bool) {
    if busy {
        ui.visuals_mut().disabled_alpha = 1.0;
        ui.disable();
    }
}

fn progress_slot(ui: &mut Ui, busy: bool) {
    let (slot, _) = ui.allocate_exact_size(egui::Vec2::splat(18.0), egui::Sense::hover());
    if busy {
        egui::Spinner::new().paint_at(ui, slot.shrink(2.0));
    }
}

fn error_label(ui: &mut Ui, error: &str) {
    ui.add(egui::Label::new(egui::RichText::new(error).color(ui.visuals().error_fg_color)).wrap());
}

fn pairing_dialog(
    ui: &mut Ui,
    locale: Locale,
    code: Option<&str>,
    available: bool,
    controls: DialogControls<'_>,
) -> DialogAction {
    ui.heading(locale.text("Pairing code", "Код подключения"));
    ui.label(locale.text(
        "Paste the code in Home Assistant within five minutes. Keep this page open.",
        "Вставьте код в Home Assistant в течение пяти минут. Оставьте эту страницу открытой.",
    ));
    if let Some(code) = code {
        copy_row(ui, locale, code);
    }
    if !available && controls.error.is_none() {
        ui.weak(admin_error(locale, "pairing-closed"));
    }
    let caption = if code.is_some() {
        locale.text("Replace pairing code", "Создать новый код")
    } else {
        locale.text("Generate pairing code", "Создать код подключения")
    };
    dialog_actions(
        ui,
        locale,
        controls,
        locale.text("Close", "Закрыть"),
        caption,
        available,
        DialogAction::GeneratePairing,
    )
}

fn addresses(
    ui: &mut Ui,
    locale: Locale,
    state: Option<&AdminState>,
    section: Section,
) -> DialogAction {
    ui.heading(locale.text("Connection addresses", "Адреса подключения"));
    let Some(state) = state else {
        ui.label(locale.text("Session unavailable", "Сеанс недоступен"));
        return footer(ui, |_| {}, |ui| close(ui, locale));
    };
    let ready = match section {
        Section::HomeAssistant => state.home_assistant_ready,
        Section::Mcp => state.mcp_ready,
    };
    if !ready {
        ui.weak(admin_error(locale, "pairing-closed"));
    }
    let rows = match section {
        Section::HomeAssistant => state
            .addresses
            .iter()
            .map(|host| {
                format!(
                    "wss://{}:{}/redmibook/v1",
                    url_host(host),
                    state.settings.home_assistant_port
                )
            })
            .collect::<Vec<_>>(),
        Section::Mcp if state.settings.mcp_lan => state
            .addresses
            .iter()
            .map(|host| format!("https://{}:{}/mcp", url_host(host), state.settings.mcp_port))
            .collect(),
        Section::Mcp => vec![format!("http://localhost:{}/mcp", state.settings.mcp_port)],
    };
    if rows.is_empty() {
        ui.weak(locale.text("No connection addresses", "Нет адресов подключения"));
    } else {
        egui::ScrollArea::vertical()
            .max_height(ui.ctx().content_rect().height() * 0.42)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for row in rows {
                    copy_row(ui, locale, &row);
                }
            });
    }
    footer(
        ui,
        |ui| {
            if section == Section::Mcp
                && let Some(authority) = &state.mcp_authority
                && ui
                    .add(
                        egui::Button::new(
                            locale.text("Copy trust certificate", "Копировать сертификат доверия"),
                        )
                        .wrap(),
                    )
                    .clicked()
            {
                ui.ctx().copy_text(authority.clone());
            }
        },
        |ui| close(ui, locale),
    )
}

fn url_host(host: &str) -> std::borrow::Cow<'_, str> {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]").into()
    } else {
        host.into()
    }
}

fn copy_row(ui: &mut Ui, locale: Locale, value: &str) {
    egui::Frame::group(ui.style())
        .inner_margin(10.0)
        .show(ui, |ui| {
            egui::Sides::new().shrink_left().wrap().show(
                ui,
                |ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(value).monospace())
                            .wrap()
                            .selectable(true),
                    )
                },
                |ui| {
                    if ui.button(locale.text("Copy", "Копировать")).clicked() {
                        ui.ctx().copy_text(value.to_owned());
                    }
                },
            );
        });
}

fn copy_credential(ui: &mut Ui, locale: Locale, credential: &str) -> DialogAction {
    ui.heading(locale.text("Connection key", "Ключ подключения"));
    copy_row(ui, locale, credential);
    footer(ui, |_| {}, |ui| close(ui, locale))
}

fn permissions(
    ui: &mut Ui,
    locale: Locale,
    edit: &mut PermissionEdit,
    controls: DialogControls<'_>,
) -> DialogAction {
    ui.heading(locale.text("Permissions", "Разрешения"));
    let reserved = if controls.error.is_some() {
        190.0
    } else {
        150.0
    };
    egui::ScrollArea::vertical()
        .max_height((ui.ctx().content_rect().height() - reserved).max(64.0))
        .auto_shrink([false, true])
        .show(ui, |ui| permission_fields(ui, locale, edit));
    let (change, valid) = match &mut edit.connection {
        Some(connection) => {
            connection.permissions = edit.values;
            (
                Change::EditMcpConnection(connection.clone()),
                valid_connection_name(&connection.name),
            )
        }
        None => (Change::HomeAssistantPermissions(edit.values), true),
    };
    confirm(
        ui,
        locale,
        controls,
        locale.text("Save", "Сохранить"),
        change,
        valid,
    )
}

fn permission_fields(ui: &mut Ui, locale: Locale, edit: &mut PermissionEdit) {
    if let Some(connection) = &mut edit.connection {
        connection_name(ui, locale, &mut connection.name);
        if !valid_connection_name(&connection.name) {
            error_label(ui, invalid_connection_name(locale));
        }
        ui.checkbox(
            &mut edit.values.read,
            locale.text("Read device state", "Читать состояние устройства"),
        );
    }
    for (permission, en, ru) in [
        (
            DevicePermission::Brightness,
            "Change brightness",
            "Изменять яркость",
        ),
        (
            DevicePermission::Volume,
            "Change volume and mute",
            "Управлять громкостью и звуком",
        ),
        (
            DevicePermission::Playback,
            "Control playback",
            "Управлять воспроизведением",
        ),
        (
            DevicePermission::Performance,
            "Change performance mode",
            "Менять режим производительности",
        ),
        (
            DevicePermission::PowerScheme,
            "Change Windows power plan",
            "Менять схему питания Windows",
        ),
    ] {
        let mut on = edit.values.device(permission);
        if ui.checkbox(&mut on, locale.text(en, ru)).changed() {
            edit.values.set_device(permission, on);
        }
    }
    if edit.connection.is_none() {
        for (permission, en, ru) in [
            (
                DevicePermission::ChargeLimit,
                "Change charge limit",
                "Менять порог заряда",
            ),
            (
                DevicePermission::EnergySaver,
                "Change energy saver",
                "Управлять энергосбережением",
            ),
        ] {
            let mut on = edit.values.device(permission);
            if ui.checkbox(&mut on, locale.text(en, ru)).changed() {
                edit.values.set_device(permission, on);
            }
        }
    }
    ui.checkbox(
        &mut edit.values.lock,
        locale.text("Lock the PC", "Блокировать компьютер"),
    );
    ui.checkbox(
        &mut edit.values.shutdown,
        locale.text("Allow orderly shutdown", "Разрешить выключение компьютера"),
    );
}

fn create_connection(
    ui: &mut Ui,
    locale: Locale,
    name: &mut String,
    controls: DialogControls<'_>,
) -> DialogAction {
    ui.heading(locale.text("Create connection", "Создать подключение"));
    connection_name(ui, locale, name);
    let valid = valid_connection_name(name);
    if !name.is_empty() && !valid {
        error_label(ui, invalid_connection_name(locale));
    }
    confirm(
        ui,
        locale,
        controls,
        locale.text("Create", "Создать"),
        Change::CreateMcpConnection(name.trim().to_owned()),
        valid,
    )
}

fn connection_name(ui: &mut Ui, locale: Locale, name: &mut String) {
    ui.horizontal(|ui| {
        let label = ui.label(locale.text("Name", "Название"));
        ui.add(
            egui::TextEdit::singleline(name)
                .align(egui::Align2::LEFT_CENTER)
                .desired_width(ui.available_width())
                .char_limit(256),
        )
        .labelled_by(label.id);
    });
}

fn valid_connection_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
}

fn invalid_connection_name(locale: Locale) -> &'static str {
    locale.text(
        "Enter a name of up to 256 bytes without control characters.",
        "Введите непустое название до 256 байт без управляющих символов.",
    )
}

fn confirm_authentication(
    ui: &mut Ui,
    locale: Locale,
    mode: bool,
    controls: DialogControls<'_>,
) -> DialogAction {
    ui.heading(locale.text("Change authentication?", "Изменить аутентификацию?"));
    ui.label(authentication(locale, mode));
    confirm(
        ui,
        locale,
        controls,
        locale.text("Confirm", "Подтвердить"),
        Change::McpAnonymous(mode),
        true,
    )
}

fn change_token(
    ui: &mut Ui,
    locale: Locale,
    connection: &McpConnection,
    action: TokenAction,
    controls: DialogControls<'_>,
) -> DialogAction {
    let (heading, button, change) = match action {
        TokenAction::Rotate => (
            locale.text("Replace the token?", "Заменить токен?"),
            locale.text("Replace token", "Заменить токен"),
            Change::RotateMcpConnection(connection.id.clone()),
        ),
        TokenAction::Revoke => (
            locale.text("Revoke this connection?", "Отозвать подключение?"),
            locale.text("Revoke", "Отозвать"),
            Change::DeleteMcpConnection(connection.id.clone()),
        ),
    };
    ui.heading(heading);
    ui.label(&connection.name);
    ui.label(locale.text(
        "The current token will stop working.",
        "Текущий токен перестанет работать.",
    ));
    confirm(ui, locale, controls, button, change, true)
}

fn close(ui: &mut Ui, locale: Locale) -> DialogAction {
    if ui.button(locale.text("Close", "Закрыть")).clicked() {
        DialogAction::Close
    } else {
        DialogAction::Stay
    }
}

fn confirm(
    ui: &mut Ui,
    locale: Locale,
    controls: DialogControls<'_>,
    label: &str,
    change: Change,
    enabled: bool,
) -> DialogAction {
    dialog_actions(
        ui,
        locale,
        controls,
        locale.text("Cancel", "Отмена"),
        label,
        enabled,
        DialogAction::Commit(change),
    )
}

fn dialog_actions(
    ui: &mut Ui,
    locale: Locale,
    controls: DialogControls<'_>,
    cancel: &str,
    action: &str,
    enabled: bool,
    outcome: DialogAction,
) -> DialogAction {
    if let Some(error) = controls.error {
        error_label(ui, admin_error(locale, error));
    }
    footer(
        ui,
        |_| {},
        |ui| {
            let apply = ui.add_enabled(controls.ready && enabled, egui::Button::new(action));
            let cancel = ui.button(cancel);
            progress_slot(ui, controls.busy);
            if apply.clicked() {
                outcome
            } else if cancel.clicked() {
                DialogAction::Close
            } else {
                DialogAction::Stay
            }
        },
    )
}

fn footer<R>(ui: &mut Ui, left: impl FnOnce(&mut Ui), right: impl FnOnce(&mut Ui) -> R) -> R {
    ui.separator();
    egui::Sides::new()
        .shrink_left()
        .wrap()
        .show(ui, left, right)
        .1
}

fn authentication(locale: Locale, anonymous: bool) -> &'static str {
    if anonymous {
        locale.text("No authentication", "Без аутентификации")
    } else {
        "Bearer token"
    }
}

fn admin_error(locale: Locale, error: &str) -> &str {
    match error {
        "invalid-port" => locale.text(
            "Enter a port between 1024 and 65535.",
            "Укажите порт от 1024 до 65535.",
        ),
        "shared-port" => locale.text(
            "The other integration uses this port.",
            "Этот порт занят другой интеграцией.",
        ),
        "anonymous-requires-local" => locale.text(
            "Select Bearer token before enabling network access.",
            "Выберите Bearer token для доступа из сети.",
        ),
        "tls-unavailable" | "pairing-closed" => {
            locale.text("Pairing is unavailable.", "Подключение пока недоступно.")
        }
        "missing-connection" => locale.text(
            "This connection no longer exists.",
            "Этого подключения больше нет.",
        ),
        "invalid-connection" => locale.text(
            "Could not create a connection. Check its name and the number of existing connections.",
            "Не удалось создать подключение. Проверьте название и количество подключений.",
        ),
        "unavailable" => locale.text(
            "The session did not respond. Try again when it is available.",
            "Сеанс не ответил. Повторите попытку, когда соединение восстановится.",
        ),
        _ => locale.text(
            "Could not apply the change.",
            "Не удалось применить изменение.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn admin_state() -> AdminState {
        AdminState {
            settings: Default::default(),
            addresses: Vec::new(),
            home_assistant_ready: true,
            mcp_ready: true,
            mcp_authority: None,
        }
    }

    fn fixture(section: Section) -> (Integrations, mpsc::Receiver<Work>, desktop::Sender<Event>) {
        let (events, inbox) = desktop::channel();
        let (requests, jobs) = mpsc::channel(1);
        let (selected, _) = watch::channel((section == Section::HomeAssistant).then_some(section));
        let integrations = Integrations {
            requests,
            selected,
            section: Some(section),
            events: inbox,
            state: Some(admin_state()),
            error: None,
            pending: None,
            disconnected: false,
            ha_port: None,
            mcp_port: None,
            dialog: None,
            mcp_receipt: None,
        };
        (integrations, jobs, events)
    }

    #[test]
    fn rejected_port_can_be_retried_without_retyping() {
        let (mut ui, mut jobs, _) = fixture(Section::Mcp);
        let scope = RequestScope::Port(Section::Mcp);
        ui.mcp_port = Some("9123".into());
        ui.ha_port = Some("9000".into());

        ui.submit(scope, Work::Change(Change::McpPort(9123)));
        assert!(matches!(
            jobs.try_recv(),
            Ok(Work::Change(Change::McpPort(9123)))
        ));
        ui.finish_request(
            false,
            Ok(AdminReply {
                state: admin_state(),
                error: Some("shared-port".into()),
                issued_credential: None,
            }),
        );
        assert_eq!(ui.mcp_port.as_deref(), Some("9123"));
        assert_eq!(ui.request_error(scope), Some("shared-port"));
        assert_eq!(
            ui.request_error(RequestScope::Port(Section::HomeAssistant)),
            None
        );

        ui.submit(scope, Work::Change(Change::McpPort(9123)));
        let mut applied = admin_state();
        applied.settings.mcp_port = 9123;
        ui.finish_request(
            false,
            Ok(AdminReply {
                state: applied,
                error: None,
                issued_credential: None,
            }),
        );
        assert_eq!(ui.state.unwrap().settings.mcp_port, 9123);
        assert_eq!(ui.mcp_port, None);
        assert_eq!(ui.ha_port.as_deref(), Some("9000"));
    }

    #[test]
    fn rejected_name_and_disconnect_keep_the_open_draft() {
        let (mut ui, mut jobs, events) = fixture(Section::Mcp);
        let scope = RequestScope::Dialog(Section::Mcp);
        ui.dialog = Some(Dialog::Create("Имя для проверки".into()));
        let job = || Work::Change(Change::CreateMcpConnection("Имя для проверки".into()));
        ui.submit(scope, job());
        assert!(jobs.try_recv().is_ok());
        ui.finish_request(
            false,
            Ok(AdminReply {
                state: admin_state(),
                error: Some("invalid-connection".into()),
                issued_credential: None,
            }),
        );
        assert!(matches!(&ui.dialog, Some(Dialog::Create(name)) if name == "Имя для проверки"));
        assert_eq!(ui.request_error(scope), Some("invalid-connection"));

        ui.submit(scope, job());
        assert!(jobs.try_recv().is_ok());
        assert!(events.send(Event::Offline).is_ok());
        ui.receive();
        assert!(matches!(&ui.dialog, Some(Dialog::Create(name)) if name == "Имя для проверки"));
        assert_eq!(ui.request_error(scope), Some("unavailable"));
        assert!(ui.pending.is_none());
    }

    #[test]
    fn pairing_error_stays_in_dialog_and_success_replaces_code() {
        let (mut ui, mut jobs, _) = fixture(Section::HomeAssistant);
        let scope = RequestScope::Dialog(Section::HomeAssistant);
        ui.dialog = Some(Dialog::Pairing(Some("previous fixture".into())));
        ui.submit(scope, Work::PairingCode);
        assert!(matches!(jobs.try_recv(), Ok(Work::PairingCode)));
        ui.finish_request(true, Err(io::Error::other("fixture failure")));
        assert!(
            matches!(&ui.dialog, Some(Dialog::Pairing(Some(code))) if code == "previous fixture")
        );
        assert_eq!(ui.request_error(scope), Some("unavailable"));

        ui.submit(scope, Work::PairingCode);
        ui.finish_request(
            true,
            Ok(AdminReply {
                state: admin_state(),
                error: None,
                issued_credential: Some("new fixture".into()),
            }),
        );
        assert!(matches!(&ui.dialog, Some(Dialog::Pairing(Some(code))) if code == "new fixture"));
        assert_eq!(ui.request_error(scope), None);
    }

    #[test]
    fn mcp_receipt_survives_minimize_and_other_pages() {
        let (mut ui, mut jobs, _) = fixture(Section::Mcp);
        let scope = RequestScope::Dialog(Section::Mcp);
        ui.dialog = Some(Dialog::Create("Test connection".into()));
        ui.submit(
            scope,
            Work::Change(Change::CreateMcpConnection("Test connection".into())),
        );
        assert!(jobs.try_recv().is_ok());
        ui.select(Some(Section::Mcp), false);
        assert!(matches!(ui.dialog, Some(Dialog::Create(_))));
        assert!(ui.pending == Some(scope));

        ui.select(Some(Section::HomeAssistant), true);
        assert!(*ui.selected.borrow() == Some(Section::HomeAssistant));
        ui.select(Some(Section::HomeAssistant), false);
        assert!(ui.selected.borrow().is_none());
        ui.finish_request(
            false,
            Ok(AdminReply {
                state: admin_state(),
                error: None,
                issued_credential: Some("fixture receipt".into()),
            }),
        );
        assert!(ui.dialog.is_none());
        ui.select(Some(Section::Mcp), true);
        assert!(
            matches!(&ui.dialog, Some(Dialog::Credential(receipt)) if receipt == "fixture receipt")
        );
        assert!(ui.mcp_receipt.is_none());
        assert!(ui.selected.borrow().is_none());
    }

    #[test]
    fn minimizing_does_not_detach_home_assistant_permission_acknowledgement() {
        let (mut ui, mut jobs, _) = fixture(Section::HomeAssistant);
        let scope = RequestScope::Dialog(Section::HomeAssistant);
        let state = admin_state();
        let values = state.settings.home_assistant_permissions;
        ui.dialog = Some(Dialog::Permissions(PermissionEdit {
            connection: None,
            values,
        }));
        ui.submit(
            scope,
            Work::Change(Change::HomeAssistantPermissions(values)),
        );
        assert!(jobs.try_recv().is_ok());
        ui.select(Some(Section::HomeAssistant), false);
        assert!(ui.selected.borrow().is_none());
        assert!(ui.pending == Some(scope));
        ui.finish_request(
            false,
            Ok(AdminReply {
                state,
                error: None,
                issued_credential: None,
            }),
        );
        assert!(ui.dialog.is_none());
    }
}
