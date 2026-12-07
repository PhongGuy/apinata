//! `apinata capture`: flags, setup errors, the printed lines and the saved file.
// The spawning helpers only run on unix, where the tests send SIGINT to the child.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use crate::common::{self, apinata};
use predicates::str::contains;
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout};

/// A spawned `apinata capture --port 0` working in `dir`, killed when dropped.
pub(crate) struct Capture {
    child: Child,
    pub(crate) addr: SocketAddr,
    out: Lines<BufReader<ChildStdout>>,
    seen: Vec<String>,
}

/// What a stopped capture left: its exit code and everything it printed.
pub(crate) struct Stopped {
    pub(crate) code: Option<i32>,
    #[cfg_attr(unix, expect(dead_code, reason = "read by the printed-line tests"))]
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

impl Capture {
    pub(crate) async fn start(dir: &Path, args: &[&str]) -> Capture {
        let mut child = common::apinata_tokio()
            .arg("capture")
            .args(args)
            .args(["--port", "0"])
            .current_dir(dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn");
        let mut out = BufReader::new(child.stdout.take().unwrap()).lines();
        let first = tokio::time::timeout(Duration::from_secs(30), out.next_line())
            .await
            .expect("a first line within 30 s")
            .unwrap()
            .expect("a first line");
        let addr = first
            .strip_prefix("Capturing on http://")
            .unwrap_or_else(|| panic!("first line: {first:?}"))
            .parse()
            .expect("addr");
        Capture {
            child,
            addr,
            out,
            seen: vec![first],
        }
    }

    /// The next stdout line containing `needle`, waiting up to 15 s.
    #[cfg_attr(unix, expect(dead_code, reason = "used by the printed-line tests"))]
    pub(crate) async fn line_with(&mut self, needle: &str) -> String {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let next = tokio::time::timeout_at(deadline, self.out.next_line())
                .await
                .unwrap_or_else(|_| panic!("no line with {needle:?}; saw {:?}", self.seen))
                .unwrap();
            let line = next
                .unwrap_or_else(|| panic!("stdout ended before {needle:?}; saw {:?}", self.seen));
            self.seen.push(line.clone());
            if line.contains(needle) {
                return line;
            }
        }
    }

    /// Sends SIGINT by the child's own PID and collects the rest of the output and the exit code.
    pub(crate) async fn interrupt(self) -> Stopped {
        let Capture {
            mut child,
            mut out,
            mut seen,
            ..
        } = self;
        let pid = child.id().expect("still running").to_string();
        let sent = tokio::process::Command::new("kill")
            .args(["-INT", &pid])
            .status()
            .await
            .unwrap();
        assert!(sent.success());
        let mut err_pipe = child.stderr.take().unwrap();
        let mut stderr = String::new();
        let drain = async {
            while let Some(line) = out.next_line().await.unwrap() {
                seen.push(line);
            }
            err_pipe.read_to_string(&mut stderr).await.unwrap();
        };
        tokio::time::timeout(Duration::from_secs(30), drain)
            .await
            .expect("output ends within 30 s");
        let status = tokio::time::timeout(Duration::from_secs(30), child.wait())
            .await
            .expect("exits within 30 s")
            .unwrap();
        Stopped {
            code: status.code(),
            stdout: seen.join("\n"),
            stderr,
        }
    }
}

#[cfg_attr(unix, expect(dead_code, reason = "used by the printed-line tests"))]
fn client() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_gzip()
        .no_brotli()
        .no_zstd()
        .no_deflate()
        .timeout(Duration::from_secs(20))
}

/// A client that sends every request through the proxy at `addr`.
#[cfg_attr(unix, expect(dead_code, reason = "used by the printed-line tests"))]
pub(crate) fn proxied(addr: SocketAddr) -> reqwest::Client {
    let proxy = reqwest::Proxy::all(format!("http://{addr}")).unwrap();
    client().proxy(proxy).build().unwrap()
}

