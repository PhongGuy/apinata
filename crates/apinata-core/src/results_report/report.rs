//! The run report: what each request did, serialized in the documented JSON shape, and its exit code.

use std::fmt::Write;

use crate::contract::{
    ContractCheck, ContractCheckKind, ContractReport, ContractVerdict, MatchedBy,
};
use crate::{
    AssertionOutcome, ConsoleEntry, RequestResult, RunError, TestOutcome, VarOutcome, VarResult,
    Verdict,
};
use serde::Serialize;

/// Version of the JSON report format.
const REPORT_VERSION: u32 = 1;

/// The whole run, in the key order of the JSON report.
#[derive(Serialize)]
pub(crate) struct Report {
    pub(crate) apinata: u32,
    pub(crate) load_errors: Vec<LoadErrorRow>,
    /// Selected files the runner skipped, with a note each; absent from the JSON when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) skipped_files: Vec<LoadErrorRow>,
    pub(crate) results: Vec<ResultRow>,
    pub(crate) summary: Summary,
}

/// A file under the selection, with why it could not be loaded or was skipped.
#[derive(Serialize)]
pub(crate) struct LoadErrorRow {
    pub path: String,
    pub message: String,
}

/// How one request ended.
#[derive(Serialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Outcome {
    Passed,
    Failed,
    Errored,
    Skipped,
}

fn is_one(n: &u32) -> bool {
    *n == 1
}

/// Write a skip cause as the word reports use; the field is left out when there is none.
// serde's `serialize_with` hands the field over as `&Option<T>`, so the signature is fixed.
#[allow(clippy::ref_option)]
fn skip_cause_word<S: serde::Serializer>(
    cause: &Option<crate::SkipCause>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    cause.map(crate::SkipCause::as_str).serialize(serializer)
}

/// One request: `status` and `duration_ms` are `None` when nothing was sent.
#[derive(Serialize)]
pub(crate) struct ResultRow {
    /// The zero-based data row this result belongs to; absent when the run has no data file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub iteration_index: Option<usize>,
    pub path: String,
    pub name: String,
    pub outcome: Outcome,
    /// What skipped the request, as `bail`, `script_stop`, `script` or `cancel`; absent otherwise.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "skip_cause_word"
    )]
    pub skipped_by: Option<crate::SkipCause>,
    pub status: Option<u16>,
    /// Why a reply status failed the request under fail-on-status; absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_failure: Option<String>,
    /// How many times the request was sent; absent when it was sent once.
    #[serde(skip_serializing_if = "is_one")]
    pub attempts: u32,
    pub duration_ms: Option<u64>,
    pub error: Option<String>,
    /// The failure of the attempt before a cancel that came during the pause before a retry,
    /// redacted like `error`; absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_attempt_error: Option<String>,
    /// The plain-words reading of a connect failure or an undefined variable; absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// A connect failure as the one human line, hint included, in place of `error`.
    #[serde(skip)]
    pub error_line: Option<String>,
    /// Why the connection failed and where in `error_line` the sentence ends, so a front end
    /// can add advice there.
    #[serde(skip)]
    pub(crate) connect_advice_slot: Option<(crate::ConnectCause, usize)>,
    /// The same for `last_attempt_error`, which a connect failure words like `error_line`.
    #[serde(skip)]
    pub(crate) last_attempt_advice_slot: Option<(crate::ConnectCause, usize)>,
    /// How an event-stream ended; absent for an ordinary response.
    #[serde(rename = "streamEnd", skip_serializing_if = "Option::is_none")]
    pub stream_end: Option<&'static str>,
    pub warnings: Vec<String>,
    pub assertions: Vec<AssertionRow>,
    pub post_response_vars: Vec<VarRow>,
    pub tests: Vec<TestRow>,
    /// The contract checks made on the response; `null` when the request was not checked.
    pub contract: Option<ContractRow>,
    pub console: Vec<ConsoleRow>,
    /// Each cookie set for the request, in the order it was set; absent when none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cookies: Vec<CookieRow>,
    /// Present, and true, when some hop of the response skipped the TLS certificate check.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub tls_unverified: bool,
    /// The response itself; present only when the caller asked for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response: Option<ResponseRow>,
    /// How a gRPC call went; absent on every other kind of row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grpc: Option<GrpcRow>,
    /// Which saved MCP call the row is and how it answered; absent on every other kind of row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp: Option<McpRow>,
    #[serde(skip)]
    pub unset_var_lines: Vec<String>,
    #[serde(skip)]
    pub status_text: Option<String>,
    /// Core's verdict on whether every check was skipped, taken when the row is built.
    #[serde(skip)]
    pub unverified: bool,
    /// Core's verdict on whether the request passed with no check at all.
    #[serde(skip)]
    pub no_tests: bool,
}

/// A gRPC call's method, final status and message counts; `message` is absent when empty.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GrpcRow {
    pub method: String,
    pub status: Option<i32>,
    pub status_name: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub message: String,
    pub sent: u64,
    pub received: u64,
}

impl GrpcRow {
    /// The status as `NAME` or `NAME: message`, or `no status` when no trailers arrived.
    pub(crate) fn status_line(&self) -> String {
        match (self.status_name.as_deref(), self.message.as_str()) {
            (None, _) => "no status".to_owned(),
            (Some(name), "") => name.to_owned(),
            (Some(name), message) => format!("{name}: {message}"),
        }
    }

    /// Whether the call ended with status OK.
    pub(crate) fn ok(&self) -> bool {
        self.status == Some(0)
    }
}

/// A run's MCP call: which saved call, its tool, and how it answered; absent on other rows.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct McpRow {
    pub call: usize,
    pub title: String,
    pub tool: String,
    /// `None` when no result arrived.
    pub is_error: Option<bool>,
    /// `None` when no result arrived.
    pub duration_ms: Option<u64>,
}

