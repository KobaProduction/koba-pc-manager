use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
    sync::mpsc as desktop,
    thread,
    time::Duration,
};

use eframe::egui::{self, Context, Ui};
use koba_domain::nfc::{
    Draft, Snapshot, Status, WriteRequest,
    ndef::{MAX_MESSAGE_BYTES, Record, Value},
};
use koba_local_ipc::nfc::NfcChannel;
use tokio::{
    sync::mpsc,
    time::{Instant, sleep_until, timeout},
};

use crate::{
    icons::icon,
    presentation::{Locale, device_card, dialog},
};

pub struct NfcPanel {
    events: desktop::Receiver<Event>,
    output: desktop::Sender<Event>,
    access: mpsc::Sender<Command>,
    state: Snapshot,
    draft: Option<Draft>,
    form: Option<RecordForm>,
    confirmation: Option<WriteRequest>,
    generation: u64,
    file_busy: bool,
    writing: bool,
    recovery_required: bool,
    status: Option<Status>,
}

enum Event {
    Observed(Snapshot),
    Disconnected,
    Written(Status),
    Refreshed(Snapshot),
    Imported(u64, Result<Option<Vec<u8>>, Status>),
    Exported(Result<(), Status>),
}

enum Command {
    Write(WriteRequest),
    Refresh,
}

impl NfcPanel {
    pub(crate) fn open_preview(&mut self, edit: bool) -> bool {
        self.receive();
        let Ok(draft) = Draft::from_snapshot(&self.state) else {
            return false;
        };
        if edit {
            self.form = Some(
                draft
                    .records()
                    .first()
                    .map_or_else(RecordForm::default, |record| RecordForm::edit(0, record)),
            );
        }
        self.draft = Some(draft);
        true
    }

