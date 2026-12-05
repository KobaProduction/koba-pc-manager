use std::{io, process::Stdio, time::Duration};

use koba_domain::controls::{Control, Outcome, Percent, Playback};
use tokio::{process::Command, time::timeout};

const OUTPUT: &str = "@DEFAULT_AUDIO_SINK@";

#[derive(Default)]
pub struct State {
    pub volume: Option<(u8, bool)>,
    pub playback: Option<&'static str>,
    pub lock: bool,
    pub shutdown: bool,
}

pub async fn observe() -> State {
    let (volume, playback, lock, shutdown) =
        tokio::join!(volume(), playback(), can_lock(), can_shutdown());
    State {
        volume,
        playback,
        lock,
        shutdown,
    }
}

pub async fn apply(command: Control, authorized: impl Fn() -> bool) -> Outcome {
    match command {
        Control::Volume(value) => {
            volume_command(
                "set-volume",
                format!("{}%", value.get()),
                move |(current, _)| current == value.get(),
                &authorized,
            )
            .await
        }
        Control::PlaybackMuted(muted) => {
            volume_command(
                "set-mute",
                u8::from(muted).to_string(),
                move |(_, active)| active == muted,
                &authorized,
            )
            .await
        }
        Control::Media(command) => {
            if playback().await.is_none() {
                return Outcome::Unsupported;
            }
            let action = match command {
                Playback::Play => "play",
                Playback::Pause => "pause",
                Playback::PlayPause => "play-pause",
                Playback::Next => "next",
                Playback::Previous => "previous",
            };
            accepted(run_authorized(&authorized, "playerctl", &[action]).await)
        }
        Control::Lock if can_lock().await => accepted(
            run_authorized(
                &authorized,
                "loginctl",
                &["lock-session", &session().unwrap_or_default()],
            )
            .await,
        ),
        Control::Shutdown if can_shutdown().await => accepted(
            run_authorized(
                &authorized,
                "systemctl",
                &["--no-ask-password", "--no-block", "poweroff"],
            )
            .await,
        ),
        _ => Outcome::Unsupported,
    }
}

fn accepted(result: Result<String, Outcome>) -> Outcome {
    result.map_or_else(|error| error, |_| Outcome::Accepted)
}

async fn volume_command(
    operation: &str,
    value: String,
    confirmed: impl FnOnce((u8, bool)) -> bool,
    authorized: &impl Fn() -> bool,
) -> Outcome {
    if volume().await.is_none() {
        return Outcome::Unsupported;
    }
    if let Err(error) = run_authorized(authorized, "wpctl", &[operation, OUTPUT, &value]).await {
        return error;
    }
    if volume().await.is_some_and(confirmed) {
        Outcome::Confirmed
    } else {
        Outcome::Unconfirmed
    }
}

async fn run_authorized(
    authorized: &impl Fn() -> bool,
    tool: &str,
    args: &[&str],
) -> Result<String, Outcome> {
    if authorized() {
        run(tool, args).await
    } else {
        Err(Outcome::Denied)
    }
}

async fn volume() -> Option<(u8, bool)> {
    let response = run("wpctl", &["get-volume", OUTPUT]).await.ok()?;
    let mut fields = response
        .trim()
        .strip_prefix("Volume: ")?
        .split_ascii_whitespace();
    let volume: f64 = fields.next()?.parse().ok()?;
    let percent = Percent::new((volume * 100.0).round() as u8)?;
    volume
        .is_finite()
        .then(|| (percent.get(), fields.next() == Some("[MUTED]")))
}

async fn playback() -> Option<&'static str> {
    let output = run("playerctl", &["status"]).await.ok()?;
    match output.trim() {
        "Playing" => Some("playing"),
        "Paused" => Some("paused"),
        "Stopped" => Some("stopped"),
        _ => None,
    }
}

fn session() -> Option<String> {
    std::env::var("XDG_SESSION_ID").ok().filter(|id| {
        !id.is_empty() && id.len() <= 32 && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

async fn can_lock() -> bool {
    let Some(session) = session() else {
        return false;
    };
    run(
        "loginctl",
        &["show-session", &session, "--property=Type", "--value"],
    )
    .await
    .is_ok_and(|value| matches!(value.trim(), "x11" | "wayland" | "mir"))
}

async fn can_shutdown() -> bool {
    run(
        "busctl",
        &[
            "--system",
            "call",
            "org.freedesktop.login1",
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "CanPowerOff",
        ],
    )
    .await
    .is_ok_and(|value| value.trim() == "s \"yes\"")
}

async fn run(program: &str, arguments: &[&str]) -> Result<String, Outcome> {
    let mut command = Command::new(program);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .env("LC_ALL", "C")
        .kill_on_drop(true);
    let output = match timeout(Duration::from_secs(2), command.output()).await {
        Ok(Ok(output)) if output.status.success() && output.stdout.len() <= 4096 => output.stdout,
        Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => {
            return Err(Outcome::Unsupported);
        }
        Ok(_) => return Err(Outcome::Unavailable),
        Err(_) => return Err(Outcome::TimedOut),
    };
    String::from_utf8(output).map_err(|_| Outcome::Failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn denied_native_dispatch_does_not_start_the_command() {
        assert_eq!(
            run_authorized(&|| false, "/missing/koba-test-command", &[]).await,
            Err(Outcome::Denied),
        );
    }
}
