//! `bru.grpc`: a gRPC call's request templates and, once the call ends, its response, served to
//! the call's hooks through a host dispatch function wrapped by `grpc_call.js`.

use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rquickjs::Function;
use serde_json::{Value, json};

use super::ScriptPhase;
use super::engine::Installer;
use super::host::HostState;
use crate::GrpcMethodType;
use crate::context::VarContext;
use crate::error::ResolveError;
use crate::grpc::target::is_reserved;
use crate::request::RequestFile;
use crate::resolve::{PreparedRequest, prepare_unchecked};

const GRPC_CALL_JS: &str = include_str!("grpc_call.js");

/// One message of a call with the time it went or came.
pub(crate) struct GrpcMessageAt {
    pub(crate) data: Value,
    pub(crate) at: SystemTime,
}

/// How a call ended: what crossed the wire, the status and the server's metadata.
pub(crate) struct GrpcCallEnd {
    pub(crate) sent: Vec<GrpcMessageAt>,
    pub(crate) received: Vec<GrpcMessageAt>,
    pub(crate) status: i32,
    pub(crate) message: String,
    pub(crate) metadata: Vec<(String, String)>,
    pub(crate) trailers: Vec<(String, String)>,
    pub(crate) duration: Duration,
}

/// A gRPC call's script state: the item, its merged metadata templates before-call-start may
/// edit, then how the call ended.
pub(crate) struct GrpcCall {
    request: RequestFile,
    /// The item prepared as the call sends it: inherited metadata merged and header auth
    /// placed, still templates. `None` when it cannot be prepared, so the send fails as before.
    prepared: Mutex<Option<PreparedRequest>>,
    method_type: Mutex<Option<GrpcMethodType>>,
    auth_mode: String,
    end: OnceLock<GrpcCallEnd>,
}

impl GrpcCall {
    pub(crate) fn new(request: &RequestFile, ctx: &VarContext) -> GrpcCall {
        // The public `prepare` refuses session kinds, so the call is prepared by the unchecked one.
        let prepared = prepare_unchecked(request, ctx).ok();
        let auth_mode = prepared
            .as_ref()
            .map_or("none", |p| p.auth_mode())
            .to_owned();
        GrpcCall {
            request: request.clone(),
            prepared: Mutex::new(prepared),
            method_type: Mutex::new(request.grpc_method_type()),
            auth_mode,
            end: OnceLock::new(),
        }
    }

    /// The prepared call as before-call-start left it, its metadata the merged templates to
    /// send; `None` when the item could not be prepared.
    pub(crate) fn edited(&self) -> Option<PreparedRequest> {
        lock(&self.prepared).clone()
    }

    /// The method's shape once the schema is known.
    pub(crate) fn set_method_type(&self, kind: GrpcMethodType) {
        *lock(&self.method_type) = Some(kind);
    }

