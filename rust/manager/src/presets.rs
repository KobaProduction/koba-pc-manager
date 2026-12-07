use std::sync::Arc;

use eframe::egui::{self, Ui};
use koba_domain::{
    controls::{Control, FirmwareCommand},
    presets::{self, Action, Button, Catalog, Preset},
};
use koba_local_ipc::preferences::{PreferenceObserver, PreferenceView, PresetReceipt};
use tokio::sync::oneshot::error::TryRecvError;

use crate::{
    controls::Controls,
    icons::{icon, performance_icon, preset_icon_name},
    presentation::{Locale, dialog},
};

#[derive(Default)]
pub struct Editor {
    draft: Option<Draft>,
}

struct Draft {
    revision: u64,
    original: Arc<Vec<Preset>>,
    presets: Vec<Preset>,
    restoring: bool,
    submission: Option<PresetReceipt>,
    issue: Option<SubmissionIssue>,
}

enum SubmissionIssue {
    Busy,
    Rejected,
    Unconfirmed,
}

impl Editor {
    pub(crate) fn open(&mut self, state: &PreferenceView, revision: u64) {
        self.draft = Some(Draft {
            revision,
            original: Arc::clone(&state.presets),
            presets: state.presets.as_ref().clone(),
            restoring: false,
            submission: None,
            issue: None,
        });
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        locale: Locale,
        state: &PreferenceView,
        observer: &PreferenceObserver,
    ) {
        let Some(snapshot) = state.snapshot else {
            return;
        };
        ui.separator();
        ui.horizontal(|ui| {
            ui.strong(locale.text("Tray presets", "Пресеты трея"));
            if ui
                .add_enabled(
                    !state.pending,
                    egui::Button::new(locale.text("Edit presets", "Редактировать")),
                )
                .clicked()
            {
                self.open(state, snapshot.revision);
            }
        });
        for preset in state.presets.iter() {
            let primary = preset.id == presets::STARTER_POWER_ID;
            ui.horizontal_wrapped(|ui| {
                ui.strong(title(locale, &preset.title, preset.default_title, primary));
                for button in &preset.buttons {
                    ui.add(
                        egui::WidgetAtom::new((
                            icon(&button.icon),
                            title(locale, &button.title, button.default_title, primary),
                        ))
                        .wrap_mode(egui::TextWrapMode::Wrap),
                    );
                }
            });
        }
        self.show_draft(ui, locale, state, observer);
    }

    pub(crate) fn show_draft(
        &mut self,
        ui: &Ui,
        locale: Locale,
        state: &PreferenceView,
        observer: &PreferenceObserver,
    ) {
        if let Some(draft) = &mut self.draft
            && draft.show(ui, locale, state, observer)
        {
            self.draft = None;
        }
    }
}

enum EditorAction {
    Keep,
    Close,
    Restore,
    Back,
    Submit,
}

impl Draft {
    fn show(
        &mut self,
        ui: &Ui,
        locale: Locale,
        state: &PreferenceView,
        observer: &PreferenceObserver,
    ) -> bool {
        if self.accepted() {
            return true;
        }
        let revision = state.snapshot.filter(|snapshot| {
            state.connected && snapshot.revision >= self.revision && state.presets == self.original
        });
        let pending = self.submission.is_some();
        let ready = revision.is_some() && !state.pending && !pending;
        let action = if self.restoring {
            self.restore_dialog(ui, locale, state, ready)
        } else {
            self.editor(ui, locale, state, ready)
        };
        match action {
            EditorAction::Keep => {}
            EditorAction::Close => return true,
            EditorAction::Restore => self.restoring = true,
            EditorAction::Back => self.restoring = false,
            EditorAction::Submit => {
                if let Some(snapshot) = revision {
                    self.submission = if self.restoring {
                        observer.reset_presets(snapshot.revision)
                    } else {
                        observer.save_presets(snapshot.revision, self.presets.clone())
                    };
                    self.issue = self.submission.is_none().then_some(SubmissionIssue::Busy);
                    ui.request_repaint();
                }
            }
        }
        false
    }

    fn accepted(&mut self) -> bool {
        let Some(submission) = &mut self.submission else {
            return false;
        };
        let issue = match submission.try_recv() {
            Ok(true) => return true,
            Ok(false) => SubmissionIssue::Rejected,
            Err(TryRecvError::Closed) => SubmissionIssue::Unconfirmed,
            Err(TryRecvError::Empty) => return false,
        };
        self.submission = None;
        self.issue = Some(issue);
        false
    }

