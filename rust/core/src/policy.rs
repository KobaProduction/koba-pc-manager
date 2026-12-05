use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use koba_domain::{
    BatteryTelemetry, ChargeLimit, Observation,
    controls::{FirmwareCommand, Outcome},
    firmware::FirmwareObservations,
};
pub trait FirmwarePort {
    type Connection: FirmwareConnection;
    fn read(&self) -> io::Result<FirmwareObservations>;
    fn connect(&self) -> Result<Self::Connection, Outcome>;
}

pub trait FirmwareConnection {
    fn charge(&self) -> Result<ChargeLimit, Outcome>;
    fn verify(&self, command: FirmwareCommand) -> Result<bool, Outcome>;
    fn set(&self, command: FirmwareCommand) -> Outcome;
}

pub trait BatteryPort {
    fn read(&mut self) -> Observation<BatteryTelemetry>;
}

pub struct Authority<F, B> {
    files: PolicyFiles,
    firmware: F,
    battery: B,
}

impl<F: FirmwarePort, B: BatteryPort> Authority<F, B> {
    pub fn open(root: PathBuf, firmware: F, battery: B) -> io::Result<Self> {
        let metadata = fs::symlink_metadata(&root)?;
        if !metadata.is_dir() {
            return Err(io::Error::other(
                "expected the installer-owned machine policy directory",
            ));
        }
        Ok(Self {
            files: PolicyFiles { root },
            firmware,
            battery,
        })
    }

    pub fn read(&self) -> io::Result<FirmwareObservations> {
        self.firmware.read()
    }

    pub fn apply(&self, command: FirmwareCommand) -> Outcome {
        if let Err(outcome) = self.admit() {
            return outcome;
        }
        let control = match self.firmware.connect() {
            Ok(control) => control,
            Err(outcome) => return outcome,
        };
        let already_set = match control.verify(command) {
            Ok(confirmed) => confirmed,
            Err(outcome) => return outcome,
        };
        if let FirmwareCommand::ChargeLimit(limit) = command {
            if self.files.save(limit).is_err() {
                return Outcome::Failed;
            }
            if already_set {
                self.files.record(
                    "selection",
                    Some(limit),
                    Some(limit),
                    Some(limit),
                    Outcome::Confirmed,
                );
                return Outcome::Confirmed;
            }
            let result = self.perform([command], |command| control.set(command));
            self.files.record(
                "selection",
                None,
                Some(limit),
                confirmed_limit(result, limit),
                result,
            );
            return result;
        }
        if already_set {
            return Outcome::Confirmed;
        }
        self.perform([command], |command| control.set(command))
    }

    pub fn maintain(&mut self, reconcile: bool) {
        if self.admit().is_err() {
            return;
        }
        let Ok(Some(limit)) = self.files.load() else {
            return;
        };
        let verify_cutoff = limit == ChargeLimit::Protection80
            && matches!(self.battery.read(), Observation::Ready(telemetry) if over_limit(&telemetry));
        if !reconcile && !verify_cutoff {
            return;
        }
        let Ok(control) = self.firmware.connect() else {
            return;
        };
        let Ok(observed) = control.charge() else {
            return;
        };
        let selected = FirmwareCommand::ChargeLimit(limit);
        let (reason, outcome) = if observed != limit {
            (
                "policy-drift",
                self.perform([selected], |command| control.set(command)),
            )
        } else if verify_cutoff {
            (
                "over-limit-charging",
                self.perform(
                    [FirmwareCommand::ChargeLimit(ChargeLimit::Full), selected],
                    |command| control.set(command),
                ),
            )
        } else {
            return;
        };
        self.files.record(
            reason,
            Some(observed),
            Some(limit),
            confirmed_limit(outcome, limit),
            outcome,
        );
    }

    fn admit(&self) -> Result<(), Outcome> {
        if self.files.unsettled().unwrap_or(true) {
            return Err(Outcome::Unknown);
        }
        self.files.load().map_err(|_| Outcome::Failed)?;
        Ok(())
    }

    fn perform(
        &self,
        sequence: impl IntoIterator<Item = FirmwareCommand>,
        mut set: impl FnMut(FirmwareCommand) -> Outcome,
    ) -> Outcome {
        if self.files.begin().is_err() {
            return Outcome::Failed;
        }
        for command in sequence {
            if set(command) != Outcome::Confirmed {
                return Outcome::Unknown;
            }
        }
        match self.files.finish() {
            Ok(()) => Outcome::Confirmed,
            Err(_) => Outcome::Unknown,
        }
    }
}

