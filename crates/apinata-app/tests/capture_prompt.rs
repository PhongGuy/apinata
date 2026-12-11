//! The capture approval modal: shown after host and script prompts; only a click allows.

use crate::support;

use apinata_app::app::AppState;
use apinata_app::approvals::Approvals;
use apinata_core::{ApprovalInbox, CaptureRequest, Filing, TrustStore};
use gpui_kit::component::WindowExt;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use std::path::{Path, PathBuf};
use support::*;

fn approvals(cx: &mut TestAppContext) -> Entity<Approvals> {
    cx.update(|cx| cx.global::<AppState>().approvals.clone())
}

fn inbox(s: &Started) -> ApprovalInbox {
    ApprovalInbox::new(s.files.path().join("approvals"))
}

fn req(upstream: Option<&str>) -> CaptureRequest {
    CaptureRequest::new(&["api.example.com", "localhost"], 15, upstream).unwrap()
}

fn file(
    cx: &mut TestAppContext,
    s: &Started,
    collection: &Path,
    upstream: Option<&str>,
) -> PathBuf {
    let store = TrustStore::empty(s.files.path().join("trusted-hosts.json"));
    let Filing::Written(entry) = inbox(s)
        .request_capture(&store, collection, &req(upstream))
        .unwrap()
    else {
        panic!("expected a file")
    };
    approvals(cx).update(cx, |a, cx| a.refresh(cx));
    cx.run_until_parked();
    frame(cx, s.win);
    entry
}

fn dialog_open(cx: &mut TestAppContext, s: &Started) -> bool {
    cx.update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
        .unwrap()
}

fn click(cx: &mut TestAppContext, s: &Started, id: &'static str) {
    cx.update_window(s.win, |_, w, cx| w.click(id, cx)).unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
}

#[gpui_kit::test]
fn a_filed_capture_request_opens_the_modal(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    file(cx, &s, &s.root, Some("https://api.example.com"));
    assert!(dialog_open(cx, &s));
    let shown = s
        .shell
        .read_with(cx, |v, _| v.capture_approval_shown().cloned())
        .expect("shown");
    assert_eq!(
        shown.hosts,
        vec!["api.example.com".to_owned(), "localhost".to_owned()]
    );
    for id in [
        "capture-approval-collection",
        "capture-approval-hosts",
        "capture-approval-duration",
        "capture-approval-upstream",
        "capture-approval-note",
        "capture-approval-allow",
        "capture-approval-dismiss",
    ] {
        assert!(present(cx, s.win, id), "{id}");
    }
}

#[gpui_kit::test]
fn allow_once_grants_and_closes(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let entry = file(cx, &s, &s.root, None);
    assert!(!present(cx, s.win, "capture-approval-upstream"));
    click(cx, &s, "capture-approval-allow");
    assert!(!dialog_open(cx, &s));
    assert!(
        inbox(&s)
            .take_capture_grant(&entry, &s.root, &req(None))
            .unwrap()
    );
}

#[gpui_kit::test]
fn escape_and_dismiss_grant_nothing(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    for way in ["escape", "dismiss"] {
        let entry = file(cx, &s, &s.root, None);
        if way == "escape" {
            cx.simulate_keystrokes(s.win, "escape");
            cx.run_until_parked();
            frame(cx, s.win);
        } else {
            click(cx, &s, "capture-approval-dismiss");
        }
        assert!(!dialog_open(cx, &s), "{way}");
        assert!(inbox(&s).pending_captures().unwrap().is_empty(), "{way}");
        assert!(
            !inbox(&s)
                .take_capture_grant(&entry, &s.root, &req(None))
                .unwrap(),
            "{way}"
        );
    }
}

#[gpui_kit::test]
fn a_request_for_a_collection_that_is_not_open_still_prompts(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let other = two_requests();
    file(cx, &s, other.path(), None);
    assert!(dialog_open(cx, &s));
}

#[gpui_kit::test]
fn a_host_prompt_goes_first(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let store = TrustStore::empty(s.files.path().join("trusted-hosts.json"));
    inbox(&s)
        .request(&store, &s.root, "api.example.com", "a.yml")
        .unwrap();
    file(cx, &s, &s.root, None);
    assert!(s.shell.read_with(cx, |v, _| v.approval_shown().is_some()));
    assert!(
        s.shell
            .read_with(cx, |v, _| v.capture_approval_shown().is_none())
    );
}

// The painted text under element `id`.
fn shown_text(cx: &mut TestAppContext, s: &Started, id: &'static str) -> String {
    let id = gpui_kit::ElementId::from(id);
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        gpui_kit::base::test_support::texts(w)
            .into_iter()
            .filter(|t| t.path().contains(&id))
            .map(|t| t.text().to_owned())
            .collect::<Vec<_>>()
            .join(" ")
    })
    .unwrap()
}

#[gpui_kit::test]
fn the_duration_and_upstream_show_what_was_asked(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    file(cx, &s, &s.root, Some("https://api.example.com"));
    let duration = shown_text(cx, &s, "capture-approval-duration");
    assert!(duration.contains("15 minutes"), "{duration}");
    let upstream = shown_text(cx, &s, "capture-approval-upstream");
    assert!(upstream.contains("https://api.example.com"), "{upstream}");
    let hosts = shown_text(cx, &s, "capture-approval-hosts");
    assert!(
        hosts.contains("api.example.com") && hosts.contains("localhost"),
        "{hosts}"
    );
}

#[gpui_kit::test]
fn allowing_a_request_that_is_gone_reports_it_and_grants_nothing(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let entry = file(cx, &s, &s.root, None);
    // As another process denying it would, while the prompt is open.
    let filed = inbox(&s).pending_captures().unwrap().remove(0);
    inbox(&s).remove_capture(&filed).unwrap();
    let before = cx
        .update_window(s.win, |_, w, cx| w.notifications(cx).len())
        .unwrap();
    click(cx, &s, "capture-approval-allow");
    assert!(!dialog_open(cx, &s));
    let after = cx
        .update_window(s.win, |_, w, cx| w.notifications(cx).len())
        .unwrap();
    assert_eq!(after, before + 1, "the failed grant is reported");
    assert!(
        !inbox(&s)
            .take_capture_grant(&entry, &s.root, &req(None))
            .unwrap()
    );
}

#[gpui_kit::test]
fn answering_one_capture_prompt_opens_the_next(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let other = two_requests();
    file(cx, &s, &s.root, None);
    file(cx, &s, other.path(), None);
    let first = s
        .shell
        .read_with(cx, |v, _| v.capture_approval_shown().cloned())
        .expect("first");
    click(cx, &s, "capture-approval-dismiss");
    assert!(dialog_open(cx, &s));
    let second = s
        .shell
        .read_with(cx, |v, _| v.capture_approval_shown().cloned())
        .expect("second");
    assert_ne!(first.collection, second.collection);
    assert_eq!(inbox(&s).pending_captures().unwrap().len(), 1);
}
