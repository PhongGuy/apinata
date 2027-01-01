//! While a box holds text its tab and its sidebar row show the unsaved mark, a pull by key is
//! refused, and nothing of a secret gets out.

use crate::discard_drops_typing::{CERT, OAUTH2, PROXY, REQUEST_OAUTH2, leaks, type_keys};
use crate::git_support::{Sandbox, path_with, write};
use crate::held_boxes::{act, boxes, folder_tag, holding, typed};
use crate::support;
use crate::typing_read_only::read_only;
use crate::typing_waits::pull_refusal;

use std::sync::Arc;

use apinata_app::auth_section::AuthMode;
use apinata_app::branch_dialog;
use apinata_app::branch_picker::{Activity, BranchPicker, Notice};
use apinata_app::command::{Command, Target, TreeOp};
use apinata_app::config_editor::{ConfigEditor, ConfigSection};
use apinata_app::keymap::{DiscardChanges, SaveActive};
use apinata_app::network_section::{CertField, NetworkField};
use apinata_app::oauth2_editor::OAuth2Field;
use apinata_app::request_editor::Section;
use apinata_app::shell::PullBranch;
use apinata_app::sidebar::marker_id;
use apinata_app::snapshot::Waiting;
use apinata_app::tab_area::CloseTab;
use apinata_app::tabs::TabKind;
use apinata_core::MemoryStore;
use gpui_kit::component::input::InputState;
use gpui_kit::component::select::SelectEvent;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Entity, EntityInputHandler as _, Focusable as _, KeyBinding, SharedString,
    TestAppContext, VisualTestContext,
};
use support::*;

pub(crate) const SECRET: &str = "s3cretvalue";

fn waiting(cx: &mut TestAppContext, s: &Started, target: &Target) -> Option<Waiting> {
    ws_snap(cx, &s.ws, &s.root).waiting(target)
}

/// Whether the first tab shows the unsaved mark, with the pointer away from it.
fn marked(cx: &mut TestAppContext, s: &Started) -> bool {
    present(cx, s.win, ("dirty", 0usize))
}

/// The settings of the collection at `s`, open on `section`.
pub(crate) fn settings(
    cx: &mut TestAppContext,
    s: &Started,
    section: ConfigSection,
) -> Entity<ConfigEditor> {
    let tab = (s.ws).update(cx, |w, cx| {
        w.open_settings(&s.root, TabKind::Collection, cx)
    });
    frame(cx, s.win);
    let area = s.shell.read_with(cx, |sh, _| sh.tab_area().clone());
    let ed = area
        .read_with(cx, |a, _| a.config_editor(tab?).cloned())
        .expect("the settings");
    ed.update(cx, |e, cx| e.set_section(section, cx));
    frame(cx, s.win);
    ed
}

/// Types `text` in the Contract source, a key at a time.
fn type_source(cx: &mut TestAppContext, s: &Started, text: &str) {
    cx.update_window(s.win, |_, w, cx| {
        w.activate_window();
        w.within("config-contract").click("contract-source", cx)
    })
    .unwrap();
    frame(cx, s.win);
    for key in text.chars() {
        cx.simulate_keystrokes(s.win, &key.to_string());
        cx.run_until_parked();
    }
}

/// The collection settings with a box that holds text: its file's extra lines and its section.
pub(crate) fn settings_boxes() -> [(String, ConfigSection); 3] {
    [
        (String::new(), ConfigSection::Contract),
        (PROXY.to_owned(), ConfigSection::Network),
        (format!("config:\n{CERT}"), ConfigSection::Network),
    ]
}

/// Types `x` in the box of the `n`th of [`settings_boxes`], the caret still in it.
pub(crate) fn type_setting(cx: &mut TestAppContext, s: &Started, n: usize) {
    let ed = settings(cx, s, settings_boxes()[n].1);
    let input = ed.read_with(cx, |e, cx| {
        let network = e.network().expect("a network").read(cx);
        match n {
            1 => Some(network.input(NetworkField::Password).clone()),
            2 => network.cert_input(0, CertField::Passphrase).cloned(),
            _ => None,
        }
    });
    match input {
        Some(input) => type_keys(cx, s, &input, "x"),
        None => type_source(cx, s, "x"),
    }
    frame(cx, s.win);
}

