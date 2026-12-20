//! A failed run never prints a secret its URL carried, in the text report or the JSON one.

use std::time::Duration;

use crate::common::{self, ROOT, dead_port, write_tree};

// Distinct alphanumeric markers around every character a URL component encodes differently.
const SECRET: &str = "Zq9k Wx7&Mv3/Pp5+Rr8%Tt2\u{e9}Gg4=Hh6";
const DEV: &str =
    "name: dev\nvariables:\n  - name: tok\n    secret: true\n  - name: ui\n    secret: true\n";
// The same markers without `/`, so the secret can sit in userinfo and the URL still parses.
const USERINFO: &str = "Zq9k Wx7&Mv3+Rr8%Tt2\u{e9}Gg4=Hh6";

// The alphanumeric runs of the secret, the pieces that must never show.
fn markers() -> Vec<String> {
    (SECRET.split(|c: char| !c.is_ascii_alphanumeric()))
        .filter(|m| m.len() >= 3)
        .map(str::to_ascii_lowercase)
        .collect()
}

// `%XX` escapes decoded, bytes that are not UTF-8 replaced.
fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%')
            .then(|| bytes.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn request(name: &str, seq: u32, url: &str, under_http: &str) -> String {
    format!(
        "info:\n  name: {name}\n  type: http\n  seq: {seq}\nhttp:\n  method: POST\n  url: \"{url}\"\n{under_http}"
    )
}

fn run(dir: &std::path::Path, extra: &[&str]) -> String {
    let home = tempfile::TempDir::new().expect("home");
    let secret = format!("tok={SECRET}");
    let userinfo = format!("ui={USERINFO}");
    let out = common::apinata()
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("XDG_RUNTIME_DIR", home.path().join("run"))
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/apinata-bus",
        )
        .timeout(Duration::from_secs(60))
        .arg("run")
        .arg(dir)
        .args(["--no-keychain", "--env", "dev", "--env-var", &secret])
        .args(["--env-var", &userinfo])
        .args(extra)
        .output()
        .expect("runs");
    assert_eq!(
        out.status.code(),
        Some(2),
        "every request must fail to send"
    );
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn a_run_against_a_closed_port_prints_no_piece_of_a_secret() {
    let base = format!("http://127.0.0.1:{}", dead_port());
    let key_name =
        "  auth:\n    type: apikey\n    key: \"{{tok}}\"\n    value: v\n    placement: query\n";
    let key_both = "  auth:\n    type: apikey\n    key: \"{{tok}}\"\n    value: \"{{tok}}\"\n    placement: query\n";
    let param = "  params:\n    - name: \"{{tok}}\"\n      value: \"{{tok}}\"\n      type: query\n";
    let form = "  body:\n    type: form-urlencoded\n    data:\n      - name: \"{{tok}}\"\n        value: \"{{tok}}\"\n";
    let userinfo = base.replacen("http://", "http://{{ui}}:{{ui}}@", 1);
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", DEV),
        ("a.yml", &request("a", 1, &format!("{base}/x"), key_name)),
        ("b.yml", &request("b", 2, &format!("{base}/x"), key_both)),
        ("c.yml", &request("c", 3, &format!("{base}/x"), param)),
        (
            "d.yml",
            &request("d", 4, &format!("{base}/x?{{{{tok}}}}={{{{tok}}}}"), ""),
        ),
        (
            "e.yml",
            &request("e", 5, &format!("{base}/{{{{tok}}}}/x"), ""),
        ),
        ("f.yml", &request("f", 6, &format!("{userinfo}/x"), "")),
        ("g.yml", &request("g", 7, &format!("{base}/x"), form)),
    ]);
    let mut found = Vec::new();
    for (format, extra) in [("text", &[][..]), ("json", &["--format", "json"][..])] {
        let shown = run(dir.path(), extra);
        assert!(shown.contains("127.0.0.1"), "{format}: {shown}");
        let plain = shown.to_ascii_lowercase();
        let decoded = percent_decoded(&shown).to_ascii_lowercase();
        for marker in markers() {
            if plain.contains(&marker) || decoded.contains(&marker) {
                found.push(format!("{format}: {marker:?} shows in:\n{shown}"));
                break;
            }
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

// The parser rewrites each of these secrets, so the URL shown holds none of them as written.
#[test]
fn a_run_prints_no_secret_that_the_url_parser_rewrote() {
    let port = dead_port();
    let base = format!("http://127.0.0.1:{port}");
    let path = format!("{base}/{{{{tok}}}}/x");
    let host = format!("http://{{{{tok}}}}:{port}/x");
    let cases = [
        ("tab", path.as_str(), "Zq9k\tWx7Mv\nPp5Rr", "Zq9k"),
        ("backslash", &path, "Zq9k\\Wx7Mv", "Zq9k"),
        ("dots", &path, "Zq9k/../Pp5RrHh", "Pp5R"),
        ("port", "http://127.0.0.1:{{tok}}/x", "0009", ":9"),
        ("host", &host, "127.1", "127.0.0.1"),
    ];
    let mut found = Vec::new();
    for (case, url, secret, mark) in cases {
        let dir = write_tree(&[
            ("opencollection.yml", ROOT),
            ("environments/dev.yml", DEV),
            ("a.yml", &request("a", 1, url, "")),
        ]);
        let secret = format!("tok={secret}");
        for format in [&[][..], &["--format", "json"][..]] {
            let extra = [&["--env-var", secret.as_str()][..], format].concat();
            let shown = run(dir.path(), &extra);
            assert!(shown.contains("Is the server running?"), "{case}: {shown}");
            if shown.contains(mark) {
                found.push(format!("{case} {format:?}: {mark:?} shows in:\n{shown}"));
            }
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}