    pub fn connect(channel: NfcChannel, context: Context) -> io::Result<Self> {
        let (output, events) = desktop::channel();
        let commands = output.clone();
        let (access, work) = mpsc::channel(1);
        thread::Builder::new()
            .name("koba-nfc-client".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map(|runtime| runtime.block_on(follow(channel, work, &commands, &context)));
                if result.is_err() {
                    deliver(&commands, &context, Event::Disconnected);
                }
            })?;
        Ok(Self {
            events,
            output,
            access,
            state: Snapshot::default(),
            draft: None,
            form: None,
            confirmation: None,
            generation: 0,
            file_busy: false,
            writing: false,
            recovery_required: false,
            status: None,
        })
    }

    pub fn show(&mut self, ui: &mut Ui, locale: Locale) {
        self.receive();
        if !self.state.present && self.draft.is_none() {
            return;
        }
        device_card(ui, |ui| {
            let recovery = self.recovery_required && self.draft.is_none();
            let (_, activate) = egui::Sides::new().shrink_left().truncate().show(
                ui,
                |ui| {
                    ui.heading("NFC");
                    ui.weak(&self.state.name);
                },
                |ui| {
                    if recovery {
                        return ui
                            .add_enabled(
                                !self.writing,
                                egui::Button::new(
                                    locale.text("Read tag again", "Прочитать метку заново"),
                                ),
                            )
                            .clicked();
                    }
                    ui.add_enabled(
                        self.state.status == Status::Ready,
                        egui::Button::new(locale.text("Records", "Записи")),
                    )
                    .clicked()
                },
            );
            ui.horizontal_wrapped(|ui| {
                ui.label(if self.state.status == Status::Ready {
                    match self.state.field {
                        Some(true) => locale.text("NFC device nearby", "Устройство NFC рядом"),
                        Some(false) => status_text(locale, Status::Ready),
                        None => field_unknown(locale),
                    }
                } else {
                    status_text(locale, self.state.status)
                });
                if self.state.status == Status::Ready {
                    ui.weak(memory(
                        locale,
                        self.state.content.len(),
                        self.state.max_content_size,
                    ));
                }
            });
            if activate && recovery {
                self.refresh();
            } else if activate {
                match Draft::from_snapshot(&self.state) {
                    Ok(draft) => {
                        self.generation = self.generation.wrapping_add(1);
                        self.draft = Some(draft);
                        self.status = None;
                    }
                    Err(status) => self.status = Some(status),
                }
            }
            if self.draft.is_none()
                && let Some(status) = self.status
            {
                ui.label(status_text(locale, status));
            }
        });
        if self.form.is_some() {
            self.show_form(ui.ctx(), locale);
        } else if self.confirmation.is_some() {
            self.confirm_write(ui.ctx(), locale);
        } else if self.draft.is_some() {
            self.editor(ui.ctx(), locale);
        }
    }

    fn receive(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Observed(state) => self.state = state,
                Event::Disconnected => {
                    self.state.status = Status::Unavailable;
                }
                Event::Written(status) => {
                    self.writing = false;
                    self.recovery_required = status == Status::UnknownOutcome;
                    if status == Status::Ready {
                        self.close();
                    } else {
                        self.status = Some(status);
                    }
                }
                Event::Refreshed(state) => {
                    self.writing = false;
                    match Draft::from_snapshot(&state) {
                        Ok(draft) => {
                            self.state = state;
                            if self.draft.is_some() {
                                self.generation = self.generation.wrapping_add(1);
                                self.draft = Some(draft);
                            }
                            self.recovery_required = false;
                            self.status = None;
                        }
                        Err(status) => self.status = Some(status),
                    }
                }
                Event::Imported(generation, result) => {
                    self.file_busy = false;
                    if generation == self.generation
                        && let Some(draft) = &mut self.draft
                    {
                        self.status = result
                            .and_then(|bytes| match bytes {
                                Some(bytes) => draft.import(&bytes),
                                None => Ok(()),
                            })
                            .err();
                    }
                }
                Event::Exported(result) => {
                    self.file_busy = false;
                    self.status = result.err();
                }
            }
        }
    }

    fn close(&mut self) {
        self.confirmation = None;
        self.form = None;
        self.draft = None;
        self.status = self.recovery_required.then_some(Status::UnknownOutcome);
    }

    fn editor(&mut self, context: &Context, locale: Locale) {
        let Some(draft) = &self.draft else { return };
        let size = draft.bytes().map_or(0, |bytes| bytes.len());
        let conflict = draft.conflicts(&self.state);
        let prepared = draft.prepare(&self.state);
        let editable = self.state.status == Status::Ready
            && self.state.writable
            && !conflict
            && !self.recovery_required
            && !self.writing
            && !self.file_busy;
        let modal = dialog(context, "nfc-records", 510.0, |ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            egui::Sides::new().show(
                ui,
                |ui| ui.heading(locale.text("Records", "Записи")),
                |ui| {
                    ui.weak(memory(locale, size, self.state.max_content_size));
                },
            );
            let mut action = EditorAction::None;
            if draft.records().is_empty() {
                ui.weak(locale.text("No records", "Записей пока нет"));
            } else {
                egui::ScrollArea::vertical()
                    .max_height((context.content_rect().height() * 0.43).min(310.0))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (index, record) in draft.records().iter().enumerate() {
                            if let Some(selected) = record_row(
                                ui,
                                locale,
                                record,
                                index,
                                draft.records().len(),
                                editable,
                            ) {
                                action = selected;
                            }
                        }
                    });
            }
            if ui
                .add_enabled(
                    editable,
                    egui::Button::new(locale.text("Add record", "Добавить запись")),
                )
                .clicked()
            {
                action = EditorAction::Add;
            }
            if size > self.state.max_content_size {
                ui.label(locale.text("Not enough space on the tag", "На метке недостаточно места"));
            } else if let Some(status) = self.status.or(conflict.then_some(Status::Conflict)) {
                ui.label(status_text(locale, status));
            } else if self.state.status != Status::Ready {
                ui.label(status_text(locale, self.state.status));
            } else if draft.dirty() && self.state.field == Some(true) {
                ui.label(locale.text(
                    "Move the phone away to write",
                    "Чтобы записать метку, уберите телефон",
                ));
            } else if draft.dirty() && self.state.field.is_none() {
                ui.label(field_unknown(locale));
            }
            if self.recovery_required
                && ui
                    .add_enabled(
                        !self.writing && !self.file_busy,
                        egui::Button::new(
                            locale
                                .text("Reload records from tag", "Загрузить записи с метки заново"),
                        ),
                    )
                    .clicked()
            {
                action = EditorAction::Refresh;
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(!self.file_busy && !self.writing, |ui| {
                    if ui
                        .add_enabled(editable, egui::Button::new(locale.text("Import", "Импорт")))
                        .clicked()
                    {
                        action = EditorAction::Import;
                    }
                    if ui.button(locale.text("Export", "Экспорт")).clicked() {
                        action = EditorAction::Export;
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            !self.writing,
                            egui::Button::new(if draft.dirty() {
                                locale.text("Cancel", "Отмена")
                            } else {
                                locale.text("Close", "Закрыть")
                            }),
                        )
                        .clicked()
                    {
                        action = EditorAction::Close;
                    }
                    let can_write = editable && prepared.is_ok() && self.state.field == Some(false);
                    if draft.dirty()
                        && ui
                            .add_enabled(
                                can_write,
                                egui::Button::new(locale.text("Write", "Записать")),
                            )
                            .clicked()
                    {
                        action = EditorAction::Confirm;
                    }
                    if self.writing {
                        ui.spinner();
                    }
                });
            });
            action
        });
        if modal.should_close()
            && !self.writing
            && !draft.dirty()
            && self.form.is_none()
            && self.confirmation.is_none()
        {
            self.close();
            return;
        }
        self.apply_editor_action(modal.inner, prepared.ok(), context);
        if self.form.is_some() || self.confirmation.is_some() {
            context.request_repaint();
        }
    }

    fn apply_editor_action(
        &mut self,
        action: EditorAction,
        prepared: Option<WriteRequest>,
        context: &Context,
    ) {
        let Some(draft) = &mut self.draft else { return };
        match action {
            EditorAction::None => {}
            EditorAction::Close => self.close(),
            EditorAction::Add => self.form = Some(RecordForm::default()),
            EditorAction::Edit(index) => {
                self.form = draft
                    .records()
                    .get(index)
                    .map(|record| RecordForm::edit(index, record))
            }
            EditorAction::Remove(index) => self.status = draft.remove(index).err(),
            EditorAction::Move(from, to) => self.status = draft.move_record(from, to).err(),
            EditorAction::Duplicate(index) => self.status = draft.duplicate(index).err(),
            EditorAction::Import => self.file_task(FileOperation::Import(self.generation), context),
            EditorAction::Export => match draft.bytes() {
                Ok(bytes) => self.file_task(FileOperation::Export(bytes), context),
                Err(status) => self.status = Some(status),
            },
            EditorAction::Confirm => self.confirmation = prepared,
            EditorAction::Refresh => self.refresh(),
        }
    }

    fn show_form(&mut self, context: &Context, locale: Locale) {
        let Some(form) = &mut self.form else { return };
        let response = dialog(context, "nfc-record-form", 400.0, |ui| {
            form.show(ui, locale)
        });
        if response.inner == FormAction::Save {
            let record = form.record();
            if let Some(draft) = &mut self.draft {
                let result = record.and_then(|record| match form.index {
                    Some(index) => draft.replace(index, record),
                    None => draft.add(record),
                });
                match result {
                    Ok(()) => self.form = None,
                    Err(status) => form.error = Some(status),
                }
            }
        } else if response.inner == FormAction::Cancel || (response.should_close() && !form.dirty())
        {
            self.form = None;
        }
    }

    fn confirm_write(&mut self, context: &Context, locale: Locale) {
        let Some(request) = &self.confirmation else {
            return;
        };
        let response = dialog(context, "nfc-write-confirmation", 400.0, |ui| {
            ui.heading(locale.text("Write NFC tag?", "Записать метку NFC?"));
            ui.label(locale.text(
                "The draft will replace the records stored on the tag.",
                "Черновик заменит записи на метке.",
            ));
            ui.horizontal(|ui| {
                if ui.button(locale.text("Cancel", "Отмена")).clicked() {
                    return FormAction::Cancel;
                }
                if ui.button(locale.text("Write", "Записать")).clicked() {
                    return FormAction::Save;
                }
                FormAction::None
            })
            .inner
        });
        if response.inner == FormAction::Save {
            match request.validate(&self.state) {
                Ok(())
                    if !self.recovery_required
                        && self
                            .access
                            .try_send(Command::Write(request.clone()))
                            .is_ok() =>
                {
                    self.writing = true
                }
                Ok(()) => self.status = Some(Status::Unavailable),
                Err(status) => self.status = Some(status),
            }
            self.confirmation = None;
        } else if response.should_close() || response.inner == FormAction::Cancel {
            self.confirmation = None;
        }
    }

    fn refresh(&mut self) {
        self.writing = self.access.try_send(Command::Refresh).is_ok();
        if !self.writing {
            self.status = Some(Status::Unavailable);
        }
    }

    fn file_task(&mut self, operation: FileOperation, context: &Context) {
        let context = context.clone();
        let output = self.output.clone();
        let started = thread::Builder::new()
            .name("koba-nfc-file".into())
            .spawn(move || {
                deliver(&output, &context, operation.perform());
            });
        self.file_busy = started.is_ok();
        if started.is_err() {
            self.status = Some(Status::Failed);
        }
    }
}

