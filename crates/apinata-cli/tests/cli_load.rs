//! Load mode of `apinata run` against a mock server: flags, reports, host consent, exit codes.

use crate::common;

use common::{ROOT, apinata, check, get, write_tree};
use serde_json::Value;
use std::path::Path;
use tempfile::TempDir;
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn iterations_are_a_total_across_users() {
    let s = server().await;
    let dir = collection(&format!("{}/ok", s.uri()), 3);
    let (code, stdout, stderr) = load(
        dir.path(),
        &["--users", "7", "--iterations", "21", "--format", "json"],
    );
    assert_eq!(code, 0, "{stderr}");
    let report = json_of(&stdout);
    assert_eq!(report["iterations"], 21);
    assert_eq!(report["counts"]["sent"], 63);
    assert_eq!(report["counts"]["passed"], 63);
    assert_eq!(report["users"], 7);
    assert_eq!(report["stop"]["reason"], "completed");
    assert!(
        stderr.contains("Load test running: 7 users; Ctrl+C stops it and prints the report"),
        "{stderr}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_folder_warns_in_a_load_run_only() {
    const WARNING: &str = "warning: --allow-fs-write has no effect in a load run";
    let s = server().await;
    let dir = collection(&format!("{}/ok", s.uri()), 1);
    std::fs::create_dir(dir.path().join("out")).unwrap();
    let (code, _, stderr) = load(
        dir.path(),
        &[
            "--users",
            "1",
            "--iterations",
            "1",
            "--allow-fs-write",
            "out",
        ],
    );
    assert_eq!(code, 0, "{stderr}");
    assert!(stderr.contains(WARNING), "{stderr}");
    let (code, _, stderr) = load(dir.path(), &["--allow-fs-write", "out"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(!stderr.contains(WARNING), "{stderr}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_done_when_command_runs_for_its_duration_and_prints_the_text_report() {
    let s = server().await;
    let dir = collection(&format!("{}/ok", s.uri()), 2);
    let started = std::time::Instant::now();
    let (code, stdout, stderr) = load(
        dir.path(),
        &["--users", "20", "--duration", "2s", "--delay", "50"],
    );
    assert_eq!(code, 0, "{stderr}");
    assert!(started.elapsed() >= std::time::Duration::from_secs(2));
    assert!(
        stdout.starts_with("Load test: 20 users, for 2s, closed model\n"),
        "{stdout}"
    );
    assert!(
        stdout.contains("Failed: 0 (0.0%)  Errored: 0 (0.0%)"),
        "{stdout}"
    );
    assert!(stdout.contains("Latency ms: p50 "), "{stdout}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failing_check_exits_1_and_the_reporter_file_holds_the_json() {
    let s = server().await;
    let dir = collection(&format!("{}/missing", s.uri()), 1);
    let file = dir.path().join("load.json");
    let file_arg = file.to_str().expect("utf-8 path");
    let (code, _, stderr) = load(
        dir.path(),
        &[
            "--users",
            "2",
            "--iterations",
            "4",
            "--reporter-json",
            file_arg,
        ],
    );
    assert_eq!(code, 1, "{stderr}");
    let report = json_of(&std::fs::read_to_string(&file).expect("reporter file"));
    assert_eq!(report["counts"]["failed"], 4);
    assert_eq!(report["statuses"]["404"], 4);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reporter_json_on_stdout_moves_the_text_report_to_stderr() {
    let s = server().await;
    let dir = collection(&format!("{}/ok", s.uri()), 1);
    let (code, stdout, stderr) = load(
        dir.path(),
        &["--users", "2", "--iterations", "2", "--reporter-json", "-"],
    );
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(json_of(&stdout)["counts"]["sent"], 2);
    assert!(
        stderr.contains("Load test: 2 users, up to 2 iterations, closed model"),
        "{stderr}"
    );
    assert!(!dir.path().join("-").exists());
}

#[test]
fn a_load_run_without_a_bound_is_a_usage_error() {
    let dir = collection("http://127.0.0.1:9/ok", 1);
    let (code, stdout, stderr) = load(dir.path(), &["--users", "2"]);
    assert_eq!(code, 3);
    assert!(stdout.is_empty(), "{stdout}");
    assert!(
        stderr.contains("a load run needs a duration or an iteration count above zero"),
        "{stderr}"
    );
    let (code, _, stderr) = load(
        dir.path(),
        &["--users", "2", "--duration", "2s", "--ramp-up", "2s"],
    );
    assert_eq!(code, 3);
    assert!(
        stderr.contains("the ramp-up must be shorter than the duration"),
        "{stderr}"
    );
}

#[test]
fn an_unconfirmed_remote_host_is_refused_with_the_flags_that_confirm_it() {
    let dir = collection("http://remote.test/a", 1);
    let (code, stdout, stderr) = load(dir.path(), &["--users", "2", "--iterations", "2"]);
    assert_eq!(code, 3, "{stderr}");
    assert!(stdout.is_empty(), "{stdout}");
    assert!(stderr.contains("not confirmed: remote.test"), "{stderr}");
    assert!(
        stderr.contains("hint: confirm with --load-host remote.test"),
        "{stderr}"
    );
    assert!(!stderr.contains("Load test running"), "{stderr}");
}

#[test]
fn an_unconfirmed_pac_host_is_refused_with_the_flag_that_confirms_it() {
    let dir = collection("http://127.0.0.1:9/a", 1);
    let pac = ["--proxy-pac", "http://pac.remote.test/p.pac"];
    let (code, _, stderr) = load(
        dir.path(),
        &[&["--users", "2", "--iterations", "2"][..], &pac].concat(),
    );
    assert_eq!(code, 3, "{stderr}");
    assert!(
        stderr.contains("not confirmed: pac.remote.test"),
        "{stderr}"
    );
    assert!(
        stderr.contains("hint: confirm with --load-host pac.remote.test"),
        "{stderr}"
    );
}

const SECRET_ENV: &str =
    "name: dev\nvariables:\n  - name: sub\n    secret: true\n  - name: token\n    secret: true\n";

/// A collection whose requests take their host from the secret `sub` and send the secret
/// `token` as a header: `/ok` on `port`, then a refused connection on port 1.
fn secret_collection(host: &str, port: u16) -> TempDir {
    let request = |name: &str, seq: u32, url: String| {
        format!(
            "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: GET\n  url: \"{url}\"\n  headers:\n    - name: X-Token\n      value: \"{{{{token}}}}\"\n"
        )
    };
    let ok = request("ok", 1, format!("http://{host}:{port}/ok"));
    let down = request("down", 2, format!("http://{host}:1/down"));
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", SECRET_ENV),
        ("ok.yml", &ok),
        ("down.yml", &down),
    ])
}

#[test]
fn a_host_from_a_secret_is_left_out_of_the_flags_and_its_value_never_shown() {
    let dir = secret_collection("{{sub}}", 9);
    let args = [
        "--users",
        "2",
        "--iterations",
        "2",
        "--env",
        "dev",
        "--env-var",
        "sub=sub-canary-3e8b.test",
        "--env-var",
        "token=tok-canary-91c2",
    ];
    let (code, stdout, stderr) = load(dir.path(), &args);
    assert_eq!(code, 3, "{stderr}");
    assert!(!stderr.contains("--load-host [redacted]"), "{stderr}");
    assert!(
        stderr.contains(
            "a host from a secret value must be confirmed by passing that value to --load-host"
        ),
        "{stderr}"
    );
    assert!(!(stdout + &stderr).contains("canary"), "{stderr}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn secret_values_reach_no_output_and_no_report_of_a_load_run() {
    let s = server().await;
    let dir = secret_collection("{{sub}}.localhost", s.address().port());
    let json_file = dir.path().join("load.json");
    let secrets = [
        "--env",
        "dev",
        "--env-var",
        "sub=sub-canary-3e8b",
        "--env-var",
        "token=tok-canary-91c2",
    ];
    let base = ["--users", "2", "--iterations", "4"];
    let reporter = ["--reporter-json", json_file.to_str().unwrap()];
    let text = load(dir.path(), &[&base[..], &secrets, &reporter].concat());
    let json = load(
        dir.path(),
        &[&base[..], &secrets, &["--format", "json"]].concat(),
    );
    // The down request errors with its URL in the message, so the redaction is exercised.
    assert_eq!((text.0, json.0), (1, 1), "{}{}", text.2, json.2);
    assert!(text.1.contains("down.yml"), "{}", text.1);
    let file = std::fs::read_to_string(&json_file).expect("the reporter file");
    let seen = s.received_requests().await.unwrap();
    assert!(seen.iter().any(|r| {
        r.headers
            .get("x-token")
            .is_some_and(|v| v == "tok-canary-91c2")
    }));
    for (what, out) in [
        ("text stdout", &text.1),
        ("text stderr", &text.2),
        ("json stdout", &json.1),
        ("json stderr", &json.2),
        ("reporter file", &file),
    ] {
        assert!(!out.contains("canary"), "{what}: {out}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_redirect_to_an_unconfirmed_host_stops_the_run_with_exit_1() {
    let s = server().await;
    let dir = collection(&format!("{}/go", s.uri()), 1);
    let (code, stdout, stderr) = load(
        dir.path(),
        &["--users", "2", "--iterations", "10", "--format", "json"],
    );
    assert_eq!(code, 1, "{stderr}");
    let report = json_of(&stdout);
    assert_eq!(report["stop"]["reason"], "host_refused");
    assert_eq!(report["stop"]["host"], "remote.test");
}

/// The report with every timing-dependent number replaced, so the snapshot is stable.
fn scrubbed(mut report: Value) -> Value {
    fn walk(v: &mut Value) {
        match v {
            Value::Object(map) => {
                for (key, value) in map.iter_mut() {
                    if matches!(
                        key.as_str(),
                        "latency_ms"
                            | "elapsed_ms"
                            | "requests_per_second"
                            | "peak_users"
                            | "points"
                            | "late"
                    ) {
                        *value = Value::String("[scrubbed]".into());
                    } else {
                        walk(value);
                    }
                }
            }
            Value::Array(items) => items.iter_mut().for_each(walk),
            _ => {}
        }
    }
    walk(&mut report);
    report
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_json_report_keeps_its_shape() {
    let s = server().await;
    let dir = collection(&format!("{}/ok", s.uri()), 2);
    let (code, stdout, stderr) = load(
        dir.path(),
        &["--users", "2", "--iterations", "4", "--format", "json"],
    );
    assert_eq!(code, 0, "{stderr}");
    insta::assert_json_snapshot!("load_report", scrubbed(json_of(&stdout)));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_c_prints_the_partial_report_and_exits_130() {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
    let s = server().await;
    let dir = collection(&format!("{}/ok", s.uri()), 1);
    let mut child = common::apinata_tokio()
        .arg("run")
        .arg(dir.path())
        .args([
            "--no-scripts",
            "--users",
            "2",
            "--duration",
            "30s",
            "--delay",
            "20",
            "--format",
            "json",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawns");
    let mut stderr = BufReader::new(child.stderr.take().expect("stderr")).lines();
    let started = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while let Some(line) = stderr.next_line().await.expect("reads") {
            if line.starts_with("Load test running") {
                return true;
            }
        }
        false
    })
    .await
    .expect("start line within 20s");
    assert!(started, "the run never started");
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let pid = child.id().expect("pid").to_string();
    let killed = std::process::Command::new("kill")
        .args(["-INT", &pid])
        .status()
        .expect("kill");
    assert!(killed.success());
    let mut stdout = String::new();
    let mut out = child.stdout.take().expect("stdout");
    let status = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        out.read_to_string(&mut stdout).await.expect("reads stdout");
        child.wait().await.expect("waits")
    })
    .await
    .expect("exits within 20s of SIGINT");
    assert_eq!(status.code(), Some(130), "{stdout}");
    let report = json_of(&stdout);
    assert_eq!(report["stop"]["reason"], "cancelled");
    assert!(report["counts"]["sent"].as_u64().expect("sent") > 0);
}

// The first Ctrl+C ends a load run in milliseconds, so a reporter file that is a FIFO with no
// reader holds the process after it; only the second Ctrl+C can then end it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_ctrl_c_exits_130_while_the_first_is_still_finishing() {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
    let s = server().await;
    let dir = collection(&format!("{}/ok", s.uri()), 1);
    let fifo = dir.path().join("report.fifo");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo");
    assert!(made.success());
    let mut child = common::apinata_tokio()
        .arg("run")
        .arg(dir.path())
        .args([
            "--no-scripts",
            "--users",
            "2",
            "--duration",
            "120s",
            "--delay",
            "20",
            "--format",
            "json",
            "--reporter-json",
        ])
        .arg(&fifo)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawns");
    let mut stderr = BufReader::new(child.stderr.take().expect("stderr")).lines();
    let started = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while let Some(line) = stderr.next_line().await.expect("reads") {
            if line.starts_with("Load test running") {
                return true;
            }
        }
        false
    })
    .await
    .expect("start line within 20s");
    assert!(started, "the run never started");
    let pid = child.id().expect("pid").to_string();
    let interrupt = || {
        let sent = std::process::Command::new("kill")
            .args(["-INT", &pid])
            .status()
            .expect("kill");
        assert!(sent.success());
    };
    interrupt();
    // The report on stdout shows the first signal was handled; the FIFO write comes after it.
    let mut out = child.stdout.take().expect("stdout");
    let mut stdout = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        let mut chunk = [0u8; 4096];
        while !String::from_utf8_lossy(&stdout).contains("\"cancelled\"") {
            let n = out.read(&mut chunk).await.expect("reads stdout");
            assert!(n > 0, "stdout closed before the report");
            stdout.extend_from_slice(&chunk[..n]);
        }
    })
    .await
    .expect("the partial report within 20s of the first SIGINT");
    interrupt();
    let status = tokio::time::timeout(std::time::Duration::from_secs(15), child.wait())
        .await
        .expect("exits within 15s of the second SIGINT")
        .expect("waits");
    assert_eq!(status.code(), Some(130));
}

#[test]
fn run_help_documents_load_mode() {
    let out = apinata().args(["run", "--help"]).output().expect("runs");
    let help = String::from_utf8_lossy(&out.stdout);
    for needle in [
        "--users <N>",
        "--duration <T>",
        "--ramp-up <T>",
        "--load-host <HOST>",
        "In a load test (--users):",
    ] {
        assert!(help.contains(needle), "{needle} missing from:\n{help}");
    }
}

#[test]
fn a_load_run_that_matches_no_tag_says_so_as_a_plain_run_does() {
    let dir = collection("http://127.0.0.1:9/ok", 1);
    let (plain_code, _, plain_err) = load(dir.path(), &["--tags", "nope"]);
    let (code, stdout, stderr) = load(
        dir.path(),
        &["--users", "2", "--iterations", "1", "--tags", "nope"],
    );
    assert_eq!(plain_code, 3, "{plain_err}");
    assert_eq!(code, 3, "{stderr}");
    assert_eq!(stderr, plain_err);
    assert!(stdout.is_empty(), "{stdout}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tests_only_names_the_requests_it_left_out() {
    let server = server().await;
    let url = format!("{}/ok", server.uri());
    let tested = get("Tested", 1, &url, &check("res.status", "eq", "200"));
    let untested = get("Untested", 2, &url, "");
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("tested.yml", tested.as_str()),
        ("untested.yml", untested.as_str()),
    ]);
    let (code, _, stderr) = load(
        dir.path(),
        &["--users", "1", "--iterations", "1", "--tests-only"],
    );
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stderr.contains("Skipped 1 request without tests"),
        "{stderr}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fail_on_status_judges_each_load_request() {
    let server = server().await;
    // The mock answers an unmounted path with 404, and the request asserts nothing of its own.
    let request = get("Missing", 1, &format!("{}/missing", server.uri()), "");
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("missing.yml", request.as_str()),
    ]);
    let args = ["--users", "2", "--iterations", "2", "--format", "json"];
    let (code, stdout, stderr) = load(dir.path(), &args);
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(json_of(&stdout)["counts"]["failed"], 0);
    let mut judged = args.to_vec();
    judged.push("--fail-on-status");
    let (code, stdout, stderr) = load(dir.path(), &judged);
    assert_eq!(code, 1, "{stderr}");
    assert!(
        json_of(&stdout)["counts"]["failed"]
            .as_u64()
            .expect("failed")
            > 0
    );
}

