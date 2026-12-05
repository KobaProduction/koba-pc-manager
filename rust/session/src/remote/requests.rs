use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use koba_domain::controls::{Control, Outcome};
use tokio::sync::watch;

const RETENTION: Duration = Duration::from_secs(120);
const MAX_ENTRIES: usize = 1024;
const MAX_PER_CREDENTIAL: usize = 256;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) enum Scope {
    HomeAssistant(String),
    Mcp { digest: String, session: String },
}

impl Scope {
    fn credential(&self) -> &str {
        match self {
            Self::HomeAssistant(digest) | Self::Mcp { digest, .. } => digest,
        }
    }
}

type Completion = Option<(Instant, Outcome)>;
type Key = (Scope, String);

struct Entry {
    command: Control,
    result: watch::Receiver<Completion>,
}

#[derive(Default)]
pub(super) struct Requests(Mutex<HashMap<Key, Entry>>);

pub(super) struct Admission {
    pub result: watch::Receiver<Completion>,
    pub complete: Option<watch::Sender<Completion>>,
}

impl Requests {
    pub fn admit(&self, scope: Scope, id: String, command: &Control) -> Result<Admission, Outcome> {
        let mut entries = self.0.lock().map_err(|_| Outcome::Unavailable)?;
        entries.retain(|_, entry| {
            entry
                .result
                .borrow()
                .is_none_or(|(time, _)| time.elapsed() < RETENTION)
        });
        let key = (scope, id);
        if let Some(entry) = entries.get(&key) {
            return if entry.command == *command {
                Ok(Admission {
                    result: entry.result.clone(),
                    complete: None,
                })
            } else {
                Err(Outcome::Invalid)
            };
        }
        if entries.len() >= MAX_ENTRIES
            || entries
                .keys()
                .filter(|(scope, _)| scope.credential() == key.0.credential())
                .count()
                >= MAX_PER_CREDENTIAL
        {
            return Err(Outcome::Busy);
        }
        let (complete, result) = watch::channel(None);
        entries.insert(
            key,
            Entry {
                command: command.clone(),
                result: result.clone(),
            },
        );
        Ok(Admission {
            result,
            complete: Some(complete),
        })
    }
}
