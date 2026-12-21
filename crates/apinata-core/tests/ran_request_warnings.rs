//! The warnings a request gives when a script runs it with `bru.runRequest` reach the row of
//! the request whose script ran it, each once and naming the request that gave it.

use crate::hidden_script_sends::{accepting, lines, sent_tree};
use crate::script_support::{on, script, scripted};

use apinata_core::{ExecOptions, ExecutionMode, Outcome, RequestResult, Warning};
use wiremock::MockServer;

/// A path param, which keeps the URL's credentials from being sent.
const PATH_ID: &str = "  params:\n    - name: id\n      value: \"7\"\n      type: path\n";

/// A request to `s` with credentials in its URL, a path param and `encodeUrl: false`.
fn warned(s: &MockServer) -> String {
    let url = s.uri().replacen("http://", "http://acct:pw-55@", 1);
    format!(
        "info:\n  name: T\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"{url}/users/:id\"\n{PATH_ID}settings:\n  encodeUrl: false\n"
    )
}

/// A request to `s` whose before-request script is `code`.
fn scripted_on(s: &MockServer, name: &str, code: &str) -> String {
    scripted(
        name,
        &format!("{}/r", s.uri()),
        &script("before-request", code),
        "",
    )
}

fn passed(result: &RequestResult) {
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
}

fn ran(path: &str, warning: Warning) -> Warning {
    Warning::RanRequest {
        path: Some(path.into()),
        warning: Box::new(warning),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_ran_two_hundred_times_gives_each_warning_once() {
    let s = accepting().await;
    let target = warned(&s);
    let caller = scripted_on(
        &s,
        "R",
        "for (let i = 0; i < 200; i++) await bru.runRequest('t');",
    );
    let files = [("r.yml", caller.as_str()), ("t.yml", target.as_str())];
    let result = sent_tree(&files, on(), ExecOptions::new()).await;
    passed(&result);
    assert_eq!(
        result.warnings,
        [
            ran("t.yml", Warning::EncodeUrlIgnored),
            ran("t.yml", Warning::UrlCredentialsDropped),
        ]
    );
    assert_eq!(
        lines(&result),
        [
            "from request \"t.yml\": encodeUrl: false is not supported; the URL is normalized",
            "from request \"t.yml\": credentials in the URL were not sent because the request \
             has path params",
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_warning_two_runs_down_names_the_request_that_gave_it() {
    let s = accepting().await;
    let target = warned(&s);
    let middle = scripted_on(&s, "M", "await bru.runRequest('t');");
    let caller = scripted_on(&s, "R", "await bru.runRequest('m');");
    let files = [
        ("r.yml", caller.as_str()),
        ("m.yml", middle.as_str()),
        ("t.yml", target.as_str()),
    ];
    let result = sent_tree(&files, on(), ExecOptions::new()).await;
    passed(&result);
    assert_eq!(
        result.warnings,
        [
            ran("t.yml", Warning::EncodeUrlIgnored),
            ran("t.yml", Warning::UrlCredentialsDropped),
        ]
    );
}

// A nested run takes the caller's mode: in a single send the control its script calls is
// ignored and lifted as such, while in a run no warning is given for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_nested_scripts_run_control_is_lifted_only_from_a_single_send() {
    let s = accepting().await;
    let target = scripted_on(&s, "T", "bru.setNextRequest('r');");
    let caller = scripted_on(&s, "R", "await bru.runRequest('t');");
    let files = [("r.yml", caller.as_str()), ("t.yml", target.as_str())];
    let single = on().execution_mode(ExecutionMode::Standalone);
    let result = sent_tree(&files, single, ExecOptions::new()).await;
    passed(&result);
    assert_eq!(
        result.warnings,
        [ran("t.yml", Warning::RunControlIgnored("setNextRequest"))]
    );
    let result = sent_tree(&files, on(), ExecOptions::new()).await;
    passed(&result);
    assert_eq!(result.warnings, []);
}