/// A request with an OAuth 2.0 client secret, the store its app uses, and the secret's box.
pub(crate) fn oauth(
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    Started,
    Arc<MemoryStore>,
    Entity<InputState>,
) {
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", REQUEST_OAUTH2)]);
    let store = Arc::new(MemoryStore::new());
    let s = started_with_store(cx, &col, store.clone());
    let input = secret_box(cx, &s);
    (col, s, store, input)
}

/// Opens `a.yml` on its client secret, whose box it returns.
pub(crate) fn secret_box(cx: &mut TestAppContext, s: &Started) -> Entity<InputState> {
    let tab = open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    let ed = editor_of(cx, s, tab);
    ed.update(cx, |e, cx| e.show(Section::Auth, cx));
    frame(cx, s.win);
    ed.read_with(cx, |e, cx| {
        let oauth2 = e.auth().read(cx).oauth2().clone();
        oauth2.read(cx).input(OAuth2Field::ClientSecret).clone()
    })
}

#[gpui_kit::test]
fn a_request_and_its_row_are_marked_while_a_box_holds_text(cx: &mut TestAppContext) {
    for held in boxes() {
        let (_col, s) = typed(cx, &held);
        let target = Target::Request(ip(held.file));
        assert_eq!(waiting(cx, &s, &target), Some(Waiting::Typing));
        assert!(marked(cx, &s), "{}: the tab", held.id);
        let row = marker_id("dirty", &row(held.file));
        assert!(present(cx, s.win, row.clone()), "{}: the row", held.id);
        act(cx, &s, SaveActive);
        assert_eq!(waiting(cx, &s, &target), None, "{}", held.id);
        assert!(!marked(cx, &s) && !present(cx, s.win, row), "{}", held.id);
    }
}

#[gpui_kit::test]
fn settings_are_marked_while_a_box_holds_text(cx: &mut TestAppContext) {
    let (_col, s) = folder_tag(cx);
    let folder = Target::Folder(ip("sub"));
    assert_eq!(waiting(cx, &s, &folder), Some(Waiting::Typing));
    assert!(marked(cx, &s));
    assert!(present(cx, s.win, marker_id("dirty", &row("sub"))));
    for (n, (extra, _)) in settings_boxes().into_iter().enumerate() {
        let col = write_tree(&[("opencollection.yml", &format!("{ROOT}{extra}"))]);
        let s = started(cx, &col);
        type_setting(cx, &s, n);
        let now = waiting(cx, &s, &Target::Collection);
        assert_eq!(now, Some(Waiting::Typing), "{n}");
        assert!(marked(cx, &s), "{n}");
        assert!(present(cx, s.win, marker_id("dirty", &row(""))), "{n}");
    }
}

#[gpui_kit::test]
fn the_mark_stays_between_the_box_and_the_file(cx: &mut TestAppContext) {
    let (_col, s, _store, input) = oauth(cx);
    type_keys(cx, &s, &input, SECRET);
    let a = Target::Request(ip("a.yml"));
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let (log, root, target) = (seen.clone(), s.root.clone(), a.clone());
    cx.update(|cx| {
        cx.observe(&s.ws, move |ws, cx| {
            let snapshot = ws.read(cx).snapshot(&root, cx).expect("open");
            log.borrow_mut().push(snapshot.is_unsaved(&target));
        })
    })
    .detach();
    cx.simulate_keystrokes(s.win, "enter");
    cx.run_until_parked();
    assert!(!holding(cx, &s) && waiting(cx, &s, &a) == Some(Waiting::Edits));
    let seen = seen.borrow();
    assert!(!seen.is_empty() && seen.iter().all(|on| *on), "{seen:?}");
}

#[gpui_kit::test]
fn closing_the_custom_method_field_drops_its_mark(cx: &mut TestAppContext) {
    let (_col, s) = typed(cx, &boxes()[5]);
    assert!(marked(cx, &s));
    press_key(cx, s.win, "escape");
    assert_eq!(waiting(cx, &s, &Target::Request(ip("a.yml"))), None);
}