    fn dismissible(&self) -> bool {
        self.submission.is_none() && self.presets == *self.original
    }

    fn heading(&self, ui: &mut Ui, title: &str) {
        egui::Sides::new().show(
            ui,
            |ui| ui.heading(title),
            |ui| {
                if self.submission.is_some() {
                    ui.spinner();
                }
            },
        );
    }

    fn feedback(&self, ui: &mut Ui, locale: Locale, state: &PreferenceView) {
        let message = if !state.connected {
            Some(locale.text(
                "The session is unavailable. Your draft is still open.",
                "Сеанс недоступен. Черновик остаётся в редакторе.",
            ))
        } else if state.presets != self.original {
            Some(locale.text(
                "Presets changed in another window. Reopen the editor before saving.",
                "Пресеты изменились в другом окне. Перед сохранением откройте редактор заново.",
            ))
        } else if let Some(issue) = &self.issue {
            Some(match issue {
                SubmissionIssue::Busy => locale.text(
                    "Could not send the change. Try again.",
                    "Не удалось отправить изменение. Попробуйте ещё раз.",
                ),
                SubmissionIssue::Rejected => locale.text(
                    "The session rejected the change. Your draft is still open.",
                    "Сеанс отклонил изменение. Черновик остаётся в редакторе.",
                ),
                SubmissionIssue::Unconfirmed => locale.text(
                    "The session did not confirm the change. Your draft is still open.",
                    "Сеанс не подтвердил изменение. Черновик остаётся в редакторе.",
                ),
            })
        } else {
            None
        };
        if let Some(message) = message {
            ui.colored_label(ui.visuals().warn_fg_color, message);
        }
    }

    fn editor(
        &mut self,
        ui: &Ui,
        locale: Locale,
        state: &PreferenceView,
        ready: bool,
    ) -> EditorAction {
        let pending = self.submission.is_some();
        let modal = dialog(ui.ctx(), "tray-preset-editor", 672.0, |ui| {
            self.heading(ui, locale.text("Tray presets", "Пресеты трея"));
            egui::ScrollArea::vertical()
                .max_height((ui.ctx().content_rect().height() - 150.0).max(64.0))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if pending || !state.connected {
                        ui.visuals_mut().disabled_alpha = 1.0;
                        ui.disable();
                    }
                    scroll_during_drag(ui);
                    collection(
                        ui,
                        &mut self.presets,
                        0..=16,
                        locale.text("Add preset", "Добавить пресет"),
                        || new_preset(locale),
                        |ui, preset, order| edit_preset(ui, locale, preset, &state.catalog, order),
                    )
                });
            self.feedback(ui, locale, state);
            ui.separator();
            let (restore, action) = egui::Sides::new().shrink_left().wrap().show(
                ui,
                |ui| {
                    ui.add_enabled(
                        ready,
                        egui::Button::new(locale.text("Restore defaults", "Восстановить исходные"))
                            .wrap(),
                    )
                    .clicked()
                },
                |ui| {
                    editor_buttons(
                        ui,
                        locale,
                        locale.text("Save", "Сохранить"),
                        ready && presets::valid(&self.presets),
                        pending,
                        EditorAction::Close,
                    )
                },
            );
            if restore {
                EditorAction::Restore
            } else {
                action
            }
        });
        if self.dismissible() && modal.should_close() {
            EditorAction::Close
        } else {
            modal.inner
        }
    }

    fn restore_dialog(
        &self,
        ui: &Ui,
        locale: Locale,
        state: &PreferenceView,
        ready: bool,
    ) -> EditorAction {
        let pending = self.submission.is_some();
        let response = dialog(ui.ctx(), "reset-tray-presets", 420.0, |ui| {
            self.heading(
                ui,
                locale.text("Restore default presets?", "Восстановить исходные пресеты?"),
            );
            ui.label(locale.text(
                "This will replace your custom presets.",
                "Пользовательские пресеты будут заменены.",
            ));
            self.feedback(ui, locale, state);
            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                editor_buttons(
                    ui,
                    locale,
                    locale.text("Restore", "Восстановить"),
                    ready,
                    pending,
                    EditorAction::Back,
                )
            })
            .inner
        });
        if !pending && response.should_close() {
            EditorAction::Back
        } else {
            response.inner
        }
    }
}

