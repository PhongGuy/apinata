//! The stdio MCP fixture: this test binary re-run as an rmcp server over its own stdin and
//! stdout, its behaviour chosen by env rows on the item, plus helpers to approve and open it.

use std::io::Write as _;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use apinata_core::{
    ContextOptions, LaunchConsent, McpCallResult, McpContent, McpOptions, McpSession, McpTarget,
    ScriptTrust, prepare_mcp,
};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt as _};
use serde_json::Value;
use tempfile::TempDir;

use crate::common::mcp::{McpItem, mcp_exec, mcp_item};
use crate::common::{ROOT, bounded};

/// The env row that turns the child on and picks its behaviour.
pub const MODE: &str = "APINATA_TEST_MCP_MODE";
/// An env row naming a file the child writes its process id to as soon as it starts.
pub const MARKER: &str = "APINATA_TEST_MCP_MARKER";
/// An env row naming a file the child appends its process id to, one line per start.
pub const STARTS: &str = "APINATA_TEST_MCP_STARTS";
const CHILD: &str = "common::mcp_stdio::serve_mcp_over_stdio";

fn quote(text: &str) -> String {
    serde_json::to_string(text).expect("quote")
}

/// A stdio item running this binary as the fixture in `mode`, with `extra` env rows after the
/// mode row.
pub fn stdio_fixture(mode: &str, extra: &[(&str, &str)], options: ContextOptions) -> McpItem {
    stdio_fixture_top(mode, extra, "", options)
}

/// [`stdio_fixture`] with `top` lines (such as `settings:`) at the top level of the item.
pub fn stdio_fixture_top(
    mode: &str,
    extra: &[(&str, &str)],
    top: &str,
    options: ContextOptions,
) -> McpItem {
    mcp_item(ROOT, "stdio", &launch_lines(mode, extra), top, options)
}

/// The command, args and env lines under `mcp:` that run this binary as the fixture in `mode`.
pub fn launch_lines(mode: &str, extra: &[(&str, &str)]) -> String {
    let exe = std::env::current_exe().expect("exe");
    let args = [CHILD, "--exact", "--test-threads=1", "--quiet"]
        .map(quote)
        .join(", ");
    let mut under = format!(
        "  command: {}\n  args: [{args}]\n  env:\n    - name: {MODE}\n      value: {}\n",
        quote(&exe.to_string_lossy()),
        quote(mode)
    );
    for (name, value) in extra {
        under.push_str(&format!(
            "    - name: {name}\n      value: {}\n",
            quote(value)
        ));
    }
    under
}

/// `"mcp:\n  transport: stdio\n"` followed by `launch_lines(mode, extra)`.
pub fn stdio_block(mode: &str, extra: &[(&str, &str)]) -> String {
    format!("mcp:\n  transport: stdio\n{}", launch_lines(mode, extra))
}

/// How many starts the log at `log` records; 0 when it does not exist.
pub fn starts(log: &Path) -> usize {
    std::fs::read_to_string(log).map_or(0, |text| text.lines().count())
}

/// A saved trust file in its own directory with `target`'s launch approved for `item`'s root,
/// and the consent it gives.
pub fn approve(item: &McpItem, target: &McpTarget) -> (TempDir, LaunchConsent) {
    let state = TempDir::new().expect("state");
    let mut trust = ScriptTrust::empty(state.path().join("script-trust.json"));
    trust
        .approve_launch(item.dir.path(), target)
        .expect("approved");
    trust.save().expect("saved");
    let consent = trust
        .launch_consent(item.dir.path(), target)
        .expect("consented");
    (state, consent)
}

/// Prepares `item`, approves it and connects, failing the test if it does not connect.
pub async fn open_stdio(item: &McpItem) -> McpSession {
    let target = prepare_mcp(&item.file, &item.ctx, item.dir.path()).expect("resolves");
    let (_state, consent) = approve(item, &target);
    match bounded(mcp_exec().connect_mcp(&target, McpOptions::new().consent(consent))).await {
        Ok(session) => session,
        Err(e) => panic!("connect failed: {e}"),
    }
}

/// The text of a tool result's first block.
pub fn first_text(result: &McpCallResult) -> String {
    match result.content.first() {
        Some(McpContent::Text { text }) => text.clone(),
        other => panic!("not text: {other:?}"),
    }
}

/// Writes straight to fd 1, past the test harness's capture of `print!`.
fn write_stdout(bytes: &[u8]) {
    let mut out = std::io::stdout().lock();
    out.write_all(bytes).expect("stdout");
    out.flush().expect("flush");
}

fn tools() -> Vec<Tool> {
    let empty = Arc::new(serde_json::Map::new());
    [
        "env",
        "pids",
        "noise",
        "hang",
        "stderr_flood",
        "add",
        "fail",
    ]
    .into_iter()
    .map(|name| Tool::new(name, name, Arc::clone(&empty)))
    .collect()
}