fn confirmed_limit(outcome: Outcome, desired: ChargeLimit) -> Option<ChargeLimit> {
    (outcome == Outcome::Confirmed).then_some(desired)
}

fn over_limit(telemetry: &BatteryTelemetry) -> bool {
    telemetry.online == Some(true)
        && telemetry.charging == Some(true)
        && telemetry
            .percent
            .is_some_and(|percent| (80..=100).contains(&percent))
        && telemetry
            .rate_w
            .is_some_and(|rate| rate.is_finite() && rate > 0.0)
}

struct PolicyFiles {
    root: PathBuf,
}

impl PolicyFiles {
    fn load(&self) -> io::Result<Option<ChargeLimit>> {
        let path = self.root.join("charge-policy.v1");
        if !is_regular(&path)? {
            return Ok(None);
        }
        let mut bytes = String::new();
        File::open(path)?.take(65).read_to_string(&mut bytes)?;
        if bytes.len() > 64 {
            return Err(io::Error::other("invalid stored charge policy size"));
        }
        match bytes
            .split_ascii_whitespace()
            .collect::<Vec<_>>()
            .as_slice()
        {
            ["RMB-CHARGE-1", "80"] => Ok(Some(ChargeLimit::Protection80)),
            ["RMB-CHARGE-1", "100"] => Ok(Some(ChargeLimit::Full)),
            _ => Err(io::Error::other("invalid stored charge policy")),
        }
    }

    fn unsettled(&self) -> io::Result<bool> {
        is_regular(&self.root.join("charge-write.pending"))
    }

    fn save(&self, limit: ChargeLimit) -> io::Result<()> {
        let mut stage = tempfile::NamedTempFile::new_in(&self.root)?;
        writeln!(stage, "RMB-CHARGE-1 {}", limit.percent())?;
        stage.as_file().sync_all()?;
        stage
            .persist(self.root.join("charge-policy.v1"))
            .map_err(|error| error.error)?;
        Ok(())
    }

    fn begin(&self) -> io::Result<()> {
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(self.root.join("charge-write.pending"))?
            .sync_all()
    }

    fn finish(&self) -> io::Result<()> {
        fs::remove_file(self.root.join("charge-write.pending"))
    }

    fn record(
        &self,
        reason: &str,
        observed: Option<ChargeLimit>,
        desired: Option<ChargeLimit>,
        after: Option<ChargeLimit>,
        outcome: Outcome,
    ) {
        let result = (|| -> io::Result<()> {
            let path = self.root.join("charge-events.jsonl");
            if is_regular(&path)? && fs::metadata(&path)?.len() > 524_288 {
                fs::rename(&path, self.root.join("charge-events.previous.jsonl"))?;
            }
            let line = serde_json::json!({
                "utc": utc_now(), "reason": reason, "observed": observed.map(ChargeLimit::percent),
                "desired": desired.map(ChargeLimit::percent), "after": after.map(ChargeLimit::percent),
                "result": format!("{outcome:?}"),
            });
            let mut file = OpenOptions::new().create(true).append(true).open(path)?;
            writeln!(file, "{line}")?;
            file.sync_data()
        })();
        if let Err(error) = result {
            eprintln!("Koba charge policy audit: {error}");
        }
    }
}

