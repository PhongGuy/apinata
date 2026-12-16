//! How a gRPC run member is judged: the call seen as a response by its assertions, and the
//! rule that lets checks with a verdict decide the row before the call's status does.

use serde_json::Value;

use crate::assertion::{AssertionOutcome, Verdict};
use crate::response::Response;
use crate::runner::Outcome;
use crate::script::TestOutcome;
use crate::script::grpc_call::GrpcCallEnd;

/// gRPC's UNKNOWN, standing in for a status code no HTTP-shaped view can hold.
const UNKNOWN: u16 = 2;

/// The call as assertions read it: status, statusText, header and trailing metadata, a JSON
/// array body of the received messages, the duration; a body marked cut when `cut`.
pub(crate) fn call_view(end: &GrpcCallEnd, cut: bool) -> Response {
    let status = u16::try_from(end.status).unwrap_or(UNKNOWN);
    let body = Value::Array(end.received.iter().map(|m| m.data.clone()).collect());
    let mut view = Response::new(status).with_status_text(end.message.clone());
    for (name, value) in &end.metadata {
        view = view.with_header(name, value.clone());
    }
    let view = view
        .with_trailers(end.trailers.clone())
        .with_text_body(body.to_string())
        .with_response_time(end.duration);
    // A cut body keeps its text for display, but every `res.body` chain on it is skipped.
    if cut {
        let size = view.size();
        view.with_truncated(size)
    } else {
        view
    }
}

/// Checks with a pass or fail decide; with none, `failed_alone` fails the row.
pub(crate) fn decide(
    failed_alone: bool,
    assertions: &[AssertionOutcome],
    tests: &[TestOutcome],
) -> Outcome {
    // Skipped entries give no verdict; when nothing else did, the call's own failure decides.
    let verdicts = (assertions.iter().map(AssertionOutcome::verdict))
        .chain(tests.iter().map(|t| &t.verdict))
        .filter(|v| matches!(v, Verdict::Pass | Verdict::Fail { .. }));
    let mut judged = false;
    for verdict in verdicts {
        if matches!(verdict, Verdict::Fail { .. }) {
            return Outcome::Failed;
        }
        judged = true;
    }
    if judged || !failed_alone {
        Outcome::Passed
    } else {
        Outcome::Failed
    }
}
