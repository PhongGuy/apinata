//! The app's stdio MCP fixture: this test binary re-run as an rmcp server over its own stdin
//! and stdout, on only when the item's env row asks for it.

use std::sync::Arc;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt as _};

use crate::support::{STDIO_HOLD, STDIO_MARKER, STDIO_MODE};

#[derive(Clone)]
struct Fixture;

impl ServerHandler for Fixture {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("app-stdio-fixture", "0.1.0"))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let empty = Arc::new(serde_json::Map::new());
        Ok(ListToolsResult::with_all_items(
            ["pid", "add", "fail", "slow"]
                .map(|name| Tool::new(name, name, Arc::clone(&empty)))
                .to_vec(),
        ))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        match request.name.as_ref() {
            "pid" => Ok(CallToolResponse::Complete(CallToolResult::success(vec![
                ContentBlock::text(std::process::id().to_string()),
            ]))),
            "add" => {
                let args = request.arguments.clone().unwrap_or_default();
                let n = |k: &str| args.get(k).and_then(serde_json::Value::as_i64).unwrap_or(0);
                let sum = (n("a") + n("b")).to_string();
                Ok(CallToolResponse::Complete(CallToolResult::success(vec![
                    ContentBlock::text(sum),
                ])))
            }
            "fail" => Ok(CallToolResponse::Complete(CallToolResult::error(vec![
                ContentBlock::text("it broke"),
            ]))),
            // Holds the call until the client cancels it or 30 s pass.
            "slow" => {
                tokio::select! {
                    () = context.ct.cancelled() => {}
                    () = tokio::time::sleep(std::time::Duration::from_secs(30)) => {}
                }
                Ok(CallToolResponse::Complete(CallToolResult::success(vec![
                    ContentBlock::text("done"),
                ])))
            }
            other => Err(ErrorData::invalid_params(format!("no tool {other}"), None)),
        }
    }
}

/// The child half; run on its own, without the mode row, it does nothing.
#[test]
fn serve() {
    if std::env::var_os(STDIO_MODE).is_none() {
        return;
    }
    if let Some(marker) = std::env::var_os(STDIO_MARKER) {
        std::fs::write(marker, std::process::id().to_string()).expect("marker");
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let running = Fixture
            .serve(rmcp::transport::stdio())
            .await
            .expect("serves");
        let _ = running.waiting().await;
    });
    if std::env::var_os(STDIO_HOLD).is_some() {
        std::thread::sleep(std::time::Duration::from_secs(30));
    }
}