async fn follow(
    channel: NfcChannel,
    mut work: mpsc::Receiver<Command>,
    output: &desktop::Sender<Event>,
    context: &Context,
) {
    while observe(&channel, &mut work, output, context).await.is_err() {
        deliver(output, context, Event::Disconnected);
        let reconnect = Instant::now() + Duration::from_secs(10);
        loop {
            tokio::select! {
                () = sleep_until(reconnect) => break,
                command = work.recv() => match command {
                    Some(Command::Write(_)) => deliver(output, context, Event::Written(Status::Unavailable)),
                    Some(Command::Refresh) => deliver(output, context, Event::Refreshed(
                        channel.refresh().await.unwrap_or_default(),
                    )),
                    None => return,
                }
            }
        }
    }
}

async fn observe(
    channel: &NfcChannel,
    work: &mut mpsc::Receiver<Command>,
    output: &desktop::Sender<Event>,
    context: &Context,
) -> io::Result<()> {
    let mut observer = channel.subscribe().await?;
    let first = timeout(Duration::from_secs(3), observer.changed()).await??;
    deliver(output, context, Event::Observed(first));
    loop {
        tokio::select! {
            state = observer.changed() => deliver(output, context, Event::Observed(state?)),
            request = work.recv() => {
                let event = match request {
                    Some(Command::Write(request)) => Event::Written(
                        channel.write(request).await.unwrap_or(Status::Unavailable),
                    ),
                    Some(Command::Refresh) => Event::Refreshed(channel.refresh().await.unwrap_or_default()),
                    None => return Ok(()),
                };
                deliver(output, context, event);
            }
        }
    }
}

