mod wmi;

use std::io;

use koba_domain::{
    ChargeLimit, Observation, PerformanceProfile,
    controls::{FirmwareCommand, Outcome},
    device_profile::DeviceProfile,
    firmware::FirmwareObservations,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sensor {
    Charge,
    Performance,
    Microphone,
}

impl Sensor {
    fn selector(self) -> u8 {
        match self {
            Self::Charge => 0x10,
            Self::Performance => 0x08,
            Self::Microphone => 0x0a,
        }
    }

    fn request(self) -> [u8; 32] {
        let mut bytes = [0; 32];
        bytes[1] = 0xfa;
        bytes[3] = self.selector();
        bytes[4] = match self {
            Self::Charge => 2,
            Self::Performance => 0,
            Self::Microphone => 5,
        };
        bytes
    }

    fn check(self, reply: &[u8; 32]) -> Result<(), Fault> {
        match word(reply, 0) {
            0xe000 => Err(Fault::Unsupported),
            0x8000 if word(reply, 2) == u16::from(self.selector()) << 8 => Ok(()),
            _ => Err(Fault::Failed),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Fault {
    Unsupported,
    Unverified,
    Denied,
    Unavailable,
    Failed,
    Unknown,
}

impl Fault {
    fn observation<T>(self) -> Observation<T> {
        match self {
            Self::Unsupported => Observation::Unsupported,
            Self::Unverified => Observation::Unverified,
            Self::Denied => Observation::Denied,
            Self::Unavailable => Observation::Unavailable,
            Self::Failed => Observation::Failed,
            Self::Unknown => Observation::OutcomeUnknown,
        }
    }
}

pub fn read() -> io::Result<FirmwareObservations> {
    let profile = crate::smb::read()?;
    let qualification = qualify(&profile);
    let source = qualification.and_then(|()| wmi::Reader::open());
    let read = |sensor: Sensor| {
        let reply = source.as_ref().map_err(|fault| *fault)?.request(sensor)?;
        sensor.check(&reply)?;
        Ok(reply)
    };
    let charge_limit = observe(read(Sensor::Charge).and_then(|reply| charge_limit(&reply)));
    let performance = observe(read(Sensor::Performance).and_then(|reply| performance(&reply)));
    let microphone = if profile.bios_version == "RMAMT6B0P0A0A" {
        read(Sensor::Microphone).and_then(|reply| microphone(&reply))
    } else {
        qualification.and(Err(Fault::Unverified))
    };
    Ok(FirmwareObservations {
        charge_limit,
        performance,
        microphone_desired_muted: observe(microphone),
    })
}

pub struct Control {
    reader: wmi::Reader,
    microphone_qualified: bool,
}

impl Control {
    pub fn open() -> Result<Self, Outcome> {
        let profile = crate::smb::read().map_err(|_| Outcome::Unavailable)?;
        qualify(&profile).map_err(Fault::outcome)?;
        Ok(Self {
            reader: wmi::Reader::open().map_err(Fault::outcome)?,
            microphone_qualified: profile.bios_version == "RMAMT6B0P0A0A",
        })
    }

    pub fn charge(&self) -> Result<ChargeLimit, Outcome> {
        self.observe(Sensor::Charge, charge_limit)
    }

    pub fn verify(&self, command: FirmwareCommand) -> Result<bool, Outcome> {
        match command {
            FirmwareCommand::ChargeLimit(value) => self.charge().map(|limit| limit == value),
            FirmwareCommand::Performance(value) => self
                .observe(Sensor::Performance, performance)
                .map(|mode| mode == value),
            FirmwareCommand::MicrophoneMuted(value) if self.microphone_qualified => self
                .observe(Sensor::Microphone, microphone)
                .map(|muted| muted == value),
            FirmwareCommand::MicrophoneMuted(_) => Err(Outcome::Unverified),
        }
    }

    pub fn set(&self, command: FirmwareCommand) -> Outcome {
        let Some(packet) = write_request(command) else {
            return Outcome::Invalid;
        };
        if matches!(command, FirmwareCommand::MicrophoneMuted(_)) && !self.microphone_qualified {
            return Outcome::Unverified;
        }
        let reply = match self.reader.exchange(&packet, true) {
            Ok(reply) => reply,
            Err(error) => return error.outcome(),
        };
        match word(&reply, 0) {
            0xe000 => Outcome::Unsupported,
            0x8000 => match self.verify(command) {
                Ok(true) => Outcome::Confirmed,
                Ok(false) => Outcome::Unconfirmed,
                Err(_) => Outcome::Unknown,
            },
            _ => Outcome::Unknown,
        }
    }

    fn observe<T>(
        &self,
        sensor: Sensor,
        decode: fn(&[u8; 32]) -> Result<T, Fault>,
    ) -> Result<T, Outcome> {
        let reply = self.reader.request(sensor).map_err(Fault::outcome)?;
        sensor.check(&reply).map_err(Fault::outcome)?;
        decode(&reply).map_err(Fault::outcome)
    }
}

fn write_request(command: FirmwareCommand) -> Option<[u8; 32]> {
    let (sensor, subcommand, value) = match command {
        FirmwareCommand::ChargeLimit(limit) => (
            Sensor::Charge,
            2,
            u8::from(limit == ChargeLimit::Protection80),
        ),
        FirmwareCommand::Performance(PerformanceProfile::Balanced) => (Sensor::Performance, 1, 0),
        FirmwareCommand::Performance(PerformanceProfile::Quiet) => (Sensor::Performance, 2, 0),
        FirmwareCommand::Performance(PerformanceProfile::Performance) => {
            (Sensor::Performance, 3, 0)
        }
        FirmwareCommand::Performance(PerformanceProfile::FullSpeed) => return None,
        FirmwareCommand::MicrophoneMuted(muted) => (Sensor::Microphone, 5, u8::from(!muted)),
    };
    let mut packet = sensor.request();
    packet[1] = 0xfb;
    packet[4] = subcommand;
    packet[6] = value;
    Some(packet)
}

impl Fault {
    fn outcome(self) -> Outcome {
        match self {
            Self::Unsupported => Outcome::Unsupported,
            Self::Unverified => Outcome::Unverified,
            Self::Denied => Outcome::Denied,
            Self::Unavailable => Outcome::Unavailable,
            Self::Failed => Outcome::Failed,
            Self::Unknown => Outcome::Unknown,
        }
    }
}

fn qualify(profile: &DeviceProfile) -> Result<(), Fault> {
    if profile.manufacturer != "XIAOMI" || profile.board_model != "TM2309" {
        return Err(Fault::Unsupported);
    }
    match profile.bios_version.as_str() {
        "RMAMT6B0P0A0A" | "RMAMT6B0P0B0B" => Ok(()),
        _ => Err(Fault::Unverified),
    }
}

fn observe<T>(value: Result<T, Fault>) -> Observation<T> {
    match value {
        Ok(value) => Observation::Ready(value),
        Err(fault) => fault.observation(),
    }
}

fn charge_limit(reply: &[u8; 32]) -> Result<ChargeLimit, Fault> {
    match (word(reply, 4), dword(reply, 6)) {
        (2, 0) => Ok(ChargeLimit::Full),
        (2, 1) => Ok(ChargeLimit::Protection80),
        _ => Err(Fault::Failed),
    }
}

fn performance(reply: &[u8; 32]) -> Result<PerformanceProfile, Fault> {
    match word(reply, 4) {
        1 => Ok(PerformanceProfile::Balanced),
        2 => Ok(PerformanceProfile::Quiet),
        3 => Ok(PerformanceProfile::Performance),
        4 => Ok(PerformanceProfile::FullSpeed),
        _ => Err(Fault::Failed),
    }
}

fn microphone(reply: &[u8; 32]) -> Result<bool, Fault> {
    match (word(reply, 4), dword(reply, 6)) {
        (5, 0) => Ok(true),
        (5, 1) => Ok(false),
        _ => Err(Fault::Failed),
    }
}

fn word(reply: &[u8; 32], offset: usize) -> u16 {
    u16::from_le_bytes([reply[offset], reply[offset + 1]])
}

fn dword(reply: &[u8; 32], offset: usize) -> u32 {
    u32::from(word(reply, offset)) | (u32::from(word(reply, offset + 2)) << 16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emits_only_gets_for_the_qualified_sensors() {
        assert_eq!(
            &Sensor::Charge.request()[..8],
            &[0, 0xfa, 0, 0x10, 2, 0, 0, 0]
        );
        assert_eq!(
            &Sensor::Performance.request()[..8],
            &[0, 0xfa, 0, 0x08, 0, 0, 0, 0]
        );
        assert_eq!(
            &Sensor::Microphone.request()[..8],
            &[0, 0xfa, 0, 0x0a, 5, 0, 0, 0]
        );
    }

    #[test]
    fn rejects_wrong_selectors_and_invalid_payloads_before_projection() {
        let mut valid = [0; 32];
        valid[..8].copy_from_slice(&[0, 0x80, 0, 0x10, 2, 0, 1, 0]);
        assert_eq!(Sensor::Charge.check(&valid), Ok(()));
        assert_eq!(charge_limit(&valid), Ok(ChargeLimit::Protection80));
        assert_eq!(Sensor::Performance.check(&valid), Err(Fault::Failed));
        valid[6] = 2;
        assert_eq!(charge_limit(&valid), Err(Fault::Failed));
        valid[1] = 0xe0;
        assert_eq!(Sensor::Charge.check(&valid), Err(Fault::Unsupported));
    }
}
