//! Helpers shared by the script integration tests.
#![allow(dead_code)]

use apinata_core::{
    CancelHandle, Collection, ContextOptions, ExecOptions, Executor, ItemPath, ModuleGuard,
    ModuleRecord, RefusalReason, RequestResult, RunError, RunOptions, RunReport, ScriptCapability,
    ScriptFs, ScriptOptions, ScriptPhase, ScriptTrust, VarContext, Verdict, run, script_texts,
    send_one,
};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use wiremock::{Mock, MockServer, ResponseTemplate};

pub const ROOT: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";

pub fn write_tree(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().expect("tempdir");
    for (rel, text) in files {
        let path = dir.path().join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }
    dir
}

/// One `scripts` list item (`kind` is before-request, after-response or tests).
pub fn script(kind: &str, code: &str) -> String {
    let body: String = code.lines().map(|l| format!("        {l}\n")).collect();
    format!("    - type: {kind}\n      code: |-\n{body}")
}

/// A GET request to `url`; `scripts` holds `script` items, `extra` more top-level YAML.
pub fn scripted(name: &str, url: &str, scripts: &str, extra: &str) -> String {
    format!(
        "info:\n  name: {name}\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{url}\"\nruntime:\n  scripts:\n{scripts}{extra}"
    )
}

pub fn folder(scripts: &str) -> String {
    format!("info:\n  name: f\n  type: folder\nrequest:\n  scripts:\n{scripts}")
}

/// `opencollection.yml` with collection scripts and an optional flow.
pub fn root(scripts: &str, flow: Option<&str>) -> String {
    let mut text = format!("{ROOT}request:\n  scripts:\n{scripts}");
    if let Some(flow) = flow {
        text.push_str(&format!(
            "extensions:\n  bruno:\n    scripts:\n      flow: {flow}\n"
        ));
    }
    text
}

pub fn on() -> RunOptions {
    RunOptions::new().scripts(ScriptOptions::new().enabled(true))
}

pub async fn send_full(
    dir: &Path,
    rel: &str,
    opts: RunOptions,
    ctx: ContextOptions,
    exec: ExecOptions,
) -> (RequestResult, VarContext) {
    let c = Collection::open(dir).expect("opens");
    assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());
    let ctx = VarContext::new(&c, ctx).expect("context");
    let exec = Arc::new(Executor::new(exec).expect("client"));
    let request = apinata_core::RequestFile::load(dir.join(rel)).expect("loads");
    let path = ItemPath::new(rel).expect("item path");
    let result = send_one(path, &request, &ctx, &exec, &opts, &CancelHandle::new()).await;
    (result, ctx)
}

pub async fn send(dir: &Path, rel: &str, opts: RunOptions) -> RequestResult {
    send_full(dir, rel, opts, ContextOptions::new(), ExecOptions::new())
        .await
        .0
}

pub async fn run_dir(dir: &Path, opts: RunOptions) -> RunReport {
    let c = Collection::open(dir).expect("opens");
    let plan = c.plan(dir).expect("plan");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let exec = Arc::new(Executor::new(ExecOptions::new()).expect("client"));
    run(plan, ctx, exec, opts, CancelHandle::new(), Box::new(|_| {})).await
}

/// `level:text` per console entry.
pub fn console(result: &RequestResult) -> Vec<String> {
    result
        .console
        .iter()
        .map(|c| format!("{}:{}", c.level.as_str(), c.text))
        .collect()
}

/// `phase name: pass`, `phase name: fail <detail>` or `phase name: skipped <reason>`.
pub fn tests(result: &RequestResult) -> Vec<String> {
    result
        .tests
        .iter()
        .map(|t| {
            let verdict = match &t.verdict {
                Verdict::Pass => "pass".to_owned(),
                Verdict::Fail { detail, .. } => {
                    format!("fail {}", detail.clone().unwrap_or_default())
                }
                Verdict::Skipped { reason, .. } => format!("skipped {reason}"),
                _ => "other".to_owned(),
            };
            format!("{} {}: {verdict}", t.phase.as_str(), t.name)
        })
        .collect()
}

/// Scripts on with a phase time limit of `ms`.
pub fn limited(ms: u64) -> RunOptions {
    RunOptions::new().scripts(
        ScriptOptions::new()
            .enabled(true)
            .timeout(Duration::from_millis(ms)),
    )
}

