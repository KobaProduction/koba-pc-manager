use std::io;

use koba_domain::{
    BuildIdentity, ChargeLimit, PerformanceProfile,
    controls::{Control, FirmwareCommand, Outcome, Percent, Playback, RefreshRate},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::{io::AsyncWriteExt, time::timeout};
use tokio_util::codec::FramedRead;

use crate::{
    REFRESH_DEADLINE, bounded, local_connect, next_frame, validate_endpoint,
    wire::{FrameCodec, WireIdentity, invalid},
};

const LIMIT: usize = 1_024;

#[derive(Clone)]
pub struct ControlClient {
    endpoint: String,
    identity: BuildIdentity,
}

impl ControlClient {
    pub fn from_session(endpoint: &str, identity: BuildIdentity) -> io::Result<Self> {
        let endpoint = format!("{endpoint}.Controls.v1");
        validate_endpoint(&endpoint)?;
        Ok(Self { endpoint, identity })
    }

    pub async fn execute(&self, command: Control) -> io::Result<Outcome> {
        let frame = command_frame(&self.identity, WireControl::from(command))?;
        let mut socket = bounded(local_connect(&self.endpoint)).await?;
        bounded(socket.write_all(&frame)).await?;
        let mut frames = FramedRead::new(socket, FrameCodec(LIMIT));
        let frame = timeout(REFRESH_DEADLINE, next_frame(&mut frames)).await??;
        Reply::decode(&frame, &self.identity)
    }
}

pub(crate) fn command_frame(identity: &BuildIdentity, command: WireControl) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(&json!({
        "schema": 1, "version": identity.version, "build": identity.build, "command": command,
    }))
    .map_err(invalid)?;
    bytes.push(b'\n');
    if bytes.len() > LIMIT {
        return Err(invalid("control request exceeds frame limit"));
    }
    Ok(bytes)
}

#[derive(Deserialize)]
pub(crate) struct Request {
    schema: u8,
    #[serde(flatten)]
    identity: WireIdentity,
    pub command: WireControl,
}

impl Request {
    pub fn decode(frame: &str, expected: &BuildIdentity) -> Result<Self, Outcome> {
        let message: Self = serde_json::from_str(frame).map_err(|_| Outcome::Invalid)?;
        if message.schema != 1 || !message.identity.matches(expected) {
            return Err(Outcome::Incompatible);
        }
        Ok(message)
    }
}

#[derive(Deserialize)]
pub(crate) struct Reply {
    schema: u8,
    #[serde(flatten)]
    identity: WireIdentity,
    #[serde(with = "WireOutcome")]
    outcome: Outcome,
}