fn editor_buttons(
    ui: &mut Ui,
    locale: Locale,
    submit: &str,
    ready: bool,
    pending: bool,
    cancel_action: EditorAction,
) -> EditorAction {
    let submit = ui.add_enabled(ready, egui::Button::new(submit));
    let cancel = ui.add_enabled(!pending, egui::Button::new(locale.text("Cancel", "Отмена")));
    if submit.clicked() {
        EditorAction::Submit
    } else if cancel.clicked() {
        cancel_action
    } else {
        EditorAction::Keep
    }
}

fn collection<T>(
    ui: &mut Ui,
    values: &mut Vec<T>,
    bounds: std::ops::RangeInclusive<usize>,
    add: &str,
    create: impl Fn() -> Option<T>,
    mut edit: impl FnMut(&mut Ui, &mut T, RowOrder) -> Option<CollectionAction>,
) {
    let count = values.len();
    let list = ui.make_persistent_id("reorder-list");
    let drag = egui::DragAndDrop::payload::<RowDrag>(ui.ctx())
        .filter(|drag| drag.list == list && drag.from < count);
    let mut operation = None;
    for (index, value) in values.iter_mut().enumerate() {
        let order = RowOrder {
            list,
            index,
            count,
            can_remove: count > *bounds.start(),
        };
        let row = ui.push_id(index, |ui| edit(ui, value, order));
        if let Some(action) = row.inner {
            operation = Some((index, action));
        }
        if let Some(drag) = &drag
            && let Some(destination) = drop_on_row(ui, row.response.rect, drag.from, index)
        {
            operation = Some((drag.from, CollectionAction::Move(destination)));
        }
    }
    match operation {
        Some((index, CollectionAction::Move(destination))) => {
            let value = values.remove(index);
            values.insert(destination, value);
        }
        Some((index, CollectionAction::Remove)) => {
            values.remove(index);
        }
        None => {}
    }
    if ui
        .add_enabled(values.len() < *bounds.end(), egui::Button::new(add))
        .clicked()
        && let Some(value) = create()
    {
        values.push(value);
    }
}

#[derive(Clone, Copy)]
struct RowDrag {
    list: egui::Id,
    from: usize,
}

fn drop_on_row(ui: &Ui, row: egui::Rect, from: usize, row_index: usize) -> Option<usize> {
    let hit_area = row.expand2(egui::vec2(0.0, ui.spacing().item_spacing.y / 2.0));
    if !ui.is_enabled() || !ui.rect_contains_pointer(hit_area) {
        return None;
    }
    let pointer = ui.input(|input| input.pointer.interact_pos())?;
    let after = pointer.y >= row.center().y;
    let slot = row_index + usize::from(after);
    let destination = slot - usize::from(slot > from);
    if destination == from {
        return None;
    }
    let y = if after { row.bottom() } else { row.top() };
    ui.painter().hline(
        row.x_range(),
        y,
        egui::Stroke::new(2.0, ui.visuals().hyperlink_color),
    );
    if ui.input(|input| input.pointer.primary_released()) {
        egui::DragAndDrop::clear_payload(ui.ctx());
        Some(destination)
    } else {
        None
    }
}

fn scroll_during_drag(ui: &Ui) {
    const EDGE: f32 = 24.0;
    let viewport = ui.clip_rect();
    if !ui.is_enabled()
        || !egui::DragAndDrop::has_payload_of_type::<RowDrag>(ui.ctx())
        || !ui.rect_contains_pointer(viewport)
    {
        return;
    }
    let delta = ui.input(|input| {
        let Some(pointer) = input
            .pointer
            .interact_pos()
            .filter(|_| input.pointer.primary_down())
        else {
            return 0.0;
        };
        let up = (viewport.top() + EDGE - pointer.y).clamp(0.0, EDGE);
        let down = (pointer.y - (viewport.bottom() - EDGE)).clamp(0.0, EDGE);
        (up - down) * 18.0 * input.stable_dt.min(0.05)
    });
    if delta != 0.0 {
        ui.scroll_with_delta_animation(
            egui::vec2(0.0, delta),
            egui::style::ScrollAnimation::none(),
        );
        ui.request_repaint();
    }
}

struct RowOrder {
    list: egui::Id,
    index: usize,
    count: usize,
    can_remove: bool,
}

enum CollectionAction {
    Move(usize),
    Remove,
}

