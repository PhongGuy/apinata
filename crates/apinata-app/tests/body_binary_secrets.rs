//! A binary body from a send with secrets: the Hex and Base64 views and their copies mask each
//! copy of a secret, and the eye shows the raw bytes on request.

use crate::support;
use crate::support::Opened as _;

use std::sync::Arc;

use apinata_app::body_text::{BinaryMode, base64_text, hex_rows};
use apinata_app::body_view::{BodyView, Shown};
use apinata_core::RequestResult;
use base64::Engine as _;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AnyWindowHandle, AppContext, Entity, SharedString, TestAppContext, WindowOptions};
use support::*;

const SECRET: &str = "s3cr3t-value-123";

// Sends `a.yml` with `token` as a secret (when `secret`) and returns the octet-stream reply.
fn send(
    cx: &mut TestAppContext,
    body: Vec<u8>,
    secret: bool,
) -> (Arc<RequestResult>, impl Sized + use<>) {
    http_ready(cx);
    let server = mock_server(
        cx,
        wiremock::ResponseTemplate::new(200).set_body_raw(body, "application/octet-stream"),
    );
    let a = format!(
        "info:\n  name: a\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{}/ok?token={{{{token}}}}\"\n",
        server.uri()
    );
    let dev = if secret {
        "name: dev\nvariables:\n  - name: token\n    secret: true\n".to_owned()
    } else {
        format!("name: dev\nvariables:\n  - name: token\n    value: {SECRET}\n")
    };
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", &dev),
        ("a.yml", &a),
    ]);
    let c = apinata_core::Collection::open(col.path()).unwrap();
    let secrets = apinata_core::MemoryStore::new();
    if secret {
        apinata_core::SecretStore::set(&secrets, &c.secret_key("dev", "token"), SECRET).unwrap();
    }
    let s = started_on(cx, &col, |_| {}, Arc::new(secrets));
    s.ws.update(cx, |w, cx| {
        w.select_environment(&s.root, Some("dev".into()), cx)
    });
    cx.run_until_parked();
    let model = sender(cx, &s.ws);
    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    let result = finished(cx, &model);
    assert!(result.error.is_none(), "{:?}", result.error);
    assert_eq!(result.hides_nothing(), !secret);
    (result, (server, col, s, model))
}

// A binary body (the first byte is not UTF-8) that echoes the secret raw and as Base64.
fn echo() -> Vec<u8> {
    let mut body = vec![0xFF, 0x00, 0x10];
    body.extend_from_slice(SECRET.as_bytes());
    body.extend([0x00, 0xFE]);
    body.extend_from_slice(
        base64::engine::general_purpose::STANDARD
            .encode(SECRET)
            .as_bytes(),
    );
    body.extend([0x01; 20]);
    body
}

fn host(cx: &mut TestAppContext, r: Arc<RequestResult>) -> (AnyWindowHandle, Entity<BodyView>) {
    support::init(cx);
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| BodyView::new(w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    cx.update_window(win, |_, w, cx| {
        view.update(cx, |v, cx| v.show(Some(r), w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    (win, view)
}

fn click(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) {
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click(id, cx)
    })
    .unwrap();
    cx.run_until_parked();
}

fn rows(cx: &mut TestAppContext, view: &Entity<BodyView>) -> Vec<SharedString> {
    view.read_with(cx, |v, _| v.shown_rows().to_vec())
}

fn copied(cx: &mut TestAppContext, win: AnyWindowHandle) -> String {
    click(cx, win, "body-copy");
    cx.read_from_clipboard().and_then(|c| c.text()).unwrap()
}

// The bytes a hex copy spells, read back from its digit columns; a masked byte reads as `*`.
fn hex_text(copy: &str) -> String {
    copy.lines()
        .flat_map(|row| {
            row[10..58]
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .map(|pair| match u8::from_str_radix(&pair, 16) {
            Ok(b) => b as char,
            Err(_) => '*',
        })
        .collect()
}

fn shows_secret(text: &str) -> bool {
    let b64 = base64::engine::general_purpose::STANDARD.encode(SECRET);
    text.contains(SECRET) || text.contains(&b64[..b64.len() - 4])
}

#[gpui_kit::test]
fn hex_and_its_copy_hide_a_secret_the_send_carried(cx: &mut TestAppContext) {
    let (result, _keep) = send(cx, echo(), true);
    let (win, view) = host(cx, result);
    assert_eq!(
        view.read_with(cx, |v, _| v.shown()),
        Shown::Binary(echo().len() as u64)
    );
    let shown = rows(cx, &view).join("\n");
    assert!(!shows_secret(&hex_text(&shown)), "{shown}");
    let ascii: String = shown.lines().map(|r| &r[59..]).collect();
    assert!(
        !ascii.contains("s3cr3t") && !ascii.contains("value-123"),
        "{shown}"
    );
    let copy = copied(cx, win);
    assert_eq!(copy, shown);
    assert!(!shows_secret(&hex_text(&copy)), "{copy}");
    assert!(present(cx, win, "body-eye"), "the eye offers the raw bytes");
}

#[gpui_kit::test]
fn base64_and_its_copy_hide_a_secret_the_send_carried(cx: &mut TestAppContext) {
    let (result, _keep) = send(cx, echo(), true);
    let (win, view) = host(cx, result);
    click(cx, win, "body-base64");
    assert_eq!(
        view.read_with(cx, |v, _| v.binary_mode()),
        BinaryMode::Base64
    );
    let copy = copied(cx, win);
    assert_eq!(copy.len(), base64_text(&echo()).len());
    assert_ne!(copy, base64_text(&echo()));
    // Every clean group still decodes; the masked ones hold neither copy of the secret.
    let decoded: String = (copy.as_bytes().chunks(4))
        .map(
            |g| match base64::engine::general_purpose::STANDARD.decode(g) {
                Ok(bytes) => bytes.iter().map(|&b| b as char).collect(),
                Err(_) => "*".to_owned(),
            },
        )
        .collect();
    assert!(!shows_secret(&decoded), "{decoded}");
}

#[gpui_kit::test]
fn the_eye_shows_the_raw_bytes_and_hides_them_again(cx: &mut TestAppContext) {
    let (result, _keep) = send(cx, echo(), true);
    let (win, view) = host(cx, result);
    let masked = rows(cx, &view);
    click(cx, win, "body-eye");
    assert!(view.read_with(cx, |v, _| v.revealed()));
    assert_eq!(rows(cx, &view), hex_rows(&echo()));
    click(cx, win, "body-eye");
    assert_eq!(rows(cx, &view), masked);
}

#[gpui_kit::test]
fn a_send_without_secrets_shows_and_copies_the_bytes_unchanged(cx: &mut TestAppContext) {
    let (result, _keep) = send(cx, echo(), false);
    let (win, view) = host(cx, result);
    assert_eq!(rows(cx, &view), hex_rows(&echo()));
    let hex: Vec<String> = hex_rows(&echo()).iter().map(|r| r.to_string()).collect();
    assert_eq!(copied(cx, win), hex.join("\n"));
    assert!(!present(cx, win, "body-eye"));
    click(cx, win, "body-base64");
    assert_eq!(copied(cx, win), base64_text(&echo()));
}