/// A client that never uses a proxy.
#[cfg_attr(unix, expect(dead_code, reason = "used by the printed-line tests"))]
pub(crate) fn direct() -> reqwest::Client {
    client().no_proxy().build().unwrap()
}

pub(crate) fn har_entries(path: &Path) -> Vec<serde_json::Value> {
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    v["log"]["entries"].as_array().unwrap().clone()
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_non_loopback_bind_is_refused_with_exit_3() {
    let dir = tempfile::tempdir().unwrap();
    apinata()
        .current_dir(dir.path())
        .args(["capture", "--bind", "0.0.0.0", "--port", "0"])
        .timeout(Duration::from_secs(30))
        .assert()
        .code(3)
        .stderr(contains("--allow-non-loopback"));
    assert!(!dir.path().join("capture.har").exists());
}

#[test]
fn a_busy_port_exits_3_naming_it() {
    let dir = tempfile::tempdir().unwrap();
    let held = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = held.local_addr().unwrap().port().to_string();
    apinata()
        .current_dir(dir.path())
        .args(["capture", "--port", &port])
        .timeout(Duration::from_secs(30))
        .assert()
        .code(3)
        .stderr(contains(format!("127.0.0.1:{port}")));
    assert!(!dir.path().join("capture.har").exists());
}

#[test]
fn a_bad_upstream_exits_3() {
    let dir = tempfile::tempdir().unwrap();
    for url in ["ftp://a.test", "http://0.0.0.0:9", "http://[::]:9"] {
        apinata()
            .current_dir(dir.path())
            .args(["capture", "--port", "0", "--upstream", url])
            .timeout(Duration::from_secs(30))
            .assert()
            .code(3)
            .stderr(contains("bad upstream"));
    }
}

#[test]
fn an_existing_out_file_exits_3_and_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("mine.har");
    std::fs::write(&out, "keep me").unwrap();
    apinata()
        .current_dir(dir.path())
        .args(["capture", "--port", "0", "--out", "mine.har"])
        .timeout(Duration::from_secs(30))
        .assert()
        .code(3)
        .stderr(contains("--force"));
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "keep me");
}

#[test]
fn an_out_folder_that_does_not_exist_exits_3_at_start() {
    let dir = tempfile::tempdir().unwrap();
    apinata()
        .current_dir(dir.path())
        .args(["capture", "--port", "0", "--out", "missing/c.har"])
        .timeout(Duration::from_secs(30))
        .assert()
        .code(3)
        .stderr(contains("cannot write"));
}

#[test]
fn a_bad_size_is_a_usage_error() {
    apinata()
        .args(["capture", "--port", "0", "--body-bytes", "1XB"])
        .timeout(Duration::from_secs(30))
        .assert()
        .code(3)
        .stderr(contains("--body-bytes"));
}

#[cfg(unix)]
#[tokio::test]
async fn port_zero_prints_the_picked_port_and_ctrl_c_leaves_a_private_empty_har() {
    let dir = tempfile::tempdir().unwrap();
    let c = Capture::start(dir.path(), &[]).await;
    assert_ne!(c.addr.port(), 0);
    assert_eq!(c.addr.ip(), Ipv4Addr::LOCALHOST);
    let path = dir.path().join("capture.har");
    assert!(path.exists(), "written at start");
    let s = c.interrupt().await;
    assert_eq!(s.code, Some(0), "{}", s.stderr);
    assert!(har_entries(&path).is_empty());
    assert_eq!(mode(&path), 0o600);
}

#[cfg(unix)]
#[tokio::test]
async fn force_replaces_an_existing_out_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("capture.har");
    std::fs::write(&path, "keep me").unwrap();
    let c = Capture::start(dir.path(), &["--force"]).await;
    let s = c.interrupt().await;
    assert_eq!(s.code, Some(0), "{}", s.stderr);
    assert!(har_entries(&path).is_empty());
}