    /// Records how the call ended; a second call is ignored.
    pub(crate) fn finish(&self, end: GrpcCallEnd) {
        let _ = self.end.set(end);
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The request as scripts see it, read afresh on every call so writes show at once.
fn request_view(call: &GrpcCall) -> Value {
    let req = &call.request;
    let metadata: Vec<Value> = (lock(&call.prepared).iter())
        .flat_map(|p| p.headers())
        .map(|(key, value)| json!({ "key": key, "value": value }))
        .collect();
    let sent = call
        .end
        .get()
        .map(|e| messages(&e.sent))
        .unwrap_or_default();
    json!({
        "url": req.url(), "method": req.grpc_method(),
        "methodType": (*lock(&call.method_type)).map(GrpcMethodType::as_str),
        "name": req.name(), "protoPath": req.grpc_proto_path(), "authMode": call.auth_mode,
        "metadata": metadata, "messages": sent,
    })
}

/// The response once the call ended; `None` before.
fn response_view(call: &GrpcCall) -> Option<Value> {
    let end = call.end.get()?;
    let pairs = |list: &[(String, String)]| -> Vec<Value> {
        list.iter()
            .map(|(k, v)| json!({ "key": k, "value": v }))
            .collect()
    };
    Some(json!({
        "statusCode": end.status, "statusText": end.message,
        "messages": messages(&end.received),
        "metadata": pairs(&end.metadata), "trailers": pairs(&end.trailers),
        "duration": u64::try_from(end.duration.as_millis()).unwrap_or(u64::MAX),
    }))
}

/// Messages as `{data, timestamp}`, the timestamp in epoch milliseconds.
fn messages(list: &[GrpcMessageAt]) -> Vec<Value> {
    let ms = |at: SystemTime| {
        at.duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
    };
    list.iter()
        .map(|m| json!({ "data": m.data, "timestamp": ms(m.at) }))
        .collect()
}

/// Installs `bru.grpc` and the gRPC `bru.runRequest` for `phase`.
pub(crate) fn installer(state: Arc<HostState>, phase: ScriptPhase) -> Installer {
    Box::new(move |ctx| {
        let host = move |op: String, args: String| dispatch(&state, phase, &op, &args);
        ctx.globals()
            .set("__grpc", Function::new(ctx.clone(), host)?)?;
        ctx.eval::<(), _>(GRPC_CALL_JS)
    })
}

/// The error a metadata write named `method` throws once the call has been sent.
fn late_write(method: &str) -> String {
    format!(
        "metadata.{method}() is not available once the call has been sent; change metadata in the before-call-start hook"
    )
}

/// Applies one metadata write to the call's merged templates: `upsert` and `remove` take a
/// key matched case-insensitively, the first `upsert` match taking the new name and value in
/// place; `clear` drops every entry. An empty key changes nothing.
fn write_metadata(call: &GrpcCall, op: &str, key: Option<&str>, value: &str) -> Result<(), String> {
    let mut prepared = lock(&call.prepared);
    // An unprepared call fails before it is sent, so there is nothing to edit.
    let Some(prepared) = prepared.as_mut() else {
        return Ok(());
    };
    let key = key.filter(|k| !k.is_empty());
    if key.is_some_and(|k| k.contains(['\r', '\n'])) {
        return Err("a metadata name cannot hold a line break".to_owned());
    }
    // A name the transport owns would be dropped or refused at the send, so the hook hears now.
    if let ("upsert", Some(key)) = (op, key) {
        let name = key.to_ascii_lowercase();
        if is_reserved(&name) {
            return Err(ResolveError::GrpcReservedMetadata { name }.to_string());
        }
    }
    match (op, key) {
        ("upsert", Some(key)) => prepared.upsert_header(key, value),
        ("remove", Some(key)) => prepared.remove_header(key),
        ("clear", _) => prepared.set_headers(Vec::new()),
        _ => {}
    }
    Ok(())
}

/// Answers `{"v": value}`, `{}` for undefined, `{"e": message}` to throw, `{"u": member}`
/// for unsupported, as `req_res.rs` does. A write's first argument names the method the
/// script called, for the error it throws outside before-call-start.
fn dispatch(state: &HostState, phase: ScriptPhase, op: &str, args: &str) -> String {
    let args: Vec<Value> = match serde_json::from_str(args) {
        Ok(args) => args,
        Err(e) => return json!({ "e": format!("invalid arguments for {op}: {e}") }).to_string(),
    };
    let text = |i: usize| args.get(i).and_then(Value::as_str);
    let Some(call) = state.grpc() else {
        return json!({ "u": "bru.grpc" }).to_string();
    };
    let answer = match op {
        "request" => json!({ "v": request_view(call) }),
        "response" if phase == ScriptPhase::BeforeCallStart => json!({}),
        "response" => response_view(call).map_or_else(|| json!({}), |v| json!({ "v": v })),
        "upsert" | "remove" | "clear" if phase != ScriptPhase::BeforeCallStart => {
            json!({ "e": late_write(text(0).unwrap_or(op)) })
        }
        "upsert" | "remove" | "clear" => {
            match write_metadata(call, op, text(1), text(2).unwrap_or_default()) {
                Ok(()) => json!({}),
                Err(e) => json!({ "e": e }),
            }
        }
        _ => json!({ "u": format!("bru.grpc.{op}") }),
    };
    answer.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::Nesting;
    use crate::script::host::{Exchange, HostState};
    use crate::script::{ExecutionMode, PhaseEnd, Record, ScriptFs, ScriptOptions};
    use crate::{
        CancelHandle, Collection, ContextOptions, ExecOptions, Executor, RunOptions, Verdict,
    };
    use serde_json::json;
    use std::time::UNIX_EPOCH;

    const ROOT: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";

    const META: &str = "  metadata:\n    - name: x-a\n      value: \"{{va}}\"\n    - name: x-off\n      value: \"off\"\n      disabled: true\n";

    fn item(scripts: &[(&str, &str)]) -> String {
        item_with(META, scripts)
    }

    /// A gRPC item whose `grpc:` block ends with `under`, running `scripts`.
    fn item_with(under: &str, scripts: &[(&str, &str)]) -> String {
        let mut out = format!(
            "info:\n  name: g\n  type: grpc\n  seq: 1\ngrpc:\n  url: \"grpc://{{{{host}}}}:1\"\n  method: /echo.Echo/Unary\n  methodType: unary\n  protoFilePath: echo.proto\n{under}runtime:\n  scripts:\n"
        );
        for (kind, code) in scripts {
            out.push_str(&format!("    - type: {kind}\n      code: |-\n"));
            for line in code.lines() {
                out.push_str(&format!("        {line}\n"));
            }
        }
        out
    }

    pub(super) struct Fx {
        dir: tempfile::TempDir,
        pub(super) state: Arc<HostState>,
    }

    pub(super) fn fx(scripts: &[(&str, &str)]) -> Fx {
        fx_with(scripts, ContextOptions::new())
    }

    /// As [`fx`], with the context built from `options`.
    pub(super) fn fx_with(scripts: &[(&str, &str)], options: ContextOptions) -> Fx {
        let files = [
            ("opencollection.yml", ROOT.to_owned()),
            ("g.yml", item(scripts)),
        ];
        fx_tree(&files, "g.yml", options)
    }

    /// A collection of `files` whose item at `path` is the call.
    fn fx_tree(files: &[(&str, String)], path: &str, options: ContextOptions) -> Fx {
        let dir = tempfile::TempDir::new().expect("tempdir");
        for (name, text) in files {
            let at = dir.path().join(name);
            std::fs::create_dir_all(at.parent().expect("parent")).expect("mkdir");
            std::fs::write(at, text).expect("write");
        }
        let c = Collection::open(dir.path()).expect("opens");
        assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());
        let ctx = VarContext::new(&c, options).expect("context");
        let req = RequestFile::load(dir.path().join(path)).expect("loads");
        let exec = Arc::new(Executor::new(ExecOptions::new()).expect("client"));
        let nesting = Nesting::top(&RunOptions::new());
        let exchange = Exchange::grpc(&req, &ctx);
        let state = HostState::new(
            &ctx,
            &req,
            exchange,
            ExecutionMode::Runner,
            exec,
            None,
            CancelHandle::new(),
            nesting,
        );
        Fx {
            dir,
            state: Arc::new(state),
        }
    }

    /// Runs `phase` and returns whether it ran to the end, and each entry as `name verdict`.
    pub(super) async fn run(fx: &Fx, phase: ScriptPhase) -> (bool, Vec<String>) {
        run_with(fx, phase, &ScriptOptions::new().enabled(true)).await
    }

    /// As [`run`], under `opts`.
    pub(super) async fn run_with(
        fx: &Fx,
        phase: ScriptPhase,
        opts: &ScriptOptions,
    ) -> (bool, Vec<String>) {
        let mut record = Record::default();
        let end = record
            .run(&fx.state, phase, opts, &CancelHandle::new())
            .await;
        let verdicts = (record.tests.iter())
            .map(|t| match &t.verdict {
                Verdict::Pass => format!("{} pass", t.name),
                Verdict::Fail { detail, .. } => {
                    format!("{} fail {}", t.name, detail.clone().unwrap_or_default())
                }
                Verdict::Skipped { reason, .. } => format!("{} skipped {reason}", t.name),
            })
            .collect();
        (matches!(end, PhaseEnd::Ran), verdicts)
    }

    /// A context in which the fixture's call target resolves.
    fn resolvable() -> ContextOptions {
        (ContextOptions::new().env_var("va", "a")).env_var("host", "127.0.0.1")
    }

    pub(super) fn finish(fx: &Fx) {
        fx.state.grpc().expect("grpc").finish(end(5));
    }

    /// A call that sent and got one `hi` and ended with `status`.
    fn end(status: i32) -> GrpcCallEnd {
        let at = |ms: u64| UNIX_EPOCH + Duration::from_millis(ms);
        GrpcCallEnd {
            sent: vec![GrpcMessageAt {
                data: json!({"text": "hi"}),
                at: at(1_000),
            }],
            received: vec![GrpcMessageAt {
                data: json!({"text": "hi"}),
                at: at(1_005),
            }],
            status,
            message: "no such thing".to_owned(),
            metadata: vec![("x-head".to_owned(), "h".to_owned())],
            trailers: vec![("x-why".to_owned(), "gone".to_owned())],
            duration: Duration::from_millis(7),
        }
    }

    pub(super) fn passes(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| format!("{n} pass")).collect()
    }

