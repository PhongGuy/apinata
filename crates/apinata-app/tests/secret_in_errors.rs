//! The error block of a send that could not connect never shows a secret its URL carried.

use crate::support;
use crate::support::Opened as _;

use apinata_app::response_pane::ResponsePane;
use gpui_kit::{AppContext as _, TestAppContext, WindowOptions};
use support::*;

// Distinct alphanumeric markers around every character a URL component encodes differently.
const SECRET: &str = "Zq9k Wx7&Mv3/Pp5+Rr8%Tt2\u{e9}Gg4=Hh6";
const TOK: &str = "{{process.env.APINATA_ERR_TOK}}";
// The same markers without `/`, so the secret can sit in userinfo and the URL still parses.
const USERINFO: &str = "Zq9k Wx7&Mv3+Rr8%Tt2\u{e9}Gg4=Hh6";
const UI: &str = "{{process.env.APINATA_ERR_UI}}";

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

/// A local address nothing listens on.
fn closed_port() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    format!("http://{}", listener.local_addr().expect("addr"))
}

// What the error block and the result's Debug text show of sending `text`.
fn shown(cx: &mut TestAppContext, text: &str) -> String {
    let dotenv = format!("APINATA_ERR_TOK=\"{SECRET}\"\nAPINATA_ERR_UI=\"{USERINFO}\"\n");
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        (".env", &dotenv),
        ("a.yml", text),
    ]);
    let (_state, ws, root) = open_dir(cx, &col);
    let model = sender(cx, &ws);
    assert!(model.update(cx, |m, cx| m.send(&root, ip("a.yml"), cx)));
    let result = finished(cx, &model);
    assert!(result.error.is_some(), "the send must fail");
    support::init(cx);
    let (_win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| ResponsePane::new(model, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    cx.run_until_parked();
    let error = view.read_with(cx, |p, cx| p.error_view(cx));
    let warnings = view.read_with(cx, |p, cx| p.warnings(cx));
    assert!(error.is_some(), "the pane must show the error");
    format!("{error:?}\n{warnings:?}\n{result:?}")
}

#[gpui_kit::test]
fn the_error_block_shows_no_piece_of_a_secret(cx: &mut TestAppContext) {
    http_ready(cx);
    let base = closed_port();
    let key = format!(
        "  auth:\n    type: apikey\n    key: \"{TOK}\"\n    value: \"{TOK}\"\n    placement: query\n"
    );
    let param =
        format!("  params:\n    - name: \"{TOK}\"\n      value: \"{TOK}\"\n      type: query\n");
    let userinfo = base.replacen("http://", &format!("http://{UI}:{UI}@"), 1);
    let cases = [
        format!("{}{key}", request("a", &format!("{base}/x"))),
        format!("{}{param}", request("a", &format!("{base}/x"))),
        request("a", &format!("{base}/x?{TOK}={TOK}")),
        request("a", &format!("{base}/{TOK}/x")),
        request("a", &format!("{userinfo}/x")),
    ];
    let mut found = Vec::new();
    for text in cases {
        let shown = shown(cx, &text);
        let plain = shown.to_ascii_lowercase();
        let decoded = percent_decoded(&shown).to_ascii_lowercase();
        for marker in markers() {
            if plain.contains(&marker) || decoded.contains(&marker) {
                found.push(format!("{marker:?} shows in:\n{shown}"));
                break;
            }
        }
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}
