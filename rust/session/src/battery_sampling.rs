use std::{future, time::Duration};

use koba_local_ipc::{battery::BatteryDemand, preference_server::PreferencePublication};
use tokio::{
    sync::watch,
    time::{Interval, MissedTickBehavior, interval},
};

pub struct BatterySampling {
    views: watch::Receiver<BatteryDemand>,
    preferences: Option<watch::Receiver<PreferencePublication>>,
    period: Option<Duration>,
    sample: Option<Interval>,
}

impl BatterySampling {
    pub fn new(views: watch::Receiver<BatteryDemand>) -> Self {
        Self {
            views,
            preferences: None,
            period: None,
            sample: None,
        }
    }

    pub fn preferences(&mut self, preferences: watch::Receiver<PreferencePublication>) {
        self.preferences = Some(preferences);
    }

    pub async fn tick(&mut self) {
        loop {
            let detail = self.preferences.as_mut().map_or(1000, |settings| {
                settings.borrow_and_update().snapshot.battery_interval_ms
            });
            let period = self.views.borrow_and_update().sample_period(detail);
            if self.period != period {
                self.period = period;
                self.sample = period.map(|period| {
                    let mut sample = interval(period);
                    sample.set_missed_tick_behavior(MissedTickBehavior::Skip);
                    sample
                });
            }
            tokio::select! {
                () = changed(&mut self.preferences) => {},
                result = self.views.changed() => {
                    if result.is_err() { future::pending::<()>().await; }
                }
                () = sample(&mut self.sample) => return,
            }
        }
    }
}

async fn sample(timer: &mut Option<Interval>) {
    if let Some(timer) = timer {
        timer.tick().await;
    } else {
        future::pending().await
    }
}

async fn changed(preferences: &mut Option<watch::Receiver<PreferencePublication>>) {
    if let Some(settings) = preferences
        && settings.changed().await.is_ok()
    {
        return;
    }
    future::pending().await
}
