//! Closing the window or a collection with a title, a tag or a method still typed in a draft: the
//! draft is kept with that text, and no answer deletes it for the text alone.

use crate::git_support::Sandbox;
use crate::held_boxes::{Held, boxes, collection, holding, show_in};
use crate::support;

use std::time::Duration;

use apinata_app::branch_picker::Notice;
use apinata_app::closing::{CloseScope, confirm_close_or_keep};
use apinata_app::command::{Edit, Target};
use apinata_app::oauth2_editor::OAuth2Field;
use apinata_app::request_editor::RequestEditor;
use apinata_app::snapshot::Waiting;
use apinata_core::team::Role;
use apinata_core::{ItemPath, RequestKind};
use gpui_kit::component::input::InputEvent;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use support::team::*;
use support::*;

const URL: &str = "http://127.0.0.1:9/kept";
const SECRET: &str = "typed-s3cret";
const OAUTH2: &str = "info:\n  name: o\n  type: http\n  seq: 9\nhttp:\n  method: GET\n  url: http://127.0.0.1:9/o\n  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: http://127.0.0.1:9/token\n    credentials:\n      clientId: svc\n      clientSecret: \"{{old}}\"\n";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Scope {
    Window,
    Collection,
}

const SCOPES: [Scope; 2] = [Scope::Window, Scope::Collection];

/// Asks to close `scope`; true when it is closed, by the platform at once or by the app later.
fn close(cx: &mut TestAppContext, s: &Started, scope: Scope) -> bool {
    let mut at_once = false;
    if scope == Scope::Window {
        at_once = VisualTestContext::from_window(s.win, cx).simulate_close();
    } else {
        let (ws, scope) = (s.ws.clone(), CloseScope::Collection(s.root.clone()));
        cx.update_window(s.win, |_, w, cx| {
            confirm_close_or_keep(ws, scope, w, cx, |_| {})
        })
        .unwrap();
    }
    cx.run_until_parked();
    at_once || closed(cx, s, scope)
}

fn closed(cx: &mut TestAppContext, s: &Started, scope: Scope) -> bool {
    match scope {
        Scope::Window => cx.update(|cx| cx.windows().is_empty()),
        Scope::Collection => s.ws.read_with(cx, |w, _| w.collections().is_empty()),
    }
}

/// A new draft with `URL`, as its key and editor.
fn draft(cx: &mut TestAppContext, s: &Started) -> (String, ItemPath, Entity<RequestEditor>) {
    let (item, key) = new_draft_at(cx, s, ItemPath::root());
    edit_item(cx, s, &item, Edit::Url(URL.into()));
    cx.run_until_parked();
    let tab = s.ws.read_with(cx, |w, _| w.tabs().active().unwrap().id);
    (item, key, editor_of(cx, s, tab))
}

/// Types the text of `held` in the active tab.
fn type_here(cx: &mut TestAppContext, s: &Started, held: &Held) {
    let tab = s.ws.read_with(cx, |w, _| w.tabs().active().unwrap().id);
    show_in(cx, s, held, tab);
    replace_input(cx, s.win, None, held.id.clone(), held.typed);
    frame(cx, s.win);
    assert!(holding(cx, s), "{}: not held", held.id);
}

fn kept(s: &Started, key: &ItemPath) -> String {
    std::fs::read_to_string(draft_path(s, key)).unwrap_or_default()
}

/// The boxes every draft has: a tag and a method.
fn draft_boxes() -> impl Iterator<Item = Held> {
    boxes().into_iter().skip(4)
}

/// What the draft's file says once the text of `held` is in the draft.
fn written(held: &Held) -> &'static str {
    match held.typed {
        "purge" => "PURGE",
        typed => typed,
    }
}

#[gpui_kit::test]
fn a_kept_draft_takes_its_typed_text_along(cx: &mut TestAppContext) {
    for scope in SCOPES {
        for held in draft_boxes() {
            http_ready(cx);
            let col = collection();
            let s = started(cx, &col);
            let (_, key, _) = draft(cx, &s);
            type_here(cx, &s, &held);
            let gone = close(cx, &s, scope);
            let what = format!("{scope:?}, {}", held.id);
            assert!(!confirm_open(cx), "{what}: asked");
            assert!(gone, "{what}: still open");
            let text = kept(&s, &key);
            assert!(text.contains(URL), "{what}: {text}");
            assert!(text.contains(written(&held)), "{what}: {text}");
        }
    }
}