fn is_regular(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_file() => Ok(true),
        Ok(_) => Err(io::Error::other("invalid machine policy file type")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

#[allow(unsafe_code)]
fn utc_now() -> String {
    use windows_sys::Win32::{Foundation::SYSTEMTIME, System::SystemInformation::GetSystemTime};
    let mut time = SYSTEMTIME::default();
    // The Windows API fills this initialized SYSTEMTIME with UTC.
    unsafe { GetSystemTime(&mut time) };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond,
    )
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use super::*;

    const FULL: FirmwareCommand = FirmwareCommand::ChargeLimit(ChargeLimit::Full);
    const LIMITED: FirmwareCommand = FirmwareCommand::ChargeLimit(ChargeLimit::Protection80);

    #[derive(Clone)]
    struct FirmwareFixture {
        files: PathBuf,
        writes: Rc<RefCell<Vec<FirmwareCommand>>>,
        result: Outcome,
    }

    impl FirmwarePort for FirmwareFixture {
        type Connection = Self;

        fn read(&self) -> io::Result<FirmwareObservations> {
            unreachable!("these tests exercise control and maintenance")
        }

        fn connect(&self) -> Result<Self, Outcome> {
            Ok(self.clone())
        }
    }

    impl FirmwareConnection for FirmwareFixture {
        fn charge(&self) -> Result<ChargeLimit, Outcome> {
            Ok(ChargeLimit::Protection80)
        }

        fn verify(&self, _: FirmwareCommand) -> Result<bool, Outcome> {
            Ok(false)
        }

        fn set(&self, command: FirmwareCommand) -> Outcome {
            assert!(self.files.join("charge-write.pending").is_file());
            assert_eq!(
                PolicyFiles {
                    root: self.files.clone()
                }
                .load()
                .unwrap(),
                Some(ChargeLimit::Protection80)
            );
            self.writes.borrow_mut().push(command);
            self.result
        }
    }

    struct BatteryFixture;

    impl BatteryPort for BatteryFixture {
        fn read(&mut self) -> Observation<BatteryTelemetry> {
            Observation::Ready(eligible_battery())
        }
    }

    #[test]
    fn charge_rearm_keeps_the_selected_limit_and_journals_both_confirmed_writes() -> io::Result<()>
    {
        let directory = tempfile::tempdir()?;
        let firmware = FirmwareFixture {
            files: directory.path().to_owned(),
            writes: Default::default(),
            result: Outcome::Confirmed,
        };
        let mut authority = Authority::open(
            directory.path().to_owned(),
            firmware.clone(),
            BatteryFixture,
        )?;
        assert_eq!(authority.apply(LIMITED), Outcome::Confirmed);
        authority.maintain(false);
        assert_eq!(*firmware.writes.borrow(), [LIMITED, FULL, LIMITED]);
        assert!(!authority.files.unsettled()?);
        assert_eq!(authority.files.load()?, Some(ChargeLimit::Protection80));
        Ok(())
    }

    #[test]
    fn unconfirmed_charge_write_stops_the_sequence_and_blocks_writes_after_reopening()
    -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let firmware = FirmwareFixture {
            files: directory.path().to_owned(),
            writes: Default::default(),
            result: Outcome::Unconfirmed,
        };
        let mut authority = Authority::open(
            directory.path().to_owned(),
            firmware.clone(),
            BatteryFixture,
        )?;
        authority.files.save(ChargeLimit::Protection80)?;
        authority.maintain(false);
        assert_eq!(*firmware.writes.borrow(), [FULL]);
        drop(authority);
        let mut reopened = Authority::open(
            directory.path().to_owned(),
            firmware.clone(),
            BatteryFixture,
        )?;
        assert!(reopened.files.unsettled()?);
        assert_eq!(reopened.apply(LIMITED), Outcome::Unknown);
        reopened.maintain(true);
        assert_eq!(*firmware.writes.borrow(), [FULL]);
        assert_eq!(reopened.files.load()?, Some(ChargeLimit::Protection80));
        Ok(())
    }

    fn eligible_battery() -> BatteryTelemetry {
        BatteryTelemetry {
            online: Some(true),
            charging: Some(true),
            discharging: None,
            percent: Some(80),
            remaining_wh: None,
            full_wh: None,
            design_wh: None,
            voltage: None,
            rate_w: Some(1.0),
        }
    }

    #[test]
    fn charge_cutoff_rearm_requires_positive_charging_at_or_above_eighty_percent() {
        let eligible = eligible_battery();
        assert!(over_limit(&eligible));
        for sample in [
            BatteryTelemetry {
                online: Some(false),
                ..eligible.clone()
            },
            BatteryTelemetry {
                charging: None,
                ..eligible.clone()
            },
            BatteryTelemetry {
                percent: Some(79),
                ..eligible.clone()
            },
            BatteryTelemetry {
                rate_w: Some(0.0),
                ..eligible.clone()
            },
            BatteryTelemetry {
                rate_w: Some(f64::NAN),
                ..eligible
            },
        ] {
            assert!(!over_limit(&sample), "unexpected rearm for {sample:?}");
        }
    }
}