#[gpui_kit::test]
fn the_mark_comes_with_the_first_key_and_goes_when_the_text_is_typed_back(cx: &mut TestAppContext) {
    let (_col, s, _store, input) = oauth(cx);
    let a = Target::Request(ip("a.yml"));
    assert_eq!(waiting(cx, &s, &a), None);
    type_keys(cx, &s, &input, "x");
    assert_eq!(waiting(cx, &s, &a), Some(Waiting::Typing));
    cx.simulate_keystrokes(s.win, "backspace");
    cx.run_until_parked();
    assert_eq!(waiting(cx, &s, &a), None);
    frame(cx, s.win);
    assert!(!marked(cx, &s));
}

#[gpui_kit::test]
fn a_renamed_request_takes_its_mark_along(cx: &mut TestAppContext) {
    let (_col, s) = typed(cx, &boxes()[0]);
    let rename = Command::Tree(TreeOp::Rename {
        item: ip("echo.yml"),
        name: "moved".into(),
        rename_file: true,
    });
    s.ws.update(cx, |w, cx| w.send(&s.root, rename, cx));
    cx.run_until_parked();
    let moved = Target::Request(ip("moved.yml"));
    assert_eq!(waiting(cx, &s, &moved), Some(Waiting::Typing));
    let snapshot = ws_snap(cx, &s.ws, &s.root);
    assert_eq!(
        snapshot.unsaved_targets(),
        [moved],
        "nothing under the old name"
    );
    act(cx, &s, SaveActive);
    let text = std::fs::read_to_string(s.root.join("moved.yml")).unwrap();
    assert!(text.contains("title: renamed\n"), "{text}");
}

#[gpui_kit::test]
fn a_pull_by_key_is_refused_while_a_box_holds_text(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_dir, s) = crate::branch_shell::app(cx, &sb, |_| {});
    let seed = sb.path().join("seed");
    sb.git(&seed, &["switch", "-q", "main"]);
    write(&seed, "c.txt", "c\n");
    sb.commit_all(&seed, "c");
    sb.git(&seed, &["push", "-q", "origin", "main"]);
    let head = sb.git(&s.root, &["rev-parse", "HEAD"]);
    cx.update(|cx| cx.bind_keys([KeyBinding::new("ctrl-alt-u", PullBranch, None)]));
    settings(cx, &s, ConfigSection::Contract);
    type_source(cx, &s, "x.json");
    cx.simulate_keystrokes(s.win, "ctrl-alt-u");
    settle(cx);
    let picker = cx.update(|cx| branch_dialog::current(cx)).expect("open");
    let notice = picker.read_with(cx, |p, _| p.notice().map(|n| n.text().to_owned()));
    let notice = notice.expect("a refusal");
    assert!(notice.contains("text still being typed"), "{notice}");
    assert_eq!(sb.git(&s.root, &["rev-parse", "HEAD"]), head, "not pulled");
}

#[gpui_kit::test]
fn a_typed_secret_shows_in_no_notice_file_or_store(cx: &mut TestAppContext) {
    let (col, s, store, input) = oauth(cx);
    type_keys(cx, &s, &input, SECRET);
    let notice = pull_refusal(cx, &s.ws, &s.root);
    // No failure here prints what it searched, which could hold the secret.
    let told = "\"a\" has text still being typed; save it or discard its changes first";
    let as_expected = notice.as_ref().is_some_and(|n| n.text() == told);
    assert!(as_expected, "another notice, or none");
    let shown = s.ws.read_with(cx, |w, cx| {
        let typing = w.snapshot(&s.root, cx).expect("open").typing.clone();
        format!(
            "{:?} {:?} {typing:?}",
            w.unsaved(None, cx),
            w.waiting(&s.root, cx)
        )
    });
    let logged = cx.update(|cx| {
        let log = apinata_app::notice_log::log(cx);
        let texts: Vec<String> = log.read(cx).records().map(|r| r.text.to_string()).collect();
        texts.join("\n")
    });
    // The folder's random name could hold the length by chance.
    let folder = s.root.file_name().expect("a name").to_string_lossy();
    for (place, text) in [("Debug text", &shown), ("notice log", &logged)] {
        let text = text.replace(&*folder, "").to_lowercase();
        let parts = [
            ("value", SECRET),
            ("field", "secret"),
            ("length", &SECRET.len().to_string()),
        ];
        for (what, part) in parts {
            assert!(!text.contains(part), "the {place} tells the {what}");
        }
    }
    assert_eq!(leaks(col.path(), &store, SECRET), Vec::<String>::new());
}

