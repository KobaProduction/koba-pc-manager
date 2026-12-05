use std::{io, time::Duration};

use koba_domain::{BuildIdentity, nfc::Snapshot};
use koba_local_ipc::nfc::{Access, AccessJob, NfcServer};
use tokio::{
    sync::{mpsc, watch},
    time::{MissedTickBehavior, interval},
};

use super::Tag;

pub struct Host {
    server: NfcServer,
    actor: Actor,
}

impl Host {
    pub fn bind(endpoint: &str, identity: BuildIdentity) -> io::Result<Self> {
        let (snapshot, state) = watch::channel(Snapshot::default());
        let (request, access) = mpsc::channel(1);
        let (invalidate, invalidations) = mpsc::channel(1);
        let server = NfcServer::bind(endpoint, identity, state, request)?;
        Ok(Self {
            server,
            actor: Actor {
                tag: Tag::new(invalidate),
                access,
                invalidations,
                snapshot,
            },
        })
    }

    pub async fn run(self) -> io::Result<()> {
        tokio::try_join!(self.server.run(), self.actor.run())?;
        Ok(())
    }
}

struct Actor {
    tag: Tag,
    access: mpsc::Receiver<AccessJob>,
    invalidations: mpsc::Receiver<()>,
    snapshot: watch::Sender<Snapshot>,
}

impl Actor {
    async fn run(self) -> io::Result<()> {
        let Self {
            mut tag,
            mut access,
            mut invalidations,
            snapshot,
        } = self;
        let mut reconcile = interval(Duration::from_secs(10));
        reconcile.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            let job = tokio::select! {
                _ = reconcile.tick() => None,
                Some(()) = invalidations.recv() => None,
                candidate = access.recv() => match candidate {
                    Some(job) if job.operation.abandoned() => continue,
                    Some(job) => Some(job),
                    None => return Ok(()),
                }
            };
            let commit = tokio::task::spawn_blocking(move || {
                let (state, completion) = if let Some(AccessJob { operation, slot }) = job {
                    match operation {
                        Access::Write(request, done) => {
                            let (status, observed) = tag.write(&request);
                            (observed, Some((Completion::Write(done, status), slot)))
                        }
                        Access::Refresh(done) => {
                            (tag.read(), Some((Completion::Refresh(done), slot)))
                        }
                    }
                } else {
                    (tag.read(), None)
                };
                (tag, state, completion)
            })
            .await
            .map_err(io::Error::other)?;
            let (owned_tag, state, completion) = commit;
            tag = owned_tag;
            snapshot.send_if_modified(|previous| {
                if *previous == state {
                    return false;
                }
                previous.clone_from(&state);
                true
            });
            match completion {
                Some((Completion::Write(done, status), _slot)) => {
                    let _ = done.send(status);
                }
                Some((Completion::Refresh(done), _slot)) => {
                    let _ = done.send(state);
                }
                None => {}
            }
        }
    }
}

enum Completion {
    Write(
        tokio::sync::oneshot::Sender<koba_domain::nfc::Status>,
        koba_domain::nfc::Status,
    ),
    Refresh(tokio::sync::oneshot::Sender<Snapshot>),
}
