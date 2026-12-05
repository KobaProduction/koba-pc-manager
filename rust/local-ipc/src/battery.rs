use std::{io, time::Duration};

use tokio::sync::watch;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum BatteryView {
    #[default]
    Background,
    Detail,
    Dashboard,
}

impl BatteryView {
    pub(crate) fn parse(frame: &str) -> io::Result<Self> {
        match frame {
            "battery background" => Ok(Self::Background),
            "battery detail" => Ok(Self::Detail),
            "battery dashboard" => Ok(Self::Dashboard),
            _ => Err(crate::wire::invalid("invalid battery view")),
        }
    }

    pub(crate) fn frame(self) -> &'static [u8] {
        match self {
            Self::Background => b"battery background\n",
            Self::Detail => b"battery detail\n",
            Self::Dashboard => b"battery dashboard\n",
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct BatteryDemand {
    details: usize,
    dashboards: usize,
}

impl BatteryDemand {
    pub fn sample_period(self, detail_ms: u16) -> Option<Duration> {
        let detail = (self.details > 0).then_some(u64::from(detail_ms));
        let dashboard = (self.dashboards > 0).then_some(1000);
        detail
            .into_iter()
            .chain(dashboard)
            .min()
            .map(Duration::from_millis)
    }

    fn count(&mut self, view: BatteryView) -> Option<&mut usize> {
        match view {
            BatteryView::Detail => Some(&mut self.details),
            BatteryView::Dashboard => Some(&mut self.dashboards),
            BatteryView::Background => None,
        }
    }
}

pub(crate) struct BatteryLease<'a> {
    sender: &'a watch::Sender<BatteryDemand>,
    view: BatteryView,
}

impl<'a> BatteryLease<'a> {
    pub fn new(sender: &'a watch::Sender<BatteryDemand>) -> Self {
        Self {
            sender,
            view: BatteryView::Background,
        }
    }

    pub fn set(&mut self, view: BatteryView) {
        if self.view == view {
            return;
        }
        self.sender.send_modify(|demand| {
            if let Some(previous) = demand.count(self.view) {
                *previous -= 1;
            }
            if let Some(next) = demand.count(view) {
                *next += 1;
            }
        });
        self.view = view;
    }
}

impl Drop for BatteryLease<'_> {
    fn drop(&mut self) {
        self.set(BatteryView::Background);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fastest_visible_view_wins_and_disconnect_releases_its_lease() {
        let (sender, receiver) = watch::channel(BatteryDemand::default());
        let mut detail = BatteryLease::new(&sender);
        let mut dashboard = BatteryLease::new(&sender);
        detail.set(BatteryView::Detail);
        dashboard.set(BatteryView::Dashboard);
        assert_eq!(
            receiver.borrow().sample_period(5000),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            receiver.borrow().sample_period(100),
            Some(Duration::from_millis(100))
        );
        drop(dashboard);
        assert_eq!(
            receiver.borrow().sample_period(5000),
            Some(Duration::from_secs(5))
        );
        drop(detail);
        assert_eq!(receiver.borrow().sample_period(5000), None);
    }
}
