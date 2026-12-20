//! The error block of a send that could not connect never shows a secret its URL carried.

use crate::support;
use crate::support::Opened as _;

use apinata_app::download_model::{DownloadModel, DownloadState};
use apinata_app::request_editor::Section;
use apinata_app::response_pane::ResponsePane;
use gpui_kit::test::TestWindowExt as _;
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

// The markers `shown` holds, raw or percent-encoded.
fn leaked(shown: &str) -> Vec<String> {
    let plain = shown.to_ascii_lowercase();
    let decoded = percent_decoded(shown).to_ascii_lowercase();
    (markers().into_iter())
        .filter(|m| plain.contains(m) || decoded.contains(m))
        .collect()
}

fn dotenv() -> String {
    format!("APINATA_ERR_TOK=\"{SECRET}\"\nAPINATA_ERR_UI=\"{USERINFO}\"\n")
}

// A failed download's toast is the error as it is, with no result row to mask it.
#[gpui_kit::test]
fn a_failed_download_shows_no_piece_of_a_secret(cx: &mut TestAppContext) {
    http_ready(cx);
    let base = closed_port();
    let file = request("a", &format!("{base}/{TOK}/x"));
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        (".env", &dotenv()),
        ("a.yml", &file),
    ]);
    let (_state, ws, root) = open_dir(cx, &col);
    let out = tempfile::tempdir().unwrap();
    let dl = cx.new(|_| DownloadModel::new(ws.clone()));
    dl.update(cx, |m, cx| {
        m.start(&root, ip("a.yml"), out.path().join("f.bin"), cx)
    });
    wait_real(cx, |cx| !dl.read_with(cx, |m, _| m.is_running()));
    let shown = dl.read_with(cx, |m, _| {
        assert!(
            matches!(m.state(), DownloadState::Failed(_)),
            "{}",
            m.describe()
        );
        m.describe()
    });
    let found = leaked(&shown);
    assert!(found.is_empty(), "{found:?} show in {shown}");
}

// The token panel shows a failed fetch's transport text as the error line or its tooltip.
#[gpui_kit::test]
fn a_failed_token_fetch_shows_no_piece_of_a_secret(cx: &mut TestAppContext) {
    http_ready(cx);
    let base = closed_port();
    let auth = format!(
        "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{base}/{TOK}/token\"\n    credentials:\n      clientId: app\n    tokenConfig:\n      id: main\n"
    );
    let file = format!("{}{auth}", request("a", "http://x.test/r"));
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        (".env", &dotenv()),
        ("a.yml", &file),
    ]);
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, view) = editor_for(cx, &ws, &root, "a.yml", false);
    cx.update_window(win, |_, w, cx| {
        w.click(("section", Section::Auth as usize), cx);
        w.render_frame(cx)
    })
    .unwrap();
    let panel = view
        .read_with(cx, |v, cx| {
            v.auth().read(cx).oauth2().read(cx).token_panel().cloned()
        })
        .expect("a token panel");
    wait_real(cx, |cx| !panel.read_with(cx, |p, _| p.is_busy()));
    panel.update(cx, |p, cx| p.get_token(cx));
    wait_real(cx, |cx| !panel.read_with(cx, |p, _| p.is_busy()));
    let (error, detail) = panel.read_with(cx, |p, _| (p.error(), p.error_detail()));
    assert!(error.is_some() && detail.is_some(), "{error:?} {detail:?}");
    let shown = format!("{error:?}\n{detail:?}");
    let found = leaked(&shown);
    assert!(found.is_empty(), "{found:?} show in {shown}");
}