#[test]
fn limit_flags_need_users_and_refuse_bad_values() {
    let dir = collection("http://127.0.0.1:9/ok", 1);
    let run = ["--users", "2", "--iterations", "1"];
    let alone: &[&[&str]] = &[
        &["--max-p95", "300"],
        &["--max-p99", "300"],
        &["--max-avg", "300"],
        &["--max-error-rate", "5"],
        &["--min-rps", "10"],
    ];
    let bad: &[&[&str]] = &[
        &["--max-p95", "0"],
        &["--max-p99", "1.5"],
        &["--max-avg", "fast"],
        &["--max-error-rate", "101"],
        &["--max-error-rate", "NaN"],
        &["--min-rps", "0"],
        &["--min-rps", "inf"],
    ];
    let mut cases: Vec<Vec<&str>> = alone.iter().map(|a| a.to_vec()).collect();
    cases.extend(bad.iter().map(|b| [&run[..], *b].concat()));
    for args in cases {
        let (code, stdout, stderr) = load(dir.path(), &args);
        assert_eq!(code, 3, "{args:?}: {stderr}");
        assert!(stdout.is_empty(), "{args:?}: {stdout}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_breached_limit_exits_1_and_names_the_limit() {
    let s = server().await;
    let dir = collection(&format!("{}/ok", s.uri()), 1);
    let (code, stdout, stderr) = load(
        dir.path(),
        &["--users", "2", "--iterations", "4", "--min-rps", "1000000"],
    );
    assert_eq!(code, 1, "{stderr}");
    assert!(stdout.contains("\nLimits:\n  rps "), "{stdout}");
    assert!(
        stdout.contains(", limit 1000000.0/s: failed by "),
        "{stdout}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn met_limits_exit_0_and_the_json_carries_each_verdict() {
    let s = server().await;
    let dir = collection(&format!("{}/ok", s.uri()), 1);
    let (code, stdout, stderr) = load(
        dir.path(),
        &[
            "--users",
            "2",
            "--iterations",
            "4",
            "--format",
            "json",
            "--max-p95",
            "60000",
            "--max-p99",
            "60000",
            "--max-avg",
            "60000",
            "--max-error-rate",
            "5",
            "--min-rps",
            "0.001",
        ],
    );
    assert_eq!(code, 0, "{stderr}");
    let report = json_of(&stdout);
    let limits = report["limits"].as_array().expect("limits array");
    let metrics: Vec<&str> = limits
        .iter()
        .map(|l| l["metric"].as_str().unwrap())
        .collect();
    assert_eq!(
        metrics,
        [
            "p95_ms",
            "p99_ms",
            "mean_ms",
            "error_rate",
            "requests_per_second"
        ]
    );
    assert!(limits.iter().all(|l| l["passed"] == true), "{report}");
    assert_eq!(limits[0]["limit"], 60000.0);
    assert_eq!(limits[3]["limit"], 0.05);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_error_rate_limit_decides_whether_failing_requests_fail_the_run() {
    let s = server().await;
    // Every request gets a 404 and fails its status assertion: an error rate of 100%.
    let dir = collection(&format!("{}/missing", s.uri()), 1);
    let base = ["--users", "2", "--iterations", "4"];
    let (code, _, stderr) = load(dir.path(), &base);
    assert_eq!(code, 1, "{stderr}");
    let (code, stdout, stderr) = load(
        dir.path(),
        &[&base[..], &["--max-error-rate", "100"][..]].concat(),
    );
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stdout.contains("  error rate 100.0%, limit 100.0%: met"),
        "{stdout}"
    );
    let (code, _, stderr) = load(
        dir.path(),
        &[&base[..], &["--max-error-rate", "50"][..]].concat(),
    );
    assert_eq!(code, 1, "{stderr}");
}

#[test]
fn run_help_documents_the_limits() {
    let out = apinata().args(["run", "--help"]).output().expect("runs");
    let help = String::from_utf8_lossy(&out.stdout);
    for needle in [
        "--max-p95 <MS>",
        "--max-p99 <MS>",
        "--max-avg <MS>",
        "--max-error-rate <PCT>",
        "--min-rps <N>",
        "limit not met",
    ] {
        assert!(help.contains(needle), "{needle} missing from:\n{help}");
    }
}

#[test]
fn profile_flags_need_users_and_refuse_bad_values() {
    let dir = collection("http://127.0.0.1:9/ok", 1);
    let run = ["--users", "4", "--duration", "60s"];
    let alone: &[&[&str]] = &[
        &["--profile", "spike"],
        &["--base-users", "2"],
        &["--spike-at", "5s"],
        &["--spike-for", "5s"],
        &["--hold", "5s"],
        &["--ramp-down", "5s"],
        &["--stages", "0s:2"],
    ];
    let bad: &[&[&str]] = &[
        &["--profile", "wave"],
        &["--base-users", "x"],
        &["--base-users", "257"],
        &["--spike-at", "1.5s"],
        &["--stages", "5x:3"],
        &["--stages", ""],
    ];
    let mut cases: Vec<Vec<&str>> = alone.iter().map(|a| a.to_vec()).collect();
    cases.extend(bad.iter().map(|b| [&run[..], *b].concat()));
    for args in cases {
        let (code, stdout, stderr) = load(dir.path(), &args);
        assert_eq!(code, 3, "{args:?}: {stderr}");
        assert!(stdout.is_empty(), "{args:?}: {stdout}");
    }
}

#[test]
fn a_flag_outside_its_profile_is_refused_in_its_own_words() {
    let dir = collection("http://127.0.0.1:9/ok", 1);
    let cases: &[(&[&str], &str)] = &[
        (
            &["--profile", "peak", "--spike-at", "5s"],
            "--spike-at cannot be used with the peak profile",
        ),
        (
            &["--profile", "peak", "--spike-for", "5s"],
            "--spike-for cannot be used with the peak profile",
        ),
        (
            &["--profile", "spike", "--ramp-up", "5s"],
            "--ramp-up cannot be used with the spike profile",
        ),
        (
            &["--profile", "spike", "--ramp-down", "5s"],
            "--ramp-down cannot be used with the spike profile",
        ),
        (
            &["--profile", "fixed", "--ramp-up", "5s"],
            "--ramp-up cannot be used with the fixed profile",
        ),
        (
            &["--profile", "fixed", "--base-users", "2"],
            "--base-users cannot be used with the fixed profile",
        ),
        (
            &["--hold", "5s"],
            "--hold cannot be used with the fixed profile",
        ),
        (
            &["--ramp-up", "2s", "--ramp-down", "2s"],
            "--ramp-down cannot be used with the ramp-up profile",
        ),
        (
            &["--profile", "ramp-up"],
            "--profile ramp-up needs --ramp-up",
        ),
    ];
    for (flags, message) in cases {
        let args = [&["--users", "10", "--duration", "60s"][..], *flags].concat();
        let (code, stdout, stderr) = load(dir.path(), &args);
        assert_eq!(code, 3, "{flags:?}: {stderr}");
        assert!(stderr.contains(message), "{flags:?}: {stderr}");
        assert!(stdout.is_empty(), "{flags:?}: {stdout}");
    }
}

#[test]
fn stages_conflict_with_the_profile_flags() {
    let dir = collection("http://127.0.0.1:9/ok", 1);
    for flags in [
        &["--profile", "spike"][..],
        &["--ramp-up", "1s"],
        &["--base-users", "1"],
        &["--spike-at", "1s"],
        &["--spike-for", "1s"],
        &["--hold", "1s"],
        &["--ramp-down", "1s"],
    ] {
        let args = [
            &["--users", "4", "--duration", "60s", "--stages", "0s:2"][..],
            flags,
        ]
        .concat();
        let (code, _, stderr) = load(dir.path(), &args);
        assert_eq!(code, 3, "{flags:?}: {stderr}");
        assert!(
            stderr.contains("cannot be used with"),
            "{flags:?}: {stderr}"
        );
    }
}

#[test]
fn a_shape_core_refuses_is_named_before_anything_is_sent() {
    let dir = collection("http://127.0.0.1:9/ok", 1);
    let cases: &[(&[&str], &str)] = &[
        (
            &[
                "--users",
                "10",
                "--duration",
                "30s",
                "--profile",
                "spike",
                "--spike-at",
                "25s",
                "--spike-for",
                "10s",
            ],
            "the profile lasts 35s, longer than the duration 30s",
        ),
        (
            &["--users", "4", "--iterations", "10", "--profile", "spike"],
            "the spike profile needs --spike-at when the run has no duration",
        ),
        (
            &[
                "--users",
                "4",
                "--iterations",
                "10",
                "--profile",
                "peak",
                "--ramp-up",
                "1s",
            ],
            "the peak profile needs --hold when the run has no duration",
        ),
        (
            &["--users", "5", "--duration", "10s", "--stages", "0s:6"],
            "stage 1 targets 6 users, more than the run's 5 users",
        ),
        (
            &[
                "--users",
                "10",
                "--duration",
                "60s",
                "--profile",
                "spike",
                "--base-users",
                "10",
            ],
            "the base load must be below the peak of 10 users",
        ),
        (
            &["--users", "3", "--duration", "10s", "--stages", "0s:0"],
            "a load profile must reach at least 1 user",
        ),
    ];
    for (args, message) in cases {
        let (code, stdout, stderr) = load(dir.path(), args);
        assert_eq!(code, 3, "{args:?}: {stderr}");
        assert!(stderr.contains(message), "{args:?}: {stderr}");
        assert!(stdout.is_empty(), "{args:?}: {stdout}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spike_runs_its_stages_and_reports_each() {
    let s = server().await;
    let dir = collection(&format!("{}/ok", s.uri()), 1);
    let (code, stdout, stderr) = load(
        dir.path(),
        &[
            "--users",
            "4",
            "--duration",
            "3s",
            "--profile",
            "spike",
            "--base-users",
            "1",
            "--spike-at",
            "1s",
            "--spike-for",
            "1s",
            "--format",
            "json",
        ],
    );
    assert_eq!(code, 0, "{stderr}");
    let report = json_of(&stdout);
    let stage = |d: u64, n: u64| serde_json::json!({"duration_ms": d, "users": n});
    assert_eq!(report["profile"]["kind"], "spike");
    assert_eq!(
        report["profile"]["stages"],
        serde_json::json!([
            stage(0, 1),
            stage(1000, 1),
            stage(0, 4),
            stage(1000, 4),
            stage(0, 1)
        ])
    );
    let labels: Vec<Value> = report["by_stage"]
        .as_array()
        .expect("by_stage")
        .iter()
        .map(|r| r["stage"].clone())
        .collect();
    assert_eq!(
        labels,
        [
            serde_json::json!(2),
            serde_json::json!(4),
            serde_json::json!("tail")
        ]
    );
    assert_eq!(report["peak_users"], 4);
    assert_eq!(report["timeline"]["bucket_ms"], 1000);
    let (code, stdout, stderr) = load(dir.path(), &["--users", "2", "--stages", "1s:2"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stdout.starts_with("Load test: 2 users, stages profile, closed model\n"),
        "{stdout}"
    );
    assert!(stdout.contains("\nPer stage:\n  1 "), "{stdout}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_zero_ramp_up_profile_runs_as_the_fixed_one() {
    let s = server().await;
    let dir = collection(&format!("{}/ok", s.uri()), 1);
    let (code, stdout, stderr) = load(
        dir.path(),
        &[
            "--users",
            "2",
            "--iterations",
            "2",
            "--profile",
            "ramp-up",
            "--ramp-up",
            "0s",
            "--format",
            "json",
        ],
    );
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(json_of(&stdout)["profile"]["kind"], "fixed");
}

#[test]
fn run_help_documents_the_profiles() {
    let out = apinata().args(["run", "--help"]).output().expect("runs");
    let help = String::from_utf8_lossy(&out.stdout);
    for needle in [
        "--profile <KIND>",
        "--base-users <N>",
        "--spike-at <T>",
        "--spike-for <T>",
        "--hold <T>",
        "--ramp-down <T>",
        "--stages <T:N,...>",
    ] {
        assert!(help.contains(needle), "{needle} missing from:\n{help}");
    }
}