impl McpRow {
    /// The title, or `#<call>` when it is blank.
    pub(crate) fn label(&self) -> String {
        match self.title.trim() {
            "" => format!("#{}", self.call),
            _ => self.title.clone(),
        }
    }
}

/// One cookie a hop or a script set, without its value: `stored` when the jar kept it,
/// `removed` when it deleted a stored one, `reason` when the jar rejected it. Exactly one of
/// `hop` (the hop's label) and `script` says where it came from; a script's row names its
/// `phase`.
#[derive(Serialize)]
pub(crate) struct CookieRow {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hop: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub script: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<&'static str>,
    /// Absent for a value that never parsed, whose text could be the value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub stored: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl CookieRow {
    /// The row for `c`, set from `origin`, with every text a secret could hide in redacted.
    fn new(origin: crate::CookieOrigin<'_>, c: &crate::SetCookie, result: &RequestResult) -> Self {
        use crate::{CookieOutcome, CookieRejection};
        let (stored, removed, reason) = match c.outcome {
            CookieOutcome::Stored => (true, false, None),
            CookieOutcome::Removed => (false, true, None),
            CookieOutcome::Rejected(why) => (false, false, Some(why.to_string())),
        };
        let unparsed = matches!(
            c.outcome,
            CookieOutcome::Rejected(CookieRejection::Unparseable | CookieRejection::NotUtf8)
        );
        CookieRow {
            hop: origin.hop().map(|h| result.hop_label(h)),
            script: origin.hop().is_none(),
            phase: origin.phase().map(crate::ScriptPhase::as_str),
            name: (!unparsed).then(|| result.redact(&c.name)),
            domain: c.domain.as_deref().map(|d| result.redact(d)),
            path: c.path.as_deref().map(|p| result.redact(p)),
            stored,
            removed,
            reason,
        }
    }

    /// The cookie's name as text: `(unparsed)` for a value that never parsed.
    pub(crate) fn name_text(&self) -> &str {
        self.name.as_deref().unwrap_or("(unparsed)")
    }

    /// The jar's verdict as text: `Stored`, `Removed` or the rejection's reason.
    pub(crate) fn verdict_text(&self) -> &str {
        match (self.stored, self.removed, &self.reason) {
            (true, _, _) => "Stored",
            (_, true, _) => "Removed",
            (_, _, Some(reason)) => reason,
            _ => "Unknown",
        }
    }

    /// Where the cookie came from as text: the hop's label, or `<phase> script`.
    pub(crate) fn origin_text(&self) -> String {
        match (&self.hop, self.phase) {
            (Some(hop), _) => hop.clone(),
            (None, Some(phase)) => format!("{phase} script"),
            (None, None) => "script".to_owned(),
        }
    }

    /// The row as one text line, `set-cookie <name>: <verdict> (<from>)`, line breaks flattened
    /// so a hostile name cannot forge another line; never the value.
    pub(crate) fn line(&self) -> String {
        let (name, verdict, from) = (self.name_text(), self.verdict_text(), self.origin_text());
        format!("set-cookie {name}: {verdict} ({from})").replace(['\r', '\n'], " ")
    }
}

impl RequestResult {
    /// One line per cookie set for this request (see [`RequestResult::set_cookies`]):
    /// `set-cookie <name>: <verdict> (<from>)`, `from` being the hop's label or `<phase> script`, with
    /// every text a secret could hide in redacted and never the value.
    pub fn set_cookie_lines(&self) -> Vec<String> {
        (self.set_cookies())
            .map(|(origin, c)| CookieRow::new(origin, c, self).line())
            .collect()
    }
}

/// The response as the JSON report shows it, redacted as the session log redacts it.
#[derive(Serialize)]
pub(crate) struct ResponseRow {
    pub status: u16,
    /// Absent when the report omits headers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub headers: Option<Vec<[String; 2]>>,
    /// The body text, `null` when the bytes are not UTF-8, absent when the report omits it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<Option<String>>,
    pub body_size: u64,
    pub truncated: bool,
    /// The answering peer as `ip:port`; absent when unknown. Through a proxy it is the proxy's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_addr: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub via_proxy: bool,
}

impl ResponseRow {
    /// The row for `result`'s response, or `None` when no response arrived. What `detail`
    /// omits is dropped before redaction, so it never enters the report at all.
    pub(crate) fn of(
        result: &crate::RequestResult,
        detail: &super::ResponseDetail,
    ) -> Option<ResponseRow> {
        let r = result.response.as_ref()?;
        Some(ResponseRow {
            status: r.status(),
            headers: (!detail.omit_headers).then(|| {
                (r.headers().iter())
                    .filter(|(n, _)| detail.keeps_header(n))
                    .map(|(n, v)| [n.clone(), result.redact(&crate::mask_response_header(n, v))])
                    .collect()
            }),
            body: (!detail.omit_body)
                .then(|| std::str::from_utf8(r.body()).ok().map(|t| result.redact(t))),
            body_size: r.size(),
            truncated: r.truncated(),
            remote_addr: r.remote_addr().map(|a| a.to_string()),
            via_proxy: r.via_proxy(),
        })
    }
}

/// One assertion and its verdict; `actual` is present only on a failure.
#[derive(Serialize)]
pub(crate) struct AssertionRow {
    pub expression: String,
    pub operator: String,
    pub value: Option<String>,
    pub verdict: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actual: Option<String>,
    pub detail: Option<String>,
    #[serde(skip)]
    pub description: Option<String>,
}

/// One script test or script-error entry; `message` is the failure or skip reason.
#[derive(Serialize)]
pub(crate) struct TestRow {
    pub phase: &'static str,
    pub name: String,
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(rename = "scriptError", skip_serializing_if = "std::ops::Not::not")]
    pub script_error: bool,
}

/// The operation a request matched, when one was found, and each check made against it.
#[derive(Serialize)]
pub(crate) struct ContractRow {
    pub operation: Option<String>,
    /// `recorded`, `key` or `path_template`; `null` when no operation was found.
    pub matched_by: Option<&'static str>,
    pub checks: Vec<ContractCheckRow>,
}

