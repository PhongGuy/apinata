//! Load mode of `apinata run` against a mock server: flags, reports, host consent, exit codes.

use crate::common;

use common::{ROOT, apinata, check, get, write_tree};
use serde_json::Value;
use std::path::Path;
use tempfile::TempDir;
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

#[expect(dead_code, reason = "the load-run tests that follow use it")]
async fn server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(path("/ok"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    Mock::given(path("/go"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", "http://remote.test/x"))
        .mount(&server)
        .await;
    server
}

/// A collection of `n` GETs to `url`, each asserting status 200.
fn collection(url: &str, n: u32) -> TempDir {
    let files: Vec<(String, String)> = (1..=n)
        .map(|i| {
            let text = get(&format!("R{i}"), i, url, &check("res.status", "eq", "200"));
            (format!("r{i}.yml"), text)
        })
        .collect();
    let mut tree: Vec<(&str, &str)> = vec![("opencollection.yml", ROOT)];
    tree.extend(files.iter().map(|(p, t)| (p.as_str(), t.as_str())));
    write_tree(&tree)
}

/// `apinata run <dir> --no-scripts <extra>`: the exit code, stdout and stderr.
fn load(dir: &Path, extra: &[&str]) -> (i32, String, String) {
    let out = apinata()
        .arg("run")
        .arg(dir)
        .arg("--no-scripts")
        .args(extra)
        .output()
        .expect("runs");
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (
        out.status.code().expect("exit code"),
        text(&out.stdout),
        text(&out.stderr),
    )
}

#[expect(dead_code, reason = "the load-run tests that follow use it")]
fn json_of(stdout: &str) -> Value {
    serde_json::from_str(stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"))
}

#[test]
fn every_refused_flag_conflicts_with_users() {
    let dir = collection("http://127.0.0.1:9/ok", 1);
    let refused: &[&[&str]] = &[
        &["--parallel", "2"],
        &["--bail"],
        &["--retries", "1"],
        &["--retry-delay", "5"],
        &["--retry-unsafe"],
        &["-i"],
        &["--body"],
        &["--filter", "x"],
        &["-o", "out.txt"],
        &["--reporter-junit", "j.xml"],
        &["--reporter-html", "h.html"],
        &["--report-omit-headers"],
        &["--report-omit-header", "x"],
        &["--report-omit-body"],
        &["--har", "h.har"],
        &["--save-example", "e"],
        &["--watch"],
        &["--cookie-jar", "jar.json"],
        &["--verbose"],
    ];
    for flags in refused {
        let mut args = vec!["--users", "2", "--iterations", "1"];
        args.extend_from_slice(flags);
        let (code, stdout, stderr) = load(dir.path(), &args);
        assert_eq!(code, 3, "{flags:?}: {stderr}");
        assert!(
            stderr.contains("cannot be used with"),
            "{flags:?}: {stderr}"
        );
        assert!(stdout.is_empty(), "{flags:?}: {stdout}");
    }
    // --keep-secrets needs --save-example, which conflicts, so it is refused either way.
    let (code, _, _) = load(
        dir.path(),
        &["--users", "2", "--iterations", "1", "--keep-secrets"],
    );
    assert_eq!(code, 3);
}

#[test]
fn load_flags_need_users_and_users_has_a_range() {
    let dir = collection("http://127.0.0.1:9/ok", 1);
    for args in [
        &["--duration", "5s"][..],
        &["--ramp-up", "1s"],
        &["--load-host", "example.com"],
        &["--users", "0", "--iterations", "1"],
        &["--users", "257", "--iterations", "1"],
        &["--users", "2", "--duration", "5x"],
    ] {
        let (code, stdout, stderr) = load(dir.path(), args);
        assert_eq!(code, 3, "{args:?}: {stderr}");
        assert!(stdout.is_empty(), "{args:?}: {stdout}");
    }
}
