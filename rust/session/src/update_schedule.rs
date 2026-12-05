use std::{future, path::PathBuf, process::Command, time::Duration};

use koba_local_ipc::preference_server::PreferencePublication;
use tokio::{
    sync::watch,
    time::{Instant, MissedTickBehavior, interval_at},
};

pub async fn run(executable: Option<PathBuf>, settings: watch::Receiver<PreferencePublication>) {
    if let Some(executable) = executable {
        #[cfg(target_os = "linux")]
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            future::pending::<()>().await;
        }
        let mut schedule = interval_at(
            Instant::now() + Duration::from_secs(5),
            Duration::from_secs(3600),
        );
        schedule.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            schedule.tick().await;
            if settings.borrow().snapshot.check_updates {
                let app = executable.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    Command::new(app).arg("--background-update").status()
                })
                .await;
            }
        }
    }
    future::pending::<()>().await;
}
