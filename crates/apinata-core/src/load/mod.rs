//! Statistics and report types for load runs.
#![cfg_attr(
    not(test),
    expect(dead_code, reason = "the load engine that calls these lands next")
)]

mod aggregate;
mod checks;
mod gate;
mod hosts;
mod latency;
mod options;
mod report;
mod tally;
#[cfg(test)]
mod testkit;

pub use aggregate::LoadSnapshot;
pub(crate) use gate::LoadGate;
pub use hosts::load_hosts;
pub use latency::Percentiles;
pub use options::{LoadError, LoadOptions, LoadShape, MAX_USERS};
pub use report::{LoadCounts, LoadReport, LoadStop, RequestStats};
pub use tally::{ErrorTally, LoadErrorKind};
