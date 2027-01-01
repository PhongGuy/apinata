//! While a box holds text its tab and its sidebar row show the unsaved mark, a pull by key is
//! refused, and nothing of a secret gets out.

use crate::discard_drops_typing::{CERT, PROXY, REQUEST_OAUTH2, leaks, type_keys};
use crate::git_support::{Sandbox, path_with, write};
use crate::held_boxes::{act, boxes, folder_tag, holding, typed};
use crate::support;
use crate::typing_waits::pull_refusal;

use std::sync::Arc;

use apinata_app::branch_dialog;
use apinata_app::command::{Command, Target, TreeOp};
use apinata_app::config_editor::{ConfigEditor, ConfigSection};
use apinata_app::keymap::SaveActive;
use apinata_app::network_section::{CertField, NetworkField};
use apinata_app::oauth2_editor::OAuth2Field;
use apinata_app::request_editor::Section;
use apinata_app::shell::PullBranch;
use apinata_app::sidebar::marker_id;
use apinata_app::snapshot::Waiting;
use apinata_app::tabs::TabKind;
use apinata_core::MemoryStore;
use gpui_kit::component::input::InputState;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, KeyBinding, TestAppContext, VisualTestContext};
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
fn settings(cx: &mut TestAppContext, s: &Started, section: ConfigSection) -> Entity<ConfigEditor> {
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
    for (n, (extra, _)) in settings_boxes().into_iter().enumerate() {
        let col = write_tree(&[("opencollection.yml", &format!("{ROOT}{extra}"))]);
        let s = started(cx, &col);
        type_setting(cx, &s, n);
        let now = waiting(cx, &s, &Target::Collection);
        assert_eq!(now, Some(Waiting::Typing), "{n}");
        assert!(marked(cx, &s), "{n}");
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
    assert_eq!(
        notice.as_ref().map(|n| n.text()),
        Some("\"a\" has text still being typed; press Enter in its box or save it first")
    );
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
    for text in [&shown, &logged] {
        let text = text.replace(&*folder, "").to_lowercase();
        for part in [SECRET, "secret", &SECRET.len().to_string()] {
            assert!(!text.contains(part), "{part}: {text}");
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
