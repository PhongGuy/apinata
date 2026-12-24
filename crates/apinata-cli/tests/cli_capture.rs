//! `apinata capture`: flags, setup errors, the printed lines and the saved file.
// The spawning helpers only run on unix, where the tests send SIGINT to the child.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use crate::common::{self, apinata};
use predicates::str::contains;
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdout};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, ResponseTemplate};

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
        self.signal("INT").await
    }

    /// Sends the signal `name` (as `kill -<name>` spells it) by the child's own PID and collects
    /// the rest of the output and the exit code.
    pub(crate) async fn signal(self, name: &str) -> Stopped {
        let Capture {
            mut child,
            mut out,
            mut seen,
            ..
        } = self;
        let pid = child.id().expect("still running").to_string();
        let sent = tokio::process::Command::new("kill")
            .args([&format!("-{name}"), &pid])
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

fn client() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_gzip()
        .no_brotli()
        .no_zstd()
        .no_deflate()
        .timeout(Duration::from_secs(20))
}

/// A client that sends every request through the proxy at `addr`.
pub(crate) fn proxied(addr: SocketAddr) -> reqwest::Client {
    let proxy = reqwest::Proxy::all(format!("http://{addr}")).unwrap();
    client().proxy(proxy).build().unwrap()
}

/// A client that never uses a proxy.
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

#[cfg(unix)]
#[test]
fn a_dangling_symlink_at_out_exits_3_without_force() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("link.har");
    std::os::unix::fs::symlink(dir.path().join("nowhere"), &out).unwrap();
    apinata()
        .current_dir(dir.path())
        .args(["capture", "--port", "0", "--out", "link.har"])
        .timeout(Duration::from_secs(30))
        .assert()
        .code(3)
        .stderr(contains("--force"));
    assert!(!dir.path().join("nowhere").exists());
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

async fn upstream() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    server
}

#[cfg(unix)]
#[tokio::test]
async fn forward_mode_prints_its_setup_each_exchange_and_the_import_command() {
    let server = upstream().await;
    let dir = tempfile::tempdir().unwrap();
    let mut c = Capture::start(dir.path(), &[]).await;
    let addr = c.addr;
    let url = format!("{}/hello?x=1", server.uri());
    assert_eq!(proxied(addr).get(&url).send().await.unwrap().status(), 200);
    let line = c.line_with("GET ").await;
    assert!(line.starts_with(&format!("GET {url} -> 200 (")), "{line}");
    assert!(line.ends_with(" ms)"), "{line}");
    let dead = format!("http://127.0.0.1:{}/x", common::dead_port());
    assert_eq!(proxied(addr).get(&dead).send().await.unwrap().status(), 502);
    let line = c.line_with("-> 502").await;
    assert!(line.starts_with(&format!("GET {dead} -> 502 (")), "{line}");
    assert!(line.contains(" ms): "), "the error follows: {line}");
    let s = c.interrupt().await;
    assert_eq!(s.code, Some(0), "{}", s.stderr);
    for want in [
        format!("Set http://{addr} as the client's HTTP proxy"),
        "--upstream https://".to_owned(),
        "Press Ctrl+C to stop and save.".to_owned(),
        "Saved 2 exchanges to capture.har".to_owned(),
        "Next: apinata import collection capture.har".to_owned(),
    ] {
        assert!(s.stdout.contains(&want), "lacks {want:?}:\n{}", s.stdout);
    }
    assert_eq!(
        s.stdout.matches("redacted by name only").count(),
        2,
        "said at start and at the end:\n{}",
        s.stdout
    );
    assert!(
        s.stdout.contains("review capture.har before sharing it"),
        "{}",
        s.stdout
    );
    assert_eq!(har_entries(&dir.path().join("capture.har")).len(), 2);
}

