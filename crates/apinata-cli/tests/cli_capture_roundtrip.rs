//! The capture round trip: record through the proxy, import the HAR, send with the secret.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use crate::cli_capture::{Capture, proxied};
use crate::common::apinata;
use std::time::Duration;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

#[cfg(unix)]
#[tokio::test]
async fn capture_import_then_run_with_one_folded_secret_variable() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/json")
                .set_body_string("{\"ok\":true}"),
        )
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let mut c = Capture::start(dir.path(), &[]).await;
    let client = proxied(c.addr);
    for (path, token) in [("/me", "tok-A-1111"), ("/orders", "tok-B-2222")] {
        let reply = client
            .get(format!("{}{path}", server.uri()))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 200);
        c.line_with(&format!("{path} -> 200")).await;
    }
    let s = c.interrupt().await;
    assert_eq!(s.code, Some(0), "{}", s.stderr);
    assert!(
        s.stdout
            .contains("Next: apinata import collection capture.har"),
        "{}",
        s.stdout
    );

    let har = std::fs::read_to_string(dir.path().join("capture.har")).unwrap();
    assert!(
        !har.contains("tok-A-1111") && !har.contains("tok-B-2222"),
        "{har}"
    );
    assert_eq!(har.matches("Bearer [redacted]").count(), 2, "{har}");

    let into = dir.path().join("cols");
    std::fs::create_dir(&into).unwrap();
    apinata()
        .current_dir(dir.path())
        .args([
            "import",
            "collection",
            "capture.har",
            "--name",
            "captured",
            "--into",
        ])
        .arg(&into)
        .timeout(Duration::from_secs(60))
        .assert()
        .code(0);
    let roots: Vec<_> = std::fs::read_dir(&into)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(roots.len(), 1, "{roots:?}");
    let root = &roots[0];
    let env = std::fs::read_to_string(root.join("environments").join("Capture.yml")).unwrap();
    assert_eq!(
        env.matches("127_0_0_1_token").count(),
        1,
        "both redacted tokens fold into one variable:\n{env}"
    );
    assert!(env.contains("secret: true"), "{env}");
    assert!(!env.contains("[redacted]"), "{env}");

    let before = server.received_requests().await.unwrap().len();
    apinata()
        .arg("run")
        .arg(root)
        .args(["--env", "Capture", "--env-var", "127_0_0_1_token=s3cret"])
        .timeout(Duration::from_secs(60))
        .assert()
        .code(0);
    let sent = server.received_requests().await.unwrap();
    let replayed: Vec<String> = sent[before..]
        .iter()
        .map(|r| {
            r.headers
                .get("authorization")
                .map(|v| v.to_str().unwrap().to_owned())
                .unwrap_or_default()
        })
        .collect();
    assert_eq!(
        replayed,
        vec!["Bearer s3cret".to_owned(); 2],
        "{replayed:?}"
    );
}