impl Reply {
    pub fn decode(frame: &str, expected: &BuildIdentity) -> io::Result<Outcome> {
        let message: Self = serde_json::from_str(frame).map_err(invalid)?;
        if message.schema != 1 || !message.identity.matches(expected) {
            return Ok(Outcome::Incompatible);
        }
        Ok(message.outcome)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(remote = "Outcome", rename_all = "camelCase")]
pub(crate) enum WireOutcome {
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

#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn reply_frame(identity: &BuildIdentity, outcome: Outcome) -> serde_json::Value {
    #[derive(Serialize)]
    struct WireReply {
        #[serde(with = "WireOutcome")]
        outcome: Outcome,
    }
    let mut frame = json!(WireReply { outcome });
    frame["schema"] = json!(1);
    frame["version"] = json!(identity.version);
    frame["build"] = json!(identity.build);
    frame
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "action",
    content = "value",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub(crate) enum WireControl {
    ChargeLimit(u8),
    Performance(u8),
    MicrophoneMuted(bool),
    DisplayRefresh(u16),
    Brightness(u8),
    Volume(u8),
    PlaybackMuted(bool),
    Media(PlaybackDto),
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

#[derive(Serialize, Deserialize)]
#[serde(remote = "Playback", rename_all = "camelCase")]
enum WirePlayback {
    Play,
    Pause,
    PlayPause,
    Next,
    Previous,
}

#[derive(Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct PlaybackDto(#[serde(with = "WirePlayback")] Playback);

impl From<Control> for WireControl {
    fn from(value: Control) -> Self {
        match value {
            Control::Firmware(FirmwareCommand::ChargeLimit(limit)) => {
                Self::ChargeLimit(limit.percent())
            }
            Control::Firmware(FirmwareCommand::Performance(profile)) => {
                Self::Performance(match profile {
                    PerformanceProfile::Balanced => 1,
                    PerformanceProfile::Quiet => 2,
                    PerformanceProfile::Performance => 3,
                    PerformanceProfile::FullSpeed => 4,
                })
            }
            Control::Firmware(FirmwareCommand::MicrophoneMuted(muted)) => {
                Self::MicrophoneMuted(muted)
            }
            Control::DisplayRefresh(rate) => Self::DisplayRefresh(rate.get()),
            Control::Brightness(value) => Self::Brightness(value.get()),
            Control::Volume(value) => Self::Volume(value.get()),
            Control::PlaybackMuted(muted) => Self::PlaybackMuted(muted),
            Control::Media(command) => Self::Media(PlaybackDto(command)),
            Control::PowerScheme(scheme) => Self::PowerScheme(scheme),
            Control::EnergySaver(enabled) => Self::EnergySaver(enabled),
            Control::PreviewOsd => Self::PreviewOsd,
            Control::Lock => Self::Lock,
            Control::Shutdown => Self::Shutdown,
            Control::Preset {
                preset_id,
                button_id,
            } => Self::Preset {
                preset_id,
                button_id,
            },
        }
    }
}

impl TryFrom<WireControl> for Control {
    type Error = Outcome;

    fn try_from(value: WireControl) -> Result<Self, Outcome> {
        let value = match value {
            WireControl::ChargeLimit(80) => {
                Self::Firmware(FirmwareCommand::ChargeLimit(ChargeLimit::Protection80))
            }
            WireControl::ChargeLimit(100) => {
                Self::Firmware(FirmwareCommand::ChargeLimit(ChargeLimit::Full))
            }
            WireControl::Performance(1) => {
                Self::Firmware(FirmwareCommand::Performance(PerformanceProfile::Balanced))
            }
            WireControl::Performance(2) => {
                Self::Firmware(FirmwareCommand::Performance(PerformanceProfile::Quiet))
            }
            WireControl::Performance(3) => Self::Firmware(FirmwareCommand::Performance(
                PerformanceProfile::Performance,
            )),
            WireControl::MicrophoneMuted(value) => {
                Self::Firmware(FirmwareCommand::MicrophoneMuted(value))
            }
            WireControl::DisplayRefresh(value) => {
                Self::DisplayRefresh(RefreshRate::new(value).ok_or(Outcome::Invalid)?)
            }
            WireControl::Brightness(value) => {
                Self::Brightness(Percent::new(value).ok_or(Outcome::Invalid)?)
            }
            WireControl::Volume(value) => {
                Self::Volume(Percent::new(value).ok_or(Outcome::Invalid)?)
            }
            WireControl::PlaybackMuted(value) => Self::PlaybackMuted(value),
            WireControl::Media(PlaybackDto(value)) => Self::Media(value),
            WireControl::PowerScheme(value) if native_guid(&value) => Self::PowerScheme(value),
            WireControl::EnergySaver(value) => Self::EnergySaver(value),
            WireControl::PreviewOsd => Self::PreviewOsd,
            WireControl::Lock => Self::Lock,
            WireControl::Shutdown => Self::Shutdown,
            WireControl::Preset {
                preset_id,
                button_id,
            } if koba_domain::presets::identifier(&preset_id)
                && koba_domain::presets::identifier(&button_id) =>
            {
                Self::Preset {
                    preset_id,
                    button_id,
                }
            }
            _ => return Err(Outcome::Invalid),
        };
        Ok(value)
    }
}

fn native_guid(value: &str) -> bool {
    value.len() == 38
        && value.bytes().enumerate().all(|(index, byte)| match index {
            0 => byte == b'{',
            9 | 14 | 19 | 24 => byte == b'-',
            37 => byte == b'}',
            _ => byte.is_ascii_hexdigit(),
        })
}

#[cfg(any(windows, target_os = "linux"))]
mod host {
    use std::sync::Arc;

    use tokio::{
        io::{AsyncRead, AsyncWrite},
        sync::{mpsc, oneshot},
    };

    use super::*;
    use crate::{UserListener, wire::send_json};

    pub type Authorization = Arc<dyn Fn() -> bool + Send + Sync>;

    pub struct ControlJob {
        pub command: Control,
        pub complete: oneshot::Sender<Outcome>,
        pub authorized: Option<Authorization>,
    }

    pub struct ControlServer {
        listener: UserListener,
        identity: Arc<BuildIdentity>,
        jobs: mpsc::Sender<ControlJob>,
    }

    impl ControlServer {
        pub fn bind(
            endpoint: &str,
            identity: BuildIdentity,
            jobs: mpsc::Sender<ControlJob>,
        ) -> io::Result<Self> {
            let client = ControlClient::from_session(endpoint, identity)?;
            Ok(Self {
                listener: UserListener::bind(&client.endpoint)?,
                identity: Arc::new(client.identity),
                jobs,
            })
        }

        pub async fn run(self) -> io::Result<()> {
            let identity = self.identity;
            let jobs = self.jobs;
            self.listener
                .serve(8, move |pipe| handle(pipe, identity.clone(), jobs.clone()))
                .await
        }
    }

    async fn handle(
        stream: impl AsyncRead + AsyncWrite + Unpin,
        identity: Arc<BuildIdentity>,
        jobs: mpsc::Sender<ControlJob>,
    ) -> io::Result<()> {
        let mut frames = FramedRead::new(stream, FrameCodec(LIMIT));
        let frame = bounded(next_frame(&mut frames)).await?;
        let outcome = match Request::decode(&frame, &identity)
            .and_then(|request| request.command.try_into())
        {
            Ok(Control::Shutdown) => Outcome::Denied,
            Ok(command) => dispatch(command, &jobs).await,
            Err(outcome) => outcome,
        };
        bounded(send_json(frames.get_mut(), reply_frame(&identity, outcome))).await
    }

    pub async fn dispatch(command: Control, jobs: &mpsc::Sender<ControlJob>) -> Outcome {
        let wait = match enqueue(command, jobs, None) {
            Ok(wait) => wait,
            Err(outcome) => return outcome,
        };
        match timeout(REFRESH_DEADLINE, wait).await {
            Ok(Ok(outcome)) => outcome,
            Ok(Err(_)) | Err(_) => Outcome::Unknown,
        }
    }

    pub async fn dispatch_guarded(
        command: Control,
        jobs: &mpsc::Sender<ControlJob>,
        authorized: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Outcome {
        match enqueue(command, jobs, Some(Arc::new(authorized))) {
            Ok(wait) => wait.await.unwrap_or(Outcome::Unknown),
            Err(outcome) => outcome,
        }
    }

    fn enqueue(
        command: Control,
        jobs: &mpsc::Sender<ControlJob>,
        authorized: Option<Authorization>,
    ) -> Result<oneshot::Receiver<Outcome>, Outcome> {
        let (complete, wait) = oneshot::channel();
        match jobs.try_send(ControlJob {
            command,
            complete,
            authorized,
        }) {
            Ok(()) => Ok(wait),
            Err(mpsc::error::TrySendError::Full(_)) => Err(Outcome::Busy),
            Err(mpsc::error::TrySendError::Closed(_)) => Err(Outcome::Unavailable),
        }
    }
}

#[cfg(any(windows, target_os = "linux"))]
pub use host::{Authorization, ControlJob, ControlServer, dispatch, dispatch_guarded};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_requests_require_the_exact_payload_and_qualified_command_values() {
        let expected = BuildIdentity {
            version: "1.2.11".into(),
            build: "gtest".into(),
        };
        let request = |command: serde_json::Value| {
            serde_json::json!({
            "schema": 1, "version": expected.version, "build": expected.build, "command": command,
        }).to_string()
        };
        let command = |frame: &str| Request::decode(frame, &expected)?.command.try_into();
        let charge = request(serde_json::json!({"action": "chargeLimit", "value": 80}));
        assert_eq!(
            command(&charge),
            Ok(Control::Firmware(FirmwareCommand::ChargeLimit(
                ChargeLimit::Protection80
            )))
        );
        assert_eq!(
            command(&charge.replace("gtest", "gother")),
            Err(Outcome::Incompatible)
        );
        for invalid in [
            serde_json::json!({"action": "chargeLimit", "value": 75}),
            serde_json::json!({"action": "performance", "value": 4}),
            serde_json::json!({"action": "brightness", "value": 101}),
            serde_json::json!({"action": "microphoneMuted", "value": true, "unexpected": true}),
            serde_json::json!({"action": "unknown"}),
        ] {
            assert_eq!(command(&request(invalid)), Err(Outcome::Invalid));
        }
    }
}
