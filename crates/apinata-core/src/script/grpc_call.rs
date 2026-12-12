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
use crate::request::RequestFile;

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

/// A gRPC call's script state: the templates before-call-start may edit, then how the call ended.
pub(crate) struct GrpcCall {
    request: Mutex<RequestFile>,
    method_type: Mutex<Option<GrpcMethodType>>,
    auth_mode: String,
    end: OnceLock<GrpcCallEnd>,
}

impl GrpcCall {
    pub(crate) fn new(request: &RequestFile, ctx: &VarContext) -> GrpcCall {
        // The public `prepare` refuses session kinds, so the auth mode comes from the unchecked one.
        let auth_mode = crate::resolve::prepare_unchecked(request, ctx)
            .map_or_else(|_| "none".to_owned(), |p| p.auth_mode().to_owned());
        GrpcCall {
            request: Mutex::new(request.clone()),
            method_type: Mutex::new(request.grpc_method_type()),
            auth_mode,
            end: OnceLock::new(),
        }
    }

    /// The templates as before-call-start left them.
    pub(crate) fn edited(&self) -> RequestFile {
        lock(&self.request).clone()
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
    let req = lock(&call.request);
    let metadata: Vec<Value> = (req.headers().into_iter())
        .filter(|kv| kv.enabled)
        .map(|kv| json!({ "key": kv.name, "value": kv.value }))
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

/// Answers `{"v": value}`, `{}` for undefined, `{"e": message}` to throw, `{"u": member}`
/// for unsupported, as `req_res.rs` does.
fn dispatch(state: &HostState, phase: ScriptPhase, op: &str, _args: &str) -> String {
    let Some(call) = state.grpc() else {
        return json!({ "u": "bru.grpc" }).to_string();
    };
    let answer = match op {
        "request" => json!({ "v": request_view(call) }),
        "response" if phase == ScriptPhase::BeforeCallStart => json!({}),
        "response" => response_view(call).map_or_else(|| json!({}), |v| json!({ "v": v })),
        _ => json!({ "u": format!("bru.grpc.{op}") }),
    };
    answer.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::Nesting;
    use crate::script::host::{Exchange, HostState};
    use crate::script::{ExecutionMode, PhaseEnd, Record, ScriptOptions};
    use crate::{
        CancelHandle, Collection, ContextOptions, ExecOptions, Executor, RunOptions, Verdict,
    };
    use serde_json::json;
    use std::time::UNIX_EPOCH;

    const ROOT: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";

    fn item(scripts: &[(&str, &str)]) -> String {
        let mut out = String::from(
            "info:\n  name: g\n  type: grpc\n  seq: 1\ngrpc:\n  url: \"grpc://{{host}}:1\"\n  method: /echo.Echo/Unary\n  methodType: unary\n  protoFilePath: echo.proto\n  metadata:\n    - name: x-a\n      value: \"{{va}}\"\n    - name: x-off\n      value: \"off\"\n      disabled: true\nruntime:\n  scripts:\n",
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
        _dir: tempfile::TempDir,
        pub(super) state: Arc<HostState>,
    }

    pub(super) fn fx(scripts: &[(&str, &str)]) -> Fx {
        let dir = tempfile::TempDir::new().expect("tempdir");
        std::fs::write(dir.path().join("opencollection.yml"), ROOT).expect("write");
        std::fs::write(dir.path().join("g.yml"), item(scripts)).expect("write");
        let c = Collection::open(dir.path()).expect("opens");
        let ctx = VarContext::new(&c, ContextOptions::new()).expect("context");
        let req = RequestFile::load(dir.path().join("g.yml")).expect("loads");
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
            _dir: dir,
            state: Arc::new(state),
        }
    }

    /// Runs `phase` and returns whether it ran to the end, and each entry as `name verdict`.
    pub(super) async fn run(fx: &Fx, phase: ScriptPhase) -> (bool, Vec<String>) {
        let mut record = Record::default();
        let opts = ScriptOptions::new().enabled(true);
        let end = record
            .run(&fx.state, phase, &opts, &CancelHandle::new())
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

    pub(super) fn finish(fx: &Fx) {
        let at = |ms: u64| UNIX_EPOCH + Duration::from_millis(ms);
        fx.state.grpc().expect("grpc").finish(GrpcCallEnd {
            sent: vec![GrpcMessageAt {
                data: json!({"text": "hi"}),
                at: at(1_000),
            }],
            received: vec![GrpcMessageAt {
                data: json!({"text": "hi"}),
                at: at(1_005),
            }],
            status: 5,
            message: "no such thing".to_owned(),
            metadata: vec![("x-head".to_owned(), "h".to_owned())],
            trailers: vec![("x-why".to_owned(), "gone".to_owned())],
            duration: Duration::from_millis(7),
        });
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
}