#[cfg(unix)]
#[tokio::test]
async fn reverse_mode_names_the_base_url_and_records_the_upstream_url() {
    let server = upstream().await;
    let dir = tempfile::tempdir().unwrap();
    let mut c = Capture::start(dir.path(), &["--upstream", &server.uri()]).await;
    let addr = c.addr;
    let reply = direct()
        .get(format!("http://{addr}/hello"))
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    let line = c.line_with("GET ").await;
    assert!(
        line.starts_with(&format!("GET {}/hello -> 200 (", server.uri())),
        "{line}"
    );
    let s = c.interrupt().await;
    assert_eq!(s.code, Some(0), "{}", s.stderr);
    assert!(
        s.stdout.contains(&format!(
            "Point the client's base URL at http://{addr}; requests go to {}.",
            server.uri()
        )),
        "{}",
        s.stdout
    );
    assert!(!s.stdout.contains("HTTP proxy"), "{}", s.stdout);
}

#[cfg(unix)]
#[tokio::test]
async fn a_tunnel_and_a_refused_request_each_print_a_line_and_record_nothing() {
    let server = upstream().await;
    let target = *server.address();
    let dir = tempfile::tempdir().unwrap();
    let mut c = Capture::start(dir.path(), &[]).await;
    {
        let mut tcp = tokio::net::TcpStream::connect(c.addr).await.unwrap();
        tcp.write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut head = [0u8; 12];
        tcp.read_exact(&mut head).await.unwrap();
        assert_eq!(&head, b"HTTP/1.1 200");
    }
    let line = c.line_with("CONNECT ").await;
    assert!(
        line.starts_with(&format!("CONNECT {target} tunnel closed: ")),
        "{line}"
    );
    assert!(line.ends_with("(not recorded)"), "{line}");
    let looped = proxied(c.addr)
        .get(format!("http://{}/", c.addr))
        .send()
        .await
        .unwrap();
    assert_eq!(looped.status(), 403);
    let line = c.line_with("refused ").await;
    assert!(line.starts_with("refused 127.0.0.1:"), "{line}");
    let s = c.interrupt().await;
    assert_eq!(s.code, Some(0), "{}", s.stderr);
    assert!(
        s.stdout.contains("Saved 0 exchanges to capture.har"),
        "{}",
        s.stdout
    );
    assert!(har_entries(&dir.path().join("capture.har")).is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn each_cap_warns_once_on_stderr() {
    let server = upstream().await;
    let dir = tempfile::tempdir().unwrap();
    let mut c = Capture::start(dir.path(), &["--max-entries", "1"]).await;
    let client = proxied(c.addr);
    for i in 0..3 {
        client
            .get(format!("{}/n{i}", server.uri()))
            .send()
            .await
            .unwrap();
    }
    c.line_with("/n0 -> 200").await;
    let s = c.interrupt().await;
    assert_eq!(s.code, Some(0), "{}", s.stderr);
    assert_eq!(
        s.stderr
            .matches("warning: reached --max-entries (1)")
            .count(),
        1,
        "{}",
        s.stderr
    );
    assert!(s.stdout.contains("Saved 1 exchange to"), "{}", s.stdout);

    let c = Capture::start(dir.path(), &["--force", "--max-bytes", "1"]).await;
    let client = proxied(c.addr);
    for i in 0..2 {
        client
            .get(format!("{}/b{i}", server.uri()))
            .send()
            .await
            .unwrap();
    }
    let s = c.interrupt().await;
    assert_eq!(s.code, Some(0), "{}", s.stderr);
    assert_eq!(
        s.stderr
            .matches("warning: reached --max-bytes (1 bytes)")
            .count(),
        1,
        "{}",
        s.stderr
    );
    assert!(s.stdout.contains("Saved 0 exchanges to"), "{}", s.stdout);
}

#[cfg(unix)]
#[tokio::test]
async fn a_failed_save_warns_and_a_failing_final_write_exits_3() {
    let server = upstream().await;
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let mut c = Capture::start(dir.path(), &["--out", "sub/c.har"]).await;
    std::fs::remove_dir_all(&sub).unwrap();
    proxied(c.addr).get(server.uri()).send().await.unwrap();
    c.line_with("GET ").await;
    // The autosave runs every five seconds, so one round fails before the interrupt.
    tokio::time::sleep(Duration::from_secs(7)).await;
    let s = c.interrupt().await;
    assert_eq!(s.code, Some(3), "{}\n{}", s.stdout, s.stderr);
    assert_eq!(
        s.stderr.matches("warning: cannot write").count(),
        1,
        "{}",
        s.stderr
    );
    assert!(s.stderr.contains("retried every 5 seconds"), "{}", s.stderr);
    assert!(s.stderr.contains("error: cannot write"), "{}", s.stderr);
    assert!(!s.stdout.contains("Next:"), "{}", s.stdout);
}

#[cfg(unix)]
#[tokio::test]
async fn intercept_writes_a_public_ca_next_to_out_and_removes_it_on_stop() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Capture::start(dir.path(), &["--intercept", "localhost"]).await;
    // The CA file is written before `announce`, so it exists once the last setup line shows.
    c.line_with("Press Ctrl+C").await;
    let pem = dir.path().join("capture.ca.pem");
    let text = std::fs::read_to_string(&pem).unwrap();
    assert!(text.starts_with("-----BEGIN CERTIFICATE-----"), "{text}");
    assert!(!text.contains("PRIVATE"), "no key");
    assert_eq!(mode(&pem), 0o644);
    let s = c.interrupt().await;
    assert_eq!(s.code, Some(0), "{}", s.stderr);
    assert!(!pem.exists(), "removed on stop");
}

/// A plain `kill` (SIGTERM) or a closed terminal (SIGHUP) stops an intercepting capture like
/// Ctrl+C: exit 0, the HAR saved and the CA file removed, so it cannot block the next run.
#[cfg(unix)]
async fn a_stop_signal_saves_the_har_and_removes_the_ca(name: &str) {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Capture::start(dir.path(), &["--intercept", "localhost"]).await;
    c.line_with("Press Ctrl+C").await;
    let pem = dir.path().join("capture.ca.pem");
    assert!(pem.exists(), "written at start");
    let s = c.signal(name).await;
    assert_eq!(s.code, Some(0), "{}", s.stderr);
    assert!(
        s.stdout.contains("Saved 0 exchanges to capture.har"),
        "{}",
        s.stdout
    );
    assert!(!pem.exists(), "removed on SIG{name}");
    assert!(har_entries(&dir.path().join("capture.har")).is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn sigterm_saves_the_har_and_removes_the_ca() {
    a_stop_signal_saves_the_har_and_removes_the_ca("TERM").await;
}

#[cfg(unix)]
#[tokio::test]
async fn sighup_saves_the_har_and_removes_the_ca() {
    a_stop_signal_saves_the_har_and_removes_the_ca("HUP").await;
}

#[test]
fn an_existing_ca_file_exits_3_without_force_and_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let pem = dir.path().join("capture.ca.pem");
    std::fs::write(&pem, "keep me").unwrap();
    apinata()
        .current_dir(dir.path())
        .args(["capture", "--port", "0", "--intercept", "a.test"])
        .timeout(Duration::from_secs(30))
        .assert()
        .code(3)
        .stderr(contains("--force"));
    assert_eq!(std::fs::read_to_string(&pem).unwrap(), "keep me");
}

#[test]
fn intercept_with_upstream_or_an_ip_exits_3_and_writes_nothing() {
    for extra in [
        &["--upstream", "http://127.0.0.1:9", "--intercept", "a.test"][..],
        &["--intercept", "127.0.0.1"][..],
    ] {
        let dir = tempfile::tempdir().unwrap();
        let want = if extra.contains(&"--upstream") {
            "upstream"
        } else {
            "127.0.0.1"
        };
        apinata()
            .current_dir(dir.path())
            .args(["capture", "--port", "0"])
            .args(extra)
            .timeout(Duration::from_secs(30))
            .assert()
            .code(3)
            .stderr(contains(want));
        assert!(!dir.path().join("capture.ca.pem").exists(), "{extra:?}");
    }
}

#[test]
fn a_ca_file_that_cannot_be_written_exits_3_and_stops() {
    let dir = tempfile::tempdir().unwrap();
    // A directory at the CA path survives the remove-then-create, so the CA write fails after
    // the proxy started; the run must stop and exit 3 rather than capture without its CA.
    std::fs::create_dir(dir.path().join("capture.ca.pem")).unwrap();
    apinata()
        .current_dir(dir.path())
        .args(["capture", "--port", "0", "--force", "--intercept", "a.test"])
        .timeout(Duration::from_secs(30))
        .assert()
        .code(3)
        .stderr(contains("capture.ca.pem"));
    assert!(
        dir.path().join("capture.ca.pem").is_dir(),
        "a directory is never removed"
    );
}

/// A CONNECT tunnel to `authority` through the proxy at `proxy`, after its 200.
async fn tunnel(proxy: SocketAddr, authority: &str) -> tokio::net::TcpStream {
    let mut tcp = tokio::net::TcpStream::connect(proxy).await.unwrap();
    tcp.write_all(format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        assert_eq!(tcp.read(&mut byte).await.unwrap(), 1, "closed mid-head");
        head.push(byte[0]);
    }
    assert!(
        head.starts_with(b"HTTP/1.1 200"),
        "{}",
        String::from_utf8_lossy(&head)
    );
    tcp
}

/// A TLS client trusting only the PEM text `ca` (or nothing).
fn tls_client(ca: Option<&str>) -> tokio_rustls::TlsConnector {
    use tokio_rustls::rustls::pki_types::{CertificateDer, pem::PemObject as _};
    let mut roots = tokio_rustls::rustls::RootCertStore::empty();
    for cert in ca
        .map(|c| CertificateDer::pem_slice_iter(c.as_bytes()))
        .into_iter()
        .flatten()
    {
        roots.add(cert.unwrap()).unwrap();
    }
    let config = tokio_rustls::rustls::ClientConfig::builder_with_provider(
        tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().into(),
    )
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();
    tokio_rustls::TlsConnector::from(std::sync::Arc::new(config))
}

#[cfg(unix)]
#[tokio::test]
async fn intercept_prints_recipes_and_both_handshake_outcomes() {
    let server = upstream().await;
    let authority = format!("localhost:{}", server.address().port());
    let dir = tempfile::tempdir().unwrap();
    let mut c = Capture::start(dir.path(), &["--intercept", "localhost"]).await;
    // The recipes come from core; the CLI must print every one of them.
    let recipes = apinata_core::capture::trust_recipes(std::path::Path::new("x"), "p", c.addr);
    c.line_with(&format!("{}: ", recipes.last().expect("recipes").client))
        .await;
    let pem = std::fs::read_to_string(dir.path().join("capture.ca.pem")).unwrap();
    let name = tokio_rustls::rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let tls = tls_client(Some(&pem))
        .connect(name.clone(), tunnel(c.addr, &authority).await)
        .await
        .expect("trusts the printed CA");
    let line = c.line_with("decrypted with the capture CA").await;
    assert!(line.contains(&authority), "{line}");
    drop(tls);
    let refused = tls_client(None)
        .connect(name, tunnel(c.addr, &authority).await)
        .await;
    assert!(refused.is_err(), "an untrusting client fails");
    let line = c.line_with("refused the capture CA").await;
    assert!(line.contains("capture.ca.pem"), "{line}");
    let s = c.interrupt().await;
    assert_eq!(s.code, Some(0), "{}", s.stderr);
    for r in &recipes {
        let want = format!("{}: {}", r.client, r.name);
        assert!(s.stdout.contains(&want), "{want} missing:\n{}", s.stdout);
    }
    assert!(
        s.stdout
            .contains("HTTPS to localhost is decrypted and recorded"),
        "{}",
        s.stdout
    );
}
