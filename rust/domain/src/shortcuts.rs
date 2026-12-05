use std::time::Duration;

use crate::{PerformanceProfile, device_profile::DeviceProfile};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Chord {
    pub letter: Option<u8>,
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
}

pub fn microphone_chord(value: &str) -> Option<Chord> {
    let mut chord = Chord::default();
    for key in value.split('+').map(str::to_ascii_uppercase) {
        match key.as_str() {
            "CTRL" if !chord.control => chord.control = true,
            "ALT" if !chord.alt => chord.alt = true,
            "SHIFT" if !chord.shift => chord.shift = true,
            _ if chord.letter.is_none()
                && key.len() == 1
                && key.as_bytes()[0].is_ascii_uppercase() =>
            {
                chord.letter = Some(key.as_bytes()[0])
            }
            _ => return None,
        }
    }
    (chord.letter.is_some() && (chord.alt || chord.control)).then_some(chord)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeldKeys {
    pub letters: u32,
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
    pub other: bool,
}

pub fn letter_bit(letter: u8) -> Option<u32> {
    letter.is_ascii_uppercase().then(|| 1 << (letter - b'A'))
}

pub fn exact_chord(chord: Chord, held: Option<HeldKeys>, reported: bool) -> bool {
    let Some(held) = held else { return false };
    let required = chord.letter.and_then(letter_bit).unwrap_or_default();
    !held.other
        && !held.super_key
        && chord.control == held.control
        && chord.alt == held.alt
        && chord.shift == held.shift
        && held.letters & !required == 0
        && (reported || (required != 0 && held.letters == required))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Binding {
    #[default]
    Default,
    OpenManager,
    Disabled,
    OpenTray,
}

impl Binding {
    pub fn from_code(value: u64) -> Option<Self> {
        match value {
            0 => Some(Self::Default),
            1 => Some(Self::OpenManager),
            2 => Some(Self::Disabled),
            3 => Some(Self::OpenTray),
            _ => None,
        }
    }

    pub fn code(self) -> u8 {
        match self {
            Self::Default => 0,
            Self::OpenManager => 1,
            Self::Disabled => 2,
            Self::OpenTray => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VendorEvent {
    MiButton,
    RefreshKey,
    FirmwarePerformance(PerformanceProfile),
    FirmwareMicrophoneMuted(bool),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum InputState {
    Starting = 0,
    Ready = 1,
    Unsupported = 2,
    NotImplemented = 3,
    Denied = 4,
    Unavailable = 5,
    Overflow = 6,
    Failed = 7,
    #[default]
    Stopped = 8,
}

impl InputState {
    pub fn from_code(value: u8) -> Self {
        [
            Self::Starting,
            Self::Ready,
            Self::Unsupported,
            Self::NotImplemented,
            Self::Denied,
            Self::Unavailable,
            Self::Overflow,
            Self::Failed,
            Self::Stopped,
        ]
        .get(usize::from(value))
        .copied()
        .unwrap_or_default()
    }
}

#[derive(Default)]
pub struct VendorDecoder {
    leading: Option<Duration>,
    previous: Option<Duration>,
}

impl VendorDecoder {
    pub fn supports(profile: &DeviceProfile) -> bool {
        profile.manufacturer == "XIAOMI"
            && profile.board_model == "TM2309"
            && profile.bios_version == "RMAMT6B0P0A0A"
    }

    pub fn consume(
        &mut self,
        packet: &[u8],
        at: Duration,
        held: Option<HeldKeys>,
    ) -> Option<VendorEvent> {
        if self.previous.is_some_and(|previous| at < previous) {
            *self = Self::default();
            return None;
        }
        self.previous = Some(at);
        let [1, selector, value, tail @ ..] = packet else {
            return None;
        };
        if packet.len() != 32 || tail.iter().any(|byte| *byte != 0) {
            return None;
        }
        match (*selector, *value) {
            (0x16, value) => observed_profile(value).map(VendorEvent::FirmwarePerformance),
            (0x21, value @ 0..=1) => Some(VendorEvent::FirmwareMicrophoneMuted(value == 0)),
            (0x1a, 0) => exact_chord(
                Chord {
                    letter: Some(b'S'),
                    ..Default::default()
                },
                held,
                true,
            )
            .then_some(VendorEvent::RefreshKey),
            (0x18 | 0x19, _) => self.mi_pair(*selector, *value, at, held),
            _ => None,
        }
    }

    fn mi_pair(
        &mut self,
        selector: u8,
        value: u8,
        at: Duration,
        held: Option<HeldKeys>,
    ) -> Option<VendorEvent> {
        const PAIR_WINDOW: Duration = Duration::from_secs(1);
        if !exact_chord(Chord::default(), held, true) {
            self.leading = None;
            return None;
        }
        if value != 1 {
            return None;
        }
        if selector == 0x18 {
            if self
                .leading
                .is_none_or(|leading| at - leading > PAIR_WINDOW)
            {
                self.leading = Some(at);
            }
            return None;
        }
        self.leading
            .take()
            .filter(|leading| at - *leading <= PAIR_WINDOW)
            .map(|_| VendorEvent::MiButton)
    }
}

fn observed_profile(value: u8) -> Option<PerformanceProfile> {
    match value {
        1 => Some(PerformanceProfile::Balanced),
        2 => Some(PerformanceProfile::Quiet),
        3 => Some(PerformanceProfile::Performance),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mi_reports_emit_once_per_complete_ordered_pair() {
        let mut decoder = VendorDecoder::default();
        let mut send = |selector, milliseconds| {
            let mut report = [0; 32];
            report[..3].copy_from_slice(&[1, selector, 1]);
            decoder.consume(
                &report,
                Duration::from_millis(milliseconds),
                Some(HeldKeys::default()),
            )
        };
        for (selector, milliseconds, expected) in [
            (0x19, 0, None),
            (0x18, 30, None),
            (0x18, 50, None),
            (0x19, 85, Some(VendorEvent::MiButton)),
            (0x19, 90, None),
            (0x18, 200, None),
            (0x19, 1_201, None),
            (0x18, 1_250, None),
            (0x19, 1_249, None),
            (0x19, 1_300, None),
            (0x18, 1_320, None),
            (0x19, 1_420, Some(VendorEvent::MiButton)),
        ] {
            assert_eq!(
                send(selector, milliseconds),
                expected,
                "report {selector:#x} at {milliseconds} ms"
            );
        }
    }

    #[test]
    fn microphone_announcements_are_absolute_and_invalid_packets_are_ignored() {
        let mut decoder = VendorDecoder::default();
        let mut packet = [0; 32];
        for (header, expected) in [
            (
                [1, 0x21, 0],
                Some(VendorEvent::FirmwareMicrophoneMuted(true)),
            ),
            (
                [1, 0x21, 1],
                Some(VendorEvent::FirmwareMicrophoneMuted(false)),
            ),
            (
                [1, 0x21, 1],
                Some(VendorEvent::FirmwareMicrophoneMuted(false)),
            ),
            ([1, 0x21, 2], None),
            ([1, 0x16, 4], None),
            ([2, 0x21, 0], None),
        ] {
            packet[..3].copy_from_slice(&header);
            assert_eq!(decoder.consume(&packet, Duration::ZERO, None), expected);
        }
        packet[..3].copy_from_slice(&[1, 0x21, 0]);
        assert_eq!(decoder.consume(&packet[..31], Duration::ZERO, None), None);
        packet[31] = 1;
        assert_eq!(decoder.consume(&packet, Duration::ZERO, None), None);
    }

    #[test]
    fn blocks_extra_keys_for_firmware_shortcuts_but_keeps_performance_notifications() {
        let mut decoder = VendorDecoder::default();
        let mut report = [0; 32];
        report[..3].copy_from_slice(&[1, 0x1a, 0]);
        let held = HeldKeys {
            letters: letter_bit(b'S').unwrap(),
            ..HeldKeys::default()
        };
        assert_eq!(
            decoder.consume(&report, Duration::ZERO, Some(held)),
            Some(VendorEvent::RefreshKey)
        );
        for extra in [
            HeldKeys {
                shift: true,
                ..held
            },
            HeldKeys {
                control: true,
                ..held
            },
            HeldKeys { alt: true, ..held },
            HeldKeys {
                super_key: true,
                ..held
            },
            HeldKeys {
                other: true,
                ..held
            },
            HeldKeys {
                letters: held.letters | letter_bit(b'K').unwrap(),
                ..held
            },
        ] {
            assert_eq!(
                decoder.consume(&report, Duration::from_secs(1), Some(extra)),
                None
            );
        }
        report[..3].copy_from_slice(&[1, 0x16, 3]);
        assert_eq!(
            decoder.consume(&report, Duration::from_secs(2), None),
            Some(VendorEvent::FirmwarePerformance(
                PerformanceProfile::Performance
            ))
        );
    }
}
