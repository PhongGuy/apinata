//! Argument and result types for the mock tools. Core's mock types stay out of the tool
//! schemas; each is copied into a plain document here.

use apinata_core::mock::{MockFault, MockHit, MockRoute};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `mock_start`'s arguments.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MockStartArgs {
    /// The environment to resolve route URLs against; the server's default when absent.
    pub env: Option<String>,
    /// The loopback port to listen on; a free one when absent or 0.
    pub port: Option<u16>,
    /// Milliseconds to wait before every response.
    pub delay_ms: Option<u64>,
    /// The fault scenario every request runs under, one of the names the collection declares
    /// in `extensions.apinata.mockScenarios`; a request's `x-mock-scenario` header picks
    /// another. No faults when absent.
    pub scenario: Option<String>,
    /// Seeds the scenarios' random draws, so the same requests get the same faults.
    pub seed: Option<u64>,
}

/// What `mock_start` returns.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct MockStarted {
    /// The base URL the mock answers on, such as `http://127.0.0.1:4010`.
    pub url: String,
    pub routes: Vec<MockRouteDoc>,
    /// Requests left out of the route table and fault scenarios that cannot be used, each
    /// with the reason.
    pub warnings: Vec<String>,
    /// The fault scenarios `scenario` or the `x-mock-scenario` header may name. To switch
    /// the default, stop the mock and start it again with another `scenario`.
    pub scenarios: Vec<String>,
}

/// One route the mock serves.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct MockRouteDoc {
    pub method: String,
    pub path: String,
    /// How many saved examples back the route.
    pub examples: usize,
}

impl From<&MockRoute> for MockRouteDoc {
    fn from(route: &MockRoute) -> Self {
        MockRouteDoc {
            method: route.method.clone(),
            path: route.path.clone(),
            examples: route.examples,
        }
    }
}

/// What `mock_stop` returns.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct MockStopped {
    /// The base URL that was released.
    pub url: String,
    /// How many requests the mock answered.
    pub hits: usize,
}

/// `mock_hits`'s arguments.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MockHitsArgs {
    /// How many hits to skip from the start of the log; pass the last result's `next`.
    pub since: Option<usize>,
}

/// What `mock_hits` returns.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct MockHits {
    pub hits: Vec<MockHitDoc>,
    /// The length of the log; pass it as `since` to see only later hits.
    pub next: usize,
    /// How many connections the mock closed unanswered because it had reached its limit of
    /// open connections.
    pub refused_connections: u64,
    /// How many answers the mock dropped because the client stopped reading them.
    pub unread_answers: u64,
}

/// One request the mock answered.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct MockHitDoc {
    /// RFC 3339 UTC, to the second.
    pub at: String,
    pub method: String,
    pub path: String,
    pub status: u16,
    /// The saved request that answered, or null for a miss.
    pub request: Option<String>,
    /// The example that answered, or null for a miss.
    pub example: Option<String>,
    /// Whether the example was the fallback rather than a match.
    pub fallback: bool,
    /// The fault scenario the request ran under, or null. On a 400 refusal it is the
    /// unusable name the request's `x-mock-scenario` header gave.
    pub scenario: Option<String>,
    /// What the scenario did to the request, or null when it did nothing.
    pub fault: Option<MockFaultDoc>,
}

/// What a fault scenario did to one request.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct MockFaultDoc {
    /// The fault injected in place of the example, or null when the scenario only added latency.
    pub kind: Option<MockFaultKind>,
    /// Milliseconds of latency the scenario added to `delay_ms`.
    pub delay_ms: u64,
    /// Present when the body was cut: how many body bytes were to go out before the
    /// connection was closed or reset. The client may have received fewer after a reset, or
    /// when it read too slowly.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_sent: Option<u64>,
}

/// A fault a scenario injected.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MockFaultKind {
    /// The scenario's error status.
    Error,
    /// A 429 with `Retry-After`: the scenario's rate limit was reached.
    RateLimited,
    /// The connection was closed instead of answered, or partway through the body when
    /// `body_sent` is present; `status` is the status that was or would have been sent.
    Closed,
    /// The connection was reset, at the same points as `closed`.
    Reset,
    /// A fault this server cannot name.
    Other,
}

impl MockFaultDoc {
    /// The scenario's part of `hit`, or `None` when it neither injected a fault nor waited.
    fn of(hit: &MockHit) -> Option<Self> {
        let kind = hit.fault.map(|fault| match fault {
            MockFault::Error => MockFaultKind::Error,
            MockFault::RateLimited => MockFaultKind::RateLimited,
            MockFault::Closed => MockFaultKind::Closed,
            MockFault::Reset => MockFaultKind::Reset,
            _ => MockFaultKind::Other,
        });
        (kind.is_some() || hit.delay_ms > 0).then_some(MockFaultDoc {
            kind,
            delay_ms: hit.delay_ms,
            body_sent: hit.body_sent,
        })
    }
}

impl From<MockHit> for MockHitDoc {
    fn from(hit: MockHit) -> Self {
        let fault = MockFaultDoc::of(&hit);
        MockHitDoc {
            at: hit.at,
            method: hit.method,
            path: hit.path,
            status: hit.status,
            request: hit.request,
            example: hit.example,
            fallback: hit.fallback,
            scenario: hit.scenario,
            fault,
        }
    }
}

/// The hits after the first `since`, with the log length as the next offset.
pub(crate) fn hits_since(
    log: Vec<MockHit>,
    since: usize,
    refused_connections: u64,
    unread_answers: u64,
) -> MockHits {
    let next = log.len();
    MockHits {
        hits: log.into_iter().skip(since).map(Into::into).collect(),
        next,
        refused_connections,
        unread_answers,
    }
}
