//! MCP server for Apinata: serves one OpenCollection to an AI agent over stdio.
//! Every tool calls `apinata-core`, so the agent sees what the CLI and app see.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod apply;
mod capped;
mod capture;
mod check;
mod contract;
mod cookies;
mod dto;
mod envs;
mod error;
mod examples;
mod export;
mod gate;
mod generate;
mod git;
mod graphql;
mod graphql_query;
mod grpc;
mod import_collection;
mod imports;
mod items;
mod limits;
mod load;
mod markers;
mod mcp_call;
mod mock;
mod null_arguments;
mod oauth2;
mod options;
mod params;
mod policy;
mod prompts;
mod reads;
mod redact;
mod replace;
mod resources;
mod run;
mod scripts;
mod search;
mod send;
mod server;
mod tagged;
mod tree;
mod watch;
mod writes;
mod ws;

pub use error::McpError;
pub use options::McpOptions;
pub use server::ApinataServer;

use rmcp::ServiceExt;

/// Serve the collection named by `options` over stdin and stdout until the client disconnects.
pub async fn serve_stdio(options: McpOptions) -> Result<(), McpError> {
    let (stdin, stdout) = rmcp::transport::stdio();
    let running = ApinataServer::new(options)?
        .serve(null_arguments::NullArguments::new(stdin, stdout))
        .await
        .map_err(|e| McpError::Transport(e.to_string()))?;
    running
        .waiting()
        .await
        .map_err(|e| McpError::Transport(e.to_string()))?;
    Ok(())
}
