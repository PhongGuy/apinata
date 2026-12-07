//! Where a gRPC schema comes from, and how long reflection may take to build it.

use std::time::Duration;

/// How long one reflection request may wait for its answer by default.
const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a whole reflection walk may take by default.
const WALK_DEADLINE: Duration = Duration::from_secs(60);

/// The source [`Executor::grpc_schema`](crate::Executor::grpc_schema) builds a schema from.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SchemaSource {
    kind: Kind,
    timeout: Duration,
    deadline: Duration,
}

#[derive(Debug, Clone)]
pub(crate) enum Kind {
    Reflection,
}

impl SchemaSource {
    /// Asks the target's server by reflection, waiting 10 s per answer and 60 s in all.
    pub fn reflection() -> SchemaSource {
        SchemaSource {
            kind: Kind::Reflection,
            timeout: EXCHANGE_TIMEOUT,
            deadline: WALK_DEADLINE,
        }
    }

    /// Bounds the wait for each reflection answer.
    pub fn timeout(mut self, per_exchange: Duration) -> SchemaSource {
        self.timeout = per_exchange;
        self
    }

    /// Bounds the whole reflection walk, both versions included.
    pub fn deadline(mut self, whole_walk: Duration) -> SchemaSource {
        self.deadline = whole_walk;
        self
    }

    /// Whether the schema comes from server reflection.
    pub fn is_reflection(&self) -> bool {
        matches!(self.kind, Kind::Reflection)
    }

    pub(crate) fn kind(&self) -> &Kind {
        &self.kind
    }

    pub(crate) fn per_exchange(&self) -> Duration {
        self.timeout
    }

    pub(crate) fn whole_walk(&self) -> Duration {
        self.deadline
    }
}