#[gpui_kit::test]
fn a_kept_draft_takes_its_typed_title_along(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection();
    let s = started(cx, &col);
    s.ws.update(cx, |w, cx| {
        w.new_draft_of_kind(&s.root, ItemPath::root(), RequestKind::Websocket, cx)
    });
    cx.run_until_parked();
    let (tab, key) = s.ws.read_with(cx, |w, _| {
        let tab = w.tabs().active().unwrap().id;
        (tab, w.tabs().history_key(tab).cloned().unwrap())
    });
    let title = &boxes()[0];
    show_in(cx, &s, title, tab);
    cx.update_window(s.win, |_, w, cx| w.click("ws-message-add", cx))
        .unwrap();
    frame(cx, s.win);
    type_here(cx, &s, title);
    assert!(close(cx, &s, Scope::Window), "still open");
    assert!(!confirm_open(cx), "asked");
    let text = kept(&s, &key);
    assert!(text.contains(title.typed), "{text}");
}

#[gpui_kit::test]
fn not_saving_other_work_leaves_the_draft_with_its_text(cx: &mut TestAppContext) {
    for scope in SCOPES {
        for held in draft_boxes() {
            http_ready(cx);
            let col = collection();
            let s = started(cx, &col);
            edit_item(cx, &s, "a.yml", Edit::Url("http://x/other".into()));
            let (_, key, _) = draft(cx, &s);
            type_here(cx, &s, &held);
            close(cx, &s, scope);
            let what = format!("{scope:?}, {}", held.id);
            assert!(confirm_open(cx), "{what}: no question asked");
            answer_confirm(cx, "confirm-discard");
            cx.run_until_parked();
            assert!(closed(cx, &s, scope), "{what}: still open");
            let text = kept(&s, &key);
            assert!(text.contains(URL), "{what}: {text}");
            assert!(text.contains(written(&held)), "{what}: {text}");
        }
    }
}

// The team made the folder read-only after the draft was made, so its text cannot be taken in.
// The snapshot counts that text, which alone never costs the kept draft.
#[gpui_kit::test]
fn text_a_draft_cannot_take_is_asked_about_and_goes_alone(cx: &mut TestAppContext) {
    for scope in SCOPES {
        http_ready(cx);
        let (sb, col) = (Sandbox::new(), collection());
        shared_origin(&sb, col.path());
        let (s, _) = team_started(cx, &sb, &col, |_, _| {});
        start_team_as(cx, &sb, &s, Role::Write, Duration::from_millis(50));
        let (item, key, _) = draft(cx, &s);
        s.ws.update(cx, |w, cx| w.set_team_role(&s.root, Role::Read, cx));
        wait_for(cx, "the folder to take no edits", |cx| {
            (s.ws).read_with(cx, |w, _| w.is_team_read_only(&s.root))
        });
        type_here(cx, &s, &boxes()[5]);
        assert!(counted(cx, &s, &item), "{scope:?}: not counted");
        close(cx, &s, scope);
        assert!(confirm_open(cx), "{scope:?}: no question asked");
        answer_confirm(cx, "confirm-discard");
        wait_for(cx, "the close", |cx| closed(cx, &s, scope));
        let text = kept(&s, &key);
        assert!(text.contains(URL), "{scope:?}: {text}");
        assert!(!text.contains("PURGE"), "{scope:?}: {text}");
    }
}

/// Whether the snapshot counts text typed in the draft `item`.
fn counted(cx: &mut TestAppContext, s: &Started, item: &str) -> bool {
    let snapshot = ws_snap(cx, &s.ws, &s.root);
    snapshot.typing.contains(&Target::Request(ip(item)))
}

// The folder takes edits again while the question is open, so the draft, which had nothing to
// lose but the typed text, gets a file that the answer was never about.
#[gpui_kit::test]
fn a_draft_edited_first_while_the_question_is_open_is_kept(cx: &mut TestAppContext) {
    for scope in SCOPES {
        http_ready(cx);
        let (sb, col) = (Sandbox::new(), collection());
        shared_origin(&sb, col.path());
        let (s, _) = team_started(cx, &sb, &col, |_, _| {});
        start_team_as(cx, &sb, &s, Role::Write, Duration::from_millis(50));
        let (item, key) = new_draft_at(cx, &s, ItemPath::root());
        s.ws.update(cx, |w, cx| w.set_team_role(&s.root, Role::Read, cx));
        wait_for(cx, "the folder to take no edits", |cx| {
            (s.ws).read_with(cx, |w, _| w.is_team_read_only(&s.root))
        });
        type_here(cx, &s, &boxes()[5]);
        assert!(counted(cx, &s, &item), "{scope:?}: not counted");
        close(cx, &s, scope);
        assert!(confirm_open(cx), "{scope:?}: no question asked");
        s.ws.update(cx, |w, cx| w.set_team_role(&s.root, Role::Write, cx));
        wait_for(cx, "the folder to take edits", |cx| {
            !(s.ws).read_with(cx, |w, _| w.is_team_read_only(&s.root))
        });
        edit_item(cx, &s, &item, Edit::Url(URL.into()));
        wait_save(cx);
        assert!(kept(&s, &key).contains(URL), "{scope:?}: not written");
        answer_confirm(cx, "confirm-discard");
        wait_for(cx, "the close", |cx| closed(cx, &s, scope));
        assert!(kept(&s, &key).contains(URL), "{scope:?}: deleted");
    }
}