// A switch or pull refuses every edit while it runs, so its dialog has to keep the caret out of
// the boxes behind it.
#[gpui_kit::test]
fn no_box_takes_text_while_a_switch_runs(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_dir, s) = crate::branch_shell::app(cx, &sb, |_| {});
    let bin = latched_git(&sb);
    let options = sb.options().env("PATH", path_with(&bin));
    s.ws.update(cx, |w, cx| w.set_git(Some(options), cx));
    let ed = settings(cx, &s, ConfigSection::Contract);
    let source = |cx: &mut TestAppContext| {
        ed.read_with(cx, |e, cx| {
            e.contract()
                .expect("a contract")
                .read(cx)
                .setting(cx)
                .source
        })
    };
    crate::branch_shell::open_picker(cx, &s);
    let picker = cx.update(|cx| branch_dialog::current(cx)).expect("open");
    let feature = picker.read_with(cx, |p, _| {
        let branch = p.branches().iter().find(|b| !b.head).expect("another");
        branch.clone()
    });
    picker.update(cx, |p, cx| p.switch(feature, cx));
    wait_for(cx, "git to reach the checkout", |_| {
        bin.join("reached").is_file()
    });
    let at = cx
        .update_window(s.win, |_, w, _| {
            let settings = w.within("config-contract");
            settings.find("contract-source").bounds().center()
        })
        .unwrap();
    VisualTestContext::from_window(s.win, cx).simulate_click(at, Default::default());
    frame(cx, s.win);
    for key in ["x", "enter"] {
        cx.simulate_keystrokes(s.win, key);
    }
    let running = s.ws.read_with(cx, |w, _| w.is_switching(&s.root));
    let typed = source(cx);
    release_git(&bin);
    wait_for(cx, "the switch to end", |cx| {
        !s.ws.read_with(cx, |w, _| w.is_switching(&s.root))
    });
    assert!(running && typed.is_none(), "{running} {typed:?}");
}

/// A branch picker of its own, with no dialog in front of the boxes, and the branch `name`.
fn picker_for(
    cx: &mut TestAppContext,
    s: &Started,
    name: &str,
) -> (Entity<BranchPicker>, apinata_core::Branch) {
    let picker = cx.new(|cx| BranchPicker::new(s.ws.clone(), s.root.clone(), cx));
    picker_idle(cx, &picker);
    let branch = picker.read_with(cx, |p, _| {
        let named = |b: &&apinata_core::Branch| b.upstream.as_ref().is_some_and(|u| u.name == name);
        p.branches().iter().find(named).cloned()
    });
    (picker, branch.expect("listed"))
}

fn picker_idle(cx: &mut TestAppContext, picker: &Entity<BranchPicker>) {
    wait_for(cx, "the picker to be idle", |cx| {
        picker.read_with(cx, |p, _| p.activity() == Activity::Idle)
    });
}

/// Asserts that nothing but the text in a box of the settings is unsaved.
fn only_typing(cx: &mut TestAppContext, s: &Started) {
    let unsaved = (s.ws).read_with(cx, |w, cx| w.unsaved(Some(&s.root), cx));
    assert_eq!(unsaved.len(), 1);
    assert_eq!(unsaved[0].targets, [Target::Collection]);
    assert_eq!(unsaved[0].pending, 0, "no command on its way");
    assert_eq!(waiting(cx, s, &Target::Collection), Some(Waiting::Typing));
}