/// One contract check; `reason` and `schema_path` are set only on a skipped check.
#[derive(Serialize)]
pub(crate) struct ContractCheckRow {
    pub kind: &'static str,
    pub verdict: &'static str,
    pub reason: Option<String>,
    pub schema_path: Option<String>,
    pub failures: Vec<FailureRow>,
}

/// One place where the response broke the contract.
#[derive(Serialize)]
pub(crate) struct FailureRow {
    pub instance_path: String,
    pub schema_path: String,
    pub reason: String,
}

/// One line a script logged.
#[derive(Serialize)]
pub(crate) struct ConsoleRow {
    pub phase: &'static str,
    pub level: &'static str,
    pub text: String,
}

/// One post-response variable and what happened to it; `reason` is present only on a skip or
/// a failure.
#[derive(Serialize)]
pub(crate) struct VarRow {
    pub name: String,
    pub result: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Counts of request outcomes, plus the assertions that were skipped.
#[derive(Serialize)]
pub(crate) struct Summary {
    pub requests: usize,
    pub passed: usize,
    /// Passed requests whose every check was skipped; a subset of `passed`.
    pub unverified: usize,
    /// Passed requests with no check at all; a subset of `passed`.
    pub no_tests: usize,
    pub failed: usize,
    pub errored: usize,
    /// Requests never sent.
    pub skipped: usize,
    pub skipped_assertions: usize,
    pub passed_tests: usize,
    pub failed_tests: usize,
    pub skipped_tests: usize,
    pub contract_passed: usize,
    pub contract_failed: usize,
    pub contract_skipped: usize,
}

impl From<&AssertionOutcome> for AssertionRow {
    fn from(outcome: &AssertionOutcome) -> AssertionRow {
        let a = outcome.assertion();

        let (verdict, actual, detail) = match outcome.verdict() {
            Verdict::Pass => ("pass", None, None),
            Verdict::Fail { actual, detail, .. } => ("fail", Some(actual.clone()), detail.clone()),
            Verdict::Skipped { reason, .. } => ("skipped", None, Some(reason.clone())),
        };
        AssertionRow {
            expression: a.expression().to_owned(),
            operator: a.operator().to_owned(),
            value: a.value().map(str::to_owned),
            verdict,
            actual,
            detail,
            description: a.description().map(str::to_owned),
        }
    }
}

impl From<&TestOutcome> for TestRow {
    fn from(t: &TestOutcome) -> TestRow {
        let (status, message) = match &t.verdict {
            Verdict::Pass => ("pass", None),
            Verdict::Fail { detail, .. } => ("fail", detail.clone()),
            Verdict::Skipped { reason, .. } => ("skipped", Some(reason.clone())),
        };
        TestRow {
            phase: t.phase.as_str(),
            name: t.name.clone(),
            status,
            message,
            script_error: t.script_error,
        }
    }
}

impl AssertionRow {
    /// The row with its actual value and detail redacted by `result`; a server can echo a
    /// secret into the left side, while the expression and value are the file's own text.
    fn redacted(mut self, result: &crate::RequestResult) -> AssertionRow {
        self.actual = self.actual.map(|a| result.redact(&a));
        self.detail = self.detail.map(|d| result.redact(&d));
        self
    }
}

impl TestRow {
    /// The row with its name and message redacted by `result`.
    fn redacted(mut self, result: &crate::RequestResult) -> TestRow {
        self.name = result.redact(&self.name);
        self.message = self.message.map(|m| result.redact(&m));
        self
    }
}

impl ContractRow {
    /// The row for `report`. Only an instance path is redacted by `result`: it holds body
    /// keys, which the server chooses, while a reason or schema path never holds a body value.
    fn new(report: &ContractReport, result: &RequestResult) -> ContractRow {
        let check = |c: &ContractCheck| {
            let (verdict, reason, schema_path) = match &c.verdict {
                ContractVerdict::Pass => ("pass", None, None),
                ContractVerdict::Fail => ("fail", None, None),
                ContractVerdict::Skipped {
                    reason,
                    schema_path,
                } => ("skipped", Some(reason.clone()), schema_path.clone()),
            };
            ContractCheckRow {
                kind: match c.kind {
                    ContractCheckKind::Operation => "operation",
                    ContractCheckKind::Status => "status",
                    ContractCheckKind::ContentType => "content_type",
                    ContractCheckKind::Headers => "headers",
                    ContractCheckKind::Body => "body",
                },
                verdict,
                reason,
                schema_path,
                failures: (c.failures.iter())
                    .map(|f| FailureRow {
                        instance_path: redact_pointer(&f.instance_path, result),
                        schema_path: f.schema_path.clone(),
                        reason: f.reason.clone(),
                    })
                    .collect(),
            }
        };
        ContractRow {
            operation: report.operation.clone(),
            matched_by: report.matched_by.map(|by| match by {
                MatchedBy::Recorded => "recorded",
                MatchedBy::Key => "key",
                MatchedBy::PathTemplate => "path_template",
            }),
            checks: report.checks.iter().map(check).collect(),
        }
    }

