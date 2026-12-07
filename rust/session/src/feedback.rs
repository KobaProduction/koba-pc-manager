use std::future;

use koba_domain::{
    DeviceSnapshot, Observation, PerformanceProfile,
    controls::{Control, FirmwareCommand},
    preferences::{LanguagePreference, PreferenceSnapshot},
    presets::Button,
};
use koba_local_ipc::preference_server::PreferencePublication;
use tokio::sync::{mpsc, watch};

use crate::osd::{Notice, NoticeItem, Presenter, StatusSymbol};

#[path = "../../../assets/preset_captions.rs"]
mod preset_captions;

pub async fn follow(
    devices: Option<watch::Receiver<DeviceSnapshot>>,
    preferences: watch::Receiver<PreferencePublication>,
    mut commands: mpsc::Receiver<Feedback>,
) {
    if let Some(mut devices) = devices
        && let Ok(Ok(presenter)) = tokio::task::spawn_blocking(Presenter::start).await
    {
        let mut previous = Observed::default();
        let _ = previous.update(&devices.borrow_and_update());
        loop {
            let change = tokio::select! {
                biased;
                Some(command) = commands.recv() => {
                    if let Feedback::Preset(notice) = &command {
                        previous.applied_preset(notice);
                    }
                    vec![command]
                }
                result = devices.changed() => {
                    if result.is_err() { break; }
                    previous.update(&devices.borrow_and_update())
                }
            };
            if !change.is_empty() {
                announce(&presenter, preferences.borrow().snapshot, &change);
            }
        }
    }
    drop(commands);
    future::pending::<()>().await;
}

pub(crate) enum Feedback {
    Profile(PerformanceProfile),
    Refresh(u16),
    Microphone(bool),
    Preview,
    Preset(PresetNotice),
}

pub(crate) struct PresetNotice {
    primary: bool,
    title: String,
    default_title: u8,
    symbol: StatusSymbol,
    performance: Option<PerformanceProfile>,
    refresh: Option<u16>,
}

impl PresetNotice {
    pub fn new(primary: bool, button: &Button, plan: &[Control]) -> Self {
        let mut performance = None;
        let mut refresh = None;
        for action in plan {
            match action {
                Control::Firmware(FirmwareCommand::Performance(profile)) => {
                    performance = Some(*profile);
                }
                Control::DisplayRefresh(rate) => refresh = Some(rate.get()),
                _ => {}
            }
        }
        let symbol = match button.icon.as_str() {
            "quiet" => StatusSymbol::Quiet,
            "turbo" => StatusSymbol::Turbo,
            "display" => StatusSymbol::Display,
            _ => StatusSymbol::Balanced,
        };
        Self {
            primary,
            title: button.title.clone(),
            default_title: button.default_title,
            symbol,
            performance,
            refresh,
        }
    }

    fn caption(&self, russian: bool) -> &str {
        preset_captions::default_caption(self.primary, self.default_title).map_or(
            self.title.as_str(),
            |(en, ru)| if russian { ru } else { en },
        )
    }
}

#[derive(Default)]
struct Observed {
    performance: Option<PerformanceProfile>,
    refresh: Option<u16>,
    microphone: Option<bool>,
    preset_performance: Option<PerformanceProfile>,
    preset_refresh: Option<u16>,
}

impl Observed {
    fn applied_preset(&mut self, notice: &PresetNotice) {
        self.preset_performance = notice.performance.or(self.preset_performance);
        self.preset_refresh = notice.refresh.or(self.preset_refresh);
    }

    fn update(&mut self, snapshot: &DeviceSnapshot) -> Vec<Feedback> {
        let profile = changed(&mut self.performance, snapshot.performance)
            .filter(|value| self.preset_performance.take() != Some(*value))
            .map(Feedback::Profile);
        let refresh = changed(&mut self.refresh, snapshot.internal_display_hz)
            .filter(|value| self.preset_refresh.take() != Some(*value))
            .map(Feedback::Refresh);
        let microphone =
            changed(&mut self.microphone, snapshot.microphone_muted).map(Feedback::Microphone);
        [profile, refresh, microphone]
            .into_iter()
            .flatten()
            .collect()
    }
}

fn changed<T: Copy + PartialEq>(previous: &mut Option<T>, sample: Observation<T>) -> Option<T> {
    if let Observation::Ready(value) = sample {
        return previous
            .replace(value)
            .filter(|old| *old != value)
            .map(|_| value);
    }
    None
}

