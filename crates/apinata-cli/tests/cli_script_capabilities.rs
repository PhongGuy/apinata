//! Script packages and file access in `apinata run`: off by default, granted by flag.

use crate::common;

use common::{ROOT, apinata, column, run_json, write_tree};
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

const PAD: &str = "test('pad', () => expect(require('left-pad')('a')).to.equal('-a'))";
const READ: &str =
    "test('read', () => expect(require('fs').readFileSync('data.txt', 'utf8')).to.equal('d'))";
const WRITE: &str = "require('fs').writeFileSync('out/a.txt', require('fs').readFileSync('data.txt', 'utf8') + 'x')";

fn request(url: &str, kind: &str, code: &str) -> String {
    format!(
        "info:\n  name: R\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{url}/ok\"\nruntime:\n  scripts:\n    - type: {kind}\n      code: |-\n        {code}\n"
    )
}

fn collection(url: &str, kind: &str, code: &str) -> tempfile::TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("r.yml", &request(url, kind, code)),
        ("data.txt", "d"),
        ("out/keep", ""),
        (
            "node_modules/left-pad/package.json",
            "{\"name\":\"left-pad\",\"main\":\"index.js\"}",
        ),
        (
            "node_modules/left-pad/index.js",
            "module.exports = (s) => '-' + s;",
        ),
    ])
}

async fn server() -> MockServer {
    let s = MockServer::start().await;
    Mock::given(path("/ok"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&s)
        .await;
    s
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn packages_load_only_with_allow_packages() {
    let s = server().await;
    let dir = collection(&s.uri(), "tests", PAD);
    let (_, off) = run_json(dir.path(), &[]);
    assert_ne!(column(&off, "outcome"), ["passed"], "{off}");
    let (code, on) = run_json(dir.path(), &["--allow-packages"]);
    assert_eq!(column(&on, "outcome"), ["passed"], "{on}");
    assert_eq!(code, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn files_are_read_only_with_allow_fs() {
    let s = server().await;
    let dir = collection(&s.uri(), "tests", READ);
    let (_, off) = run_json(dir.path(), &[]);
    assert_ne!(column(&off, "outcome"), ["passed"], "{off}");
    let (_, on) = run_json(dir.path(), &["--allow-fs"]);
    assert_eq!(column(&on, "outcome"), ["passed"], "{on}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn allow_fs_write_writes_inside_its_folder_and_implies_reading() {
    let s = server().await;
    for given in ["out", "./out"] {
        let dir = collection(&s.uri(), "before-request", WRITE);
        let (code, report) = run_json(dir.path(), &["--allow-fs-write", given]);
        assert_eq!(column(&report, "outcome"), ["passed"], "{given}: {report}");
        assert_eq!(code, 0);
        let written = std::fs::read_to_string(dir.path().join("out/a.txt")).unwrap();
        assert_eq!(written, "dx", "{given}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bad_write_folder_is_a_usage_error_and_nothing_is_sent() {
    let s = server().await;
    let dir = collection(&s.uri(), "before-request", WRITE);
    std::fs::create_dir(dir.path().join(".hidden")).unwrap();
    let outside = tempfile::tempdir().unwrap();
    let absolute = outside.path().to_str().unwrap().to_owned();
    for bad in [
        ".",
        "../x",
        ".hidden",
        "node_modules",
        "missing",
        absolute.as_str(),
    ] {
        let out = apinata()
            .arg("run")
            .arg(dir.path())
            .args(["--allow-fs-write", bad])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(3), "{bad}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(&format!("error: --allow-fs-write {bad}: ")),
            "{bad}: {stderr}"
        );
    }
    assert!(s.received_requests().await.unwrap_or_default().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_capability_hints_at_its_flag() {
    let s = server().await;
    let cases: [(&str, &[&str], &str); 3] = [
        ("require('left-pad')", &[], "--allow-packages"),
        (
            "try { require('fs').readFileSync('data.txt') } catch (e) {}",
            &[],
            "--allow-fs ",
        ),
        (
            "require('fs').writeFileSync('out/a.txt', 'x')",
            &["--allow-fs"],
            "--allow-fs-write",
        ),
    ];
    for (code, flags, flag) in cases {
        let dir = collection(&s.uri(), "before-request", code);
        let (_, report) = run_json(dir.path(), flags);
        let hint = &column(&report, "hint")[0];
        assert!(hint.contains(flag), "{code}: {hint}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_text_report_prints_the_hint() {
    let s = server().await;
    let dir = collection(&s.uri(), "before-request", "require('left-pad')");
    let out = apinata().arg("run").arg(dir.path()).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("hint: pass --allow-packages"), "{stdout}");
}