    /// The operation and how it was found, for a match made on the sent path alone: the one
    /// kind of match a reader should look at twice.
    pub(crate) fn match_note(&self) -> Option<String> {
        let operation = self.operation.as_deref()?;
        (self.matched_by == Some("path_template"))
            .then(|| format!("{operation} (matched by path template)"))
    }
}

/// The JSON pointer `pointer` with every hidden value masked. Each segment is redacted as the
/// body key it stands for, since the pointer's own `~0` and `~1` escapes would hide a value
/// holding `~` or `/`; the whole is redacted after, for a value that spans segments.
fn redact_pointer(pointer: &str, result: &RequestResult) -> String {
    let mut out = String::new();
    for segment in pointer.split('/').skip(1) {
        // `~1` is read before `~0`, so an escaped `~` followed by `1` stays a `~1` in the key.
        let key = segment.replace("~1", "/").replace("~0", "~");
        crate::contract::push_segment(&mut out, &result.redact(&key));
    }
    result.redact(&out)
}

impl From<&ConsoleEntry> for ConsoleRow {
    fn from(c: &ConsoleEntry) -> ConsoleRow {
        ConsoleRow {
            phase: c.phase.as_str(),
            level: c.level.as_str(),
            text: c.text.clone(),
        }
    }
}

impl From<&VarOutcome> for VarRow {
    fn from(outcome: &VarOutcome) -> VarRow {
        let (result, reason) = match outcome.result() {
            VarResult::Set => ("set", None),
            VarResult::Undefined => ("undefined", None),
            VarResult::Skipped { reason } => ("skipped", Some(reason.clone())),
            VarResult::Failed { error } => ("failed", Some(error.clone())),
        };
        VarRow {
            name: outcome.name().to_owned(),
            result,
            reason,
        }
    }
}

impl From<&crate::RequestResult> for ResultRow {
    fn from(result: &crate::RequestResult) -> ResultRow {
        use crate::Outcome as Core;
        // The CLI never cancels; an outcome it has no row for reads as errored.
        let outcome = match result.outcome {
            Core::Passed => Outcome::Passed,
            Core::Failed => Outcome::Failed,
            Core::Skipped => Outcome::Skipped,
            _ => Outcome::Errored,
        };
        let response = result.response.as_ref();
        // A gRPC call has no HTTP response, so its row takes the time and status line from the call.
        let grpc = result.grpc.as_ref().map(|g| GrpcRow {
            method: g.method.clone(),
            status: g.status,
            status_name: g.status_name.clone(),
            message: result.redact(&g.message),
            sent: g.sent,
            received: g.received,
        });
        let grpc_duration =
            (result.grpc.as_ref()).map(|g| (g.duration.as_secs_f64() * 1000.0).round() as u64);
        let grpc_text =
            (grpc.as_ref()).map(|g| format!("gRPC {}; {} received", g.status_line(), g.received));
        // An MCP row has no HTTP status; its time and status text come from the call's result.
        let mcp = result.mcp.as_ref().map(|m| McpRow {
            call: m.index,
            title: result.redact(&m.title),
            tool: m.tool.clone(),
            is_error: m.is_error,
            duration_ms: (m.duration).map(|d| (d.as_secs_f64() * 1000.0).round() as u64),
        });
        let mcp_text = mcp.as_ref().and_then(|m| {
            (m.is_error).map(|e| format!("MCP {} {}", m.tool, if e { "isError" } else { "ok" }))
        });
        ResultRow {
            iteration_index: result.iteration,
            path: result.path.as_str().to_owned(),
            name: result.name.clone(),
            outcome,
            skipped_by: result.skipped_by,
            status: response.map(|r| r.status()),
            status_failure: result.status_failure_reason(),
            attempts: result.attempts(),
            // Rounds half up like bruno-cli's Math.round, since the time is never negative.
            duration_ms: response
                .map(|r| (r.response_time().as_secs_f64() * 1000.0).round() as u64)
                .or(grpc_duration)
                .or(mcp.as_ref().and_then(|m| m.duration_ms)),
            // Script-derived text is redacted as the session log redacts it.
            error: result.error.as_ref().map(|e| result.redact(&e.to_string())),
            // Worded as `error_text` words a failure: the hinted line for a connect failure.
            last_attempt_error: result.last_attempt_error.as_ref().map(|e| {
                let text = match e.connect_hint() {
                    Some(_) => e.hinted_line(),
                    None => e.to_string(),
                };
                result.redact(&text)
            }),
            hint: (result.error.as_ref())
                .and_then(|e| e.connect_hint().map(|h| h.text()).or_else(|| e.cli_hint()))
                // A refused capability the script caught leaves no error, yet a flag still fixes it.
                .or_else(|| {
                    (result.capability_refusals().iter())
                        .find_map(|r| r.cli_hint())
                        .map(str::to_owned)
                })
                .map(|h| result.redact(&h)),
            error_line: (result.error.as_ref())
                .filter(|e| e.connect_hint().is_some())
                .map(|e| result.redact(&e.hinted_line())),
            connect_advice_slot: (result.error.as_ref()).and_then(|e| advice_slot(result, e)),
            last_attempt_advice_slot: (result.last_attempt_error.as_ref())
                .and_then(|e| advice_slot(result, e)),
            stream_end: response.and_then(|r| r.stream_end()).map(|e| e.label()),
            warnings: result.warnings.iter().map(ToString::to_string).collect(),
            assertions: (result.assertions.iter())
                .map(|a| AssertionRow::from(a).redacted(result))
                .collect(),
            post_response_vars: result.post_response_vars.iter().map(VarRow::from).collect(),
            tests: (result.tests.iter())
                .map(|t| TestRow::from(t).redacted(result))
                .collect(),
            contract: (result.contract.as_ref()).map(|c| ContractRow::new(c, result)),
            console: (result.redacted_console().iter())
                .map(ConsoleRow::from)
                .collect(),
            cookies: (result.set_cookies())
                .map(|(origin, c)| CookieRow::new(origin, c, result))
                .collect(),
            tls_unverified: response.is_some_and(|r| {
                (r.timeline().iter()).any(|hop| hop.tls().is_some_and(|tls| !tls.verified))
            }),
            response: None,
            unset_var_lines: result
                .post_response_vars
                .iter()
                .filter(|v| {
                    matches!(
                        v.result(),
                        VarResult::Skipped { .. } | VarResult::Failed { .. }
                    )
                })
                .map(ToString::to_string)
                .collect(),
            status_text: response
                .map(|r| r.status_text().to_owned())
                .or(grpc_text)
                .or(mcp_text),
            grpc,
            mcp,
            unverified: result.is_unverified(),
            no_tests: result.has_no_checks(),
        }
    }
}

/// Where in `error`'s hinted line its hint's sentence ends and why the connection failed, or
/// `None` when it is no connect failure.
fn advice_slot(result: &RequestResult, error: &RunError) -> Option<(crate::ConnectCause, usize)> {
    // Redacting the sentence on its own must agree with redacting the whole line.
    let prefix = result.redact(&error.hinted_prefix()?);
    let line = result.redact(&error.hinted_line());
    line.starts_with(&prefix)
        .then(|| error.connect_cause().map(|c| (c, prefix.len())))
        .flatten()
}

impl Report {
    /// Put `advice(cause)` into each connect failure's line, right after the hint's sentence.
    pub(crate) fn add_connect_advice(
        &mut self,
        advice: impl Fn(crate::ConnectCause) -> Option<String>,
    ) {
        let insert = |slot: Option<(crate::ConnectCause, usize)>, line: Option<&mut String>| {
            let (Some((cause, at)), Some(line)) = (slot, line) else {
                return;
            };
            if let Some(text) = advice(cause).filter(|_| line.is_char_boundary(at)) {
                line.insert_str(at, &format!(" {text}"));
            }
        };
        for row in &mut self.results {
            insert(row.connect_advice_slot.take(), row.error_line.as_mut());
            insert(
                row.last_attempt_advice_slot.take(),
                row.last_attempt_error.as_mut(),
            );
        }
    }

