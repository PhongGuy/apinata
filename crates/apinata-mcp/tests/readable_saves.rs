//! An edit whose file would not read back is refused and dropped, and the file keeps its bytes.

use crate::common;

use common::{ROOT, TestServer, request};
use serde_json::json;
use std::fs;

const REFUSED: &str = "not saved: the file would not read back correctly (note)";

/// `1` and `1.0` are two keys that are both written `1`.
const ALIKE: &str = "note:\n  1: a\n  1.0: b\n";

#[tokio::test]
async fn an_edit_that_would_not_read_back_is_refused_and_dropped() {
    let r = format!("{}{ALIKE}", request("r", 1, "GET", "http://localhost/a"));
    let dev = format!("name: dev\nvariables:\n  - name: host\n    value: old\n{ALIKE}");
    let server = TestServer::start(&[
        ("opencollection.yml", ROOT),
        ("r.yml", &r),
        ("environments/dev.yml", &dev),
    ])
    .await;
    let read = |rel: &str| fs::read_to_string(server.root().join(rel)).expect("read");

    let edit = json!({"path": "r.yml", "url": "http://localhost/b"});
    let error = server.err("update_request", edit).await;
    assert!(
        error.contains("r.yml") && error.contains(REFUSED),
        "{error}"
    );
    assert_eq!(read("r.yml"), r);
    let kept = server.ok("read_request", json!({"path": "r.yml"})).await;
    assert_eq!(kept["url"], "http://localhost/a");

    let edit = json!({"name": "dev", "set": [{"name": "host", "value": "new"}]});
    let error = server.err("update_environment", edit).await;
    assert!(error.contains("dev") && error.contains(REFUSED), "{error}");
    assert_eq!(read("environments/dev.yml"), dev);
    let kept = server.ok("read_environment", json!({"name": "dev"})).await;
    assert_eq!(kept["variables"][0]["value"], "old", "{kept}");
}
