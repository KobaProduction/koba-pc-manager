use crate::{ChargeLimit, PerformanceProfile};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Percent(u8);

impl Percent {
    pub fn new(value: u8) -> Option<Self> {
        (value <= 100).then_some(Self(value))
    }

    pub fn get(self) -> u8 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RefreshRate(u16);

impl RefreshRate {
    pub fn new(value: u16) -> Option<Self> {
        (2..=1_000).contains(&value).then_some(Self(value))
    }

    pub fn get(self) -> u16 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Playback {
    Play,
    Pause,
    PlayPause,
    Next,
    Previous,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FirmwareCommand {
    ChargeLimit(ChargeLimit),
    Performance(PerformanceProfile),
    MicrophoneMuted(bool),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Control {
    Firmware(FirmwareCommand),
    DisplayRefresh(RefreshRate),
    Brightness(Percent),
    Volume(Percent),
    PlaybackMuted(bool),
    Media(Playback),
    PowerScheme(String),
    EnergySaver(bool),
    PreviewOsd,
    Lock,
    Shutdown,
    Preset {
        preset_id: String,
        button_id: String,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Confirmed,
    Accepted,
    Unconfirmed,
    Unavailable,
    Unsupported,
    Unverified,
    Invalid,
    Denied,
    Incompatible,
    Busy,
    TimedOut,
    Failed,
    Unknown,
}