fn deliver(output: &desktop::Sender<Event>, context: &Context, event: Event) {
    if output.send(event).is_ok() {
        context.request_repaint();
    }
}

enum FileOperation {
    Import(u64),
    Export(Vec<u8>),
}

impl FileOperation {
    fn perform(self) -> Event {
        let dialog = rfd::FileDialog::new().add_filter("NDEF", &["ndef"]);
        match self {
            Self::Import(generation) => {
                let result = dialog.pick_file().map(|path| read_file(&path)).transpose();
                Event::Imported(generation, result)
            }
            Self::Export(bytes) => {
                let result = dialog
                    .set_file_name("koba-tag.ndef")
                    .save_file()
                    .map_or(Ok(()), |path| save_file(&path, &bytes));
                Event::Exported(result)
            }
        }
    }
}

fn read_file(path: &Path) -> Result<Vec<u8>, Status> {
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(file_error)?
        .take((MAX_MESSAGE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(file_error)?;
    if bytes.len() > MAX_MESSAGE_BYTES {
        return Err(Status::InvalidData);
    }
    Ok(bytes)
}

fn save_file(path: &Path, bytes: &[u8]) -> Result<(), Status> {
    let directory = path.parent().ok_or(Status::InvalidData)?;
    let mut staging = tempfile::NamedTempFile::new_in(directory).map_err(file_error)?;
    staging.write_all(bytes).map_err(file_error)?;
    staging.as_file().sync_all().map_err(file_error)?;
    staging
        .persist(path)
        .map_err(|error| file_error(error.error))?;
    Ok(())
}

fn file_error(error: io::Error) -> Status {
    if error.kind() == io::ErrorKind::PermissionDenied {
        Status::Denied
    } else {
        Status::Failed
    }
}

enum EditorAction {
    None,
    Add,
    Edit(usize),
    Remove(usize),
    Move(usize, usize),
    Duplicate(usize),
    Import,
    Export,
    Confirm,
    Refresh,
    Close,
}

fn record_row(
    ui: &mut Ui,
    locale: Locale,
    record: &Record,
    index: usize,
    total: usize,
    editable: bool,
) -> Option<EditorAction> {
    let (title, value, edit) = match record.value() {
        Value::Text(value) => (
            locale.text("Text", "Текст"),
            value,
            locale.text("Edit", "Изменить"),
        ),
        Value::Uri(value) => {
            let (title, value) = if let Some(number) = value.strip_prefix("tel:") {
                (locale.text("Phone", "Телефон"), number.to_owned())
            } else if let Some(address) = value.strip_prefix("mailto:") {
                (locale.text("Email", "Почта"), address.to_owned())
            } else {
                (locale.text("Link", "Ссылка"), value)
            };
            (title, value, locale.text("Edit", "Изменить"))
        }
        Value::Opaque => {
            let (title, value) = if record.kind == b"com.xiaomi.mi_connect_service:externaltype" {
                (
                    locale.text("Xiaomi connection record", "Запись подключения Xiaomi"),
                    String::new(),
                )
            } else {
                (
                    locale.text("NDEF record", "Запись NDEF"),
                    String::from_utf8_lossy(&record.kind).into_owned(),
                )
            };
            (title, value, locale.text("Replace", "Заменить"))
        }
    };
    egui::Frame::group(ui.style())
        .inner_margin(8.0)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let action = if editable {
                egui::Sides::new()
                    .shrink_left()
                    .wrap()
                    .show(
                        ui,
                        |ui| ui.add(egui::Label::new(egui::RichText::new(title).strong()).wrap()),
                        |ui| record_actions(ui, locale, edit, index, total),
                    )
                    .1
            } else {
                ui.strong(title);
                None
            };
            if !value.is_empty() {
                ui.add(egui::Label::new(value).wrap().selectable(true));
            }
            action
        })
        .inner
}

