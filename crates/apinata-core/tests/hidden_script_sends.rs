//! A request a script sends itself is checked for hidden characters too: its URL, its header
//! names and values, and a text body for direction controls. The findings land on the row of
//! the request whose script sent it, and never reach the script.

use crate::script_support::{ROOT, console, on, script, scripted, send_full, write_tree};

use apinata_core::{
    ContextOptions, ExecOptions, HiddenPlace, Outcome, RequestResult, ResolvedRequest, RunOptions,
    Warning,
};
use std::sync::Arc;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A value no warning, error, console line or Debug output may ever hold.
pub const PIN: &str = "PIN-7c2a-SECRET";

/// Sends `r.yml` of `files` with scripts on and `pin` holding [`PIN`].
pub async fn sent_tree(
    files: &[(&str, &str)],
    opts: RunOptions,
    exec: ExecOptions,
) -> RequestResult {
    let mut all = vec![("opencollection.yml", ROOT)];
    all.extend_from_slice(files);
    let dir = write_tree(&all);
    let ctx = ContextOptions::new().sensitive_env_var("pin", PIN);
    let (result, _ctx) = send_full(dir.path(), "r.yml", opts, ctx, exec).await;
    result
}

/// A local server answering 200 on every path.
pub async fn accepting() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    s
}

/// Sends a request to `url` whose script of `kind` is `code`.
async fn sent_with(url: &str, kind: &str, code: &str, opts: RunOptions) -> RequestResult {
    let text = scripted("R", url, &script(kind, code), "");
    sent_tree(&[("r.yml", &text)], opts, ExecOptions::new()).await
}

/// A clean main request to `s` whose before-request script is `code`.
async fn sent(s: &MockServer, code: &str) -> RequestResult {
    sent_with(&format!("{}/r", s.uri()), "before-request", code, on()).await
}

/// Every warning of the row, as each shell prints it.
pub fn lines(result: &RequestResult) -> Vec<String> {
    result.warnings.iter().map(ToString::to_string).collect()
}

/// `text` for a place of a request a script sent.
fn of_send(text: &str) -> String {
    format!("hidden character {text} of a request a script sent")
}

