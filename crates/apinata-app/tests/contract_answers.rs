//! The kept answers about fetching a collection's description, listed with a Remove each.

use crate::support;
use crate::support::Opened as _;
use crate::trusted_hosts::mouse_click;

use apinata_app::contract_answers::{ANSWERS_NOTE, ContractAnswersView};
use apinata_core::{DescriptionOrigin, ScriptTrust};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, ElementId, Entity, TestAppContext};
use std::path::PathBuf;
use support::*;
use tempfile::TempDir;

struct Fx {
    state: TempDir,
    coll: TempDir,
}

impl Fx {
    fn new() -> Fx {
        Fx {
            state: TempDir::new().unwrap(),
            coll: TempDir::new().unwrap(),
        }
    }

    fn file(&self) -> PathBuf {
        self.state.path().join("script-trust.json")
    }

    fn keep(&self, link: &str, allow: bool) {
        let origin = DescriptionOrigin::of(link).expect("an address");
        ScriptTrust::update(self.file(), |t| {
            t.set_contract_fetch_origin(self.coll.path(), &origin, Some(allow))
        })
        .unwrap();
    }

    fn answer(&self, link: &str) -> Option<bool> {
        let origin = DescriptionOrigin::of(link).expect("an address");
        let trust = ScriptTrust::load(self.file()).unwrap();
        trust.contract_fetch_origin(self.coll.path(), &origin)
    }
}

fn view(cx: &mut TestAppContext, fx: &Fx) -> (AnyWindowHandle, Entity<ContractAnswersView>) {
    support::init(cx);
    let (file, root) = (fx.file(), fx.coll.path().to_path_buf());
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |_, cx| {
                cx.new(|cx| ContractAnswersView::new(file, root, cx))
            })
        })
        .opened(cx)
        .unwrap();
    frame(cx, win);
    (win, view)
}

fn name(cx: &mut TestAppContext, win: AnyWindowHandle, id: impl Into<ElementId>) -> Option<String> {
    let id = id.into();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

/// The accessible name of every listed answer, top to bottom.
pub fn rows(cx: &mut TestAppContext, win: AnyWindowHandle) -> Vec<String> {
    (0usize..)
        .map_while(|ix| name(cx, win, ("contract-answer", ix)))
        .collect()
}

/// Presses the Remove of row `ix`.
pub fn remove(cx: &mut TestAppContext, win: AnyWindowHandle, ix: usize) {
    cx.update_window(win, |_, w, cx| w.click(("contract-answer-remove", ix), cx))
        .unwrap();
    frame(cx, win);
}

#[gpui_kit::test]
fn each_answer_is_named_with_its_scope_and_its_remove(cx: &mut TestAppContext) {
    let fx = Fx::new();
    fx.keep(
        "https://Specs.Example.com:443/openapi.json?token=s3cr3t",
        true,
    );
    fx.keep("http://specs.example.com:8080/a", true);
    fx.keep("https://evil.example/a", false);
    let (win, _v) = view(cx, &fx);
    assert_eq!(
        rows(cx, win),
        [
            "http://specs.example.com:8080, Allowed",
            "https://specs.example.com, Allowed",
            "evil.example, Never (whole host)",
        ]
    );
    let button = |cx: &mut TestAppContext, ix: usize| name(cx, win, ("contract-answer-remove", ix));
    assert_eq!(
        button(cx, 1).as_deref(),
        Some("Remove the answer for https://specs.example.com")
    );
    assert_eq!(
        button(cx, 2).as_deref(),
        Some("Remove the answer for evil.example")
    );
    assert!(!present(cx, win, "contract-answers-empty"));
}

#[gpui_kit::test]
fn an_empty_list_says_so_and_the_note_says_what_remove_does(cx: &mut TestAppContext) {
    let fx = Fx::new();
    let (win, _v) = view(cx, &fx);
    assert_eq!(
        name(cx, win, "contract-answers-empty").as_deref(),
        Some("No remembered answers.")
    );
    assert!(!present(cx, win, "contract-answers-error"));
    assert_eq!(
        name(cx, win, "contract-answers-note").as_deref(),
        Some(ANSWERS_NOTE)
    );
}

#[gpui_kit::test]
fn remove_forgets_that_answer_only(cx: &mut TestAppContext) {
    let fx = Fx::new();
    fx.keep("https://a.example/x", true);
    fx.keep("https://a.example:8443/x", true);
    fx.keep("https://evil.example/x", false);
    let (win, _v) = view(cx, &fx);
    remove(cx, win, 0);
    assert_eq!(fx.answer("https://a.example/x"), None);
    assert_eq!(
        rows(cx, win),
        [
            "https://a.example:8443, Allowed",
            "evil.example, Never (whole host)"
        ]
    );
    remove(cx, win, 1);
    remove(cx, win, 0);
    assert!(present(cx, win, "contract-answers-empty"));
}

#[gpui_kit::test]
fn a_double_click_removes_one_answer(cx: &mut TestAppContext) {
    let fx = Fx::new();
    fx.keep("https://a.example/x", true);
    fx.keep("https://b.example/x", true);
    let (win, _v) = view(cx, &fx);
    mouse_click(cx, win, ("contract-answer-remove", 0), 1);
    mouse_click(cx, win, ("contract-answer-remove", 0), 2);
    assert_eq!(rows(cx, win), ["https://b.example, Allowed"]);
    assert_eq!(fx.answer("https://b.example/x"), Some(true));
}

#[gpui_kit::test]
fn removing_a_stale_row_leaves_the_newer_answer(cx: &mut TestAppContext) {
    let fx = Fx::new();
    fx.keep("https://specs.example.com/a", true);
    let (win, _v) = view(cx, &fx);
    // Another process refuses the host; this list still shows the allowance.
    fx.keep("https://specs.example.com/a", false);
    assert_eq!(rows(cx, win), ["https://specs.example.com, Allowed"]);
    remove(cx, win, 0);
    assert_eq!(fx.answer("https://specs.example.com/a"), Some(false));
    assert_eq!(rows(cx, win), ["specs.example.com, Never (whole host)"]);
}

#[gpui_kit::test]
fn a_file_that_does_not_load_shows_why_and_is_left_alone(cx: &mut TestAppContext) {
    let fx = Fx::new();
    fx.keep("https://a.example/x", true);
    let (win, v) = view(cx, &fx);
    std::fs::write(fx.file(), "{ broken").unwrap();
    remove(cx, win, 0);
    assert!(present(cx, win, "contract-answers-error"));
    assert_eq!(std::fs::read_to_string(fx.file()).unwrap(), "{ broken");
    v.update(cx, |v, cx| v.reload(cx));
    frame(cx, win);
    assert_eq!(rows(cx, win), Vec::<String>::new());
    assert!(v.read_with(cx, |v, _| v.error().is_some()));
    assert!(
        !present(cx, win, "contract-answers-empty"),
        "an unread file is not an empty list"
    );
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_remove_that_cannot_be_written_keeps_the_row_and_says_why(cx: &mut TestAppContext) {
    let fx = Fx::new();
    fx.keep("https://a.example/x", true);
    let (win, _v) = view(cx, &fx);
    let _dir = ModeGuard::set(fx.state.path(), 0o555);
    if std::fs::write(fx.state.path().join("probe"), "").is_ok() {
        // Permissions are not enforced for this user, so no write can be made to fail.
        return;
    }
    remove(cx, win, 0);
    assert!(present(cx, win, "contract-answers-error"));
    assert_eq!(rows(cx, win), ["https://a.example, Allowed"]);
    assert_eq!(fx.answer("https://a.example/x"), Some(true));
}
