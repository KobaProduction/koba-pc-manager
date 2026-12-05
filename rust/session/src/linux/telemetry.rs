use std::{fs, path::Path};

use koba_domain::{BatteryTelemetry, Observation};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub cpu_percent: Option<f64>,
    pub memory: Option<Memory>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    pub total_bytes: u64,
    pub available_bytes: u64,
}

#[derive(Default)]
pub struct SystemTelemetry {
    previous: Option<(u64, u64)>,
}

impl SystemTelemetry {
    pub fn sample(&mut self) -> Snapshot {
        let current = counters();
        let cpu_percent =
            self.previous
                .zip(current)
                .and_then(|((used, total), (next_used, next_total))| {
                    let total = next_total.checked_sub(total)?;
                    let used = next_used.checked_sub(used)?;
                    (total > 0 && used <= total).then(|| 100.0 * used as f64 / total as f64)
                });
        self.previous = current;
        Snapshot {
            cpu_percent,
            memory: memory(),
        }
    }
}

fn counters() -> Option<(u64, u64)> {
    let data = fs::read_to_string("/proc/stat").ok()?;
    let mut fields = data.lines().next()?.split_ascii_whitespace();
    if fields.next()? != "cpu" {
        return None;
    }
    let values: Vec<u64> = fields
        .take(8)
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let idle = values.get(3)?.checked_add(*values.get(4)?)?;
    // guest time is already counted in user and nice by the kernel.
    let total = values
        .iter()
        .try_fold(0_u64, |sum, &value| sum.checked_add(value))?;
    Some((total.checked_sub(idle)?, total))
}

fn memory() -> Option<Memory> {
    let fields = fs::read_to_string("/proc/meminfo").ok()?;
    let value = |key| {
        fields.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            (name == key)
                .then(|| {
                    value
                        .split_ascii_whitespace()
                        .next()?
                        .parse::<u64>()
                        .ok()?
                        .checked_mul(1024)
                })
                .flatten()
        })
    };
    let total_bytes = value("MemTotal")?;
    let available_bytes = value("MemAvailable")?;
    (available_bytes <= total_bytes && total_bytes > 0).then_some(Memory {
        total_bytes,
        available_bytes,
    })
}

pub fn battery() -> Observation<BatteryTelemetry> {
    let root = Path::new("/sys/class/power_supply");
    let supplies = match fs::read_dir(root) {
        Ok(supplies) => supplies,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Observation::Unsupported;
        }
        Err(_) => return Observation::Unavailable,
    };
    let mut packs = Vec::new();
    let mut online = None;
    for supply in supplies {
        let Ok(supply) = supply else {
            return Observation::Unavailable;
        };
        let path = supply.path();
        let Some(kind) = read(&path, "type") else {
            return Observation::Unavailable;
        };
        if kind == "Battery" {
            if read(&path, "present").as_deref() != Some("0") {
                packs.push(path);
            }
        } else if let Some(value) = boolean(&path, "online") {
            online = Some(online.unwrap_or(false) || value);
        }
    }
    let path = match packs.as_slice() {
        [] => return Observation::Unsupported,
        [path] => path,
        _ => return Observation::Unverified,
    };
    let status = read(path, "status");
    let active = status
        .as_deref()
        .filter(|value| matches!(*value, "Charging" | "Discharging" | "Not charging" | "Full"));
    let charging = active.map(|status| status == "Charging");
    let discharging = active.map(|status| status == "Discharging");
    let voltage = number(path, "voltage_now").map(|value| value / 1_000_000.0);
    let rate_w = number(path, "power_now")
        .map(|value| (value / 1_000_000.0).abs())
        .or_else(|| {
            number(path, "current_now")
                .zip(voltage)
                .map(|(value, voltage)| (voltage * value / 1_000_000.0).abs())
        })
        .zip(active)
        .map(|(watts, status)| {
            if status == "Discharging" {
                -watts
            } else {
                watts
            }
        });
    let energy = |key| {
        number(path, key)
            .filter(|value| *value >= 0.0)
            .map(|value| value / 1_000_000.0)
    };
    Observation::Ready(BatteryTelemetry {
        online,
        charging,
        discharging,
        voltage,
        rate_w,
        percent: read(path, "capacity")
            .and_then(|value| value.parse::<u8>().ok())
            .filter(|value| *value <= 100),
        remaining_wh: energy("energy_now"),
        full_wh: energy("energy_full"),
        design_wh: energy("energy_full_design"),
    })
}

fn read(path: &Path, key: &str) -> Option<String> {
    let value = fs::read_to_string(path.join(key)).ok()?;
    Some(value.trim().to_owned())
}

fn boolean(path: &Path, key: &str) -> Option<bool> {
    match read(path, key)?.as_str() {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

fn number(path: &Path, key: &str) -> Option<f64> {
    let value = read(path, key)?.parse::<f64>().ok()?;
    value.is_finite().then_some(value)
}