fn announce(presenter: &Presenter, preferences: PreferenceSnapshot, feedback: &[Feedback]) {
    let visible = preferences.osd_enabled
        || feedback
            .iter()
            .any(|item| matches!(item, Feedback::Preview));
    if visible || preferences.osd_sound {
        let russian = russian(preferences.language);
        presenter.present(Notice {
            items: feedback
                .iter()
                .map(|item| NoticeItem {
                    text: item.label(russian),
                    symbol: item.symbol(),
                })
                .collect(),
            position: preferences.osd_position,
            monitor: preferences.osd_monitor,
            visible,
            sound: preferences.osd_sound,
        });
    }
}

impl Feedback {
    fn symbol(&self) -> StatusSymbol {
        match self {
            Self::Profile(PerformanceProfile::Quiet) => StatusSymbol::Quiet,
            Self::Profile(PerformanceProfile::Balanced) => StatusSymbol::Balanced,
            Self::Profile(PerformanceProfile::Performance | PerformanceProfile::FullSpeed) => {
                StatusSymbol::Turbo
            }
            Self::Microphone(true) => StatusSymbol::MicrophoneMuted,
            Self::Microphone(false) => StatusSymbol::Microphone,
            Self::Refresh(_) | Self::Preview => StatusSymbol::Display,
            Self::Preset(notice) => notice.symbol,
        }
    }

    fn label(&self, russian: bool) -> String {
        match (self, russian) {
            (Self::Profile(PerformanceProfile::Balanced), true) => "Сбалансированный".into(),
            (Self::Profile(PerformanceProfile::Balanced), false) => "Balanced".into(),
            (Self::Profile(PerformanceProfile::Quiet), true) => "Тихий".into(),
            (Self::Profile(PerformanceProfile::Quiet), false) => "Quiet".into(),
            (Self::Profile(PerformanceProfile::Performance), true) => "Производительный".into(),
            (Self::Profile(PerformanceProfile::Performance), false) => "Performance".into(),
            (Self::Profile(PerformanceProfile::FullSpeed), true) => "Полная скорость".into(),
            (Self::Profile(PerformanceProfile::FullSpeed), false) => "Full speed".into(),
            (Self::Refresh(rate), true) => format!("{rate} Гц"),
            (Self::Refresh(rate), false) => format!("{rate} Hz"),
            (Self::Microphone(true), true) => "Микрофон отключён".into(),
            (Self::Microphone(true), false) => "Microphone muted".into(),
            (Self::Microphone(false), true) => "Микрофон включён".into(),
            (Self::Microphone(false), false) => "Microphone on".into(),
            (Self::Preview, true) => "Экранное уведомление".into(),
            (Self::Preview, false) => "On-screen notification".into(),
            (Self::Preset(notice), russian) => notice.caption(russian).into(),
        }
    }
}

fn russian(language: LanguagePreference) -> bool {
    match language {
        LanguagePreference::Russian => true,
        LanguagePreference::English => false,
        LanguagePreference::System => sys_locale::get_locale().is_some_and(|locale| {
            locale
                .split(['-', '_'])
                .next()
                .is_some_and(|tag| tag.eq_ignore_ascii_case("ru"))
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_feedback_localizes_factory_captions_and_preserves_user_names() {
        let preset = koba_domain::presets::Catalog::default().starter();
        let mut saved = preset.buttons[1].clone();
        saved.title = "Balanced".into();
        let feedback = Feedback::Preset(PresetNotice::new(true, &saved, &[]));
        assert_eq!(feedback.label(true), "Основной");
        assert_eq!(feedback.label(false), "Main");

        saved.title = "Работа".into();
        saved.default_title = 0;
        let feedback = Feedback::Preset(PresetNotice::new(true, &saved, &[]));
        assert_eq!(feedback.label(true), "Работа");
        assert_eq!(feedback.label(false), "Работа");
    }

    #[test]
    fn only_a_confirmed_transition_from_a_known_value_triggers_feedback() {
        let mut previous = None;
        assert_eq!(
            changed(
                &mut previous,
                Observation::Ready(PerformanceProfile::Balanced)
            ),
            None
        );
        assert_eq!(changed(&mut previous, Observation::Unavailable), None);
        assert_eq!(
            changed(&mut previous, Observation::Ready(PerformanceProfile::Quiet)),
            Some(PerformanceProfile::Quiet)
        );
        assert_eq!(
            changed(&mut previous, Observation::Ready(PerformanceProfile::Quiet)),
            None
        );
    }
}