fn record_actions(
    ui: &mut Ui,
    locale: Locale,
    edit: &str,
    index: usize,
    total: usize,
) -> Option<EditorAction> {
    ui.spacing_mut().item_spacing.x = 4.0;
    let size = egui::Vec2::splat(ui.spacing().interact_size.y - 4.0);
    let mut action = None;
    for (visible, glyph, label, command) in [
        (
            true,
            "trash",
            locale.text("Remove", "Удалить"),
            EditorAction::Remove(index),
        ),
        (
            true,
            "copy",
            locale.text("Duplicate", "Дублировать"),
            EditorAction::Duplicate(index),
        ),
        (
            index + 1 < total,
            "down",
            locale.text("Move down", "Переместить ниже"),
            EditorAction::Move(index, index + 1),
        ),
        (
            index > 0,
            "up",
            locale.text("Move up", "Переместить выше"),
            EditorAction::Move(index, index.saturating_sub(1)),
        ),
    ] {
        if visible {
            let button = ui
                .add(egui::Button::new(icon(glyph)).min_size(size))
                .on_hover_text(label);
            button.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label)
            });
            if button.clicked() {
                action = Some(command);
            }
        }
    }
    if ui.button(edit).clicked() {
        action = Some(EditorAction::Edit(index));
    }
    action
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Template {
    #[default]
    Text,
    Link,
    Phone,
    Email,
}

#[derive(Default)]
struct RecordForm {
    index: Option<usize>,
    replace: bool,
    template: Template,
    content: String,
    original: (Template, String),
    error: Option<Status>,
}

