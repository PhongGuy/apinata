//! A bare JSON-RPC MCP server on wiremock. Its lists and reads carry a long `ttlMs` and a request
//! counter, so a client that caches answers shows the same count twice.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

struct Rpc {
    count: Arc<AtomicUsize>,
}

impl Respond for Rpc {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let Ok(msg) = serde_json::from_slice::<Value>(&request.body) else {
            return ResponseTemplate::new(400);
        };
        // Notifications carry no id and get no body.
        let Some(id) = msg.get("id").cloned() else {
            return ResponseTemplate::new(202);
        };
        let n = self.count.fetch_add(1, Ordering::SeqCst);
        let result = match msg["method"].as_str().unwrap_or_default() {
            "initialize" => json!({
                "protocolVersion": msg["params"]["protocolVersion"],
                "capabilities": {"resources": {}, "tools": {}},
                "serverInfo": {"name": "json", "version": "1"}
            }),
            "resources/list" => json!({
                "resources": [{"uri": "file:///n", "name": format!("r{n}")}],
                "ttlMs": 600000
            }),
            "resources/read" => json!({
                "contents": [{"uri": "file:///n", "text": format!("read {n}")}],
                "ttlMs": 600000
            }),
            _ => {
                let error = json!({"code": -32601, "message": "method not found"});
                return ResponseTemplate::new(200)
                    .set_body_json(json!({"jsonrpc": "2.0", "id": id, "error": error}));
            }
        };
        ResponseTemplate::new(200)
            .set_body_json(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }
}

/// A JSON-RPC MCP server that answers in plain JSON. Each list and read carries `ttlMs: 600000`
/// and the server's request count, so a cached answer shows as a repeat.
pub async fn json_server() -> MockServer {
    let server = MockServer::start().await;
    let rpc = Rpc {
        count: Arc::new(AtomicUsize::new(0)),
    };
    Mock::given(method("POST"))
        .respond_with(rpc)
        .mount(&server)
        .await;
    for verb in ["GET", "DELETE"] {
        Mock::given(method(verb))
            .respond_with(ResponseTemplate::new(405))
            .mount(&server)
            .await;
    }
    server
}