// A reload on its way holds nothing up itself, and must not hide the text either.
#[gpui_kit::test]
fn text_in_a_box_alone_refuses_a_switch_and_a_pull(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_dir, s) = crate::branch_shell::app(cx, &sb, |_| {});
    let head = sb.git(&s.root, &["rev-parse", "HEAD"]);
    settings(cx, &s, ConfigSection::Contract);
    type_source(cx, &s, "x.json");
    let (picker, feature) = picker_for(cx, &s, "feature");
    only_typing(cx, &s);
    for reload in [false, true] {
        for pull in [false, true] {
            let what = format!("reload {reload}, pull {pull}");
            if reload {
                s.ws.update(cx, |w, cx| w.send(&s.root, Command::ReloadAll, cx));
            }
            picker.update(cx, |p, cx| match pull {
                true => p.pull(cx),
                false => p.switch(feature.clone(), cx),
            });
            let notice = picker.read_with(cx, |p, _| p.notice().cloned());
            let Some(Notice::Waiting(text)) = notice else {
                panic!("{what}: {notice:?}");
            };
            assert!(text.contains("text still being typed"), "{what}: {text}");
            assert!(!s.ws.read_with(cx, |w, _| w.is_switching(&s.root)));
            cx.run_until_parked();
        }
    }
    assert_eq!(sb.git(&s.root, &["rev-parse", "HEAD"]), head, "not moved");
    assert!(holding(cx, &s), "the text is still in its box");
    // One of the two ways out that the notice names.
    act(cx, &s, DiscardChanges);
    answer_confirm(cx, "confirm-discard");
    settle(cx);
    picker.update(cx, |p, cx| p.switch(feature, cx));
    picker_idle(cx, &picker);
    assert_eq!(picker.read_with(cx, |p, _| p.notice().cloned()), None);
    let branch = sb.git(&s.root, &["branch", "--show-current"]);
    assert_eq!(branch.trim(), "feature");
}

/// Removes the collection's file on the branch `name` of the origin.
fn drop_collection(sb: &Sandbox, name: &str) {
    let seed = sb.path().join("seed");
    sb.git(&seed, &["switch", "-q", name]);
    sb.git(&seed, &["rm", "-q", "opencollection.yml"]);
    sb.commit_all(&seed, "no collection");
    sb.git(&seed, &["push", "-q", "origin", name]);
}

// The new files have no collection, which closes one that nothing holds open.
#[gpui_kit::test]
fn text_typed_while_a_switch_runs_keeps_the_collection_open(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_dir, s) = crate::branch_shell::app(cx, &sb, |sb| drop_collection(sb, "feature"));
    let bin = latched_git(&sb);
    let options = sb.options().env("PATH", path_with(&bin));
    s.ws.update(cx, |w, cx| w.set_git(Some(options), cx));
    settings(cx, &s, ConfigSection::Contract);
    let (picker, feature) = picker_for(cx, &s, "feature");
    picker.update(cx, |p, cx| p.switch(feature, cx));
    wait_for(cx, "git to reach the checkout", |_| {
        bin.join("reached").is_file()
    });
    type_source(cx, &s, "x.json");
    only_typing(cx, &s);
    release_git(&bin);
    picker_idle(cx, &picker);
    let notice = picker.read_with(cx, |p, _| p.notice().cloned());
    assert_eq!(notice, Some(Notice::KeptOpen));
    assert!(!s.ws.read_with(cx, |w, _| w.collections().is_empty()));
    assert!(holding(cx, &s), "the text is still in its box");
}

// The held merge comes from the pull tests, which are built on Unix only.
#[cfg(unix)]
#[gpui_kit::test]
fn text_typed_while_a_pull_runs_keeps_the_collection_open(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (_dir, s) = crate::branch_shell::app(cx, &sb, |_| {});
    let bin = crate::git_sync::merge_latch(&sb);
    let options = sb.options().env("PATH", path_with(&bin));
    s.ws.update(cx, |w, cx| w.set_git(Some(options), cx));
    drop_collection(&sb, "main");
    settings(cx, &s, ConfigSection::Contract);
    let (picker, _) = picker_for(cx, &s, "feature");
    picker.update(cx, |p, cx| p.pull(cx));
    wait_for(cx, "git to reach the merge", |_| {
        bin.join("reached").is_file()
    });
    type_source(cx, &s, "x.json");
    only_typing(cx, &s);
    release_git(&bin);
    picker_idle(cx, &picker);
    assert!(!s.root.join("opencollection.yml").exists(), "pulled");
    assert!(!s.ws.read_with(cx, |w, _| w.collections().is_empty()));
    assert!(holding(cx, &s), "the text is still in its box");
}

