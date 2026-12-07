use std::{future::IntoFuture, time::Duration};

use koba_domain::controls::{Outcome, Playback};
use tokio::{runtime::Handle, sync::mpsc, time::timeout};
use windows::{
    Foundation::TypedEventHandler,
    Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionPlaybackControls as Controls,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
    },
    Win32::System::Com::COINIT_MULTITHREADED,
};

use crate::native_com::Apartment;

use super::Snapshot;

const DEADLINE: Duration = Duration::from_secs(2);

pub struct Observer {
    session: Option<SessionSubscription>,
    manager: Option<ManagerSubscription>,
    changed: mpsc::Sender<()>,
}

impl Observer {
    pub fn new() -> (Self, mpsc::Receiver<()>) {
        let (changed, updates) = mpsc::channel(1);
        (
            Self {
                session: None,
                manager: None,
                changed,
            },
            updates,
        )
    }

    pub async fn reconcile(mut self) -> std::io::Result<(Self, Snapshot)> {
        tokio::task::spawn_blocking(move || {
            let media = self.read().unwrap_or_default();
            (self, media)
        })
        .await
        .map_err(std::io::Error::other)
    }

    fn read(&mut self) -> Option<Snapshot> {
        let _apartment = Apartment::enter(COINIT_MULTITHREADED).ok()?;
        if self.manager.is_none() {
            let source = manager().ok()?;
            let changed = self.changed.clone();
            let token = source
                .CurrentSessionChanged(&TypedEventHandler::new(move |_, _| {
                    let _ = changed.try_send(());
                    Ok(())
                }))
                .ok();
            self.manager = Some(ManagerSubscription { source, token });
        }

        let source = self.manager.as_ref()?.source.GetCurrentSession().ok();
        if self.session.as_ref().map(|session| &session.source) != source.as_ref() {
            self.session = source.map(|source| {
                let changed = self.changed.clone();
                let token = source
                    .PlaybackInfoChanged(&TypedEventHandler::new(move |_, _| {
                        let _ = changed.try_send(());
                        Ok(())
                    }))
                    .ok();
                SessionSubscription { source, token }
            });
        }

        let info = self.session.as_ref()?.source.GetPlaybackInfo().ok()?;
        let playback = match info.PlaybackStatus().ok()? {
            Status::Playing => Some("playing"),
            Status::Paused => Some("paused"),
            Status::Opened | Status::Stopped => Some("stopped"),
            _ => None,
        };
        let controls = info.Controls().ok()?;
        Some(Snapshot {
            playback,
            play: supported(&controls, Playback::Play),
            pause: supported(&controls, Playback::Pause),
            next: supported(&controls, Playback::Next),
            previous: supported(&controls, Playback::Previous),
        })
    }
}

struct ManagerSubscription {
    source: Manager,
    token: Option<i64>,
}

impl Drop for ManagerSubscription {
    fn drop(&mut self) {
        if let (Some(token), Ok(_apartment)) = (self.token, Apartment::enter(COINIT_MULTITHREADED))
        {
            let _ = self.source.RemoveCurrentSessionChanged(token);
        }
    }
}

struct SessionSubscription {
    source: Session,
    token: Option<i64>,
}

impl Drop for SessionSubscription {
    fn drop(&mut self) {
        if let (Some(token), Ok(_apartment)) = (self.token, Apartment::enter(COINIT_MULTITHREADED))
        {
            let _ = self.source.RemovePlaybackInfoChanged(token);
        }
    }
}

fn manager() -> Result<Manager, Outcome> {
    let request = Manager::RequestAsync().map_err(|_| Outcome::Unavailable)?;
    match Handle::current().block_on(async { timeout(DEADLINE, request.into_future()).await }) {
        Ok(result) => result.map_err(|_| Outcome::Unavailable),
        Err(_) => Err(Outcome::TimedOut),
    }
}

fn supported(controls: &Controls, command: Playback) -> bool {
    match command {
        Playback::Play => controls.IsPlayEnabled(),
        Playback::Pause => controls.IsPauseEnabled(),
        Playback::PlayPause => controls.IsPlayPauseToggleEnabled(),
        Playback::Next => controls.IsNextEnabled(),
        Playback::Previous => controls.IsPreviousEnabled(),
    }
    .unwrap_or(false)
}

pub fn control(command: Playback, authorized: impl FnOnce() -> bool) -> Outcome {
    match dispatch(command, authorized) {
        Ok(true) => Outcome::Accepted,
        Ok(false) => Outcome::Unconfirmed,
        Err(outcome) => outcome,
    }
}

fn dispatch(command: Playback, authorized: impl FnOnce() -> bool) -> Result<bool, Outcome> {
    let _apartment = Apartment::enter(COINIT_MULTITHREADED).map_err(|_| Outcome::Unavailable)?;
    let session = manager()?
        .GetCurrentSession()
        .map_err(|_| Outcome::Unavailable)?;
    let controls = session
        .GetPlaybackInfo()
        .and_then(|info| info.Controls())
        .map_err(|_| Outcome::Unavailable)?;
    if !authorized() {
        return Err(Outcome::Denied);
    }
    if !supported(&controls, command) {
        return Err(Outcome::Unsupported);
    }
    let operation = match command {
        Playback::Play => session.TryPlayAsync(),
        Playback::Pause => session.TryPauseAsync(),
        Playback::PlayPause => session.TryTogglePlayPauseAsync(),
        Playback::Next => session.TrySkipNextAsync(),
        Playback::Previous => session.TrySkipPreviousAsync(),
    }
    .map_err(|_| Outcome::Failed)?;
    match Handle::current().block_on(async { timeout(DEADLINE, operation.into_future()).await }) {
        Ok(result) => result.map_err(|_| Outcome::Failed),
        Err(_) => Err(Outcome::Unknown),
    }
}