#[derive(PartialEq, Eq)]
enum FormAction {
    None,
    Save,
    Cancel,
}

impl RecordForm {
    fn edit(index: usize, record: &Record) -> Self {
        let value = record.value();
        let replace = matches!(value, Value::Opaque);
        let (template, content) = match value {
            Value::Text(text) => (Template::Text, text),
            Value::Uri(uri) if uri.starts_with("tel:") => (Template::Phone, uri[4..].to_owned()),
            Value::Uri(uri) if uri.starts_with("mailto:") => (Template::Email, uri[7..].to_owned()),
            Value::Uri(uri) => (Template::Link, uri),
            Value::Opaque => (Template::Text, String::new()),
        };
        Self {
            index: Some(index),
            replace,
            template,
            original: (template, content.clone()),
            content,
            error: None,
        }
    }

    fn dirty(&self) -> bool {
        self.template != self.original.0 || self.content != self.original.1
    }

    fn record(&self) -> Result<Record, Status> {
        match self.template {
            Template::Text => Record::text(&self.content, "en"),
            Template::Link => Record::uri(self.content.trim()),
            Template::Phone if !self.content.trim().is_empty() => {
                Record::uri(&format!("tel:{}", self.content.trim()))
            }
            Template::Email if !self.content.trim().is_empty() => {
                Record::uri(&format!("mailto:{}", self.content.trim()))
            }
            _ => Err(Status::InvalidData),
        }
    }

    fn show(&mut self, ui: &mut Ui, locale: Locale) -> FormAction {
        ui.spacing_mut().item_spacing.y = 6.0;
        let heading = if self.replace {
            locale.text("Replace record", "Заменить запись")
        } else if self.index.is_some() {
            locale.text("Edit record", "Изменить запись")
        } else {
            locale.text("Add record", "Добавить запись")
        };
        let options = [
            (Template::Text, locale.text("Text", "Текст")),
            (Template::Link, locale.text("Link", "Ссылка")),
            (Template::Phone, locale.text("Phone", "Телефон")),
            (Template::Email, locale.text("Email", "Почта")),
        ];
        let title = options
            .iter()
            .find(|(kind, _)| *kind == self.template)
            .map(|(_, label)| *label)
            .unwrap_or_default();
        egui::Sides::new().shrink_left().wrap().show(
            ui,
            |ui| ui.add(egui::Label::new(egui::RichText::new(heading).heading()).wrap()),
            |ui| {
                egui::ComboBox::from_id_salt("nfc-template")
                    .width(108.0)
                    .selected_text(title)
                    .show_ui(ui, |ui| {
                        for (kind, label) in options {
                            ui.selectable_value(&mut self.template, kind, label);
                        }
                    });
            },
        );
        let hint = locale.text("Content", "Содержимое");
        if self.template == Template::Text {
            egui::ScrollArea::vertical()
                .max_height(ui.ctx().content_rect().height() * 0.30)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut self.content)
                            .desired_rows(2)
                            .hint_text(hint)
                            .desired_width(ui.available_width())
                            .char_limit(2_048),
                    );
                });
        } else {
            ui.add(
                egui::TextEdit::singleline(&mut self.content)
                    .hint_text(hint)
                    .desired_width(ui.available_width())
                    .char_limit(2_048),
            );
        }
        if let Some(status) = self.error {
            ui.label(status_text(locale, status));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let save = ui.button(locale.text("Save", "Сохранить"));
            let cancel = ui.button(locale.text("Cancel", "Отмена"));
            if save.clicked() {
                FormAction::Save
            } else if cancel.clicked() {
                FormAction::Cancel
            } else {
                FormAction::None
            }
        })
        .inner
    }
}

fn memory(locale: Locale, used: usize, limit: usize) -> String {
    format!("{used} / {limit} {}", locale.text("bytes", "байт"))
}

fn field_unknown(locale: Locale) -> &'static str {
    locale.text(
        "NFC field status unavailable",
        "Не удалось определить состояние поля NFC",
    )
}

