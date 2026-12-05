use std::{
    fs::{OpenOptions, TryLockError},
    io,
    path::Path,
};

use koba_domain::preferences::LanguagePreference;
use koba_local_ipc::{installed::InstalledRuntime, preferences::PreferenceObserver};
use ksni::{TrayMethods, menu::StandardItem};
use tokio::{
    process::{Child, Command},
    signal::unix::{SignalKind, signal},
    sync::mpsc,
};

pub async fn run() -> io::Result<()> {
    let runtime = InstalledRuntime::locate()?;
    let ownership = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(runtime.settings_directory.join("linux-tray.lock"))?;
    match ownership.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(()),
        Err(TryLockError::Error(error)) => return Err(error),
    }
    let (events, mut actions) = mpsc::channel(8);
    let preferences = runtime.preferences()?.observe(|| {}).ok();
    let tray = Tray {
        events,
        preferences,
    }
    .spawn()
    .await
    .map_err(io::Error::other)?;
    let manager = runtime.bin.join("koba-manager");
    let mut dashboard = None;
    let mut terminate = signal(SignalKind::terminate())?;
    loop {
        let action = tokio::select! {
            action = actions.recv() => action,
            _ = tokio::signal::ctrl_c() => None,
            _ = terminate.recv() => None,
        };
        match action {
            Some(Action::Manager) => {
                let _ = Command::new(&manager).spawn();
            }
            Some(Action::Dashboard) => {
                if let Err(error) = toggle_dashboard(&manager, &mut dashboard).await {
                    eprintln!("Koba tray dashboard: {error}");
                }
            }
            Some(Action::Quit) | None => break,
        }
    }
    let closed = if let Some(mut process) = dashboard {
        process.kill().await
    } else {
        Ok(())
    };
    tray.shutdown().await;
    closed
}

async fn toggle_dashboard(manager: &Path, dashboard: &mut Option<Child>) -> io::Result<()> {
    if let Some(mut process) = dashboard.take()
        && process.try_wait()?.is_none()
    {
        return process.kill().await;
    }
    *dashboard = Some(spawn_dashboard(manager)?);
    Ok(())
}

#[allow(unsafe_code)]
fn spawn_dashboard(manager: &Path) -> io::Result<Child> {
    let parent = std::process::id() as libc::pid_t;
    let mut command = Command::new(manager);
    command.arg("--dashboard").kill_on_drop(true);
    // Use only async-signal-safe operations between fork and exec. Checking the parent
    // also covers a tray that exits before the child configures its death signal.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
    command.spawn()
}

enum Action {
    Manager,
    Dashboard,
    Quit,
}

struct Tray {
    events: mpsc::Sender<Action>,
    preferences: Option<PreferenceObserver>,
}

impl Tray {
    fn russian(&self) -> bool {
        let language = self
            .preferences
            .as_ref()
            .and_then(|prefs| prefs.current().snapshot)
            .map_or(LanguagePreference::System, |state| state.language);
        match language {
            LanguagePreference::Russian => true,
            LanguagePreference::English => false,
            LanguagePreference::System => {
                sys_locale::get_locale().is_some_and(|locale| locale.starts_with("ru"))
            }
        }
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "production.koba.PCManager".into()
    }
    fn title(&self) -> String {
        "Koba PC Manager".into()
    }
    fn icon_name(&self) -> String {
        "production.koba.PCManager".into()
    }

    fn activate(&mut self, _: i32, _: i32) {
        let _ = self.events.try_send(Action::Dashboard);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        let (open, quit) = if self.russian() {
            ("Открыть Koba PC Manager", "Закрыть значок в трее")
        } else {
            ("Open Koba PC Manager", "Quit tray")
        };
        vec![
            StandardItem {
                label: open.into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.events.try_send(Action::Manager);
                }),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            StandardItem {
                label: quit.into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.events.try_send(Action::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}