/// The message of a pre-request script error.
pub fn script_error(result: &RequestResult) -> String {
    match &result.error {
        Some(RunError::Script { message, .. }) => message.clone(),
        other => panic!("expected a script error, got {other:?}"),
    }
}

/// Sends `r.yml` from `col` with `scripts` (`script` items) against a local server, scripts on
/// with `fs` granted, under `ctx`.
pub async fn send_fs_with(
    col: &Path,
    scripts: &str,
    fs: ScriptFs,
    ctx: ContextOptions,
) -> RequestResult {
    let s = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::path("/r"))
        .respond_with(wiremock::ResponseTemplate::new(200))
        .mount(&s)
        .await;
    std::fs::write(col.join("opencollection.yml"), ROOT).expect("root");
    std::fs::write(
        col.join("r.yml"),
        scripted("R", &format!("{}/r", s.uri()), scripts, ""),
    )
    .expect("request");
    let opts = RunOptions::new().scripts(ScriptOptions::new().enabled(true).files(fs));
    send_full(col, "r.yml", opts, ctx, ExecOptions::new())
        .await
        .0
}

pub async fn send_fs(col: &Path, scripts: &str, fs: ScriptFs) -> RequestResult {
    send_fs_with(col, scripts, fs, ContextOptions::new()).await
}

/// A local server answering 200 on `/r`.
pub async fn ok_server() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(wiremock::matchers::path("/r"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    s
}

/// Writes the root file and `r.yml`, a GET of `<server>/r` with `scripts`, into `col`.
pub fn write_request(col: &Path, server: &str, scripts: &str) {
    fs::write(col.join("opencollection.yml"), ROOT).expect("root");
    let text = scripted("R", &format!("{server}/r"), scripts, "");
    fs::write(col.join("r.yml"), text).expect("request");
}

/// The hash of every text a send of `rel` from `col` would evaluate.
pub fn text_hashes(col: &Path, rel: &str) -> BTreeSet<String> {
    let c = Collection::open(col).expect("opens");
    let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
    let req = apinata_core::RequestFile::load(col.join(rel)).expect("loads");
    script_texts(&req, &ctx)
        .into_iter()
        .map(|t| t.hash)
        .collect()
}

/// Scripts on with packages and `fs` as given, granted only to phases whose every segment is
/// in `granted`, modules read through `guard`.
pub fn grant_opts(
    packages: bool,
    fs: ScriptFs,
    granted: BTreeSet<String>,
    guard: &ModuleGuard,
) -> RunOptions {
    RunOptions::new().scripts(
        ScriptOptions::new()
            .enabled(true)
            .packages(packages)
            .files(fs)
            .grants_only(granted, guard.clone()),
    )
}

/// Sends `r.yml` with `scripts` from `col`, packages on, `fs` as given, every text of the
/// request granted, modules read through `guard`.
pub async fn send_granted(
    col: &Path,
    scripts: &str,
    fs: ScriptFs,
    guard: &ModuleGuard,
) -> RequestResult {
    let s = ok_server().await;
    write_request(col, &s.uri(), scripts);
    let granted = text_hashes(col, "r.yml");
    send(col, "r.yml", grant_opts(true, fs, granted, guard)).await
}

/// `known` with `more` merged over it, as a shell persists a run's admitted entries.
pub fn merged(col: &Path, known: &ModuleRecord, more: &ModuleRecord) -> ModuleRecord {
    let mut trust = ScriptTrust::empty(col.join("never-saved.json"));
    trust.record_modules(col, known);
    trust.record_modules(col, more);
    trust.module_record(col)
}

/// `known` with `more` accepted over it, as a person's Run on a listed change writes it.
pub fn accepted(col: &Path, known: &ModuleRecord, more: &ModuleRecord) -> ModuleRecord {
    let mut trust = ScriptTrust::empty(col.join("never-saved.json"));
    trust.record_modules(col, known);
    trust.accept_modules(col, more);
    trust.module_record(col)
}

pub fn refused(result: &RequestResult) -> Vec<(ScriptCapability, ScriptPhase, RefusalReason)> {
    result
        .capability_refusals()
        .iter()
        .map(|r| (r.capability(), r.phase(), r.reason()))
        .collect()
}

/// A tests script line that logs `require(name)` as a string, or the error's message.
pub fn try_require(name: &str) -> String {
    format!(
        "try {{ console.log(String(require({name:?}))); }} catch (e) {{ console.log(e.message); }}"
    )
}
