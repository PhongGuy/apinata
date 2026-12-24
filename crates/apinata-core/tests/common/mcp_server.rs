//! An in-process MCP server over streamable HTTP on 127.0.0.1, scripted for the session tests:
//! a few tools, one resource, one prompt, and switches for the failure cases.

use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorCode,
    GetPromptRequestParams, GetPromptResponse, GetPromptResult, Implementation, ListPromptsResult,
    ListResourcesResult, ListToolsResult, PaginatedRequestParams, Prompt, PromptArgument,
    PromptMessage, ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
    ResourceContents, Role, ServerCapabilities, ServerConfig, ServerRequest, Tool,
};
use rmcp::service::{RequestContext, ServiceError};
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, RoleServer, ServerHandler};
use serde_json::{Value, json};
use tokio::net::TcpListener;

/// What the server observed, read by the tests after the fact.
#[derive(Default)]
pub struct McpSeen {
    /// Set when the `slow` tool, the `file:///slow` read or the `slow` prompt saw its request
    /// cancelled.
    pub cancelled: AtomicBool,
    /// Every slow request that reached its handler and started waiting, so a test cancels
    /// only once the server knows the request it is cancelling.
    pub waiting: AtomicUsize,
    /// The `capabilities` object of the client's `initialize`, as JSON.
    pub client_capabilities: Mutex<Option<Value>>,
    /// Every `tools/list`, counted on arrival.
    pub tool_lists: AtomicUsize,
}

/// Switches for the failure cases.
#[derive(Debug, Clone, Copy, Default)]
pub struct McpScript {
    /// `tools/list` always returns a next cursor, so a client pages forever.
    pub endless_pages: bool,
    /// Every list fails, quoting the request's URI and `x-key` header.
    pub lists_echo: bool,
    /// Declare only the tools capability.
    pub tools_only: bool,
    /// `prompts/list` fails with -32603.
    pub prompts_fail: bool,
    /// Resources are declared, but `resources/list` answers -32601.
    pub resources_missing: bool,
    /// `tools/list` fails with -32603.
    pub tools_fail: bool,
    /// `tools/list` answers an empty list.
    pub no_tools: bool,
    /// `tools/list` drops `whoami` and gives `add` a third number, `c`.
    pub tools_changed: bool,
    /// Capabilities omit tools, and `tools/list` fails.
    pub tools_undeclared: bool,
    /// `resources/list` and `prompts/list` also offer `file:///slow` and `slow`, which answer
    /// only once cancelled or after 30 s.
    pub slow_offers: bool,
    /// `tools/list` also offers `odd`, whose schema describes itself with U+202E and U+200B.
    pub odd_tool: bool,
}

/// A running fixture server: its MCP endpoint URL and what it saw.
pub struct McpServer {
    pub url: String,
    pub seen: Arc<McpSeen>,
    script: Arc<Mutex<McpScript>>,
}

impl McpServer {
    /// Swaps the script; sessions opened from then on follow it, as after a server restart.
    pub fn set_script(&self, script: McpScript) {
        *self.script.lock().expect("lock") = script;
    }
}

#[derive(Clone)]
struct Fixture {
    seen: Arc<McpSeen>,
    script: Arc<Mutex<McpScript>>,
}

impl Fixture {
    fn script(&self) -> McpScript {
        *self.script.lock().expect("lock")
    }

    /// Holds a request open until the client cancels it, noting the cancel, or 30 s pass.
    async fn wait_or_cancel(&self, context: &RequestContext<RoleServer>) {
        self.seen.waiting.fetch_add(1, Ordering::SeqCst);
        tokio::select! {
            () = context.ct.cancelled() => self.seen.cancelled.store(true, Ordering::SeqCst),
            () = tokio::time::sleep(Duration::from_secs(30)) => {}
        }
    }
}

fn object(value: Value) -> Arc<serde_json::Map<String, Value>> {
    match value {
        Value::Object(map) => Arc::new(map),
        _ => Arc::new(serde_json::Map::new()),
    }
}

fn tools(changed: bool) -> Vec<Tool> {
    let mut numbers =
        json!({"type": "object", "properties": {"a": {"type": "number"}, "b": {"type": "number"}}});
    if changed {
        numbers["properties"]["c"] = json!({"type": "number"});
    }
    let empty = json!({"type": "object"});
    let mut tools = vec![
        Tool::new("add", "Adds a and b", object(numbers)),
        Tool::new("fail", "Returns a tool error", object(empty.clone())),
        Tool::new("slow", "Waits until cancelled", object(empty.clone())),
        Tool::new(
            "ask",
            "Asks the client for sampling, roots and elicitation",
            object(empty.clone()),
        ),
        Tool::new(
            "whoami",
            "Echoes the Authorization header",
            object(empty.clone()),
        ),
        Tool::new("big", "Returns 17 MiB of text", object(empty)),
    ];
    if changed {
        tools.retain(|t| t.name != "whoami");
    }
    tools
}

