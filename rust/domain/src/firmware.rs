use crate::{ChargeLimit, Observation, PerformanceProfile};

/// Observations owned by the qualified firmware provider.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FirmwareObservations {
    pub charge_limit: Observation<ChargeLimit>,
    pub performance: Observation<PerformanceProfile>,
    pub microphone_desired_muted: Observation<bool>,
}