    /// Build the report and count its outcomes.
    pub(crate) fn new(load_errors: Vec<LoadErrorRow>, results: Vec<ResultRow>) -> Report {
        let count = |o: Outcome| results.iter().filter(|r| r.outcome == o).count();
        // A script-error entry fails its request but is not a test, so the counts leave it out.
        let tests = |status: &str| {
            (results.iter().flat_map(|r| &r.tests))
                .filter(|t| !t.script_error && t.status == status)
                .count()
        };
        let checks = |verdict: &str| {
            (results.iter().filter_map(|r| r.contract.as_ref()))
                .flat_map(|c| &c.checks)
                .filter(|c| c.verdict == verdict)
                .count()
        };
        let summary = Summary {
            requests: results.len(),
            passed: count(Outcome::Passed),
            unverified: results.iter().filter(|r| r.unverified).count(),
            no_tests: results.iter().filter(|r| r.no_tests).count(),
            failed: count(Outcome::Failed),
            errored: count(Outcome::Errored),
            skipped: count(Outcome::Skipped),
            skipped_assertions: results
                .iter()
                .flat_map(|r| &r.assertions)
                .filter(|a| a.verdict == "skipped")
                .count(),
            passed_tests: tests("pass"),
            failed_tests: tests("fail"),
            skipped_tests: tests("skipped"),
            contract_passed: checks("pass"),
            contract_failed: checks("fail"),
            contract_skipped: checks("skipped"),
        };
        Report {
            apinata: REPORT_VERSION,
            load_errors,
            skipped_files: Vec::new(),
            results,
            summary,
        }
    }

    /// 3 if a file did not load, else 2 if a request was not sent, else 1 if one failed, else 0.
    /// Skipped files never count.
    pub(crate) fn exit_code(&self) -> u8 {
        if !self.load_errors.is_empty() {
            3
        } else if self.summary.errored > 0 {
            2
        } else if self.summary.failed > 0 {
            1
        } else {
            0
        }
    }

    /// The human report: one line per load error, skipped file and request, its warnings and
    /// assertions indented beneath, then the totals.
    pub(crate) fn to_text(&self) -> String {
        let mut out = String::new();
        for e in &self.load_errors {
            let _ = writeln!(out, "{} (load error: {})", e.path, e.message);
        }
        for e in &self.skipped_files {
            let _ = writeln!(out, "{} (skipped: {})", e.path, e.message);
        }
        let mut iteration = None;
        for r in &self.results {
            if let Some(label) = r.iteration_label(&mut iteration) {
                let _ = writeln!(out, "{label}");
            }
            let _ = writeln!(out, "{}", r.headline());
            if let Some(reason) = &r.status_failure {
                let _ = writeln!(out, "   {reason}");
            }
            // A connect failure's hint is already inside its error line.
            if let (Some(hint), None) = (&r.hint, &r.error_line) {
                let _ = writeln!(out, "   hint: {hint}");
            }
            for w in &r.warnings {
                let _ = writeln!(out, "   ! {w}");
            }
            for line in &r.unset_var_lines {
                let _ = writeln!(out, "   ! {line}");
            }
            for a in &r.assertions {
                let _ = writeln!(out, "   {}", a.line());
            }
            for t in &r.tests {
                let _ = writeln!(out, "   {}", t.line());
            }
            if let Some(note) = r.contract.as_ref().and_then(ContractRow::match_note) {
                let _ = writeln!(out, "   contract operation: {note}");
            }
            for line in r
                .contract
                .iter()
                .flat_map(|c| &c.checks)
                .flat_map(ContractCheckRow::lines)
            {
                let _ = writeln!(out, "   {line}");
            }
            for c in &r.console {
                let _ = writeln!(out, "{}", c.lines());
            }
        }
        let s = &self.summary;
        let assertions = self.results.iter().flat_map(|r| &r.assertions);
        let passed = assertions.clone().filter(|a| a.verdict == "pass").count();
        let failed = assertions.filter(|a| a.verdict == "fail").count();
        let _ = writeln!(out, "\n{}", s.requests_line());
        let _ = writeln!(
            out,
            "Assertions: {passed} passed, {failed} failed, {} skipped",
            s.skipped_assertions
        );
        let _ = writeln!(
            out,
            "Tests: {} passed, {} failed, {} skipped",
            s.passed_tests, s.failed_tests, s.skipped_tests
        );
        // A run that checked nothing against a contract says nothing about one.
        if self.results.iter().any(|r| r.contract.is_some()) {
            let _ = writeln!(
                out,
                "Contract: {} passed, {} failed, {} skipped",
                s.contract_passed, s.contract_failed, s.contract_skipped
            );
        }
        out
    }
}

impl Summary {
    /// `Requests: N (P passed (U unverified), F failed, T without tests, E errored, S not
    /// sent)`, leaving out a zero unverified or without-tests part. A request with no check is
    /// counted apart from the passed ones here, though the JSON summary keeps it inside `passed`.
    pub(crate) fn requests_line(&self) -> String {
        let unverified = if self.unverified > 0 {
            format!(" ({} unverified)", self.unverified)
        } else {
            String::new()
        };
        let untested = if self.no_tests > 0 {
            format!(", {} without tests", self.no_tests)
        } else {
            String::new()
        };
        format!(
            "Requests: {} ({} passed{unverified}, {} failed{untested}, {} errored, {} not sent)",
            self.requests,
            self.passed.saturating_sub(self.no_tests),
            self.failed,
            self.errored,
            self.skipped
        )
    }
}

impl ResultRow {
    /// `Iteration N` (one-based) when this result starts a new data row after `previous`,
    /// which it then advances; `None` for a run without a data file or within the same row.
    pub(crate) fn iteration_label(&self, previous: &mut Option<usize>) -> Option<String> {
        let index = self.iteration_index?;
        if *previous == Some(index) {
            return None;
        }
        *previous = Some(index);
        Some(format!("Iteration {}", index + 1))
    }

