//! The MCP peer the `mcp-call` tests talk to: one handler served in-process over streamable
//! HTTP on 127.0.0.1, or over stdio by this test binary re-run as a child, plus helpers that
//! write MCP items and run the command against them.

use std::convert::Infallible;
use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListPromptsResult, ListResourcesResult, ListToolsResult, PaginatedRequestParams, Prompt,
    PromptArgument, Resource, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt as _};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::net::TcpListener;

use crate::common::{ROOT, apinata_tokio, write_tree};

/// The env row that turns the child on and picks its behaviour.
pub const MODE: &str = "APINATA_TEST_MCP_PEER";
/// An env row naming a file the child writes its process id to as soon as it starts.
pub const MARKER: &str = "APINATA_TEST_MCP_MARKER";
/// An env row naming a file the `hang` tool writes the child's process id to once it is called.
pub const HANGING: &str = "APINATA_TEST_MCP_HANGING";
/// An env row naming a file the `add` tool writes the child's process id to once it is called.
pub const CALLED: &str = "APINATA_TEST_MCP_CALLED";
/// An env row naming a file the child writes its process id to once its session has ended.
pub const CLOSED: &str = "APINATA_TEST_MCP_CLOSED";
const CHILD: &str = "common::mcp_peer::serve_mcp_peer";

/// The arguments that run this test binary as the stdio peer.
pub fn peer_args() -> Vec<String> {
    [CHILD, "--exact", "--test-threads=1", "--quiet"]
        .map(str::to_owned)
        .to_vec()
}

fn quote(text: &str) -> String {
    serde_json::to_string(text).expect("quote")
}

/// An `mcp:` block launching this binary as the peer in `mode`, with `extra` env rows after
/// the mode row.
pub fn stdio_block(mode: &str, extra: &[(&str, &str)]) -> String {
    let exe = std::env::current_exe().expect("exe");
    let args: Vec<String> = peer_args().iter().map(|a| quote(a)).collect();
    let mut block = format!(
        "mcp:\n  transport: stdio\n  command: {}\n  args: [{}]\n  env:\n",
        quote(&exe.to_string_lossy()),
        args.join(", ")
    );
    for (name, value) in std::iter::once((MODE, mode)).chain(extra.iter().copied()) {
        block.push_str(&format!(
            "    - name: {}\n      value: {}\n",
            quote(name),
            quote(value)
        ));
    }
    block
}

/// An `mcp:` block for the streamable HTTP peer at `url`.
pub fn http_block(url: &str) -> String {
    format!("mcp:\n  transport: http\n  url: {url}\n  auth: inherit\n")
}

/// An MCP item named `Peer` with `block`, saved `calls` rows (title, tool, arguments), then
/// `top` lines at the top level.
pub fn item(block: &str, calls: &[(&str, &str, &str)], top: &str) -> String {
    item_named("Peer", 1, block, calls, top)
}

/// `item` with its own name and seq.
pub fn item_named(
    name: &str,
    seq: u32,
    block: &str,
    calls: &[(&str, &str, &str)],
    top: &str,
) -> String {
    let mut text = format!("info:\n  name: {name}\n  type: mcp\n  seq: {seq}\n{block}");
    if !calls.is_empty() {
        text.push_str("  calls:\n");
        for (title, tool, arguments) in calls {
            text.push_str(&format!(
                "    - title: {}\n      selected: false\n      tool: {}\n      arguments: {}\n",
                quote(title),
                quote(tool),
                quote(arguments)
            ));
        }
    }
    text.push_str(top);
    text
}

/// `runtime.scripts` with one entry per (type, one line of code).
pub fn scripts(entries: &[(&str, &str)]) -> String {
    let mut text = String::from("runtime:\n  scripts:\n");
    for (kind, code) in entries {
        let code = serde_json::to_string(code).expect("quote");
        text.push_str(&format!("    - type: {kind}\n      code: {code}\n"));
    }
    text
}

/// A collection holding `item_text` as `peer.yml`.
pub fn collection(item_text: &str) -> TempDir {
    write_tree(&[("opencollection.yml", ROOT), ("peer.yml", item_text)])
}

