use eframe::egui::{self, Ui};
use koba_domain::{
    BatteryTelemetry, Observation, device_profile::DeviceProfile, preferences::PreferenceChange,
};
use koba_local_ipc::preferences::{PreferenceObserver, PreferenceView};

use crate::presentation::{Locale, detail_rows, device_card};

pub fn battery(
    ui: &mut Ui,
    locale: Locale,
    observed: &Observation<BatteryTelemetry>,
    settings: Option<(&PreferenceObserver, &PreferenceView)>,
) {
    let Observation::Ready(battery) = observed else {
        return;
    };
    device_card(ui, |ui| {
        egui::Sides::new().shrink_left().truncate().show(
            ui,
            |ui| {
                ui.heading(locale.text("Battery", "Батарея"));
                if let Some(value) = battery.percent {
                    ui.strong(format!("{value}%"));
                }
            },
            |ui| refresh_interval(ui, locale, settings),
        );
        battery_details(ui, locale, battery);
    });
}

fn refresh_interval(
    ui: &mut Ui,
    locale: Locale,
    settings: Option<(&PreferenceObserver, &PreferenceView)>,
) {
    let Some((observer, view)) = settings else {
        return;
    };
    let Some(settings) = view.snapshot else {
        return;
    };
    ui.add_enabled_ui(view.connected && !view.pending, |ui| {
        let mut selected = settings.battery_interval_ms;
        let label = |period| match period {
            100 => locale.text("100 ms", "100 мс"),
            5000 => locale.text("5 s", "5 с"),
            _ => locale.text("1 s", "1 с"),
        };
        egui::ComboBox::from_id_salt("device-battery-interval")
            .width(88.0)
            .selected_text(label(selected))
            .show_ui(ui, |ui| {
                for period in [100, 1000, 5000] {
                    ui.selectable_value(&mut selected, period, label(period));
                }
            });
        ui.label(locale.text("Auto-refresh", "Автообновление"));
        if selected != settings.battery_interval_ms {
            observer.change(PreferenceChange::BatteryIntervalMs(selected));
        }
    });
}

fn battery_details(ui: &mut Ui, locale: Locale, battery: &BatteryTelemetry) {
    let capacity = locale.text("Wh", "Вт·ч");
    let wear = battery
        .full_wh
        .zip(battery.design_wh)
        .filter(|(_, design)| *design > 0.0)
        .map(|(full, design)| ((design - full) / design * 100.0).clamp(0.0, 100.0));
    let rate = if battery.discharging == Some(true) {
        locale.text("Discharge", "Разряд")
    } else if battery.charging == Some(true) {
        locale.text("Charging", "Зарядка")
    } else {
        locale.text("Power", "Мощность")
    };
    detail_rows(
        ui,
        "battery-telemetry",
        [
            (
                locale.text("Remaining capacity", "Остаточная ёмкость"),
                battery.remaining_wh,
                capacity,
            ),
            (
                locale.text("Full charge capacity", "Ёмкость полного заряда"),
                battery.full_wh,
                capacity,
            ),
            (
                locale.text("Design capacity", "Расчётная ёмкость"),
                battery.design_wh,
                capacity,
            ),
            (locale.text("Estimated wear", "Износ"), wear, "%"),
            (
                locale.text("Voltage", "Напряжение"),
                battery.voltage,
                locale.text("V", "В"),
            ),
            (rate, battery.rate_w.map(f64::abs), locale.text("W", "Вт")),
        ]
        .into_iter()
        .filter_map(|(label, value, unit)| {
            value.map(|value| {
                (
                    label,
                    egui::RichText::new(format!("{value:.1} {unit}")).strong(),
                )
            })
        }),
    );
}

pub fn profile(ui: &mut Ui, locale: Locale, profile: &DeviceProfile) {
    if [
        &profile.model,
        &profile.manufacturer,
        &profile.board_model,
        &profile.bios_vendor,
        &profile.bios_version,
        &profile.bios_date,
        &profile.controller_version,
    ]
    .iter()
    .all(|value| value.is_empty())
    {
        return;
    }
    device_card(ui, |ui| profile_details(ui, locale, profile));
}

fn profile_details(ui: &mut Ui, locale: Locale, profile: &DeviceProfile) {
    ui.heading(locale.text("Hardware", "Оборудование"));
    detail_rows(
        ui,
        "device-profile",
        [
            (locale.text("Model", "Модель"), &profile.model),
            (
                locale.text("Manufacturer", "Производитель"),
                &profile.manufacturer,
            ),
            (
                locale.text("Baseboard", "Системная плата"),
                &profile.board_model,
            ),
            (
                locale.text("BIOS vendor", "Производитель BIOS"),
                &profile.bios_vendor,
            ),
            (
                locale.text("BIOS version", "Версия BIOS"),
                &profile.bios_version,
            ),
            (
                locale.text("BIOS release date", "Дата BIOS"),
                &profile.bios_date,
            ),
            (
                locale.text("Embedded controller", "Контроллер EC"),
                &profile.controller_version,
            ),
        ]
        .into_iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(label, value)| (label, egui::RichText::new(value).strong())),
    );
}