impl RowOrder {
    fn row(
        self,
        ui: &mut Ui,
        locale: Locale,
        fields: impl FnOnce(&mut Ui),
    ) -> Option<CollectionAction> {
        egui::Sides::new()
            .shrink_left()
            .show(ui, fields, |ui| self.show(ui, locale))
            .1
    }

    fn show(self, ui: &mut Ui, locale: Locale) -> Option<CollectionAction> {
        let size = row_icon_size(ui);
        let remove = locale.text("Remove", "Удалить");
        let button = ui
            .add_enabled(
                self.can_remove,
                egui::Button::new(icon("trash"))
                    .min_size(size)
                    .frame_when_inactive(false),
            )
            .on_hover_text(remove);
        button.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, button.enabled(), remove)
        });
        let movement = self.grip(ui, locale, size);
        if button.clicked() {
            Some(CollectionAction::Remove)
        } else {
            movement
        }
    }

    fn grip(self, ui: &mut Ui, locale: Locale, size: egui::Vec2) -> Option<CollectionAction> {
        let enabled = self.count > 1;
        let help = locale.text(
            "Drag to reorder, or use the up and down arrow keys",
            "Перетащите или используйте клавиши вверх и вниз",
        );
        let handle = ui.add_enabled(
            enabled,
            egui::WidgetAtom::new(icon("grip"))
                .id(self.grip_id(self.index))
                .sense(egui::Sense::drag())
                .min_size(size)
                .align2(egui::Align2::CENTER_CENTER),
        );
        let handle = handle
            .on_hover_cursor(egui::CursorIcon::Grab)
            .on_hover_text(help);
        handle
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, handle.enabled(), help));
        if !handle.enabled() {
            return None;
        }
        handle.dnd_set_drag_payload(RowDrag {
            list: self.list,
            from: self.index,
        });
        if !handle.has_focus() {
            return None;
        }
        ui.painter().rect_stroke(
            handle.rect,
            5,
            ui.visuals().widgets.active.bg_stroke,
            egui::StrokeKind::Inside,
        );
        let destination = ui.input_mut(|input| {
            if self.index > 0 && input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                Some(self.index - 1)
            } else if self.index + 1 < self.count
                && input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
            {
                Some(self.index + 1)
            } else {
                None
            }
        })?;
        ui.memory_mut(|memory| memory.request_focus(self.grip_id(destination)));
        Some(CollectionAction::Move(destination))
    }

    fn grip_id(&self, index: usize) -> egui::Id {
        self.list.with(("grip", index))
    }
}

fn row_icon_size(ui: &Ui) -> egui::Vec2 {
    egui::Vec2::splat(ui.spacing().interact_size.y)
}

fn row_icon(ui: &mut Ui, glyph: &str) {
    ui.add(
        egui::WidgetAtom::new(icon(glyph))
            .min_size(row_icon_size(ui))
            .align2(egui::Align2::CENTER_CENTER),
    );
}

fn edit_preset(
    ui: &mut Ui,
    locale: Locale,
    preset: &mut Preset,
    catalog: &Catalog,
    order: RowOrder,
) -> Option<CollectionAction> {
    let primary = preset.id == presets::STARTER_POWER_ID;
    egui::Frame::group(ui.style())
        .inner_margin(10.0)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let reorder = order.row(ui, locale, |ui| {
                row_icon(ui, "power");
                caption(
                    ui,
                    locale,
                    &mut preset.title,
                    &mut preset.default_title,
                    locale.text("Preset name", "Название пресета"),
                    primary,
                );
            });
            ui.horizontal(|ui| {
                ui.add_space(row_icon_size(ui).x + ui.spacing().item_spacing.x);
                ui.checkbox(
                    &mut preset.visible,
                    locale.text("Show in tray", "Показывать в трее"),
                );
            });
            let actions = choices(catalog, locale);
            collection(
                ui,
                &mut preset.buttons,
                2..=8,
                locale.text("Add button", "Добавить кнопку"),
                || new_button(locale, ""),
                |ui, button, order| edit_button(ui, locale, button, &actions, order, primary),
            );
            reorder
        })
        .inner
}