    /// The line shown for a failure: the hinted connect line when there is one, else `error`.
    pub(crate) fn error_text(&self) -> Option<&str> {
        self.error_line.as_deref().or(self.error.as_deref())
    }

    /// bruno-cli's per-request line: the path without `.yml`, then the status or why none.
    fn headline(&self) -> String {
        let line = self.outcome_line();
        match self.attempts {
            0 | 1 => line,
            n => format!("{line} ({n} attempts)"),
        }
    }

    /// What skipped the request, in the words the text and HTML reports share; `None` when the
    /// row carries no cause.
    pub(crate) fn skip_note(&self) -> Option<&'static str> {
        use crate::SkipCause;
        Some(match self.skipped_by? {
            SkipCause::FirstFailure => "skipped by --bail",
            SkipCause::ScriptStop => "skipped: a script stopped the run",
            SkipCause::ScriptSkip => "skipped by a script",
            SkipCause::Cancelled => "skipped: the run was cancelled",
        })
    }

    fn outcome_line(&self) -> String {
        let path = self.path.strip_suffix(".yml").unwrap_or(&self.path);
        let name = match &self.mcp {
            Some(m) => format!("{path} › {}", m.label()),
            None => path.to_owned(),
        };
        match (self.outcome, self.status, &self.error) {
            (Outcome::Skipped, ..) => match self.skip_note() {
                Some(note) => format!("{name} ({note})"),
                None => format!("{name} (skipped)"),
            },
            (_, _, Some(error)) => {
                format!("{name} ({})", self.error_line.as_ref().unwrap_or(error))
            }
            (_, status, _) => {
                // A status without a reason phrase, such as 599, reads `(599)` with no trailing space.
                let status = match (status, self.status_text.as_deref().unwrap_or("")) {
                    (Some(code), "") => code.to_string(),
                    (Some(code), text) => format!("{code} {text}"),
                    (None, text) => text.to_owned(),
                };
                format!("{name} ({status}) - {} ms", self.duration_ms.unwrap_or(0))
            }
        }
    }
}

impl AssertionRow {
    /// A `✓`, `✕` or `-` mark and the label, with the actual value or skip reason after it.
    fn line(&self) -> String {
        let label = match (&self.description, &self.value) {
            (Some(d), _) => d.clone(),
            (None, Some(v)) => format!("{}: {} {v}", self.expression, self.operator),
            (None, None) => format!("{}: {}", self.expression, self.operator),
        };
        match (self.verdict, &self.actual, &self.detail) {
            ("pass", ..) => format!("✓ {label}"),
            ("fail", actual, detail) => {
                let actual = actual.as_deref().unwrap_or("");
                match detail {
                    Some(d) => format!("✕ {label} (actual {actual}; {d})"),
                    None => format!("✕ {label} (actual {actual})"),
                }
            }
            (_, _, Some(reason)) => format!("- {label} (skipped: {reason})"),
            _ => format!("- {label} (skipped)"),
        }
    }
}

impl TestRow {
    /// A `✓`, `✕` or `-` mark and the name, with the failure message or skip reason after it.
    fn line(&self) -> String {
        match (self.status, &self.message) {
            ("pass", _) => format!("✓ {}", self.name),
            ("fail", Some(m)) => format!("✕ {} ({m})", self.name),
            ("fail", None) => format!("✕ {}", self.name),
            (_, Some(m)) => format!("- {} (skipped: {m})", self.name),
            _ => format!("- {} (skipped)", self.name),
        }
    }
}

impl ContractCheckRow {
    /// `operation`, `status`, `content type`, `required headers` or `body`.
    pub(crate) fn label(&self) -> &'static str {
        match self.kind {
            "content_type" => "content type",
            "headers" => "required headers",
            kind => kind,
        }
    }

    /// Each failure as `<instance_path>: <reason> (<schema_path>)`, without the first part
    /// when the instance path is empty.
    pub(crate) fn failure_lines(&self) -> Vec<String> {
        (self.failures.iter())
            .map(|f| match f.instance_path.as_str() {
                "" => format!("{} ({})", f.reason, f.schema_path),
                at => format!("{at}: {} ({})", f.reason, f.schema_path),
            })
            .collect()
    }

    /// A `✓`, `✕` or `-` mark and the label: one line per failure of a failed check, and the
    /// reason after a skipped one.
    fn lines(&self) -> Vec<String> {
        let label = self.label();
        match (self.verdict, &self.reason) {
            ("pass", _) => vec![format!("✓ contract {label}")],
            ("fail", _) if self.failures.is_empty() => vec![format!("✕ contract {label}")],
            ("fail", _) => (self.failure_lines().iter())
                .map(|f| format!("✕ contract {label}: {f}"))
                .collect(),
            (_, Some(reason)) => vec![format!("- contract {label} (skipped: {reason})")],
            _ => vec![format!("- contract {label} (skipped)")],
        }
    }
}

