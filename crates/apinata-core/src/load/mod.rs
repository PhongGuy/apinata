//! Statistics and report types for load runs.
#![cfg_attr(
    not(test),
    expect(dead_code, reason = "the load engine that calls these lands next")
)]

mod latency;
mod tally;

pub use latency::Percentiles;
pub use tally::{ErrorTally, LoadErrorKind};