fn status_text(locale: Locale, value: Status) -> &'static str {
    match value {
        Status::Ready => locale.text("Ready", "Готово"),
        Status::Absent | Status::Unavailable => locale.text("Tag unavailable", "Метка недоступна"),
        Status::Denied => locale.text("Access denied", "Доступ запрещён"),
        Status::Failed => locale.text("Operation failed", "Ошибка операции"),
        Status::TimedOut => locale.text("Timed out", "Истекло время ожидания"),
        Status::Busy => locale.text("Tag busy", "Метка занята"),
        Status::Conflict => locale.text(
            "Tag contents changed. Reopen the editor before writing.",
            "Содержимое метки изменилось. Откройте редактор заново.",
        ),
        Status::ReadOnly => locale.text("Read-only tag", "Метка только для чтения"),
        Status::InvalidData => locale.text(
            "Invalid record or message size",
            "Некорректная запись или размер сообщения",
        ),
        Status::UnknownOutcome => locale.text(
            "Write outcome could not be verified",
            "Результат записи не подтверждён",
        ),
        Status::Incompatible => {
            locale.text("Incompatible module driver", "Несовместимый драйвер модуля")
        }
        Status::DriverMissing => locale.text("NFC driver missing", "Драйвер NFC отсутствует"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_only_dismisses_unchanged_nfc_editors() {
        let state = Snapshot {
            status: Status::Ready,
            writable: true,
            field: Some(false),
            max_content_size: 1_020,
            ..Default::default()
        };
        let (output, events) = desktop::channel();
        let (access, _work) = mpsc::channel(1);
        let mut panel = NfcPanel {
            draft: Some(Draft::from_snapshot(&state).unwrap()),
            state,
            output,
            events,
            access,
            form: None,
            confirmation: None,
            generation: 0,
            writing: false,
            recovery_required: false,
            file_busy: false,
            status: None,
        };
        let context = Context::default();
        let render = |panel: &mut NfcPanel, events| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let output = context.run_ui(input, |ui| {
                if panel.form.is_some() {
                    panel.show_form(ui.ctx(), Locale::system());
                } else {
                    panel.editor(ui.ctx(), Locale::system());
                }
            });
            output.drop_without_applying_deltas();
        };
        let escape = |pressed| egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        panel
            .draft
            .as_mut()
            .unwrap()
            .add(Record::text("New text", "en").unwrap())
            .unwrap();
        render(&mut panel, vec![]);
        render(&mut panel, vec![escape(true)]);
        assert!(panel.draft.as_ref().unwrap().dirty());

        panel.form = Some(RecordForm {
            content: "keep typing".into(),
            ..Default::default()
        });
        render(&mut panel, vec![escape(false)]);
        render(&mut panel, vec![escape(true)]);
        assert_eq!(panel.form.as_ref().unwrap().content, "keep typing");

        panel.form = Some(RecordForm::default());
        render(&mut panel, vec![escape(false)]);
        render(&mut panel, vec![escape(true)]);
        assert!(panel.form.is_none());
    }

    #[test]
    fn export_preserves_unedited_ndef_and_import_does_not_change_the_tag() {
        // Text "Hi" with the valid four-byte payload length encoding.
        let content = b"\xc1\x01\x00\x00\x00\x05T\x02enHi";
        let state = Snapshot {
            status: Status::Ready,
            field: Some(false),
            writable: true,
            max_content_size: 1_020,
            content: content.to_vec(),
            ..Default::default()
        };
        let mut draft = Draft::from_snapshot(&state).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("tag.ndef");
        save_file(&file, &draft.bytes().unwrap()).unwrap();
        assert_eq!(read_file(&file).unwrap(), content);

        let next = Snapshot {
            content: koba_domain::nfc::ndef::encode(&[Record::text("Привет", "ru").unwrap()])
                .unwrap(),
            ..state.clone()
        };
        save_file(&file, &next.content).unwrap();
        draft.import(&read_file(&file).unwrap()).unwrap();
        let write = draft.prepare(&state).unwrap();
        assert_eq!(write.expected, content);
        assert_eq!(write.content, next.content);
        // A fresh editor after Cancel still opens the original tag contents.
        assert_eq!(
            Draft::from_snapshot(&state).unwrap().bytes().unwrap(),
            content
        );
    }
}