fn edit_button(
    ui: &mut Ui,
    locale: Locale,
    button: &mut Button,
    actions: &[(Action, String)],
    order: RowOrder,
    primary: bool,
) -> Option<CollectionAction> {
    ui.separator();
    let reorder = order.row(ui, locale, |ui| {
        choose_icon(ui, locale, &mut button.icon);
        caption(
            ui,
            locale,
            &mut button.title,
            &mut button.default_title,
            locale.text("Button name", "Название кнопки"),
            primary,
        );
    });
    collection(
        ui,
        &mut button.actions,
        0..=if actions.is_empty() { 0 } else { 8 },
        locale.text("Add action", "Добавить действие"),
        || actions.first().map(|(action, _)| action.clone()),
        |ui, action, order| edit_action(ui, locale, action, actions, order),
    );
    reorder
}

fn choose_icon(ui: &mut Ui, locale: Locale, selected: &mut String) {
    let size = row_icon_size(ui);
    let label = format!(
        "{} · {}",
        locale.text("Choose icon", "Выбрать значок"),
        preset_icon_name(selected, locale),
    );
    let button = ui
        .add(
            egui::Button::new(icon(selected))
                .min_size(size)
                .frame_when_inactive(false),
        )
        .on_hover_text(&label);
    button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label));
    egui::Popup::menu(&button).show(|ui| {
        egui::Grid::new("preset-icon-palette")
            .num_columns(5)
            .show(ui, |ui| {
                for (i, &id) in presets::ICONS.iter().enumerate() {
                    let name = preset_icon_name(id, locale);
                    let active = selected == id;
                    let response = ui
                        .add(egui::Button::selectable(active, icon(id)).min_size(size))
                        .on_hover_text(name);
                    response.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::Role::Button,
                            ui.is_enabled(),
                            active,
                            name,
                        )
                    });
                    if response.clicked() {
                        *selected = id.into();
                        ui.close();
                    }
                    if i % 5 == 4 {
                        ui.end_row();
                    }
                }
            });
    });
}

fn edit_action(
    ui: &mut Ui,
    locale: Locale,
    action: &mut Action,
    choices: &[(Action, String)],
    order: RowOrder,
) -> Option<CollectionAction> {
    order.row(ui, locale, |ui| {
        row_icon(ui, action_icon(action));
        if action.kind == 4
            && let Ok(mut value) = action.value.parse::<u8>()
        {
            let (_, changed) = egui::Sides::new().shrink_left().show(
                ui,
                |ui| action_selector(ui, locale, action, choices),
                |ui| {
                    ui.add_sized(
                        [62.0, ui.spacing().interact_size.y],
                        egui::DragValue::new(&mut value).range(0..=100).suffix("%"),
                    )
                    .on_hover_text(locale.text("Brightness", "Яркость"))
                    .changed()
                },
            );
            if changed && action.kind == 4 {
                action.value = value.to_string();
            }
        } else {
            action_selector(ui, locale, action, choices);
        }
    })
}

fn action_selector(ui: &mut Ui, locale: Locale, action: &mut Action, choices: &[(Action, String)]) {
    let label = choices
        .iter()
        .find(|(value, _)| matches_choice(value, action))
        .map_or_else(
            || {
                format!(
                    "{} · {}",
                    locale.text("Unavailable", "Недоступно"),
                    action.value
                )
            },
            |(_, label)| label.clone(),
        );
    egui::ComboBox::from_id_salt("preset-action")
        .width(ui.available_width())
        .truncate()
        .selected_text(&label)
        .show_ui(ui, |ui| {
            for (choice, label) in choices {
                let current = matches_choice(choice, action);
                if ui
                    .add(
                        egui::Button::selectable(
                            current,
                            (icon(action_icon(choice)), label.as_str()),
                        )
                        .wrap(),
                    )
                    .clicked()
                    && !current
                {
                    *action = choice.clone();
                }
            }
        })
        .response
        .on_hover_text(label);
}

fn action_icon(action: &Action) -> &'static str {
    match action.kind {
        0 => match action.control() {
            Some(Control::Firmware(FirmwareCommand::Performance(profile))) => {
                performance_icon(profile)
            }
            _ => "balanced",
        },
        1 => "display",
        2 => "power",
        3 => "battery",
        4 => "sun",
        _ => "balanced",
    }
}

fn matches_choice(choice: &Action, action: &Action) -> bool {
    choice == action
        || (choice.kind == 4
            && action.kind == 4
            && action.value.parse::<u8>().is_ok_and(|value| value <= 100))
}