    const START_VIEW: &str = "const q = bru.grpc.request;
test('url', () => expect(q.url).to.equal('grpc://{{host}}:1'));
test('method', () => expect(q.method).to.equal('/echo.Echo/Unary'));
test('type', () => expect(q.methodType).to.equal('unary'));
test('name', () => expect(q.name).to.equal('g'));
test('proto', () => expect(q.protoPath).to.equal('echo.proto'));
test('auth', () => expect(q.authMode).to.equal('none'));
test('meta', () => expect(q.metadata.get('X-A')).to.equal('{{va}}'));
test('off', () => expect(q.metadata.has('x-off')).to.equal(false));
test('sent', () => expect(q.messages.count()).to.equal(0));
test('no res', () => expect(bru.grpc.response).to.equal(undefined));
test('no req', () => expect(typeof req).to.equal('undefined'));";

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn before_call_start_sees_the_templates_and_no_response() {
        let fx = fx(&[("grpc:before-call-start", START_VIEW)]);
        let (ran, verdicts) = run(&fx, ScriptPhase::BeforeCallStart).await;
        assert!(ran, "{verdicts:?}");
        let names = [
            "url", "method", "type", "name", "proto", "auth", "meta", "off", "sent", "no res",
            "no req",
        ];
        assert_eq!(verdicts, passes(&names));
    }