/// Tool calls served so far, for the `die_second` mode.
static CALLS: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone)]
struct StdioFixture;

impl ServerHandler for StdioFixture {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("stdio-fixture", "0.1.0"))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let text = match request.name.as_ref() {
            "env" => {
                let map: serde_json::Map<String, Value> = std::env::vars_os()
                    .map(|(k, v)| {
                        let v = v.to_string_lossy().into_owned();
                        (k.to_string_lossy().into_owned(), Value::from(v))
                    })
                    .collect();
                Value::Object(map).to_string()
            }
            "pids" => {
                // A grandchild in the same process group, as `npx` leaves `node` behind; the
                // group kill ends it, and its parent dies in the same kill, so none reaps it.
                #[expect(clippy::zombie_processes, reason = "the process group kill ends it")]
                let sleeper = std::process::Command::new(std::env::current_exe().expect("exe"))
                    .args([CHILD, "--exact", "--test-threads=1", "--quiet"])
                    .env(MODE, "sleep")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("sleeper");
                format!("{} {}", std::process::id(), sleeper.id())
            }
            "noise" => {
                write_stdout(b"noise mid-session\n");
                "ok".to_owned()
            }
            "hang" => {
                tokio::time::sleep(Duration::from_secs(60)).await;
                "woke".to_owned()
            }
            "stderr_flood" => {
                let mut err = std::io::stderr().lock();
                for i in 0..5000 {
                    let _ = writeln!(err, "flood line {i:04} {}", "x".repeat(90));
                }
                "ok".to_owned()
            }
            "add" => {
                let args = request.arguments.clone().unwrap_or_default();
                let n = |k: &str| args.get(k).and_then(Value::as_i64).unwrap_or(0);
                let sum = n("a") + n("b");
                // A server that dies mid-session answers its second call with nothing.
                if std::env::var(MODE).as_deref() == Ok("die_second")
                    && CALLS.fetch_add(1, Ordering::SeqCst) == 1
                {
                    std::process::exit(0);
                }
                let mut result = CallToolResult::success(vec![ContentBlock::text(sum.to_string())]);
                result.structured_content = Some(serde_json::json!({"sum": sum}));
                return Ok(CallToolResponse::Complete(result));
            }
            "fail" => {
                let result = CallToolResult::error(vec![ContentBlock::text("it broke")]);
                return Ok(CallToolResponse::Complete(result));
            }
            other => return Err(ErrorData::invalid_params(format!("no tool {other}"), None)),
        };
        Ok(CallToolResponse::Complete(CallToolResult::success(vec![
            ContentBlock::text(text),
        ])))
    }
}

/// The child half: it serves only when the item's env row names a mode; run on its own it
/// does nothing.
#[test]
fn serve_mcp_over_stdio() {
    let Ok(mode) = std::env::var(MODE) else {
        return;
    };
    if let Some(marker) = std::env::var_os(MARKER) {
        std::fs::write(marker, std::process::id().to_string()).expect("marker");
    }
    if let Some(log) = std::env::var_os(STARTS) {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .expect("start log");
        writeln!(file, "{}", std::process::id()).expect("start log line");
    }
    match mode.as_str() {
        "sleep" => {
            std::thread::sleep(Duration::from_secs(60));
            return;
        }
        "old_version" => {
            // Answers initialize with a version no release names, then ends with its input.
            let mut line = String::new();
            std::io::stdin().read_line(&mut line).expect("stdin");
            let asked: Value = serde_json::from_str(&line).expect("initialize");
            let reply = crate::common::mcp::initialize_reply(&asked["id"], "2023-01-01");
            write_stdout(format!("{reply}\n").as_bytes());
            let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        }
        "exit" => {
            let token = std::env::var("API_TOKEN").unwrap_or_default();
            let _ = writeln!(
                std::io::stderr(),
                "boom: missing config file, token {token}"
            );
            std::process::exit(3);
        }
        "garbage" => {
            write_stdout(b"starting up, not json\n{broken json\n[1, 2]\n");
            let token = std::env::var("API_TOKEN").unwrap_or_default();
            write_stdout(format!("token is {token}\n").as_bytes());
        }
        "mute" => {
            // Never answers initialize; blocks until killed.
            let _ = std::io::Read::read_to_end(&mut std::io::stdin(), &mut Vec::new());
            return;
        }
        "stderr" => {
            let mut err = std::io::stderr().lock();
            let _ = writeln!(err, "stderr line one");
            let token = std::env::var("API_TOKEN").unwrap_or_default();
            let _ = writeln!(err, "stderr says {token}");
        }
        _ => {}
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let running = StdioFixture
            .serve(rmcp::transport::stdio())
            .await
            .expect("serves");
        let _ = running.waiting().await;
    });
    // A server that ignores the end of its input, for the bounded-close test.
    if mode == "stubborn" {
        std::thread::sleep(Duration::from_secs(60));
    }
}