/// Fails when [`PIN`] shows in a warning, the error, a console line or the row's Debug text.
pub fn assert_no_pin(result: &RequestResult) {
    let console: Vec<String> = (result.redacted_console().into_iter())
        .map(|c| c.text)
        .collect();
    let shown = format!("{:?} {console:?}", lines(result));
    assert!(!shown.contains(PIN), "{shown}");
    let debug = format!("{result:?} {:?}", result.warnings);
    assert!(!debug.contains(PIN), "{debug}");
    let error = result.error.as_ref().map(ToString::to_string);
    assert!(!error.unwrap_or_default().contains(PIN));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hidden_character_in_a_script_sends_url_is_reported_on_the_senders_row() {
    let s = accepting().await;
    let code = format!(r#"await bru.sendRequest("{}/a\u200bb");"#, s.uri());
    let result = sent(&s, &code).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(lines(&result), [of_send("U+200B in the URL")]);
    let Warning::HiddenCharacter(finding) = &result.warnings[0] else {
        panic!("{:?}", result.warnings);
    };
    assert_eq!(
        finding.place,
        HiddenPlace::ScriptSend(Box::new(HiddenPlace::Url))
    );
    // Runtime text has no variable to name.
    assert_eq!(finding.variable, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hidden_character_in_a_script_sends_header_value_is_reported() {
    let s = accepting().await;
    let code = format!(
        r#"await bru.sendRequest({{ url: "{}/a", headers: {{ "X-Tok": "a\u200bb\u200b" }} }});"#,
        s.uri()
    );
    let result = sent(&s, &code).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(
        lines(&result),
        [of_send(
            "U+200B and 1 more in the value of header \"X-Tok\""
        )]
    );
    let sent = s.received_requests().await.expect("recorded");
    let script_send = sent.iter().find(|r| r.url.path() == "/a").expect("sent");
    assert_eq!(
        script_send.headers["x-tok"].as_bytes(),
        "a\u{200b}b\u{200b}".as_bytes(),
        "the bytes go out unchanged"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hidden_character_in_a_script_sends_header_name_is_reported_though_the_send_fails() {
    let s = accepting().await;
    let code = format!(
        r#"try {{ await bru.sendRequest({{ url: "{}/a", headers: {{ "X-\u200bTok": "v" }} }}); }} catch (e) {{ console.log("thrown"); }}"#,
        s.uri()
    );
    let result = sent(&s, &code).await;
    assert_eq!(
        lines(&result),
        [of_send("U+200B in the name of header \"X-\u{fffd}Tok\"")]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_direction_control_in_a_script_sends_text_body_is_reported() {
    let s = accepting().await;
    let code = format!(
        r#"const fetch = require("node-fetch");
await bru.sendRequest({{ method: "post", url: "{0}/a", data: {{ amount: "1\u202e00" }} }});
await axios.post("{0}/b", "plain \u2066text");
await fetch("{0}/c", {{ method: "POST", body: "x\u202ey" }});"#,
        s.uri()
    );
    let result = sent(&s, &code).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(
        lines(&result),
        [of_send("U+202E in the body"), of_send("U+2066 in the body")]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_script_sends_body_is_not_warned_about_for_ordinary_text_marks() {
    let s = accepting().await;
    // A joiner, a non-joiner, a direction mark, a byte order mark and a zero-width space,
    // then a direction control sent as bytes, which are never read.
    let code = format!(
        r#"const fetch = require("node-fetch");
await bru.sendRequest({{ method: "post", url: "{0}/a", data: "a\u200db \u200c \u200f \ufeff \u200b" }});
await fetch("{0}/b", {{ method: "POST", body: new Uint8Array([0xe2, 0x80, 0xae]) }});"#,
        s.uri()
    );
    let result = sent(&s, &code).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(lines(&result), [] as [&str; 0]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_clean_script_send_reports_nothing() {
    let s = accepting().await;
    let code = format!(
        r#"await bru.sendRequest({{ method: "post", url: "{}/a?q=1", headers: {{ "X-A": "b" }}, data: {{ a: 1 }} }});"#,
        s.uri()
    );
    let result = sent(&s, &code).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(lines(&result), [] as [&str; 0]);
}

// A script send has no form fields or auth inputs of its own, so neither is decoded.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_form_encoded_body_and_a_hand_built_basic_header_are_not_decoded() {
    let s = accepting().await;
    let code = format!(
        r#"const fetch = require("node-fetch");
await fetch("{0}/form", {{ method: "POST", body: new URLSearchParams({{ note: "a\u200bb\u202ec" }}) }});
const basic = "Basic " + Buffer.from("us\u200ber:p\u202ew").toString("base64");
await bru.sendRequest({{ url: "{0}/basic", headers: {{ Authorization: basic }} }});"#,
        s.uri()
    );
    let result = sent(&s, &code).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(lines(&result), [] as [&str; 0]);
    // A form body written by hand is a text body, checked as one.
    let code = format!(
        r#"const fetch = require("node-fetch");
await fetch("{}/form", {{ method: "POST", headers: {{ "Content-Type": "application/x-www-form-urlencoded" }}, body: "note=a\u200bb&x=1\u202e2" }});"#,
        s.uri()
    );
    let result = sent(&s, &code).await;
    assert_eq!(lines(&result), [of_send("U+202E in the body")]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_same_place_of_two_script_sends_is_listed_once() {
    let s = accepting().await;
    let code = format!(
        r#"await bru.sendRequest("{0}/a\u202eb");
await bru.sendRequest("{0}/a\u202eb");"#,
        s.uri()
    );
    let result = sent(&s, &code).await;
    assert_eq!(lines(&result), [of_send("U+202E in the URL")]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_loop_of_script_sends_stays_within_the_limit_and_counts_the_rest() {
    let s = accepting().await;
    // Each round repeats the places of the round before, which must not count twice.
    let code = format!(
        r#"for (let round = 0; round < 3; round++) {{
  for (let i = 0; i < 20; i++) {{
    await bru.sendRequest({{ url: "{}/a", headers: {{ ["X-" + i]: "v\u200b" }} }});
  }}
}}"#,
        s.uri()
    );
    let result = sent(&s, &code).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    let shown = lines(&result);
    assert_eq!(shown.len(), 9, "{shown:?}");
    assert_eq!(shown[0], of_send("U+200B in the value of header \"X-0\""));
    assert_eq!(shown[7], of_send("U+200B in the value of header \"X-7\""));
    assert_eq!(
        shown[8],
        "hidden characters in 12 more places are not listed"
    );
}

/// A GET to `url` with `headers` rows and `scripts` items.
fn with_headers(url: &str, headers: &str, scripts: &str) -> String {
    format!(
        "info:\n  name: R\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{url}\"\n  headers:\n{headers}runtime:\n  scripts:\n{scripts}"
    )
}

/// `count` header rows `X-0`, `X-1` and so on, each value ending in a zero-width space.
pub fn marked_headers(count: usize) -> String {
    (0..count)
        .map(|i| format!("    - name: X-{i}\n      value: \"a\u{200b}\"\n"))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn script_sends_share_the_limit_with_their_request_and_come_after_it() {
    let s = accepting().await;
    // The main request holds three places; scripts before and after it add ten more.
    let send = format!(
        r#"for (let i = 0; i < 5; i++) {{
  await bru.sendRequest({{ url: "{}/a", headers: {{ ["X-" + PHASE + i]: "v\u200b" }} }});
}}"#,
        s.uri()
    );
    let scripts = script("before-request", &format!("const PHASE = \"pre\";\n{send}"))
        + &script(
            "after-response",
            &format!("const PHASE = \"post\";\n{send}"),
        );
    let url = format!("{}/r\u{200b}", s.uri());
    let text = with_headers(&url, &marked_headers(2), &scripts);
    let result = sent_tree(&[("r.yml", &text)], on(), ExecOptions::new()).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    let of_script = |name: &str| of_send(&format!("U+200B in the value of header \"{name}\""));
    assert_eq!(
        lines(&result),
        [
            "hidden character U+200B in the URL".to_owned(),
            "hidden character U+200B in the value of header \"X-0\"".to_owned(),
            "hidden character U+200B in the value of header \"X-1\"".to_owned(),
            of_script("X-pre0"),
            of_script("X-pre1"),
            of_script("X-pre2"),
            of_script("X-pre3"),
            of_script("X-pre4"),
            "hidden characters in 5 more places are not listed".to_owned(),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_over_the_limit_counts_its_script_sends_in_the_one_closing_line() {
    let s = accepting().await;
    let code = format!(
        r#"await bru.sendRequest("{0}/a\u200b");
await bru.sendRequest({{ url: "{0}/a", headers: {{ "X-S": "v\u200b" }} }});"#,
        s.uri()
    );
    let text = with_headers(
        &format!("{}/r", s.uri()),
        &marked_headers(10),
        &script("before-request", &code),
    );
    let result = sent_tree(&[("r.yml", &text)], on(), ExecOptions::new()).await;
    let shown = lines(&result);
    assert_eq!(shown.len(), 9, "{shown:?}");
    assert!(
        shown[..8].iter().all(|l| !l.contains("script")),
        "{shown:?}"
    );
    assert_eq!(
        shown[8],
        "hidden characters in 4 more places are not listed"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_script_built_header_name_that_holds_a_secret_is_not_named() {
    let s = accepting().await;
    // One name holds the secret as read; the other spells it before the script reads it.
    let code = format!(
        r#"const late = "X-" + "{PIN}";
await bru.sendRequest({{ url: "{0}/b", headers: {{ [late]: "a\u200bb\u200b" }} }});
await bru.sendRequest({{ url: "{0}/a", headers: {{ ["X-" + bru.getEnvVar("pin")]: "a\u200bb", "X-Plain": bru.getEnvVar("pin") + "\u200b" }} }});"#,
        s.uri()
    );
    let result = sent(&s, &code).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(
        lines(&result),
        [
            of_send("U+200B and 1 more in the value of a header whose name holds a secret"),
            of_send("U+200B in the value of a header whose name holds a secret"),
            of_send("U+200B in the value of header \"X-Plain\""),
        ]
    );
    assert_no_pin(&result);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_in_a_script_sends_url_or_body_never_shows_in_a_warning() {
    let s = accepting().await;
    // The secret travels through a runtime variable too, and through a URL that cannot parse.
    let code = format!(
        r#"const pin = bru.getEnvVar("pin");
bru.setVar("copy", pin);
await bru.sendRequest({{ method: "post", url: "{0}/a\u200b?k=" + pin, headers: {{ "X-K": bru.getVar("copy") + "\u200b" }}, data: pin + "\u202e" }});
try {{ await bru.sendRequest("http://[" + pin + "\u200b/x"); }} catch (e) {{ console.log(e.message); }}"#,
        s.uri()
    );
    let result = sent(&s, &code).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(
        lines(&result),
        [
            of_send("U+200B in the URL"),
            of_send("U+202E in the body"),
            of_send("U+200B in the value of header \"X-K\""),
        ]
    );
    assert_no_pin(&result);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_script_send_that_fails_still_reports() {
    let s = accepting().await;
    // Refused by the run's guard, refused as unparseable, and refused by a closed port.
    let code = format!(
        r#"const tries = [
  {{ url: "{}/blocked", headers: {{ "X-Guard": "v\u200b" }} }},
  {{ url: "http://[bad\u200b\u200b/x" }},
  {{ url: "http://127.0.0.1:1/x", headers: {{ "X-Closed": "v\u200b" }} }},
];
for (const config of tries) {{
  try {{ await bru.sendRequest(config); console.log("sent"); }} catch (e) {{ console.log("failed"); }}
}}"#,
        s.uri()
    );
    let guard = Arc::new(|r: &ResolvedRequest| {
        r.url()
            .contains("/blocked")
            .then(|| "refused by test".to_owned())
    });
    let url = format!("{}/r", s.uri());
    let result = sent_with(&url, "before-request", &code, on().guard(guard)).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(console(&result), ["log:failed", "log:failed", "log:failed"]);
    assert_eq!(
        lines(&result),
        [
            of_send("U+200B in the value of header \"X-Guard\""),
            of_send("U+200B and 1 more in the URL"),
            of_send("U+200B in the value of header \"X-Closed\""),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_script_send_from_a_request_that_then_fails_still_reports() {
    let s = accepting().await;
    let code = format!(
        r#"await bru.sendRequest("{}/a\u200b");
throw new Error("stop here");"#,
        s.uri()
    );
    let result = sent(&s, &code).await;
    assert_eq!(result.outcome, Outcome::Errored);
    assert_eq!(lines(&result), [of_send("U+200B in the URL")]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tests_script_send_is_reported_too() {
    let s = accepting().await;
    let code = format!(r#"await axios.get("{}/a\u200b");"#, s.uri());
    let url = format!("{}/r", s.uri());
    let result = sent_with(&url, "tests", &code, on()).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(lines(&result), [of_send("U+200B in the URL")]);
}

// The findings stay on the host: nothing a script holds, catches or prints carries them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_script_never_receives_a_warning() {
    let s = accepting().await;
    let code = format!(
        r#"const fetch = require("node-fetch");
const seen = [];
const r = await bru.sendRequest({{ url: "{0}/a\u200b", headers: {{ "X-T": "v\u200b" }} }});
seen.push(JSON.stringify(r), Object.keys(r).sort().join());
const a = await axios.get("{0}/a\u200b");
seen.push(Object.keys(a).sort().join());
const f = await fetch("{0}/a\u200b");
seen.push(await f.text(), String(f.status));
try {{ await bru.sendRequest({{ url: "http://[bad\u200b/x" }}); }} catch (e) {{ seen.push(e.message, String(e.stack), JSON.stringify(e)); }}
try {{ await bru.sendRequest({{ url: "http://127.0.0.1:1/x\u200b" }}); }} catch (e) {{ seen.push(e.message, JSON.stringify(e)); }}
const all = seen.join("\n");
console.log(/hidden|U\+200B|script sent/i.test(all) ? "LEAK " + all : "nothing");
console.log(Object.keys(r).sort().join());"#,
        s.uri()
    );
    let result = sent(&s, &code).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(
        console(&result),
        ["log:nothing", "log:data,headers,status,statusText"]
    );
    assert_eq!(lines(&result).len(), 2, "{:?}", lines(&result));
}

// A script cannot drop a finding once made, and its own text is never taken for a warning.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_script_can_neither_suppress_nor_forge_a_warning() {
    let s = accepting().await;
    let code = format!(
        r#"const p = bru.sendRequest("{0}/a\u200b").catch(() => {{}});
for (const name of ["__send", "__hidden", "__warnings"]) {{ try {{ delete globalThis[name]; }} catch (e) {{}} }}
try {{ bru.sendRequest = () => ({{ status: 200 }}); }} catch (e) {{}}
await p;
console.warn("hidden character U+202E in the URL");
bru.setVar("warnings", "hidden character U+202E in the body");"#,
        s.uri()
    );
    let result = sent(&s, &code).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(lines(&result), [of_send("U+200B in the URL")]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_long_script_built_header_name_is_cut_in_its_warning() {
    let s = accepting().await;
    let code = format!(
        r#"await bru.sendRequest({{ url: "{}/a", headers: {{ ["X-" + "n".repeat(100)]: "v\u200b" }} }});"#,
        s.uri()
    );
    let result = sent(&s, &code).await;
    let label = format!("X-{}\u{2026}", "n".repeat(61));
    assert_eq!(
        lines(&result),
        [of_send(&format!(
            "U+200B in the value of header \"{label}\""
        ))]
    );
}

// The resolved URL is not a value the script read through `bru`, yet it holds the secret.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_label_built_from_the_resolved_url_never_shows_a_substituted_secret() {
    let s = accepting().await;
    let code = format!(
        r#"const key = new URL(res.getUrl()).searchParams.get("key");
await bru.sendRequest({{ url: "{}/a", headers: {{ ["X-" + key]: "v\u200b" }} }});"#,
        s.uri()
    );
    let url = format!("{}/r?key={{{{pin}}}}", s.uri());
    let result = sent_with(&url, "after-response", &code, on()).await;
    assert_eq!(
        result.outcome,
        Outcome::Passed,
        "{:?}",
        result.error.as_ref().map(ToString::to_string)
    );
    assert_eq!(
        lines(&result),
        [of_send(
            "U+200B in the value of a header whose name holds a secret"
        )]
    );
    assert_no_pin(&result);
}

// A label is one quoted line, so its text cannot pass for a second warning.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_script_built_label_cannot_end_its_line_or_its_quotes() {
    let s = accepting().await;
    let code = format!(
        r#"const name = 'X"\nhidden character U+202E in the URL\r\t\\';
await bru.sendRequest({{ url: "{}/a", headers: {{ [name]: "v\u200b" }} }}).catch(() => {{}});"#,
        s.uri()
    );
    let result = sent(&s, &code).await;
    assert_eq!(
        lines(&result),
        [of_send(
            "U+200B in the value of header \"X\\\"\u{fffd}hidden character U+202E in the URL\u{fffd}\u{fffd}\\\\\""
        )]
    );
}