    const LIST: &str = "const m = bru.grpc.request.metadata;
test('one', () => expect(m.one('X-A')).to.deep.equal({ key: 'x-a', value: '{{va}}' }));
test('has', () => expect(m.has('x-a', '{{va}}') && !m.has('x-a', 'no')).to.equal(true));
test('find', () => expect(m.find((e) => e.key === 'x-a').value).to.equal('{{va}}'));
test('filter', () => expect(m.filter(() => true).length).to.equal(1));
test('map', () => expect(m.map((e) => e.key)).to.deep.equal(['x-a']));
test('this', () => expect(m.map(function () { return this.k; }, { k: 1 })).to.deep.equal([1]));
test('reduce', () => expect(m.reduce((n) => n + 1, 0)).to.equal(1));
let seen = 0;
m.each(() => { seen += 1; });
test('each', () => expect(seen).to.equal(1));
test('string', () => expect(m.toString()).to.equal('x-a: {{va}}'));";

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn metadata_lists_read_as_in_bruno() {
        let fx = fx(&[("grpc:before-call-start", LIST)]);
        let names = [
            "one", "has", "find", "filter", "map", "this", "reduce", "each", "string",
        ];
        assert_eq!(
            run(&fx, ScriptPhase::BeforeCallStart).await.1,
            passes(&names)
        );
    }