impl ConsoleRow {
    /// `   [level] text`, each further line of the text indented under the text itself.
    fn lines(&self) -> String {
        let indent = " ".repeat("   [] ".len() + self.level.len());
        let text = self.text.replace('\n', &format!("\n{indent}"));
        format!("   [{}] {text}", self.level)
    }
}

/// A report exercising every outcome, verdict and escaping case the renderers handle.
#[cfg(test)]
pub(crate) fn sample() -> Report {
    fn result(path: &str, name: &str, outcome: Outcome) -> ResultRow {
        ResultRow {
            iteration_index: None,
            path: path.into(),
            name: name.into(),
            outcome,
            skipped_by: None,
            status: None,
            status_failure: None,
            attempts: 1,
            duration_ms: None,
            error: None,
            last_attempt_error: None,
            hint: None,
            error_line: None,
            connect_advice_slot: None,
            last_attempt_advice_slot: None,
            stream_end: None,
            warnings: vec![],
            assertions: vec![],
            post_response_vars: vec![],
            tests: vec![],
            contract: None,
            console: vec![],
            cookies: vec![],
            tls_unverified: false,
            response: None,
            grpc: None,
            mcp: None,
            unset_var_lines: vec![],
            status_text: None,
            unverified: false,
            no_tests: false,
        }
    }
    fn assertion(
        op: &str,
        value: Option<&str>,
        verdict: &'static str,
        detail: Option<&str>,
    ) -> AssertionRow {
        AssertionRow {
            expression: if value.is_some() {
                "res.status".into()
            } else {
                "res.body".into()
            },
            operator: op.into(),
            value: value.map(Into::into),
            verdict,
            actual: (verdict == "fail").then(|| "201".into()),
            detail: detail.map(Into::into),
            description: None,
        }
    }
    fn test(
        phase: &'static str,
        name: &str,
        status: &'static str,
        message: Option<&str>,
    ) -> TestRow {
        TestRow {
            phase,
            name: name.into(),
            status,
            message: message.map(Into::into),
            script_error: false,
        }
    }
    let mut list = result("users/list.yml", "List users", Outcome::Passed);
    list.status = Some(200);
    list.status_text = Some("OK".into());
    list.duration_ms = Some(120);
    list.assertions = vec![
        assertion("eq", Some("200"), "pass", None),
        assertion("isJson", None, "skipped", Some("not supported")),
    ];
    list.tests = vec![
        test("pre-request", "sets token", "pass", None),
        test("post-response", "stores id", "pass", None),
        test("tests", "has users", "pass", None),
    ];
    list.console = vec![ConsoleRow {
        phase: "tests",
        level: "log",
        text: "3 users".into(),
    }];
    list.post_response_vars = vec![VarRow {
        name: "userId".into(),
        result: "set",
        reason: None,
    }];
    let mut create = result("users/create.yml", "Create \"user\"", Outcome::Failed);
    create.status = Some(201);
    create.status_text = Some("Created".into());
    create.duration_ms = Some(1500);
    create.warnings = vec!["header <x> ignored".into()];
    create.assertions = vec![assertion(
        "eq",
        Some("200"),
        "fail",
        Some("expected 201 to equal 200"),
    )];
    create.tests = vec![test(
        "tests",
        "id is set",
        "fail",
        Some("expected 1 to equal 2\nat line 3"),
    )];
    let mut get = result("orders/get.yml", "Get order", Outcome::Errored);
    get.error = Some("undefined variable `host`".into());
    let delete = result("orders/delete.yml", "Delete order", Outcome::Skipped);
    Report::new(
        vec![LoadErrorRow {
            path: "broken.yml".into(),
            message: "bad yaml & <stuff>".into(),
        }],
        vec![list, create, get, delete],
    )
}

#[cfg(test)]
mod hint_tests {
    use super::*;

    #[test]
    fn a_hint_prints_under_the_row_and_serializes_only_when_present() {
        let mut report = sample();
        let errored = report
            .results
            .iter_mut()
            .find(|r| r.error.is_some())
            .unwrap();
        errored.hint = Some("base is defined in environment dev; pass --env dev".into());
        let text = report.to_text();
        assert!(
            text.contains("(undefined variable `host`)\n   hint: base is defined in environment dev; pass --env dev\n"),
            "{text}"
        );
        let json = serde_json::to_value(&report.results).unwrap();
        let hints: Vec<_> = json
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r.get("hint"))
            .collect();
        assert_eq!(
            hints,
            ["base is defined in environment dev; pass --env dev"]
        );
    }

    /// A report whose errored row is a connect failure: the hint is also inside its error line.
    fn connect_failure_report() -> Report {
        let mut report = sample();
        let errored = (report.results.iter_mut())
            .find(|r| r.error.is_some())
            .unwrap();
        errored.hint = Some("Nothing is listening at 127.0.0.1:1. Is the server running?".into());
        errored.error_line = Some(
            "http://127.0.0.1:1/x: Connection refused: Nothing is listening at 127.0.0.1:1. Is the server running? (tcp connect error)"
                .into(),
        );
        report
    }

    #[test]
    fn a_connect_failure_shows_its_hint_once_in_the_text_report() {
        let text = connect_failure_report().to_text();
        let hint = "Nothing is listening at 127.0.0.1:1. Is the server running?";
        assert_eq!(text.matches(hint).count(), 1, "{text}");
        assert!(!text.contains("   hint: Nothing"), "{text}");
    }

    #[test]
    fn a_connect_failure_keeps_its_hint_in_the_json_report() {
        let json = serde_json::to_value(&connect_failure_report().results).unwrap();
        let hints: Vec<_> = (json.as_array().unwrap().iter())
            .filter_map(|r| r.get("hint"))
            .collect();
        assert_eq!(
            hints,
            ["Nothing is listening at 127.0.0.1:1. Is the server running?"]
        );
    }
}

