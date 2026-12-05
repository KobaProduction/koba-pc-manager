use std::{io, sync::Arc};

use koba_domain::BuildIdentity;
use tokio::io::AsyncWriteExt;
use tokio_util::codec::FramedRead;

use crate::{
    UserListener, bounded, local_connect, next_frame,
    wire::{FrameCodec, invalid, parse_identity, send_json},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    Current,
    Overview,
    Updates,
}

impl Target {
    fn line(self) -> &'static [u8] {
        match self {
            Self::Current => b"current\n",
            Self::Overview => b"overview\n",
            Self::Updates => b"updates\n",
        }
    }
}

pub struct Host {
    listener: UserListener,
    identity: Arc<BuildIdentity>,
}

pub async fn claim(
    endpoint: &str,
    identity: BuildIdentity,
    requested: Target,
) -> io::Result<Option<Host>> {
    let endpoint = format!("{endpoint}.manager");
    match UserListener::bind(&endpoint) {
        Ok(listener) => Ok(Some(Host {
            listener,
            identity: Arc::new(identity),
        })),
        Err(bind) => match send(&endpoint, &identity, requested).await {
            Ok(()) => Ok(None),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                Err(bind)
            }
            Err(error) => Err(error),
        },
    }
}

impl Host {
    pub async fn run(self, activate: impl Fn(Target) + Clone + Send + 'static) -> io::Result<()> {
        self.listener.serve(4, move |socket| {
            let activate = activate.clone();
            let identity = self.identity.clone();
            async move {
                let mut frames = FramedRead::new(socket, FrameCodec(64));
                let hello = serde_json::json!({"version": identity.version, "build": identity.build, "pid": std::process::id()});
                bounded(send_json(frames.get_mut(), hello)).await?;
                let target = match bounded(next_frame(&mut frames)).await?.as_str() {
                    "current" => Target::Current,
                    "overview" => Target::Overview,
                    "updates" => Target::Updates,
                    _ => return Err(invalid("unknown Manager activation")),
                };
                activate(target);
                bounded(frames.get_mut().write_all(b"activated\n")).await
            }
        }).await
    }
}

async fn send(endpoint: &str, identity: &BuildIdentity, target: Target) -> io::Result<()> {
    let socket = bounded(local_connect(endpoint)).await?;
    let mut frames = FramedRead::new(socket, FrameCodec(512));
    let hello = bounded(next_frame(&mut frames)).await?;
    if parse_identity(hello.as_bytes())? != *identity {
        return Err(invalid("an incompatible Manager instance is running"));
    }
    #[cfg(windows)]
    grant_foreground(&hello);
    bounded(frames.get_mut().write_all(target.line())).await?;
    if bounded(next_frame(&mut frames)).await? == "activated" {
        Ok(())
    } else {
        Err(invalid("Manager activation was not acknowledged"))
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn grant_foreground(hello: &str) {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(hello)
        && let Some(pid) = value["pid"]
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .filter(|pid| *pid != 0 && *pid != u32::MAX)
    {
        // A user-launched secondary instance can pass foreground permission to the existing Manager.
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(pid) };
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn second_instance_selects_the_requested_page_and_rejects_another_payload() {
        let endpoint = format!("KobaManagerActivationTest.{}", std::process::id());
        let build = BuildIdentity {
            version: "1.2.11".into(),
            build: format!("g{}", "1".repeat(40)),
        };
        let host = claim(&endpoint, build.clone(), Target::Current)
            .await
            .unwrap()
            .unwrap();
        let (sender, mut delivered) = tokio::sync::mpsc::channel(1);
        let task = tokio::spawn(host.run(move |target| {
            let _ = sender.try_send(target);
        }));
        assert!(
            claim(&endpoint, build.clone(), Target::Updates)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(delivered.recv().await, Some(Target::Updates));
        let incompatible = BuildIdentity {
            build: format!("g{}", "2".repeat(40)),
            ..build
        };
        assert!(
            claim(&endpoint, incompatible, Target::Overview)
                .await
                .is_err()
        );
        assert!(delivered.try_recv().is_err());
        task.abort();
    }
}