#[cfg(test)]
#[test]
fn edited_brightness_keeps_the_brightness_choice_selected() {
    let default = Action {
        kind: 4,
        value: "50".into(),
    };
    let mut edited = default.clone();
    edited.value = "68".into();
    assert!(matches_choice(&default, &edited));
    edited.value = "101".into();
    assert!(!matches_choice(&default, &edited));
}

fn choices(catalog: &Catalog, locale: Locale) -> Vec<(Action, String)> {
    let mut options = Vec::new();
    let mut push = |kind, value, label| options.push((Action { kind, value }, label));
    if catalog.performance {
        for (value, label) in [
            ("1", locale.text("Balanced", "Сбалансированный")),
            ("2", locale.text("Quiet", "Тихий")),
            ("3", locale.text("Performance", "Производительный")),
        ] {
            push(0, value.into(), label.into());
        }
    }
    for &rate in &catalog.refresh_rates {
        push(
            1,
            rate.to_string(),
            format!("{rate} {}", locale.text("Hz", "Гц")),
        );
    }
    for (id, name) in &catalog.power_schemes {
        push(2, id.clone(), name.clone());
    }
    if catalog.energy_saver {
        push(
            3,
            "0".into(),
            locale
                .text("Energy saver off", "Энергосбережение выкл.")
                .into(),
        );
        push(
            3,
            "1".into(),
            locale
                .text("Energy saver on", "Энергосбережение вкл.")
                .into(),
        );
    }
    if catalog.brightness {
        push(4, "50".into(), locale.text("Brightness", "Яркость").into());
    }
    options
}

fn caption(
    ui: &mut Ui,
    locale: Locale,
    text: &mut String,
    identity: &mut u8,
    hint: &str,
    primary: bool,
) {
    let mut visible = title(locale, text, *identity, primary).to_owned();
    if ui
        .add(
            egui::TextEdit::singleline(&mut visible)
                .desired_width(ui.available_width())
                .align(egui::Align2::LEFT_CENTER)
                .hint_text(hint)
                .char_limit(64),
        )
        .changed()
    {
        *text = visible;
        *identity = 0;
    }
}

fn new_preset(locale: Locale) -> Option<Preset> {
    Some(Preset {
        id: id()?,
        title: locale.text("New preset", "Новый пресет").into(),
        visible: false,
        default_title: 0,
        buttons: vec![new_button(locale, " 1")?, new_button(locale, " 2")?],
    })
}

fn new_button(locale: Locale, suffix: &str) -> Option<Button> {
    Some(Button {
        id: id()?,
        title: format!("{}{suffix}", locale.text("Button", "Кнопка")),
        icon: "balanced".into(),
        actions: Vec::new(),
        default_title: 0,
    })
}

fn id() -> Option<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).ok()?;
    Some(format!("{:032x}", u128::from_be_bytes(bytes)))
}

fn title(locale: Locale, text: &str, identity: u8, primary: bool) -> &str {
    match (primary, identity) {
        (true, 1) => locale.text("Preset", "Пресет"),
        (true, 2) => locale.text("Minimum", "Минимальный"),
        (true, 3) => locale.text("Maximum", "Максимальный"),
        (true, 4) => locale.text("Main", "Основной"),
        (false, 1) => locale.text("Power", "Питание"),
        (false, 2) => locale.text("Economy", "Экономия"),
        (false, 3) => locale.text("Performance", "Производительность"),
        _ => text,
    }
}

#[cfg(any(windows, target_os = "linux"))]
pub fn dashboard(
    ui: &mut Ui,
    locale: Locale,
    state: &PreferenceView,
    controls: &mut Controls,
    ready: bool,
) {
    for preset in state.presets.iter().filter(|preset| preset.visible) {
        let primary = preset.id == presets::STARTER_POWER_ID;
        let active = state.active_presets.get(&preset.id);
        ui.group(|ui| {
            ui.set_min_width(ui.available_width());
            if ready && !controls.available() {
                ui.visuals_mut().disabled_alpha = 1.0;
            }
            ui.strong(title(locale, &preset.title, preset.default_title, primary));
            for row in preset.buttons.chunks(2) {
                ui.columns(row.len(), |columns| {
                    for (cell, button) in columns.iter_mut().zip(row) {
                        let caption = title(locale, &button.title, button.default_title, primary);
                        let available =
                            ready && controls.available() && state.catalog.plan(button).is_some();
                        let control = egui::Button::new((icon(&button.icon), caption))
                            .selected(ready && state.connected && active == Some(&button.id))
                            .truncate();
                        let size = [cell.available_width(), cell.spacing().interact_size.y];
                        if cell
                            .add_enabled_ui(available, |ui| ui.add_sized(size, control))
                            .inner
                            .on_hover_text(caption)
                            .clicked()
                        {
                            controls.apply(Control::Preset {
                                preset_id: preset.id.clone(),
                                button_id: button.id.clone(),
                            });
                        }
                    }
                });
            }
        });
    }
}

