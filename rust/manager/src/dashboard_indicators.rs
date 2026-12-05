use eframe::egui::{self, Painter, Pos2, Rect, Stroke, Ui, pos2, vec2};
use koba_domain::{
    BatteryTelemetry, ChargeLimit, Observation, RuntimeHealth, preferences::TraySections,
};
use koba_local_ipc::ViewState;

use crate::presentation::{Locale, connection_label};

const STATUS_TEXT_SIZE: f32 = 11.0;

pub(crate) fn show(ui: &mut Ui, locale: Locale, state: Option<&ViewState>, sections: TraySections) {
    if sections.has(5) {
        connection(ui, locale, state);
    }
    let Some(ViewState::Observing { snapshot, .. }) = state else {
        return;
    };
    if sections.has(4)
        && let Observation::Ready(muted) = snapshot.microphone_muted
    {
        microphone(ui, locale, muted);
    }
    if let Observation::Ready(telemetry) = &snapshot.telemetry {
        if sections.has(2) {
            let limit = match snapshot.charge_limit {
                Observation::Ready(limit) => Some(limit),
                _ => None,
            };
            battery(ui, locale, telemetry, limit);
        }
        if sections.has(3)
            && let Some(rate) = telemetry.rate_w.filter(|rate| rate.abs() >= 0.05)
        {
            let sign = if rate < 0.0 { "-" } else { "+" };
            ui.label(
                egui::RichText::new(format!(
                    "{sign}{:.1} {}",
                    rate.abs(),
                    locale.text("W", "Вт")
                ))
                .size(STATUS_TEXT_SIZE)
                .strong(),
            );
        }
    }
}

fn connection(ui: &mut Ui, locale: Locale, state: Option<&ViewState>) {
    let ready = matches!(
        state,
        Some(ViewState::Observing {
            health: RuntimeHealth::Ready,
            ..
        })
    );
    let label = if ready {
        locale.text("Background components ready", "Фоновые компоненты работают")
    } else {
        connection_label(locale, state)
    };
    let (area, hover) = ui.allocate_exact_size(vec2(18.0, 20.0), egui::Sense::hover());
    let color = if matches!(
        state,
        Some(ViewState::Offline(RuntimeHealth::VersionMismatch))
    ) {
        ui.visuals().warn_fg_color
    } else {
        ui.visuals().strong_text_color()
    };
    let stroke = Stroke::new(1.6, color);
    let center = area.center();
    let painter = ui.painter();
    let plug = Rect::from_min_max(center + vec2(-4.3, -3.0), center + vec2(4.3, 3.5));
    painter.rect_stroke(plug, 1, stroke, egui::StrokeKind::Inside);
    for offset in [-2.4, 2.4] {
        let pin = center + vec2(offset, -3.0);
        painter.line_segment([pin, pin + vec2(0.0, -3.1)], stroke);
    }
    painter.line_segment([center + vec2(0.0, 3.5), center + vec2(0.0, 6.0)], stroke);
    if !ready {
        slash(painter, center, stroke, ui.visuals().panel_fill);
    }
    describe(ui, hover, label);
}

fn microphone(ui: &mut Ui, locale: Locale, muted: bool) {
    let label = if muted {
        locale.text("Microphone muted", "Микрофон отключён")
    } else {
        locale.text("Microphone on", "Микрофон включён")
    };
    let (area, hover) = ui.allocate_exact_size(vec2(18.0, 20.0), egui::Sense::hover());
    let center = area.center();
    let painter = ui.painter();
    let color = ui.visuals().strong_text_color();
    let stroke = Stroke::new(1.6, color);
    let capsule = Rect::from_center_size(center - vec2(0.0, 2.2), vec2(4.7, 8.6));
    painter.rect_stroke(capsule, 2, stroke, egui::StrokeKind::Inside);
    painter.add(egui::Shape::line(
        [
            (-4.5, 0.0),
            (-4.2, 2.8),
            (-2.3, 4.7),
            (2.3, 4.7),
            (4.2, 2.8),
            (4.5, 0.0),
        ]
        .into_iter()
        .map(|(x, y)| center + vec2(x, y))
        .collect(),
        stroke,
    ));
    painter.line_segment([center + vec2(0.0, 4.7), center + vec2(0.0, 7.0)], stroke);
    if muted {
        slash(painter, center, stroke, ui.visuals().panel_fill);
    }
    describe(ui, hover, label);
}

fn battery(ui: &mut Ui, locale: Locale, reading: &BatteryTelemetry, limit: Option<ChargeLimit>) {
    let state = match (reading.charging, reading.discharging, reading.online) {
        (Some(true), _, _) => Some(locale.text("Charging", "Зарядка")),
        (_, Some(true), _) => Some(locale.text("On battery", "От батареи")),
        (_, _, Some(true)) => Some(locale.text("Plugged in", "От сети")),
        (_, _, Some(false)) => Some(locale.text("On battery", "От батареи")),
        _ => None,
    };
    let status = match (reading.percent, state) {
        (Some(percent), Some(state)) => format!("{percent}% · {state}"),
        (Some(percent), None) => format!("{percent}%"),
        (None, Some(state)) => state.to_owned(),
        (None, None) => String::new(),
    };
    if !status.is_empty() {
        ui.add(
            egui::Label::new(egui::RichText::new(&status).size(STATUS_TEXT_SIZE).strong())
                .truncate(),
        );
    }
    let mut label = locale.text("Battery", "Батарея").to_owned();
    if !status.is_empty() {
        label.push_str(&format!(" · {status}"));
    }
    if let Some(limit) = limit {
        let limit_name = locale.text("Charge limit", "Порог заряда");
        label.push_str(&format!(" · {limit_name} {}%", limit.percent()));
    }
    let (area, hover) = ui.allocate_exact_size(vec2(22.0, 20.0), egui::Sense::hover());
    let painter = ui.painter();
    let color = ui.visuals().strong_text_color();
    let center = area.center();
    let body = Rect::from_center_size(center - vec2(1.0, 0.0), vec2(16.0, 9.0));
    painter.rect_stroke(body, 2, Stroke::new(1.5, color), egui::StrokeKind::Inside);
    let tip = Rect::from_center_size(pos2(body.right() + 1.5, center.y), vec2(1.6, 4.0));
    painter.rect_filled(tip, 1, color);
    if reading.charging == Some(true) {
        painter.add(egui::Shape::line(
            [
                vec2(0.4, -3.2),
                vec2(-2.2, 0.5),
                vec2(1.7, 0.5),
                vec2(-0.2, 3.2),
            ]
            .map(|offset| center + offset)
            .to_vec(),
            Stroke::new(1.5, color),
        ));
    } else if let Some(percent) = reading.percent {
        let fill = body.shrink(2.0);
        let width = fill.width() * f32::from(percent.min(100)) / 100.0;
        painter.rect_filled(
            Rect::from_min_size(fill.min, vec2(width, fill.height())),
            1,
            color,
        );
    }
    describe(ui, hover, label);
}

fn slash(painter: &Painter, center: Pos2, stroke: Stroke, background: egui::Color32) {
    let line = [center + vec2(6.6, 6.6), center - vec2(6.6, 6.6)];
    painter.line_segment(line, Stroke::new(stroke.width + 2.0, background));
    painter.line_segment(line, stroke);
}

fn describe(ui: &Ui, hover: egui::Response, label: impl Into<String>) {
    let label = label.into();
    hover.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), &label));
    hover.on_hover_text(label);
}
