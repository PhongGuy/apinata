//! A Socket.IO tab's Settings: the path, the connect-auth JSON and the two timeouts.

use crate::support;

use apinata_app::command::Edit;
use apinata_app::sio_settings_section::SioSettingsSection;
use apinata_app::snapshot::SioView;
use apinata_core::SioSettings;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};
use support::*;

type Host = Entity<SectionHost<SioSettingsSection>>;

fn view() -> SioView {
    SioView {
        namespace: "/chat".into(),
        path: "/socket.io/".into(),
        connect_auth: Some("{\"t\": 1}".into()),
        settings: SioSettings::new(0, 10000),
        messages: Vec::new(),
    }
}

fn section(cx: &mut TestAppContext) -> (AnyWindowHandle, Host) {
    let (win, host) = host_section(cx, SioSettingsSection::new);
    let s = host.read_with(cx, |h, _| h.view.clone());
    let v = view();
    cx.update_window(win, |_, w, cx| s.update(cx, |s, cx| s.load(&v, w, cx)))
        .unwrap();
    frame(cx, win);
    (win, host)
}

fn replace(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str, text: &str) {
    cx.update_window(win, |_, w, cx| {
        w.click(id, cx);
        w.press(&secondary("a"), cx);
        if text.is_empty() {
            w.press("backspace", cx);
        } else {
            w.input(text, cx);
        }
    })
    .unwrap();
    cx.run_until_parked();
}

fn edits(cx: &mut TestAppContext, host: &Host) -> Vec<Edit> {
    host.read_with(cx, |h, _| h.edits.clone())
}

#[gpui_kit::test]
fn loading_sends_nothing(cx: &mut TestAppContext) {
    let (win, host) = section(cx);
    for id in [
        "sio-path",
        "sio-connect-auth",
        "sio-timeout",
        "sio-ack-timeout",
    ] {
        assert!(present(cx, win, id), "{id}");
    }
    assert!(edits(cx, &host).is_empty());
}

#[gpui_kit::test]
fn the_path_and_connect_auth_send_whole_values(cx: &mut TestAppContext) {
    let (win, host) = section(cx);
    replace(cx, win, "sio-path", "/io/");
    assert!(matches!(edits(cx, &host).last(), Some(Edit::SioPath(p)) if p == "/io/"));
    replace(cx, win, "sio-connect-auth", "{\"token\": \"{{t}}\"}");
    assert!(matches!(
        edits(cx, &host).last(),
        Some(Edit::SioConnectAuth(Some(t))) if t == "{\"token\": \"{{t}}\"}"
    ));
    replace(cx, win, "sio-connect-auth", "");
    assert!(matches!(
        edits(cx, &host).last(),
        Some(Edit::SioConnectAuth(None))
    ));
}

#[gpui_kit::test]
fn numbers_send_both_settings_and_refuse_other_text(cx: &mut TestAppContext) {
    let (win, host) = section(cx);
    replace(cx, win, "sio-timeout", "1500");
    assert!(matches!(
        edits(cx, &host).last(),
        Some(Edit::SioSettings(v)) if *v == SioSettings::new(1500, 10000)
    ));
    replace(cx, win, "sio-ack-timeout", "250");
    assert!(matches!(
        edits(cx, &host).last(),
        Some(Edit::SioSettings(v)) if *v == SioSettings::new(1500, 250)
    ));
    let before = edits(cx, &host).len();
    replace(cx, win, "sio-ack-timeout", "x");
    assert!(present(cx, win, "sio-settings-error"));
    assert_eq!(edits(cx, &host).len(), before, "invalid text sends nothing");
}

#[gpui_kit::test]
fn the_path_and_the_timeouts_mark_hidden_characters(cx: &mut TestAppContext) {
    let (win, _host) = section(cx);
    assert_marks_hidden(cx, win, "sio-path");
    for id in ["sio-timeout", "sio-ack-timeout"] {
        assert_marks_hidden_ringed(cx, win, id);
    }
}