#[gpui_kit::test]
fn a_kept_draft_holds_up_a_pull_for_its_typed_text_alone(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = collection();
    let s = started(cx, &col);
    let (item, _, _) = draft(cx, &s);
    wait_save(cx);
    type_here(cx, &s, &boxes()[5]);
    assert!(counted(cx, &s, &item));
    let first = |cx: &mut TestAppContext| {
        let waiting = s.ws.read_with(cx, |w, cx| w.waiting(&s.root, cx));
        waiting.map(|(why, target, _)| (why, target))
    };
    let typed = (Waiting::Typing, Target::Request(ip(&item)));
    assert_eq!(first(cx), Some(typed));
    // A draft has no Discard changes, so its notice names the way that it has.
    let name = ws_snap(cx, &s.ws, &s.root).content.requests[&ip(&item)]
        .name
        .clone();
    let text = format!(
        "\"{name}\" is a draft with text still being typed; save it, or close its tab and choose \
         Don't save, first"
    );
    let notice = crate::typing_waits::pull_refusal(cx, &s.ws, &s.root);
    assert_eq!(notice, Some(Notice::Waiting(text)));
    // Edits held back come ahead of typed text, a draft's too.
    crate::unsaved_state::hold_back(cx, &s.ws, &s.root, "a.yml");
    let held = (Waiting::Held, Target::Request(ip("a.yml")));
    assert_eq!(first(cx), Some(held));
}

/// A draft with OAuth 2.0 and a client secret typed in its box, not sent.
fn typed_secret(cx: &mut TestAppContext) -> (tempfile::TempDir, Started, ItemPath) {
    http_ready(cx);
    let col = collection();
    std::fs::write(col.path().join("o.yml"), OAUTH2).unwrap();
    let s = started(cx, &col);
    let auth = view_of(cx, &s.ws, &s.root, "o.yml").auth.clone();
    let (item, key, ed) = draft(cx, &s);
    edit_item(cx, &s, &item, Edit::Auth(auth));
    frame(cx, s.win);
    let secret = ed.read_with(cx, |e, cx| {
        let oauth2 = e.auth().read(cx).oauth2().clone();
        oauth2.read(cx).input(OAuth2Field::ClientSecret).clone()
    });
    cx.update_window(s.win, |_, w, cx| {
        secret.update(cx, |i, cx| {
            i.set_value(SECRET, w, cx);
            cx.emit(InputEvent::Change);
        })
    })
    .unwrap();
    cx.run_until_parked();
    assert!(ed.read_with(cx, |e, cx| e.holds_secret_typing(cx)));
    (col, s, key)
}

#[gpui_kit::test]
fn a_typed_secret_is_asked_about_and_takes_its_draft_with_it(cx: &mut TestAppContext) {
    for scope in SCOPES {
        for with_method in [false, true] {
            let (_col, s, key) = typed_secret(cx);
            if with_method {
                type_here(cx, &s, &boxes()[5]);
            }
            let what = format!("{scope:?}, method {with_method}");
            close(cx, &s, scope);
            assert!(confirm_open(cx), "{what}: no question asked");
            assert!(!kept(&s, &key).contains(SECRET), "{what}: written");
            answer_confirm(cx, "confirm-cancel");
            cx.run_until_parked();
            assert!(holding(cx, &s), "{what}: taken from its box");
            assert!(!kept(&s, &key).contains(SECRET), "{what}: written");
            close(cx, &s, scope);
            answer_confirm(cx, "confirm-discard");
            cx.run_until_parked();
            assert!(closed(cx, &s, scope), "{what}: still open");
            assert!(!draft_path(&s, &key).exists(), "{what}: the draft stays");
        }
    }
}