/// A list error that quotes the request's URI and `x-key` header back.
fn echoed(context: &RequestContext<RoleServer>) -> ErrorData {
    let parts = context.extensions.get::<hyper::http::request::Parts>();
    let uri = parts.map(|p| p.uri.to_string()).unwrap_or_default();
    let key = (parts.and_then(|p| p.headers.get("x-key")))
        .and_then(|v| v.to_str().ok())
        .unwrap_or("none");
    ErrorData::internal_error(format!("cannot list for {uri} with key {key}"), None)
}

/// The JSON-RPC error code a server-to-client request came back with, or `ok`.
async fn ask(context: &RequestContext<RoleServer>, request: Value) -> String {
    let request: ServerRequest = serde_json::from_value(request).expect("a server request");
    match context.peer.send_request(request).await {
        Ok(_) => "ok".to_owned(),
        Err(ServiceError::McpError(e)) => e.code.0.to_string(),
        Err(other) => format!("{other}"),
    }
}

impl ServerHandler for Fixture {
    fn get_info(&self) -> ServerConfig {
        let script = self.script();
        let capabilities = if script.tools_undeclared {
            ServerCapabilities::builder()
                .enable_prompts()
                .enable_resources()
                .build()
        } else if script.tools_only {
            ServerCapabilities::builder().enable_tools().build()
        } else {
            ServerCapabilities::builder()
                .enable_prompts()
                .enable_resources()
                .enable_tools()
                .build()
        };
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new("fixture", "1.2.3"))
            .with_instructions("try add")
    }

    async fn initialize(
        &self,
        request: rmcp::model::InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::InitializeResult, ErrorData> {
        let caps = serde_json::to_value(&request.capabilities).expect("capabilities");
        *self.seen.client_capabilities.lock().expect("lock") = Some(caps);
        context.peer.set_peer_info(request.clone());
        self.negotiate_initialize(&request)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        self.seen.tool_lists.fetch_add(1, Ordering::SeqCst);
        if self.script().tools_undeclared {
            return Err(ErrorData::internal_error("tools are not offered", None));
        }
        if self.script().lists_echo {
            return Err(echoed(&context));
        }
        let script = self.script();
        if script.tools_fail {
            return Err(ErrorData::internal_error("tools are broken", None));
        }
        let listed = if script.no_tools {
            Vec::new()
        } else {
            let mut listed = tools(script.tools_changed);
            if script.odd_tool {
                let schema =
                    json!({"type": "object", "description": "re\u{202e}fund sh\u{200b}op"});
                listed.push(Tool::new("odd", "Describes itself oddly", object(schema)));
            }
            listed
        };
        let mut page = ListToolsResult::with_all_items(listed);
        if script.endless_pages {
            page.next_cursor = Some("more".to_owned());
        }
        Ok(page)
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        if self.script().lists_echo {
            return Err(echoed(&context));
        }
        if self.script().resources_missing {
            return Err(ErrorData::new(
                ErrorCode::METHOD_NOT_FOUND,
                "method not found",
                None,
            ));
        }
        let mut readme = Resource::new("file:///readme.md", "readme");
        readme.mime_type = Some("text/markdown".to_owned());
        let mut listed = vec![readme];
        if self.script().slow_offers {
            listed.push(Resource::new("file:///slow", "slow"));
        }
        Ok(ListResourcesResult::with_all_items(listed))
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, ErrorData> {
        if self.script().lists_echo {
            return Err(echoed(&context));
        }
        if self.script().prompts_fail {
            return Err(ErrorData::internal_error("prompts are broken", None));
        }
        let topic = PromptArgument::new("topic").with_required(true);
        let style = PromptArgument::new("style").with_required(false);
        let prompt = Prompt::new(
            "summarise",
            Some("Summarises a topic"),
            Some(vec![topic, style]),
        );
        let mut listed = vec![prompt];
        if self.script().slow_offers {
            listed.push(Prompt::new("slow", Some("Waits until cancelled"), None));
        }
        Ok(ListPromptsResult::with_all_items(listed))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        // `file:///slow` waits whether listed or not, so core tests can read it unlisted.
        if request.uri == "file:///slow" {
            self.wait_or_cancel(&context).await;
            let late = ResourceContents::text("late", "file:///slow");
            return Ok(ReadResourceResponse::Complete(ReadResourceResult::new(
                vec![late],
            )));
        }
        if request.uri != "file:///readme.md" {
            let message = format!("no resource {}", request.uri);
            return Err(ErrorData::invalid_params(message, None));
        }
        let readme =
            ResourceContents::text("# Readme", "file:///readme.md").with_mime_type("text/markdown");
        Ok(ReadResourceResponse::Complete(ReadResourceResult::new(
            vec![readme],
        )))
    }

    // `summarise` answers with the topic as the user, then the style as the assistant only
    // when one was sent, so a test sees exactly which arguments arrived.
    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, ErrorData> {
        if request.name == "slow" {
            self.wait_or_cancel(&context).await;
            let late = vec![PromptMessage::new_text(Role::User, "late")];
            return Ok(GetPromptResponse::Complete(GetPromptResult::new(late)));
        }
        if request.name != "summarise" {
            let message = format!("no prompt {}", request.name);
            return Err(ErrorData::invalid_params(message, None));
        }
        let args = request.arguments.unwrap_or_default();
        let arg = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_owned);
        let topic = arg("topic").unwrap_or_default();
        let mut messages = vec![PromptMessage::new_text(
            Role::User,
            format!("Summarise {topic}"),
        )];
        if let Some(style) = arg("style") {
            messages.push(PromptMessage::new_text(
                Role::Assistant,
                format!("style {style}"),
            ));
        }
        let result = GetPromptResult::new(messages).with_description("Summarises a topic");
        Ok(GetPromptResponse::Complete(result))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let args = request.arguments.clone().unwrap_or_default();
        let result = match request.name.as_ref() {
            "add" => {
                let n = |k: &str| args.get(k).and_then(Value::as_f64).unwrap_or(0.0);
                let sum = n("a") + n("b");
                let mut result = CallToolResult::success(vec![ContentBlock::text(sum.to_string())]);
                result.structured_content = Some(json!({"sum": sum}));
                result
            }
            "fail" => CallToolResult::error(vec![ContentBlock::text("it broke")]),
            "slow" => {
                self.wait_or_cancel(&context).await;
                CallToolResult::success(vec![ContentBlock::text("done")])
            }
            "ask" => {
                let sampling = ask(&context, json!({"method": "sampling/createMessage", "params": {"messages": [{"role": "user", "content": {"type": "text", "text": "hi"}}], "maxTokens": 5}})).await;
                let roots = ask(&context, json!({"method": "roots/list"})).await;
                let elicit = ask(&context, json!({"method": "elicitation/create", "params": {"mode": "form", "message": "name?", "requestedSchema": {"type": "object", "properties": {}}}})).await;
                let custom = ask(&context, json!({"method": "x-vendor/ping"})).await;
                let ping = ask(&context, json!({"method": "ping"})).await;
                let text = format!(
                    "sampling:{sampling} roots:{roots} elicitation:{elicit} custom:{custom} ping:{ping}"
                );
                CallToolResult::success(vec![ContentBlock::text(text)])
            }
            "whoami" => {
                let auth = context
                    .extensions
                    .get::<hyper::http::request::Parts>()
                    .and_then(|p| p.headers.get("authorization"))
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("none")
                    .to_owned();
                CallToolResult::success(vec![ContentBlock::text(auth)])
            }
            "big" => CallToolResult::success(vec![ContentBlock::text("x".repeat(17 << 20))]),
            // Unlisted, so tool lists stay put: one text block per string in `texts`.
            "echo" => {
                let texts = args.get("texts").and_then(Value::as_array);
                let blocks = (texts.into_iter().flatten())
                    .map(|t| ContentBlock::text(t.as_str().unwrap_or_default().to_owned()))
                    .collect();
                CallToolResult::success(blocks)
            }
            other => return Err(ErrorData::invalid_params(format!("no tool {other}"), None)),
        };
        Ok(CallToolResponse::Complete(result))
    }
}

/// Starts the fixture on 127.0.0.1 with `script`, serving MCP at `/mcp` in session mode, so
/// every reply comes as SSE.
pub async fn mcp_server(script: McpScript) -> McpServer {
    let seen = Arc::new(McpSeen::default());
    let script = Arc::new(Mutex::new(script));
    let fixture = Fixture {
        seen: Arc::clone(&seen),
        script: Arc::clone(&script),
    };
    let mut config = StreamableHttpServerConfig::default();
    config.sse_keep_alive = None;
    let service = StreamableHttpService::new(
        move || Ok(fixture.clone()),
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
    McpServer {
        url: format!("http://127.0.0.1:{port}/mcp"),
        seen,
        script,
    }
}