/// The outcome of one `apinata mcp-call` run; `code` is `None` when a signal ended it.
pub struct Ran {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

/// Runs `apinata mcp-call ARGS` in `dir` with the extra `env`, killing it after 60 s. The
/// child is awaited without blocking the runtime, so an in-process HTTP peer keeps serving.
pub async fn mcp_call(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Ran {
    let mut cmd = apinata_tokio();
    cmd.current_dir(dir)
        .arg("mcp-call")
        .args(args)
        .envs(env.iter().copied())
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(60), cmd.output())
        .await
        .expect("mcp-call finishes within 60 s")
        .expect("runs");
    Ran {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// True when process `pid` has exited: no `/proc` entry, or a zombie awaiting its reaper.
#[cfg(target_os = "linux")]
pub fn gone(pid: u32) -> bool {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return true;
    };
    // The state follows the parenthesised command name, which may itself hold spaces.
    stat.rsplit_once(')')
        .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z'))
}

fn object(value: Value) -> Arc<serde_json::Map<String, Value>> {
    match value {
        Value::Object(map) => Arc::new(map),
        _ => Arc::new(serde_json::Map::new()),
    }
}

fn tools() -> Vec<Tool> {
    let numbers = json!({"type": "object", "properties": {"a": {"type": "integer"}, "b": {"type": "integer"}}});
    let empty = json!({"type": "object"});
    vec![
        Tool::new("add", "Adds a and b", object(numbers)),
        Tool::new("fail", "Returns a tool error", object(empty.clone())),
        Tool::new("hang", "Never answers", object(empty.clone())),
        Tool::new("token", "Reports API_TOKEN", object(empty.clone())),
        Tool::new("echo", "Returns its arguments", object(empty)),
    ]
}

#[derive(Clone)]
struct Peer;

impl ServerHandler for Peer {
    fn get_info(&self) -> ServerConfig {
        let builder = ServerCapabilities::builder()
            .enable_prompts()
            .enable_resources();
        // The `notools` stdio mode leaves the tools capability out, as a server with none does.
        let capabilities = if std::env::var(MODE).as_deref() == Ok("notools") {
            builder.build()
        } else {
            builder.enable_tools().build()
        };
        ServerConfig::new(capabilities).with_server_info(Implementation::new("peer", "1.0.0"))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        // The `nolist` stdio mode fails every tools list, for the tests of a session that cannot list.
        if std::env::var(MODE).as_deref() == Ok("nolist") {
            return Err(ErrorData::internal_error("tools broke", None));
        }
        Ok(ListToolsResult::with_all_items(tools()))
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        let mut readme = Resource::new("file:///readme.md", "readme");
        readme.mime_type = Some("text/markdown".to_owned());
        Ok(ListResourcesResult::with_all_items(vec![readme]))
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        let arg = PromptArgument::new("topic").with_required(true);
        let prompt = Prompt::new("summarise", Some("Summarises a topic"), Some(vec![arg]));
        Ok(ListPromptsResult::with_all_items(vec![prompt]))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let args = request.arguments.clone().unwrap_or_default();
        let result = match request.name.as_ref() {
            "add" => {
                // A test that signals while the answer's script runs waits for this file.
                if let Some(path) = std::env::var_os(CALLED) {
                    std::fs::write(path, std::process::id().to_string()).expect("called");
                }
                let n = |k: &str| args.get(k).and_then(Value::as_i64).unwrap_or(0);
                let sum = n("a") + n("b");
                let mut result = CallToolResult::success(vec![ContentBlock::text(sum.to_string())]);
                result.structured_content = Some(json!({"sum": sum}));
                result
            }
            "fail" => CallToolResult::error(vec![ContentBlock::text("it broke")]),
            "hang" => {
                // A test that signals mid-call waits for this file, not for a fixed time.
                if let Some(path) = std::env::var_os(HANGING) {
                    std::fs::write(path, std::process::id().to_string()).expect("hanging");
                }
                tokio::time::sleep(Duration::from_secs(60)).await;
                CallToolResult::success(vec![ContentBlock::text("woke")])
            }
            "token" => {
                let token = std::env::var("API_TOKEN").unwrap_or_default();
                let text = format!("token {token} len={}", token.chars().count());
                CallToolResult::success(vec![ContentBlock::text(text)])
            }
            "echo" => {
                let echoed = Value::Object(args.clone());
                let mut result =
                    CallToolResult::success(vec![ContentBlock::text(echoed.to_string())]);
                result.structured_content = Some(echoed);
                result
            }
            other => return Err(ErrorData::invalid_params(format!("no tool {other}"), None)),
        };
        Ok(CallToolResponse::Complete(result))
    }
}

/// Serves the peer on 127.0.0.1 at `/mcp` in session mode, and returns its URL.
pub async fn http_peer() -> String {
    let mut config = StreamableHttpServerConfig::default();
    config.sse_keep_alive = None;
    let service = StreamableHttpService::new(
        || Ok(Peer),
        Arc::new(LocalSessionManager::default()),
        config,
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let service = service.clone();
            tokio::spawn(async move {
                let handler = service_fn(move |req| {
                    let service = service.clone();
                    async move { Ok::<_, Infallible>(service.handle(req).await) }
                });
                let _ = Builder::new(TokioExecutor::new())
                    .serve_connection(TokioIo::new(stream), handler)
                    .await;
            });
        }
    });
    format!("http://127.0.0.1:{port}/mcp")
}

/// The child half: it serves over its own stdin and stdout only when the item's env row names
/// a mode; run on its own it does nothing.
#[test]
fn serve_mcp_peer() {
    let Ok(mode) = std::env::var(MODE) else {
        return;
    };
    if let Some(marker) = std::env::var_os(MARKER) {
        std::fs::write(marker, std::process::id().to_string()).expect("marker");
    }
    if mode == "exit" {
        let token = std::env::var("API_TOKEN").unwrap_or_default();
        let _ = writeln!(std::io::stderr(), "boom: no config, token {token}");
        std::process::exit(3);
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let running = Peer.serve(rmcp::transport::stdio()).await.expect("serves");
        let _ = running.waiting().await;
    });
    // A test that signals once the session is over waits for this file, not for a fixed time.
    if let Some(path) = std::env::var_os(CLOSED) {
        std::fs::write(path, std::process::id().to_string()).expect("closed");
    }
    // Outlives the end of its input, so only a process group kill ends it.
    if mode == "linger" {
        std::thread::sleep(Duration::from_secs(60));
    }
}