#[cfg(test)]
mod skip_cause_tests {
    use super::*;
    use crate::SkipCause;

    fn with(cause: Option<SkipCause>) -> Report {
        let mut report = sample();
        let skipped = report
            .results
            .iter_mut()
            .find(|r| r.outcome == Outcome::Skipped)
            .unwrap();
        skipped.skipped_by = cause;
        report
    }

    #[test]
    fn each_cause_words_its_own_headline() {
        let cases = [
            (None, "orders/delete (skipped)"),
            (
                Some(SkipCause::FirstFailure),
                "orders/delete (skipped by --bail)",
            ),
            (
                Some(SkipCause::ScriptStop),
                "orders/delete (skipped: a script stopped the run)",
            ),
            (
                Some(SkipCause::ScriptSkip),
                "orders/delete (skipped by a script)",
            ),
            (
                Some(SkipCause::Cancelled),
                "orders/delete (skipped: the run was cancelled)",
            ),
        ];
        for (cause, want) in cases {
            let text = with(cause).to_text();
            assert!(text.contains(want), "{cause:?}: {text}");
        }
    }

    #[test]
    fn the_cause_serializes_as_its_word_and_only_when_present() {
        let cases = [
            (SkipCause::FirstFailure, "bail"),
            (SkipCause::ScriptStop, "script_stop"),
            (SkipCause::ScriptSkip, "script"),
            (SkipCause::Cancelled, "cancel"),
        ];
        for (cause, word) in cases {
            let json = serde_json::to_value(&with(Some(cause)).results).unwrap();
            assert_eq!(json[3]["skipped_by"], word, "{json}");
            assert!(json[0].get("skipped_by").is_none(), "{json}");
        }
        let json = serde_json::to_value(&with(None).results).unwrap();
        assert!(json[3].get("skipped_by").is_none(), "{json}");
    }
}

#[cfg(test)]
mod contract_tests {
    use super::ResultRow;
    use crate::contract::{
        ContractCheck, ContractCheckKind, ContractReport, ContractVerdict, SchemaFailure,
    };

    #[test]
    fn a_hidden_value_in_an_instance_path_is_masked() {
        let path = crate::ItemPath::new("pets.yml").expect("item path");
        let mut result = crate::RequestResult::from_parts(
            path,
            "List",
            crate::Outcome::Failed,
            None,
            Vec::new(),
        )
        .hiding(&["s3cret"]);
        result.contract = Some(ContractReport {
            operation: Some("GET /pets".into()),
            matched_by: Some(crate::contract::MatchedBy::Key),
            checks: vec![ContractCheck {
                kind: ContractCheckKind::Body,
                verdict: ContractVerdict::Fail,
                failures: vec![SchemaFailure {
                    instance_path: "/s3cret/id".into(),
                    schema_path: "/s".into(),
                    reason: "expected integer, found string".into(),
                }],
            }],
        });
        let row = ResultRow::from(&result);
        let contract = row.contract.expect("contract row");
        assert_eq!(
            contract.checks[0].failures[0].instance_path,
            "/[redacted]/id"
        );
        assert_eq!(contract.checks[0].label(), "body");
        assert_eq!(
            contract.checks[0].failure_lines(),
            ["/[redacted]/id: expected integer, found string (/s)"]
        );
    }

    /// The row of a failed body check whose one failure sits at `instance_path`, hiding `hidden`.
    fn failed_at(instance_path: &str, hidden: &[&str]) -> super::ContractCheckRow {
        let path = crate::ItemPath::new("pets.yml").expect("item path");
        let mut result = crate::RequestResult::from_parts(
            path,
            "List",
            crate::Outcome::Failed,
            None,
            Vec::new(),
        )
        .hiding(hidden);
        result.contract = Some(ContractReport {
            operation: None,
            matched_by: None,
            checks: vec![ContractCheck {
                kind: ContractCheckKind::Body,
                verdict: ContractVerdict::Fail,
                failures: vec![SchemaFailure {
                    instance_path: instance_path.into(),
                    schema_path: "/s".into(),
                    reason: "r".into(),
                }],
            }],
        });
        let mut contract = ResultRow::from(&result).contract.expect("contract row");
        contract.checks.remove(0)
    }

    #[test]
    fn a_hidden_value_the_pointer_escapes_is_masked_and_other_segments_are_kept() {
        // Body keys as the validator writes them: `/` as `~1` and `~` as `~0`.
        let mut pointer = String::new();
        for key in ["ab/cd", "keep/this", "x~y", "id"] {
            crate::contract::push_segment(&mut pointer, key);
        }
        assert_eq!(pointer, "/ab~1cd/keep~1this/x~0y/id");
        let row = failed_at(&pointer, &["ab/cd", "x~y"]);
        assert_eq!(
            row.failures[0].instance_path,
            "/[redacted]/keep~1this/[redacted]/id"
        );
    }

    #[test]
    fn a_hidden_value_spanning_two_segments_is_still_masked() {
        let row = failed_at("/ab/cd/id", &["ab/cd"]);
        assert_eq!(row.failures[0].instance_path, "/[redacted]/id");
    }

    #[test]
    fn the_body_itself_keeps_its_empty_pointer() {
        assert_eq!(failed_at("", &["ab/cd"]).failures[0].instance_path, "");
    }

    #[test]
    fn a_failed_check_without_failures_is_one_line() {
        let mut row = failed_at("/id", &[]);
        row.failures.clear();
        assert_eq!(row.lines(), ["✕ contract body"]);
    }
}