    const END_VIEW: &str = "const r = bru.grpc.response;
test('status', () => expect(r.statusCode).to.equal(5));
test('text', () => expect(r.statusText).to.equal('no such thing'));
test('got', () => expect(r.messages.get(0).data.text).to.equal('hi'));
test('at', () => expect(r.messages.get().timestamp).to.equal(1005));
test('head', () => expect(r.metadata.get('x-head')).to.equal('h'));
test('trailer', () => expect(r.trailers.get('X-Why')).to.equal('gone'));
test('took', () => expect(r.duration).to.equal(7));
test('sent', () => expect(bru.grpc.request.messages.all()).to.deep.equal([{ data: { text: 'hi' }, timestamp: 1000 }]));
test('json', () => expect(JSON.stringify(r.messages)).to.equal('[{\"data\":{\"text\":\"hi\"},\"timestamp\":1005}]'));
r.messages.get(0).data.text = 'edited';
test('copies', () => expect(r.messages.get(0).data.text).to.equal('hi'));";

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn after_call_end_reads_the_call() {
        let fx = fx(&[("grpc:after-call-end", END_VIEW)]);
        finish(&fx);
        let (ran, verdicts) = run(&fx, ScriptPhase::AfterCallEnd).await;
        assert!(ran, "{verdicts:?}");
        let names = [
            "status", "text", "got", "at", "head", "trailer", "took", "sent", "json", "copies",
        ];
        assert_eq!(verdicts, passes(&names));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_tests_entry_sees_the_response_too() {
        let code = "test('t', () => expect(bru.grpc.response.statusCode).to.equal(5));";
        let fx = fx(&[("tests", code)]);
        finish(&fx);
        assert_eq!(run(&fx, ScriptPhase::Tests).await.1, passes(&["t"]));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_http_state_api_is_skipped_in_after_call_end() {
        let fx = fx(&[("grpc:after-call-end", "bru.cookies.get('a');")]);
        finish(&fx);
        let (ran, verdicts) = run(&fx, ScriptPhase::AfterCallEnd).await;
        assert!(ran);
        assert_eq!(
            verdicts,
            ["After-call-end hook skipped bru.cookies is not supported in gRPC scripts"]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn run_request_rejects_on_a_grpc_send() {
        let code = "try { await bru.runRequest('h.yml'); } catch (e) {
  test('rr', () => expect(e.message).to.equal('bru.runRequest is not supported in gRPC scripts'));
}";
        let fx = fx(&[("grpc:after-call-end", code)]);
        finish(&fx);
        assert_eq!(run(&fx, ScriptPhase::AfterCallEnd).await.1, passes(&["rr"]));
    }

    const JAR: &str = "const jar = bru.cookies.jar();
await jar.setCookie('http://example.com/', 'a', '1');
const got = await jar.getCookie('http://example.com/', 'a');
test('jar', () => expect(got.value).to.equal('1'));
await jar.clear();
const left = await jar.getCookies('http://example.com/');
test('cleared', () => expect(left).to.deep.equal([]));";

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_explicit_url_jar_works_on_a_grpc_send() {
        let fx = fx(&[("grpc:before-call-start", JAR)]);
        let (ran, verdicts) = run(&fx, ScriptPhase::BeforeCallStart).await;
        assert!(ran, "{verdicts:?}");
        assert_eq!(verdicts, passes(&["jar", "cleared"]));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_request_url_cookie_write_is_unsupported_on_a_grpc_send() {
        let code = "await bru.cookies.add({ key: 'a', value: '1' });";
        let fx = fx(&[("grpc:after-call-end", code)]);
        finish(&fx);
        let (ran, verdicts) = run(&fx, ScriptPhase::AfterCallEnd).await;
        assert!(ran);
        assert_eq!(
            verdicts,
            ["After-call-end hook skipped bru.cookies is not supported in gRPC scripts"]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fs_reads_and_writes_in_the_collection_on_a_grpc_send() {
        let code = "const fs = require('fs');
const text = fs.readFileSync('data.txt', 'utf8');
test('read', () => expect(text).to.equal('d'));
fs.writeFileSync('out/w.txt', 'ok');
let said = '';
try { fs.writeFileSync('out/s.txt', 'x s3cr3t-value'); } catch (e) { said = e.message; }
test('secret', () => expect(said).to.contain('refused'));";
        // The call target must resolve, since its hidden values join the secret set.
        let options = resolvable().sensitive_env_var("pw", "s3cr3t-value");
        let fx = fx_with(&[("grpc:before-call-start", code)], options);
        std::fs::write(fx.dir.path().join("data.txt"), "d").expect("write");
        std::fs::create_dir(fx.dir.path().join("out")).expect("mkdir");
        let opts = (ScriptOptions::new().enabled(true)).files(ScriptFs::ReadWrite("out".into()));
        let (ran, verdicts) = run_with(&fx, ScriptPhase::BeforeCallStart, &opts).await;
        assert!(ran, "{verdicts:?}");
        assert_eq!(verdicts, passes(&["read", "secret"]));
        let written = std::fs::read_to_string(fx.dir.path().join("out/w.txt")).expect("read");
        assert_eq!(written, "ok");
        assert!(!fx.dir.path().join("out/s.txt").exists());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fs_refuses_a_literal_auth_value_the_hook_read() {
        let code = "const token = bru.grpc.request.metadata.get('authorization');
let said = '';
try { require('fs').writeFileSync('out/t.txt', token); } catch (e) { said = e.message; }
test('refused', () => expect(said).to.contain('holds a secret value'));";
        let under = format!("{META}  auth:\n    type: bearer\n    token: Lit3ral-grpc-token-77\n");
        let files = [
            ("opencollection.yml", ROOT.to_owned()),
            (
                "g.yml",
                item_with(&under, &[("grpc:before-call-start", code)]),
            ),
        ];
        let fx = fx_tree(&files, "g.yml", resolvable());
        std::fs::create_dir(fx.dir.path().join("out")).expect("mkdir");
        let opts = (ScriptOptions::new().enabled(true)).files(ScriptFs::ReadWrite("out".into()));
        let (ran, verdicts) = run_with(&fx, ScriptPhase::BeforeCallStart, &opts).await;
        assert!(ran, "{verdicts:?}");
        assert_eq!(verdicts, passes(&["refused"]));
        assert!(!fx.dir.path().join("out/t.txt").exists());
    }

    /// The merged metadata templates the call will send, as the hooks left them.
    fn metadata(fx: &Fx) -> Vec<(String, String)> {
        let edited = fx.state.grpc().expect("grpc").edited();
        edited.expect("prepared").headers().to_vec()
    }

    fn rows(want: &[(&str, &str)]) -> Vec<(String, String)> {
        (want.iter())
            .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn before_call_start_edits_metadata_in_place() {
        let code = "const m = bru.grpc.request.metadata;
m.upsert('x-new', 'n1');
m.upsert('X-A', 'a2');
m.add({ key: 'x-b', value: 'b1' });
m.remove('x-b');
m.upsert('', 'ignored');
m.upsert('x-num', 7);
test('live', () => expect(m.get('x-a')).to.equal('a2'));";
        let fx = fx(&[("grpc:before-call-start", code)]);
        let (ran, verdicts) = run(&fx, ScriptPhase::BeforeCallStart).await;
        assert!(ran, "{verdicts:?}");
        assert_eq!(verdicts, passes(&["live"]));
        let want = [("X-A", "a2"), ("x-new", "n1"), ("x-num", "7")];
        assert_eq!(metadata(&fx), rows(&want));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn clear_removes_every_entry() {
        let fx = fx(&[(
            "grpc:before-call-start",
            "bru.grpc.request.metadata.clear();",
        )]);
        let (ran, _) = run(&fx, ScriptPhase::BeforeCallStart).await;
        assert!(ran);
        assert_eq!(metadata(&fx), rows(&[]));
    }

    const LATE: &str = "const late = (write) => { try { write(); return ''; } catch (e) { return e.message; } };
const said = (method) => `metadata.${method}() is not available once the call has been sent; change metadata in the before-call-start hook`;
test('upsert', () => expect(late(() => bru.grpc.request.metadata.upsert('x-late', '1'))).to.equal(said('upsert')));
test('remove', () => expect(late(() => bru.grpc.request.metadata.remove('x-a'))).to.equal(said('remove')));
test('clear', () => expect(late(() => bru.grpc.response.metadata.clear())).to.equal(said('clear')));
test('add', () => expect(late(() => bru.grpc.response.trailers.add({ key: 'k', value: 'v' }))).to.equal(said('add')));";

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn every_write_after_the_call_throws_and_changes_nothing() {
        let fx = fx(&[("grpc:after-call-end", LATE)]);
        finish(&fx);
        let before = metadata(&fx);
        let (ran, verdicts) = run(&fx, ScriptPhase::AfterCallEnd).await;
        assert!(ran, "{verdicts:?}");
        assert_eq!(verdicts, passes(&["upsert", "remove", "clear", "add"]));
        assert_eq!(metadata(&fx), before);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_line_break_in_a_name_throws() {
        let code = "let said = '';
try { bru.grpc.request.metadata.upsert('a\\nb', 'v'); } catch (e) { said = e.message; }
test('threw', () => expect(said).to.not.equal(''));";
        let fx = fx(&[("grpc:before-call-start", code)]);
        assert_eq!(
            run(&fx, ScriptPhase::BeforeCallStart).await.1,
            passes(&["threw"])
        );
        assert_eq!(metadata(&fx), rows(&[("x-a", "{{va}}")]));
    }

    const RESERVED: &str = "const said = (key) => { try { bru.grpc.request.metadata.upsert(key, '1'); return ''; } catch (e) { return e.message; } };
test('timeout', () => expect(said('Grpc-Timeout')).to.equal('`grpc-timeout` is reserved and cannot be set as gRPC metadata'));
test('te', () => expect(said('te')).to.contain('reserved'));
test('type', () => expect(said('content-type')).to.contain('reserved'));
test('pseudo', () => expect(said(':path')).to.contain('reserved'));
bru.grpc.request.metadata.remove('grpc-timeout');";

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_reserved_name_write_throws_in_the_hook() {
        let fx = fx(&[("grpc:before-call-start", RESERVED)]);
        let (ran, verdicts) = run(&fx, ScriptPhase::BeforeCallStart).await;
        assert!(ran, "{verdicts:?}");
        assert_eq!(verdicts, passes(&["timeout", "te", "type", "pseudo"]));
        assert_eq!(metadata(&fx), rows(&[("x-a", "{{va}}")]));
    }

    const LIST_MORE: &str = "const m = bru.grpc.request.metadata;
test('all', () => expect(m.all()).to.deep.equal([{ key: 'x-a', value: '{{va}}' }]));
test('count', () => expect(m.count()).to.equal(1));
test('index', () => expect([m.indexOf('X-A'), m.indexOf({ key: 'X-A', value: '{{va}}' }), m.indexOf({ key: 'x-a', value: 'no' }), m.indexOf('nope')]).to.deep.equal([0, 0, -1, -1]));
test('object', () => expect(m.toObject()).to.deep.equal({ 'x-a': '{{va}}' }));
test('json', () => expect(JSON.stringify(m)).to.equal('[{\"key\":\"x-a\",\"value\":\"{{va}}\"}]'));
test('no idx', () => expect(m.idx).to.equal(undefined));
test('reduce this', () => expect(m.reduce(function (n) { return n + this.k; }, 0, { k: 2 })).to.equal(2));
test('no response', () => expect('response' in bru.grpc).to.equal(false));";

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn metadata_lists_have_the_read_only_list_methods() {
        let fx = fx(&[("grpc:before-call-start", LIST_MORE)]);
        let names = [
            "all",
            "count",
            "index",
            "object",
            "json",
            "no idx",
            "reduce this",
            "no response",
        ];
        assert_eq!(
            run(&fx, ScriptPhase::BeforeCallStart).await.1,
            passes(&names)
        );
    }

    const RESPONSE_LISTS: &str = "const r = bru.grpc.response;
test('json', () => expect(JSON.stringify(r.trailers)).to.equal('[{\"key\":\"x-why\",\"value\":\"gone\"}]'));
test('object', () => expect(r.metadata.toObject()).to.deep.equal({ 'x-head': 'h' }));
test('count', () => expect(r.metadata.count()).to.equal(1));
test('present', () => expect('response' in bru.grpc).to.equal(true));";

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn response_lists_have_the_read_only_list_methods() {
        let fx = fx(&[("grpc:after-call-end", RESPONSE_LISTS)]);
        finish(&fx);
        let names = ["json", "object", "count", "present"];
        assert_eq!(run(&fx, ScriptPhase::AfterCallEnd).await.1, passes(&names));
    }

    const MERGED: &str = "const m = bru.grpc.request.metadata;
test('merged', () => expect(m.all()).to.deep.equal([
  { key: 'x-col', value: 'c' },
  { key: 'x-both', value: 'f' },
  { key: 'x-fold', value: 'f' },
  { key: 'x-a', value: '{{va}}' },
  { key: 'Authorization', value: 'Bearer {{tok}}' },
]));
test('mode', () => expect(bru.grpc.request.authMode).to.equal('bearer'));
m.remove('x-col');
m.upsert('authorization', 'Bearer {{other}}');";

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_hook_sees_and_edits_the_merged_metadata() {
        let root = format!(
            "{ROOT}request:\n  headers:\n    - name: x-col\n      value: c\n    - name: x-both\n      value: c\n"
        );
        let folder = "info:\n  name: f\n  type: folder\n  seq: 1\nrequest:\n  headers:\n    - name: x-fold\n      value: f\n    - name: x-both\n      value: f\n";
        let under = format!("{META}  auth:\n    type: bearer\n    token: \"{{{{tok}}}}\"\n");
        let files = [
            ("opencollection.yml", root),
            ("f/folder.yml", folder.to_owned()),
            (
                "f/g.yml",
                item_with(&under, &[("grpc:before-call-start", MERGED)]),
            ),
        ];
        let fx = fx_tree(&files, "f/g.yml", ContextOptions::new());
        let (ran, verdicts) = run(&fx, ScriptPhase::BeforeCallStart).await;
        assert!(ran, "{verdicts:?}");
        assert_eq!(verdicts, passes(&["merged", "mode"]));
        let want = [
            ("x-both", "f"),
            ("x-fold", "f"),
            ("x-a", "{{va}}"),
            ("authorization", "Bearer {{other}}"),
        ];
        assert_eq!(metadata(&fx), rows(&want));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_repeated_name_reads_as_its_last_value() {
        let under = "  metadata:\n    - name: x-dup\n      value: \"1\"\n    - name: x-dup\n      value: \"2\"\n";
        let code = "const m = bru.grpc.request.metadata;
test('one', () => expect([m.count(), m.get('x-dup')]).to.deep.equal([1, '2']));";
        let files = [
            ("opencollection.yml", ROOT.to_owned()),
            (
                "g.yml",
                item_with(under, &[("grpc:before-call-start", code)]),
            ),
        ];
        let fx = fx_tree(&files, "g.yml", ContextOptions::new());
        assert_eq!(
            run(&fx, ScriptPhase::BeforeCallStart).await.1,
            passes(&["one"])
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_known_method_type_shows_in_the_view() {
        let code =
            "test('type', () => expect(bru.grpc.request.methodType).to.equal('server-streaming'));";
        let fx = fx(&[("grpc:before-call-start", code)]);
        let call = fx.state.grpc().expect("grpc");
        call.set_method_type(GrpcMethodType::ServerStreaming);
        assert_eq!(
            run(&fx, ScriptPhase::BeforeCallStart).await.1,
            passes(&["type"])
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_second_finish_is_ignored() {
        let code = "test('first', () => expect(bru.grpc.response.statusCode).to.equal(5));";
        let fx = fx(&[("grpc:after-call-end", code)]);
        finish(&fx);
        fx.state.grpc().expect("grpc").finish(end(9));
        assert_eq!(
            run(&fx, ScriptPhase::AfterCallEnd).await.1,
            passes(&["first"])
        );
    }
}
