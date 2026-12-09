//! `apinata ws`: the transcript, every way a connection ends, and failed handshakes.

use crate::common::ws_peer::{Frame, Reply, Script, Then, peer};
use crate::common::{ROOT, apinata_std, write_tree};
use tempfile::TempDir;

/// A collection with the WebSocket item `w.yml` at `url`; `under` goes under `websocket:`,
/// `top` after it at the top level.
pub fn collection(url: &str, under: &str, top: &str) -> TempDir {
    let item = format!(
        "info:\n  name: w\n  type: websocket\n  seq: 1\nwebsocket:\n  url: \"{url}\"\n{under}{top}"
    );
    write_tree(&[("opencollection.yml", ROOT), ("w.yml", &item)])
}

pub struct Ran {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// `apinata ws <dir>/w.yml ARGS`, run off the async runtime so the peer keeps serving.
pub async fn ws(dir: &TempDir, args: &[&str]) -> Ran {
    let path = dir.path().join("w.yml");
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    let out = tokio::task::spawn_blocking(move || {
        apinata_std()
            .arg("ws")
            .arg(&path)
            .args(&args)
            .output()
            .expect("runs")
    })
    .await
    .expect("joined");
    Ran {
        code: out.status.code().expect("exited"),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// `stdout` with each line's `HH:MM:SS.mmm` stamp shown as `[time]` and `port` as `PORT`.
pub fn transcript(stdout: &str, port: u16) -> String {
    stdout
        .lines()
        .map(|line| {
            let b = line.as_bytes();
            assert!(
                b.len() > 13 && b[2] == b':' && b[5] == b':' && b[8] == b'.',
                "{line}"
            );
            format!("[time]{}", &line[12..])
        })
        .collect::<Vec<_>>()
        .join("\n")
        .replace(&port.to_string(), "PORT")
}

/// The text after `< ` of every received-message line.
pub fn received(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter_map(|l| l.get(13..)?.strip_prefix("< ").map(str::to_owned))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_transcript_shows_each_event_until_the_server_closes() {
    let frames = vec![
        Frame::Text("hi".to_owned()),
        Frame::Binary(vec![0xde, 0xad]),
        Frame::Text("a\tb\u{1}".to_owned()),
        Frame::Close(1000, "done"),
    ];
    let p = peer(Script::open(Then::Say(frames))).await;
    let dir = collection(&p.ws("/ws"), "", "");
    let r = ws(&dir, &["--no-messages"]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    insta::assert_snapshot!(transcript(&r.stdout, p.port), @r"
    [time] * connecting ws://127.0.0.1:PORT/ws
    [time] * opened 101 Switching Protocols
    [time] < hi
    [time] < [binary 2 bytes] de ad
    [time] < a\tb\u{1}
    [time] * closed by server 1000 done
    ");
    assert!(
        r.stderr.contains("ended: closed (3 received)"),
        "{}",
        r.stderr
    );
    assert_eq!(
        received(&r.stdout),
        ["hi", "[binary 2 bytes] de ad", "a\\tb\\u{1}"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_abnormal_close_or_a_drop_exits_2() {
    let p = peer(Script::open(Then::Say(vec![Frame::Close(4001, "bye")]))).await;
    let r = ws(&collection(&p.ws("/ws"), "", ""), &["--no-messages"]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(
        r.stdout.ends_with("* closed by server 4001 bye\n"),
        "{}",
        r.stdout
    );

    let p = peer(Script::open(Then::Say(vec![Frame::Drop]))).await;
    let r = ws(&collection(&p.ws("/ws"), "", ""), &["--no-messages"]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stdout.contains("* connection dropped"), "{}", r.stdout);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_or_forged_handshake_exits_2_with_nothing_on_stdout() {
    let p = peer(Script::open(Then::Echo).route("/forged", Reply::Forged)).await;
    let r = ws(&collection(&p.ws("/nope"), "", ""), &["--no-messages"]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.contains("404"), "{}", r.stderr);
    assert_eq!(r.stdout, "");
    let r = ws(&collection(&p.ws("/forged"), "", ""), &["--no-messages"]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert_eq!(r.stdout, "");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_undefined_url_variable_exits_2_and_connects_nowhere() {
    let p = peer(Script::open(Then::Echo)).await;
    let url = format!("ws://127.0.0.1:{}/{{{{nope}}}}", p.port);
    let r = ws(&collection(&url, "", ""), &["--no-messages"]).await;
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.contains("nope"), "{}", r.stderr);
    assert!(p.seen.lines().is_empty(), "{:?}", p.seen.lines());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn http_version_is_refused_with_exit_3_before_connecting() {
    let p = peer(Script::open(Then::Echo)).await;
    let r = ws(
        &collection(&p.ws("/ws"), "", ""),
        &["--no-messages", "--http-version", "auto"],
    )
    .await;
    assert_eq!(r.code, 3, "{}", r.stderr);
    assert!(
        r.stderr
            .contains("--http-version does not apply to WebSocket requests"),
        "{}",
        r.stderr
    );
    assert!(p.seen.lines().is_empty(), "{:?}", p.seen.lines());
}

#[test]
fn ws_help_hides_http_version_but_send_help_keeps_it() {
    let help = |cmd: &str| {
        let out = apinata_std().args([cmd, "--help"]).output().unwrap();
        assert!(out.status.success(), "{cmd} --help failed");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    assert!(!help("ws").contains("--http-version"));
    assert!(help("send").contains("--http-version"));
}

#[test]
fn an_http_request_is_refused_with_exit_3() {
    let item = "info:\n  name: r\n  type: http\nhttp:\n  method: GET\n  url: http://127.0.0.1:9/\n";
    let dir = write_tree(&[("opencollection.yml", ROOT), ("w.yml", item)]);
    let out = apinata_std()
        .arg("ws")
        .arg(dir.path().join("w.yml"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("not a WebSocket request"), "{stderr}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scripts_on_the_item_get_a_note() {
    let p = peer(Script::open(Then::Say(vec![Frame::Close(1000, "")]))).await;
    let top = "runtime:\n  scripts:\n    - type: before-request\n      code: \"console.log(1)\"\n";
    let r = ws(&collection(&p.ws("/ws"), "", top), &["--no-messages"]).await;
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(
        r.stderr
            .contains("note: scripts and tests do not run on WebSocket requests"),
        "{}",
        r.stderr
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_secret_in_the_url_or_a_header_never_reaches_the_output() {
    const SECRET: &str = "ws-tok-9137";
    let env = "name: local\nvariables:\n  - name: token\n    secret: true\n";
    let under = "  headers:\n    - name: x-key\n      value: \"{{token}}\"\n";
    let p = peer(Script::open(Then::Echo)).await;
    let secret = format!("token={SECRET}");
    let args = [
        "--no-messages",
        "--no-keychain",
        "--idle",
        "300",
        "--env",
        "local",
        "--env-var",
        secret.as_str(),
    ];

    // An opened session and a refused handshake both print the URL somewhere.
    for path in ["/ws", "/refused"] {
        let dir = collection(&p.ws(&format!("{path}?t={{{{token}}}}")), under, "");
        std::fs::create_dir(dir.path().join("environments")).unwrap();
        std::fs::write(dir.path().join("environments/local.yml"), env).unwrap();
        let r = ws(&dir, &args).await;
        let expected = if path == "/ws" { 0 } else { 2 };
        assert_eq!(r.code, expected, "{}", r.stderr);
        assert!(!r.stdout.contains(SECRET), "{path}: {}", r.stdout);
        assert!(!r.stderr.contains(SECRET), "{path}: {}", r.stderr);
    }
    assert!(
        p.seen.lines().iter().any(|l| l.contains(SECRET)),
        "the secret was sent: {:?}",
        p.seen.lines()
    );
}

// The URL parser lowercases the host, so the connect error names it in another case.
#[test]
fn a_secret_lowercased_in_a_failed_connect_host_is_redacted() {
    let env = "name: local\nvariables:\n  - name: tenant\n    secret: true\n";
    let dir = collection("ws://{{tenant}}.invalid/", "", "");
    std::fs::create_dir(dir.path().join("environments")).unwrap();
    std::fs::write(dir.path().join("environments/local.yml"), env).unwrap();
    let out = apinata_std()
        .arg("ws")
        .arg(dir.path().join("w.yml"))
        .args([
            "--env",
            "local",
            "--env-var",
            "tenant=MyTenant",
            "--no-messages",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_ne!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(stderr.contains("[redacted]"), "{stderr}");
    for text in [&stdout, &stderr] {
        assert!(!text.to_ascii_lowercase().contains("mytenant"), "{text}");
    }
}

// A non-ASCII secret inside a host label turns the whole label to punycode, which holds no
// copy of the secret's own punycode.
#[test]
fn a_non_ascii_secret_inside_a_failed_connect_host_label_is_redacted() {
    let env = "name: local\nvariables:\n  - name: tenant\n    secret: true\n";
    let dir = collection("ws://x{{tenant}}.invalid/", "", "");
    std::fs::create_dir(dir.path().join("environments")).unwrap();
    std::fs::write(dir.path().join("environments/local.yml"), env).unwrap();
    let out = apinata_std()
        .arg("ws")
        .arg(dir.path().join("w.yml"))
        .args([
            "--env",
            "local",
            "--env-var",
            "tenant=bj\u{f8}rn",
            "--no-messages",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_ne!(out.status.code(), Some(0), "{stdout}\n{stderr}");
    assert!(stderr.contains("[redacted]"), "{stderr}");
    for text in [&stdout, &stderr] {
        let lower = text.to_lowercase();
        assert!(!lower.contains("xn--"), "{text}");
        assert!(!lower.contains("bj\u{f8}rn"), "{text}");
    }
}