#[cfg(test)]
mod drag_tests {
    use super::*;

    #[test]
    fn rejected_or_unconfirmed_save_leaves_the_preset_draft_intact() {
        let mut saved = Catalog::default().starter();
        saved.visible = false;
        let original = Arc::new(vec![saved]);
        let mut presets = original.as_ref().clone();
        presets[0].visible = true;
        let (receipt, result) = tokio::sync::oneshot::channel();
        let mut draft = Draft {
            revision: 42,
            original,
            presets,
            restoring: false,
            submission: Some(result),
            issue: None,
        };
        assert!(!draft.accepted());
        assert!(draft.submission.is_some());
        assert!(!draft.dismissible());
        receipt.send(false).unwrap();
        assert!(!draft.accepted());
        assert!(matches!(draft.issue, Some(SubmissionIssue::Rejected)));
        assert!(draft.presets[0].visible);
        assert!(!draft.dismissible());

        let (receipt, result) = tokio::sync::oneshot::channel();
        draft.submission = Some(result);
        drop(receipt);
        assert!(!draft.accepted());
        assert!(matches!(draft.issue, Some(SubmissionIssue::Unconfirmed)));
        assert!(draft.presets[0].visible);
        assert!(!draft.dismissible());

        draft.presets[0].visible = false;
        assert!(draft.dismissible());

        let (receipt, result) = tokio::sync::oneshot::channel();
        draft.submission = Some(result);
        receipt.send(true).unwrap();
        assert!(draft.accepted());
    }

    #[test]
    fn drag_inserts_rows_and_ignores_drops_in_other_lists() {
        let context = egui::Context::default();
        let mut first = vec![1, 2, 3];
        let mut second = vec![4, 5];

        fn frame(
            context: &egui::Context,
            first: &mut Vec<u8>,
            second: &mut Vec<u8>,
            events: Vec<egui::Event>,
        ) -> [egui::Id; 2] {
            let mut ids = [egui::Id::NULL; 2];
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(440.0, 360.0),
                )),
                events,
                ..Default::default()
            };
            let output = context.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    for (index, list) in [&mut *first, &mut *second].into_iter().enumerate() {
                        ui.push_id(index, |ui| {
                            ids[index] = ui.make_persistent_id("reorder-list");
                            let locale = Locale::system();
                            collection(
                                ui,
                                list,
                                0..=8,
                                "Add",
                                || None,
                                |ui, value, order| {
                                    egui::Sides::new()
                                        .shrink_left()
                                        .show(
                                            ui,
                                            |ui| ui.label(value.to_string()),
                                            |ui| order.show(ui, locale),
                                        )
                                        .1
                                },
                            );
                        });
                        ui.separator();
                    }
                });
            });
            output.drop_without_applying_deltas();
            ids
        }

        fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }
        }

        let mut gesture = |from_list, from_row, to_list, to_row, after| {
            let ids = frame(&context, &mut first, &mut second, vec![]);
            let grip = |list: usize, row: usize| {
                context
                    .read_response(ids[list].with(("grip", row)))
                    .unwrap()
                    .rect
            };
            let start = grip(from_list, from_row).center();
            let target = grip(to_list, to_row);
            let end = target.center() + egui::vec2(0.0, if after { 4.0 } else { -4.0 });
            frame(
                &context,
                &mut first,
                &mut second,
                vec![egui::Event::PointerMoved(start), button(start, true)],
            );
            frame(
                &context,
                &mut first,
                &mut second,
                vec![egui::Event::PointerMoved(end)],
            );
            frame(&context, &mut first, &mut second, vec![button(end, false)]);
            (first.clone(), second.clone())
        };

        assert_eq!(gesture(0, 0, 0, 2, true), (vec![2, 3, 1], vec![4, 5]));
        assert_eq!(gesture(0, 2, 0, 0, false), (vec![1, 2, 3], vec![4, 5]));
        assert_eq!(gesture(0, 1, 1, 0, false), (vec![1, 2, 3], vec![4, 5]));
    }
}