/// Has an input method compose `text` in `input`, in place of what it composed before.
fn compose(cx: &mut TestAppContext, s: &Started, input: &Entity<InputState>, text: &str) {
    cx.update_window(s.win, |_, w, cx| {
        input.update(cx, |i, cx| {
            i.replace_and_mark_text_in_range(None, text, None, w, cx)
        })
    })
    .unwrap();
    frame(cx, s.win);
}

/// The request `a.yml` in a preview tab, with the box of a client secret or of its method.
fn preview(
    cx: &mut TestAppContext,
    method: bool,
) -> (tempfile::TempDir, Started, Entity<InputState>) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", REQUEST_OAUTH2),
        ("b.yml", &request("b", "http://127.0.0.1:9/b")),
    ]);
    let s = started(cx, &col);
    let tab = (s.ws).update(cx, |w, cx| w.open_item(&s.root, ip("a.yml"), true, cx));
    frame(cx, s.win);
    let ed = editor_of(cx, &s, tab.expect("a tab"));
    let input = cx
        .update_window(s.win, |_, w, cx| {
            w.activate_window();
            ed.update(cx, |e, cx| {
                if method {
                    e.open_custom_method(w, cx);
                    return e.custom_method_input().clone();
                }
                e.show(Section::Auth, cx);
                let oauth2 = e.auth().read(cx).oauth2().clone();
                let input = oauth2.read(cx).input(OAuth2Field::ClientSecret).clone();
                input.read(cx).focus_handle(cx).focus(w, cx);
                input
            })
        })
        .unwrap();
    frame(cx, s.win);
    (col, s, input)
}

// An input method tells of no change until its composition ends.
#[gpui_kit::test]
fn text_being_composed_counts_as_typed(cx: &mut TestAppContext) {
    let a = Target::Request(ip("a.yml"));
    for method in [false, true] {
        let (_col, s, input) = preview(cx, method);
        compose(cx, &s, &input, "k");
        assert_eq!(waiting(cx, &s, &a), Some(Waiting::Typing), "{method}");
        assert!(marked(cx, &s), "{method}");
        assert!(pull_refusal(cx, &s.ws, &s.root).is_some(), "{method}");
        if method {
            let kept = s.ws.read_with(cx, |w, _| !w.tabs().entries()[0].preview);
            assert!(kept, "the next preview takes its place");
        }
        compose(cx, &s, &input, "");
        assert_eq!(waiting(cx, &s, &a), None, "{method}: cancelled");
    }
}

#[gpui_kit::test]
fn closing_asks_about_text_being_composed(cx: &mut TestAppContext) {
    for method in [false, true] {
        for window in [false, true] {
            let what = format!("method {method}, window {window}");
            let (_col, s, input) = preview(cx, method);
            compose(cx, &s, &input, "ka");
            if window {
                let closed = VisualTestContext::from_window(s.win, cx).simulate_close();
                assert!(!closed, "{what}: closed unasked");
            } else {
                cx.dispatch_action(s.win, CloseTab);
            }
            cx.run_until_parked();
            assert!(confirm_open(cx), "{what}: no question asked");
            answer_confirm(cx, "confirm-cancel");
            cx.run_until_parked();
            assert!(holding(cx, &s), "{what}: taken from its box");
        }
    }
}

#[gpui_kit::test]
fn a_tag_being_composed_counts_as_typed(cx: &mut TestAppContext) {
    let (col, tag) = (crate::held_boxes::collection(), &boxes()[4]);
    let s = started(cx, &col);
    crate::held_boxes::show(cx, &s, tag);
    let tab = s.ws.read_with(cx, |w, _| w.tabs().active().unwrap().id);
    let input = editor_of(cx, &s, tab).read_with(cx, |e, cx| {
        let tags = e.settings().read(cx).tags().clone();
        tags.read(cx).input().clone()
    });
    cx.update_window(s.win, |_, w, cx| {
        w.activate_window();
        input.read(cx).focus_handle(cx).focus(w, cx)
    })
    .unwrap();
    let a = Target::Request(ip("a.yml"));
    compose(cx, &s, &input, "slo");
    assert_eq!(waiting(cx, &s, &a), Some(Waiting::Typing));
    assert!(marked(cx, &s));
    assert!(pull_refusal(cx, &s.ws, &s.root).is_some());
    compose(cx, &s, &input, "");
    assert_eq!(waiting(cx, &s, &a), None, "cancelled");
    compose(cx, &s, &input, "slow");
    act(cx, &s, CloseTab);
    assert!(confirm_open(cx), "no question asked");
    answer_confirm(cx, "confirm-cancel");
    cx.run_until_parked();
    assert!(holding(cx, &s), "taken from its box");
    act(cx, &s, SaveActive);
    assert!(crate::held_boxes::file(&s, tag).contains(tag.written));
    assert!(!holding(cx, &s), "sent, yet still counted");
}

