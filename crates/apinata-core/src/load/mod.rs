//! Load runs: virtual users over a plan, their statistics and report.

mod aggregate;
mod checks;
mod engine;
mod gate;
mod hosts;
mod latency;
mod limits;
mod options;
mod profile;
mod report;
mod roster;
mod schedule;
mod tally;
#[cfg(test)]
pub(crate) mod testkit;
mod timeline;

pub use aggregate::LoadSnapshot;
pub use engine::{LoadEvent, LoadSummary, run_load};
pub(crate) use gate::LoadGate;
pub use hosts::{load_hosts, network_hosts, request_hosts};
pub use latency::Percentiles;
pub use limits::{LimitVerdict, LoadLimits, LoadMetric};
pub use options::{LoadError, LoadOptions, LoadShape, MAX_USERS, PlannedPoint};
pub use profile::{LoadProfile, ProfileKind};
pub use report::{LoadCounts, LoadReport, LoadStop, RequestStats, load_secs};
pub use schedule::LoadStage;
pub use tally::{ErrorTally, LoadErrorKind};
pub use timeline::{LoadPoint, LoadTimeline, StageStats};
