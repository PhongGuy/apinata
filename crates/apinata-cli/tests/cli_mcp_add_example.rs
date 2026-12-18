//! `add_example` over the real stdio transport: the largest body the tool takes arrives
//! however JSON escapes it.

use crate::common;

use std::time::Duration;

use common::{ROOT, write_tree};
use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use rmcp::transport::TokioChildProcess;
use serde_json::{Value, json};

const REQUEST: &str = "info:\n  name: r\n  type: http\n  seq: 1\n\nhttp:\n  method: GET\n  url: http://127.0.0.1:9/ping\n";

/// One byte under the tool's 2 MiB body limit.
const NEAR_LIMIT: usize = 2 * 1024 * 1024 - 1;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_largest_body_arrives_even_when_every_byte_is_escaped() {
    let dir = write_tree(&[("opencollection.yml", ROOT), ("r.yml", REQUEST)]);
    let mut cmd = common::apinata_tokio();
    cmd.arg("mcp")
        .arg("--collection")
        .arg(dir.path())
        .current_dir(dir.path())
        .kill_on_drop(true);
    // U+0001 is six bytes in JSON (`\u0001`), the most one byte can cost: about 12 MiB on
    // the wire, under the transport's 16 MiB line limit.
    let body = "\u{1}".repeat(NEAR_LIMIT);
    let Value::Object(args) = json!({"path": "r.yml", "name": "big", "status": 200, "body": body})
    else {
        unreachable!("a literal object")
    };
    let exchange = async {
        let client =
            ().serve(TokioChildProcess::new(cmd).expect("spawns"))
                .await
                .expect("handshake");
        let call = CallToolRequestParams::new("add_example").with_arguments(args);
        let result = client.call_tool(call).await.expect("call");
        assert_ne!(result.is_error, Some(true), "{:?}", result.content);
        let added = result.structured_content.expect("structured content");
        assert_eq!(added["name"], "big");
        client.cancel().await.expect("closes");
    };
    tokio::time::timeout(Duration::from_secs(120), exchange)
        .await
        .expect("the stdio exchange finishes within 120 s");
    let saved = std::fs::read_to_string(dir.path().join("r.yml")).expect("read");
    assert!(saved.contains("name: big"), "the example was not written");
}