#[gpui_kit::test]
fn a_certificate_keeps_its_row_and_mark_in_a_read_only_folder(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let text = format!("{ROOT}config:\n{CERT}");
    let col = write_tree(&[("opencollection.yml", &text)]);
    let (s, _store) = read_only(cx, &sb, &col);
    let ed = settings(cx, &s, ConfigSection::Network);
    let network = ed.read_with(cx, |e, _| e.network().expect("a network").clone());
    let input = network.read_with(cx, |n, _| {
        n.cert_input(0, CertField::Passphrase).cloned().unwrap()
    });
    type_keys(cx, &s, &input, "x");
    assert_eq!(waiting(cx, &s, &Target::Collection), Some(Waiting::Typing));
    cx.update_window(s.win, |_, w, cx| {
        network.update(cx, |n, cx| n.remove_certificate(0, w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    let row = network.read_with(cx, |n, cx| {
        let box_ = n.cert_input(0, CertField::Passphrase);
        box_.is_some_and(|i| *i.read(cx).value() == *"{{old}}x")
    });
    assert!(row, "the row or its text is gone");
    assert_eq!(waiting(cx, &s, &Target::Collection), Some(Waiting::Typing));
    cx.simulate_keystrokes(s.win, "backspace");
    cx.run_until_parked();
    assert!(!holding(cx, &s), "typed back, yet still counted");
    assert_eq!(waiting(cx, &s, &Target::Collection), None);
}

/// Picks `method` for the active request. The first refused edit of a tab changes the workspace,
/// which puts the marks right by itself; later ones do not.
fn pick_method(cx: &mut TestAppContext, s: &Started, method: &'static str) {
    let tab = s.ws.read_with(cx, |w, _| w.tabs().active().unwrap().id);
    let select = editor_of(cx, s, tab).read_with(cx, |e, _| e.method_select().clone());
    select.update(cx, |_, cx| {
        cx.emit(SelectEvent::Confirm(Some(SharedString::from(method))))
    });
    frame(cx, s.win);
}

// The refused pick is undone at once, before a redraw takes the caret out of the box.
#[gpui_kit::test]
fn a_refused_auth_type_leaves_the_text_and_its_mark(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", REQUEST_OAUTH2)]);
    let (s, _store) = read_only(cx, &sb, &col);
    let input = secret_box(cx, &s);
    pick_method(cx, &s, "POST");
    type_keys(cx, &s, &input, "x");
    let a = Target::Request(ip("a.yml"));
    assert_eq!(waiting(cx, &s, &a), Some(Waiting::Typing));
    let tab = s.ws.read_with(cx, |w, _| w.tabs().active().unwrap().id);
    let auth = editor_of(cx, &s, tab).read_with(cx, |e, _| e.auth().clone());
    cx.update_window(s.win, |_, w, cx| {
        auth.update(cx, |a, cx| a.set_mode(AuthMode::Basic, w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    let mode = auth.read_with(cx, |a, _| a.mode());
    assert_eq!(mode, Some(AuthMode::OAuth2));
    assert!(holding(cx, &s), "the text is lost");
    assert_eq!(waiting(cx, &s, &a), Some(Waiting::Typing));
}

// A refused edit brings no snapshot, so the marks told anew with it are what has the settings
// show the file's auth type again.
#[gpui_kit::test]
fn a_refused_auth_type_of_the_settings_is_undone_too(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let text = format!("{ROOT}{OAUTH2}");
    let col = write_tree(&[("opencollection.yml", &text)]);
    let (s, _store) = read_only(cx, &sb, &col);
    let ed = settings(cx, &s, ConfigSection::Auth);
    let auth = ed.read_with(cx, |e, _| e.auth().clone());
    let input = auth.read_with(cx, |a, cx| {
        let oauth2 = a.oauth2().read(cx);
        oauth2.input(OAuth2Field::ClientSecret).clone()
    });
    type_keys(cx, &s, &input, "x");
    cx.update_window(s.win, |_, w, cx| {
        auth.update(cx, |a, cx| a.set_mode(AuthMode::Basic, w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    let mode = auth.read_with(cx, |a, _| a.mode());
    assert_eq!(mode, Some(AuthMode::OAuth2));
    assert!(holding(cx, &s), "the text is lost");
    assert_eq!(waiting(cx, &s, &Target::Collection), Some(Waiting::Typing));
}

// With a tag typed too the request stays marked, so nothing undoes the pick before the redraw
// takes the caret out of the secret's box.
#[gpui_kit::test]
fn a_refused_auth_type_leaves_a_secret_typed_beside_a_tag(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", REQUEST_OAUTH2)]);
    let (s, _store) = read_only(cx, &sb, &col);
    let tag = &boxes()[4];
    crate::held_boxes::show(cx, &s, tag);
    pick_method(cx, &s, "POST");
    crate::held_boxes::type_in(cx, &s, tag);
    let input = secret_box(cx, &s);
    type_keys(cx, &s, &input, "x");
    let tab = s.ws.read_with(cx, |w, _| w.tabs().active().unwrap().id);
    let ed = editor_of(cx, &s, tab);
    let auth = ed.read_with(cx, |e, _| e.auth().clone());
    cx.update_window(s.win, |_, w, cx| {
        auth.update(cx, |a, cx| a.set_mode(AuthMode::Basic, w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, s.win);
    s.ws.update(cx, |_, cx| cx.notify());
    frame(cx, s.win);
    let mode = auth.read_with(cx, |a, _| a.mode());
    assert_eq!(mode, Some(AuthMode::OAuth2));
    let kept = input.read_with(cx, |i, _| *i.value() == *"{{old}}x");
    assert!(kept, "the secret is lost");
    let secret = ed.read_with(cx, |e, cx| e.holds_secret_typing(cx));
    assert!(secret, "the secret is no longer counted");
    crate::held_boxes::show(cx, &s, tag);
    assert_eq!(drawn_text(cx, s.win, tag.id.clone()), tag.typed);
}

// The token status asked for with the pick brings the file's type back, before a secret could be
// typed in a box that goes away.
#[gpui_kit::test]
fn a_refused_pick_of_oauth2_shows_no_box_to_type_in(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let plain = request("a", "http://127.0.0.1:9/a");
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", &plain)]);
    let (s, _store) = read_only(cx, &sb, &col);
    secret_box(cx, &s);
    pick_method(cx, &s, "POST");
    let tab = s.ws.read_with(cx, |w, _| w.tabs().active().unwrap().id);
    let auth = editor_of(cx, &s, tab).read_with(cx, |e, _| e.auth().clone());
    let before = auth.read_with(cx, |a, _| a.mode());
    for id in ["auth-mode", "auth-mode-option-oauth2"] {
        cx.update_window(s.win, |_, w, cx| w.click(id, cx)).unwrap();
        frame(cx, s.win);
    }
    assert_eq!(auth.read_with(cx, |a, _| a.mode()), before);
    assert!(!present(cx, s.win, "oauth2-client-secret"));
}

#[gpui_kit::test]
fn another_method_picked_drops_the_mark_in_a_read_only_folder(cx: &mut TestAppContext) {
    for picked in ["POST", "GET"] {
        let (sb, col) = (Sandbox::new(), crate::held_boxes::collection());
        let (s, _store) = read_only(cx, &sb, &col);
        crate::held_boxes::show(cx, &s, &boxes()[5]);
        pick_method(cx, &s, "PUT");
        crate::held_boxes::type_in(cx, &s, &boxes()[5]);
        let a = Target::Request(ip("a.yml"));
        assert_eq!(waiting(cx, &s, &a), Some(Waiting::Typing));
        pick_method(cx, &s, picked);
        assert!(!holding(cx, &s), "{picked}: the field is empty");
        assert_eq!(waiting(cx, &s, &a), None, "{picked}");
    }
}
