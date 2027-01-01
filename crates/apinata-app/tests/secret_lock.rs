//! The secret lock asks before it loses a stored value, in both environment editors.

use crate::env_orphans::{Listing, click_lock, global_editor_with_ws, seeded};
use crate::support;

use apinata_app::command::{Command, Target};
use apinata_app::env_editor::EnvEditor;
use apinata_app::global_env_editor::GlobalEnvEditor;
use apinata_app::secret_lock::{LockQuestion, question};
use apinata_app::workspace::Workspace;
use apinata_core::{Collection, GlobalEnvironments, SecretKey, SecretStore};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use support::*;

/// `old` is plain and differs from the stored value.
const PLAIN: &str = "variables:\n  - name: host\n    value: a\n  - name: old\n    value: y\n";
/// `old` is plain and empty.
const EMPTY: &str = "variables:\n  - name: host\n    value: a\n  - name: old\n    value: ''\n";
/// `old` is plain and equal to the stored value.
const SAME: &str = "variables:\n  - name: host\n    value: a\n  - name: old\n    value: s3cret\n";
/// `old` is secret.
const SECRET: &str = "variables:\n  - name: host\n    value: a\n  - name: old\n    secret: true\n";

const REPLACE: &str = "confirm-replace";
const MAKE_PLAIN: &str = "confirm-make-plain";
const CANCEL: &str = "confirm-cancel";

#[derive(Clone, Copy)]
enum Kind {
    Collection,
    Global,
}

#[derive(Clone)]
enum Ed {
    Collection(Entity<EnvEditor>),
    Global(Entity<GlobalEnvEditor>),
}

/// One editor over a file whose `old` has the stored value `s3cret`.
struct Fix {
    _dirs: Vec<tempfile::TempDir>,
    ws: Entity<Workspace>,
    outside: Option<(Entity<Workspace>, PathBuf)>,
    win: AnyWindowHandle,
    ed: Ed,
    store: Arc<Listing>,
    key: SecretKey,
    two: SecretKey,
    file: PathBuf,
    other: &'static str,
}

fn fix(cx: &mut TestAppContext, kind: Kind, vars: &str) -> Fix {
    match kind {
        Kind::Collection => {
            let file = format!("name: dev\n{vars}");
            let col = write_tree(&[
                ("opencollection.yml", ROOT),
                ("environments/dev.yml", &file),
                ("environments/prod.yml", "name: prod\n"),
                ("environments/stage.yml", "name: stage\n"),
            ]);
            let (store, key) = seeded(&col);
            let (state, ws, root) = open_dir_with(cx, &col, store.clone());
            let shared = ws.clone();
            let (win, ed) = env_editor(cx, &ws, &root);
            cx.run_until_parked();
            let file = col.path().join("environments/dev.yml");
            let two = Collection::open(col.path())
                .unwrap()
                .secret_key("dev", "two");
            Fix {
                outside: Some((ws, root)),
                ws: shared,
                _dirs: vec![col, state],
                win,
                ed: Ed::Collection(ed),
                store,
                key,
                two,
                file,
                other: "prod",
            }
        }
        Kind::Global => {
            let store = Arc::new(Listing::default());
            let g = format!("name: g\n{vars}");
            let (col, globals, state, win, ed, key, ws) =
                global_editor_with_ws(cx, store.clone(), &g);
            let file = globals.path().join("g.yml");
            let two = GlobalEnvironments::open(globals.path())
                .unwrap()
                .secret_key("g", "two");
            Fix {
                outside: None,
                ws,
                _dirs: vec![col, globals, state],
                win,
                ed: Ed::Global(ed),
                store,
                key,
                two,
                file,
                other: "h",
            }
        }
    }
}

impl Fix {
    fn held(&self) -> Option<String> {
        self.store.get(&self.key).unwrap()
    }

    fn bytes(&self) -> String {
        std::fs::read_to_string(&self.file).unwrap()
    }

    fn choose_other(&self, cx: &mut TestAppContext) {
        let other = self.other;
        cx.update_window(self.win, |_, w, cx| match &self.ed {
            Ed::Collection(e) => e.update(cx, |e, cx| e.choose(other, w, cx)),
            Ed::Global(e) => e.update(cx, |e, cx| e.choose(other, w, cx)),
        })
        .unwrap();
        cx.run_until_parked();
    }

    fn save_button(&self) -> &'static str {
        match self.ed {
            Ed::Collection(_) => "env-save",
            Ed::Global(_) => "global-env-save",
        }
    }

    /// Adds a new secret row `name` holding `value` at row `ix`.
    fn draft(&self, cx: &mut TestAppContext, ix: usize, name: &str, value: &str) {
        frame(cx, self.win);
        type_at_end(cx, self.win, None, ("env-name", ix), name);
        cx.run_until_parked();
        click_lock(cx, self.win, ix);
        frame(cx, self.win);
        type_at_end(cx, self.win, None, ("env-value", ix), value);
        cx.run_until_parked();
    }

    /// Saves the file as autosave does, past every prompt.
    fn save_from_outside(&self, cx: &mut TestAppContext) {
        let (ws, root) = self.outside.as_ref().expect("a collection");
        let command = Command::Save(Target::Environment("dev".into()));
        ws.update(cx, |w, cx| w.send(root, command, cx));
        cx.run_until_parked();
        frame(cx, self.win);
    }

    /// A new secret row typed in, then declared behind the table's back, each editor's way.
    fn hold(&self, cx: &mut TestAppContext) {
        self.draft(cx, 1, "old", "typed");
        match self.ed {
            Ed::Collection(_) => self.save_from_outside(cx),
            Ed::Global(_) => {
                std::fs::write(&self.file, format!("name: g\n{SECRET}")).unwrap();
                self.ws.update(cx, |w, cx| w.reload_globals(cx));
                cx.run_until_parked();
                frame(cx, self.win);
            }
        }
    }

    fn enter(&self, cx: &mut TestAppContext) {
        frame(cx, self.win);
        cx.update_window(self.win, |_, w, cx| {
            w.click(("env-value", 1usize), cx);
            w.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    fn selected(&self, cx: &mut TestAppContext) -> Option<String> {
        match &self.ed {
            Ed::Collection(e) => e.read_with(cx, |e, _| e.selected().map(str::to_owned)),
            Ed::Global(e) => e.read_with(cx, |e, _| e.selected().map(str::to_owned)),
        }
    }

    fn click_save(&self, cx: &mut TestAppContext) {
        frame(cx, self.win);
        cx.update_window(self.win, |_, w, cx| w.click(self.save_button(), cx))
            .unwrap();
        cx.run_until_parked();
    }

    fn typing(&self, cx: &mut TestAppContext) -> bool {
        cx.update(|cx| match &self.ed {
            Ed::Collection(e) => e.read(cx).table().read(cx).has_secret_typing(cx),
            Ed::Global(e) => e.read(cx).table().read(cx).has_secret_typing(cx),
        })
    }

    fn shows_error(&self, cx: &mut TestAppContext) -> bool {
        match &self.ed {
            Ed::Collection(e) => e.read_with(cx, |e, _| e.error().is_some()),
            Ed::Global(_) => present(cx, self.win, "global-env-error"),
        }
    }
}

fn title(cx: &mut TestAppContext) -> Option<String> {
    let win = confirm_window(cx).expect("a prompt");
    cx.update_window(win, |_, w, _| {
        w.find("confirm-dialog").label().map(str::to_owned)
    })
    .unwrap()
}

fn press_on_prompt(cx: &mut TestAppContext, key: &str) {
    let win = confirm_window(cx).expect("a prompt");
    cx.update_window(win, |_, w, cx| w.press(key, cx)).unwrap();
    cx.run_until_parked();
}

/// Clicks the lock of `old` twice with no pause, so the second lands during the first's check.
fn double_click(cx: &mut TestAppContext, win: AnyWindowHandle) {
    frame(cx, win);
    for _ in 0..2 {
        cx.update_window(win, |_, w, cx| w.click(("env-secret", 1usize), cx))
            .unwrap();
    }
    cx.run_until_parked();
}

// One test body run against each editor.
macro_rules! both {
    ($body:ident, $col:ident, $global:ident) => {
        #[gpui_kit::test]
        fn $col(cx: &mut TestAppContext) {
            $body(cx, Kind::Collection);
        }
        #[gpui_kit::test]
        fn $global(cx: &mut TestAppContext) {
            $body(cx, Kind::Global);
        }
    };
}

#[test]
fn the_rule_asks_only_when_a_stored_value_would_go() {
    use LockQuestion::{Move, Replace};
    let cases = [
        (true, "new", Some("old"), Some(Replace)),
        (true, "same", Some("same"), None),
        (true, "", Some("old"), None),
        (true, "new", Some(""), None),
        (true, "new", None, None),
        (false, "", Some("old"), Some(Move)),
        (false, "typed", Some("old"), Some(Move)),
        (false, "", Some(""), None),
        (false, "", None, None),
    ];
    for (secret, plain, stored, want) in cases {
        assert_eq!(question(secret, plain, stored), want, "{cases:?}");
    }
}

fn replace_asks_and_cancel_keeps(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, PLAIN);
    let before = f.bytes();
    click_lock(cx, f.win, 1);
    assert_eq!(
        title(cx).as_deref(),
        Some("Replace the stored value of \"old\"?")
    );
    answer_confirm(cx, CANCEL);
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    assert_eq!(f.bytes(), before);
}
both!(
    replace_asks_and_cancel_keeps,
    replace_asks_and_cancel_keeps_in_a_collection,
    replace_asks_and_cancel_keeps_in_a_global
);

fn confirming_replaces(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, PLAIN);
    click_lock(cx, f.win, 1);
    answer_confirm(cx, REPLACE);
    assert_eq!(f.held().as_deref(), Some("y"));
    assert!(f.bytes().contains("secret: true"), "{}", f.bytes());
}
both!(
    confirming_replaces,
    confirming_replaces_in_a_collection,
    confirming_replaces_in_a_global
);

fn move_asks_and_cancel_keeps(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, SECRET);
    let before = f.bytes();
    click_lock(cx, f.win, 1);
    assert_eq!(
        title(cx).as_deref(),
        Some("Move the value of \"old\" into the file?")
    );
    answer_confirm(cx, CANCEL);
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    assert_eq!(f.bytes(), before);
}
both!(
    move_asks_and_cancel_keeps,
    move_asks_and_cancel_keeps_in_a_collection,
    move_asks_and_cancel_keeps_in_a_global
);

fn confirming_moves(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, SECRET);
    click_lock(cx, f.win, 1);
    answer_confirm(cx, MAKE_PLAIN);
    assert_eq!(f.held(), None);
    assert!(f.bytes().contains("s3cret"), "{}", f.bytes());
}
both!(
    confirming_moves,
    confirming_moves_in_a_collection,
    confirming_moves_in_a_global
);

fn enter_and_escape_do_nothing(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, SECRET);
    let before = f.bytes();
    for key in ["enter", "escape"] {
        click_lock(cx, f.win, 1);
        assert!(confirm_open(cx), "{key}");
        press_on_prompt(cx, key);
        assert!(!confirm_open(cx), "{key} answers");
        assert_eq!(f.held().as_deref(), Some("s3cret"), "{key}");
        assert_eq!(f.bytes(), before, "{key}");
    }
}
both!(
    enter_and_escape_do_nothing,
    enter_and_escape_do_nothing_in_a_collection,
    enter_and_escape_do_nothing_in_a_global
);

fn nothing_stored_asks_nothing(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, PLAIN);
    f.store.delete(&f.key).unwrap();
    click_lock(cx, f.win, 1);
    assert!(!confirm_open(cx));
    assert_eq!(f.held().as_deref(), Some("y"));
    let f = fix(cx, kind, SECRET);
    f.store.delete(&f.key).unwrap();
    click_lock(cx, f.win, 1);
    assert!(!confirm_open(cx));
    assert!(!f.bytes().contains("secret: true"), "{}", f.bytes());
}
both!(
    nothing_stored_asks_nothing,
    nothing_stored_asks_nothing_in_a_collection,
    nothing_stored_asks_nothing_in_a_global
);

fn a_stored_equal_to_the_text_asks_nothing(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, SAME);
    click_lock(cx, f.win, 1);
    assert!(!confirm_open(cx));
    assert!(f.bytes().contains("secret: true"), "{}", f.bytes());
    assert_eq!(f.held().as_deref(), Some("s3cret"));
}
both!(
    a_stored_equal_to_the_text_asks_nothing,
    a_stored_equal_to_the_text_asks_nothing_in_a_collection,
    a_stored_equal_to_the_text_asks_nothing_in_a_global
);

fn empty_text_keeps_the_stored_value_unasked(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, EMPTY);
    click_lock(cx, f.win, 1);
    assert!(!confirm_open(cx));
    assert!(f.bytes().contains("secret: true"), "{}", f.bytes());
    assert_eq!(f.held().as_deref(), Some("s3cret"));
}
both!(
    empty_text_keeps_the_stored_value_unasked,
    empty_text_keeps_the_stored_value_unasked_in_a_collection,
    empty_text_keeps_the_stored_value_unasked_in_a_global
);

fn a_failed_read_changes_nothing_and_says_so(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, SECRET);
    let before = f.bytes();
    f.store.fail_get.store(true, Ordering::SeqCst);
    click_lock(cx, f.win, 1);
    assert!(!confirm_open(cx));
    assert!(f.shows_error(cx));
    assert_eq!(f.bytes(), before);
    f.store.fail_get.store(false, Ordering::SeqCst);
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    click_lock(cx, f.win, 1);
    assert!(confirm_open(cx), "a failed check holds no later click");
}
both!(
    a_failed_read_changes_nothing_and_says_so,
    a_failed_read_changes_nothing_in_a_collection,
    a_failed_read_changes_nothing_in_a_global
);

fn a_second_click_gives_one_prompt(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, SECRET);
    double_click(cx, f.win);
    assert!(confirm_open(cx));
    answer_confirm(cx, CANCEL);
    assert!(!confirm_open(cx), "the second click stacked a prompt");
    click_lock(cx, f.win, 1);
    assert!(confirm_open(cx), "an answered check holds no later click");
}
both!(
    a_second_click_gives_one_prompt,
    a_second_click_gives_one_prompt_in_a_collection,
    a_second_click_gives_one_prompt_in_a_global
);

fn a_moved_selection_changes_nothing(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, SECRET);
    let before = f.bytes();
    click_lock(cx, f.win, 1);
    f.choose_other(cx);
    answer_confirm(cx, MAKE_PLAIN);
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    assert_eq!(f.bytes(), before);
}
both!(
    a_moved_selection_changes_nothing,
    a_moved_selection_changes_nothing_in_a_collection,
    a_moved_selection_changes_nothing_in_a_global
);

fn an_unanswered_dialog_changes_nothing(cx: &mut TestAppContext, kind: Kind) {
    use gpui_kit::component::WindowExt as _;
    let f = fix(cx, kind, SECRET);
    let before = f.bytes();
    click_lock(cx, f.win, 1);
    let win = confirm_window(cx).expect("a prompt");
    cx.update_window(win, |_, w, cx| w.close_dialog(cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    assert_eq!(f.bytes(), before);
    if !confirm_open(cx) {
        click_lock(cx, f.win, 1);
        assert!(confirm_open(cx), "a dropped dialog holds no later click");
    }
}
both!(
    an_unanswered_dialog_changes_nothing,
    an_unanswered_dialog_changes_nothing_in_a_collection,
    an_unanswered_dialog_changes_nothing_in_a_global
);

fn cancel_keeps_typing_out_of_the_store(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, SECRET);
    // Focus events carry empty paths while the window is inactive, so no blur would fire.
    cx.update_window(f.win, |_, w, _| w.activate_window())
        .unwrap();
    frame(cx, f.win);
    type_at_end(cx, f.win, None, ("env-value", 1usize), "typed");
    cx.run_until_parked();
    click_lock(cx, f.win, 1);
    answer_confirm(cx, CANCEL);
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    assert!(f.typing(cx), "the typing stays in the input");
}
both!(
    cancel_keeps_typing_out_of_the_store,
    cancel_keeps_typing_out_of_the_store_in_a_collection,
    cancel_keeps_typing_out_of_the_store_in_a_global
);

// Over a stored value, Make plain writes what was typed, not the value it replaces.
fn confirming_sends_the_typing_to_the_file(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, SECRET);
    frame(cx, f.win);
    type_at_end(cx, f.win, None, ("env-value", 1usize), "typed");
    cx.run_until_parked();
    click_lock(cx, f.win, 1);
    answer_confirm(cx, MAKE_PLAIN);
    assert!(f.bytes().contains("typed"), "{}", f.bytes());
    assert!(!f.bytes().contains("s3cret"), "{}", f.bytes());
    assert_eq!(f.held(), None);
}
both!(
    confirming_sends_the_typing_to_the_file,
    confirming_sends_the_typing_to_the_file_in_a_collection,
    confirming_sends_the_typing_to_the_file_in_a_global
);

#[gpui_kit::test]
fn typing_over_nothing_stored_reaches_the_file_unasked(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, SECRET);
    f.store.delete(&f.key).unwrap();
    frame(cx, f.win);
    type_at_end(cx, f.win, None, ("env-value", 1usize), "typed");
    cx.run_until_parked();
    click_lock(cx, f.win, 1);
    assert!(!confirm_open(cx));
    assert!(f.bytes().contains("typed"), "{}", f.bytes());
}

#[gpui_kit::test]
fn a_cancelled_global_lock_does_not_save_the_draft(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Global, PLAIN);
    let before = f.bytes();
    frame(cx, f.win);
    type_at_end(cx, f.win, None, ("env-value", 0usize), "zz");
    type_at_end(cx, f.win, None, ("env-value", 1usize), "zz");
    cx.run_until_parked();
    click_lock(cx, f.win, 1);
    assert!(confirm_open(cx));
    answer_confirm(cx, CANCEL);
    assert_eq!(f.bytes(), before);
    assert_eq!(f.held().as_deref(), Some("s3cret"));
}

#[gpui_kit::test]
fn a_global_lock_compares_the_drafts_text_and_saves_it_once_confirmed(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Global, SAME);
    frame(cx, f.win);
    type_at_end(cx, f.win, None, ("env-value", 1usize), "2");
    cx.run_until_parked();
    click_lock(cx, f.win, 1);
    assert!(confirm_open(cx), "the draft differs from what is stored");
    answer_confirm(cx, REPLACE);
    assert_eq!(f.held().as_deref(), Some("s3cret2"));
}

#[gpui_kit::test]
fn a_dirtied_collection_during_the_prompt_changes_nothing(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, SECRET);
    let Ed::Collection(ed) = f.ed.clone() else {
        unreachable!()
    };
    click_lock(cx, f.win, 1);
    assert!(confirm_open(cx));
    ed.update(cx, |e, cx| e.set_color("#ff0000", cx));
    cx.run_until_parked();
    answer_confirm(cx, MAKE_PLAIN);
    assert_eq!(f.held().as_deref(), Some("s3cret"));
}

#[gpui_kit::test]
fn a_dirty_collection_is_not_asked_about_the_lock(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, SECRET);
    frame(cx, f.win);
    type_at_end(cx, f.win, None, ("env-value", 0usize), "y");
    cx.run_until_parked();
    click_lock(cx, f.win, 1);
    assert!(!confirm_open(cx));
}

/// Only `host`, so row 1 is free for a new row named like a stored value.
const HOST: &str = "variables:\n  - name: host\n    value: a\n";

fn save_asks_and_cancel_keeps(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, HOST);
    let before = f.bytes();
    f.draft(cx, 1, "old", "typed");
    f.click_save(cx);
    assert_eq!(
        title(cx).as_deref(),
        Some("Replace the stored value of \"old\"?")
    );
    answer_confirm(cx, CANCEL);
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    assert_eq!(f.bytes(), before);
    assert!(f.typing(cx), "the typing stays in the input");
}
both!(
    save_asks_and_cancel_keeps,
    save_asks_and_cancel_keeps_in_a_collection,
    save_asks_and_cancel_keeps_in_a_global
);

fn save_keys_on_the_prompt_do_nothing(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, HOST);
    let before = f.bytes();
    f.draft(cx, 1, "old", "typed");
    for key in ["enter", "escape"] {
        f.click_save(cx);
        assert!(confirm_open(cx), "{key}");
        press_on_prompt(cx, key);
        assert_eq!(f.held().as_deref(), Some("s3cret"), "{key}");
        assert_eq!(f.bytes(), before, "{key}");
        assert!(f.typing(cx), "{key}");
    }
}
both!(
    save_keys_on_the_prompt_do_nothing,
    save_keys_on_the_prompt_do_nothing_in_a_collection,
    save_keys_on_the_prompt_do_nothing_in_a_global
);

fn confirming_a_save_replaces(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, HOST);
    f.draft(cx, 1, "old", "typed");
    f.click_save(cx);
    answer_confirm(cx, REPLACE);
    assert_eq!(f.held().as_deref(), Some("typed"));
    assert!(f.bytes().contains("old"), "{}", f.bytes());
}
both!(
    confirming_a_save_replaces,
    confirming_a_save_replaces_in_a_collection,
    confirming_a_save_replaces_in_a_global
);

fn a_save_with_nothing_to_lose_asks_nothing(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, HOST);
    f.draft(cx, 1, "old", "s3cret");
    f.click_save(cx);
    assert!(!confirm_open(cx), "equal to what is stored");
    assert!(f.bytes().contains("old"), "{}", f.bytes());
    let f = fix(cx, kind, HOST);
    f.store.delete(&f.key).unwrap();
    f.draft(cx, 1, "old", "typed");
    f.click_save(cx);
    assert!(!confirm_open(cx), "nothing stored");
    assert_eq!(f.held().as_deref(), Some("typed"));
}
both!(
    a_save_with_nothing_to_lose_asks_nothing,
    a_save_with_nothing_to_lose_asks_nothing_in_a_collection,
    a_save_with_nothing_to_lose_asks_nothing_in_a_global
);

fn two_names_share_one_prompt(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, HOST);
    f.store.set(&f.two, "second").unwrap();
    f.draft(cx, 1, "old", "typed");
    f.draft(cx, 2, "two", "other");
    f.click_save(cx);
    assert_eq!(
        title(cx).as_deref(),
        Some("Replace the stored values of \"old\", \"two\"?")
    );
    answer_confirm(cx, CANCEL);
    assert!(!confirm_open(cx), "one prompt, not a chain");
    assert_eq!(f.store.get(&f.two).unwrap().as_deref(), Some("second"));
    f.click_save(cx);
    answer_confirm(cx, REPLACE);
    assert_eq!(f.held().as_deref(), Some("typed"));
    assert_eq!(f.store.get(&f.two).unwrap().as_deref(), Some("other"));
}
both!(
    two_names_share_one_prompt,
    two_names_share_one_prompt_in_a_collection,
    two_names_share_one_prompt_in_a_global
);

fn a_failed_read_saves_nothing(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, HOST);
    let before = f.bytes();
    f.draft(cx, 1, "old", "typed");
    f.store.fail_get.store(true, Ordering::SeqCst);
    f.click_save(cx);
    assert!(!confirm_open(cx));
    assert!(f.shows_error(cx));
    assert_eq!(f.bytes(), before);
    f.store.fail_get.store(false, Ordering::SeqCst);
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    assert!(f.typing(cx));
}
both!(
    a_failed_read_saves_nothing,
    a_failed_read_saves_nothing_in_a_collection,
    a_failed_read_saves_nothing_in_a_global
);

fn a_plain_save_reads_no_store(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, HOST);
    frame(cx, f.win);
    type_at_end(cx, f.win, None, ("env-value", 0usize), "z");
    cx.run_until_parked();
    let before = f.store.gets.load(Ordering::SeqCst);
    f.click_save(cx);
    assert_eq!(f.store.gets.load(Ordering::SeqCst), before);
    assert!(f.bytes().contains("az"), "{}", f.bytes());
}
both!(
    a_plain_save_reads_no_store,
    a_plain_save_reads_no_store_in_a_collection,
    a_plain_save_reads_no_store_in_a_global
);

// Escape on the dialog, Save on the close prompt, then the Replace prompt.
fn close_through_save(cx: &mut TestAppContext, win: AnyWindowHandle) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.press("escape", cx))
        .unwrap();
    cx.run_until_parked();
    answer_confirm(cx, "confirm-save");
}

#[gpui_kit::test]
fn the_close_guard_keeps_the_dialog_after_a_cancel(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Global, HOST);
    let before = f.bytes();
    f.draft(cx, 1, "old", "typed");
    close_through_save(cx, f.win);
    answer_confirm(cx, CANCEL);
    assert!(present(cx, f.win, "global-env-editor"), "the dialog stays");
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    assert_eq!(f.bytes(), before);
    assert!(f.typing(cx));
    close_through_save(cx, f.win);
    answer_confirm(cx, REPLACE);
    assert!(!present(cx, f.win, "global-env-editor"), "saved and closed");
    assert_eq!(f.held().as_deref(), Some("typed"));
}

#[gpui_kit::test]
fn a_global_lock_asks_before_its_save_replaces_another_row(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Global, HOST);
    let before = f.bytes();
    f.draft(cx, 1, "old", "typed");
    click_lock(cx, f.win, 0);
    assert_eq!(
        title(cx).as_deref(),
        Some("Replace the stored value of \"old\"?")
    );
    answer_confirm(cx, CANCEL);
    assert_eq!(f.bytes(), before);
    assert_eq!(f.held().as_deref(), Some("s3cret"));
}

#[gpui_kit::test]
fn enter_after_an_outside_save_stores_nothing(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    f.draft(cx, 1, "old", "typed");
    f.save_from_outside(cx);
    assert!(f.bytes().contains("old"), "{}", f.bytes());
    cx.update_window(f.win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    assert!(f.typing(cx), "the typing stays in the input");
}

#[gpui_kit::test]
fn a_save_after_an_outside_save_still_asks(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    f.draft(cx, 1, "old", "typed");
    f.save_from_outside(cx);
    f.click_save(cx);
    assert!(confirm_open(cx), "the save asks");
    answer_confirm(cx, CANCEL);
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    assert!(f.typing(cx));
    f.click_save(cx);
    answer_confirm(cx, REPLACE);
    assert_eq!(f.held().as_deref(), Some("typed"));
    assert!(!f.typing(cx));
}

#[gpui_kit::test]
fn the_lock_after_an_outside_save_keeps_the_typing_until_answered(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    f.draft(cx, 1, "old", "typed");
    f.save_from_outside(cx);
    click_lock(cx, f.win, 1);
    answer_confirm(cx, CANCEL);
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    assert!(f.typing(cx));
    click_lock(cx, f.win, 1);
    answer_confirm(cx, MAKE_PLAIN);
    assert!(f.bytes().contains("typed"), "{}", f.bytes());
    assert_eq!(f.held(), None);
}

#[gpui_kit::test]
fn enter_releases_held_typing_when_nothing_is_stored(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    f.store.delete(&f.key).unwrap();
    f.hold(cx);
    f.enter(cx);
    assert!(!confirm_open(cx));
    assert_eq!(f.held().as_deref(), Some("typed"));
    assert!(!f.typing(cx));
}

fn enter_asks_over_a_stored_value(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, HOST);
    f.hold(cx);
    f.enter(cx);
    assert_eq!(
        title(cx).as_deref(),
        Some("Replace the stored value of \"old\"?")
    );
    answer_confirm(cx, CANCEL);
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    assert!(f.typing(cx));
    f.enter(cx);
    answer_confirm(cx, REPLACE);
    f.click_save(cx);
    assert_eq!(f.held().as_deref(), Some("typed"));
    assert!(!f.typing(cx));
}
both!(
    enter_asks_over_a_stored_value,
    enter_asks_over_a_stored_value_in_a_collection,
    enter_asks_over_a_stored_value_in_a_global
);

#[gpui_kit::test]
fn enter_on_held_typing_stores_on_a_global_save_with_nothing_stored(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Global, HOST);
    f.store.delete(&f.key).unwrap();
    f.hold(cx);
    f.enter(cx);
    assert!(!confirm_open(cx));
    f.click_save(cx);
    assert!(!confirm_open(cx));
    assert_eq!(f.held().as_deref(), Some("typed"));
}

fn a_failed_read_on_enter_keeps_the_typing(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, HOST);
    f.hold(cx);
    f.store.fail_get.store(true, Ordering::SeqCst);
    f.enter(cx);
    assert!(!confirm_open(cx));
    assert!(f.shows_error(cx));
    assert!(f.typing(cx));
    f.store.fail_get.store(false, Ordering::SeqCst);
    assert_eq!(f.held().as_deref(), Some("s3cret"));
}
both!(
    a_failed_read_on_enter_keeps_the_typing,
    a_failed_read_on_enter_keeps_the_typing_in_a_collection,
    a_failed_read_on_enter_keeps_the_typing_in_a_global
);

#[gpui_kit::test]
fn a_switch_releases_held_typing_when_nothing_is_stored(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    f.store.delete(&f.key).unwrap();
    f.hold(cx);
    f.choose_other(cx);
    assert!(!confirm_open(cx));
    assert_eq!(f.selected(cx).as_deref(), Some("prod"));
    assert_eq!(f.held().as_deref(), Some("typed"));
}

#[gpui_kit::test]
fn a_switch_asks_over_a_stored_value(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    f.hold(cx);
    f.choose_other(cx);
    assert!(confirm_open(cx));
    answer_confirm(cx, CANCEL);
    assert_eq!(
        f.selected(cx).as_deref(),
        Some("dev"),
        "the selection stays"
    );
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    assert!(f.typing(cx));
    f.choose_other(cx);
    answer_confirm(cx, REPLACE);
    assert_eq!(f.selected(cx).as_deref(), Some("prod"));
    assert_eq!(f.held().as_deref(), Some("typed"));
    // Replace saves the draft as Create's does; the held row was already in the file.
    let saved =
        "name: dev\nvariables:\n  - name: host\n    value: a\n  - secret: true\n    name: old\n";
    assert_eq!(f.bytes(), saved);
}

#[gpui_kit::test]
fn a_failed_read_stops_a_switch(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    f.hold(cx);
    f.store.fail_get.store(true, Ordering::SeqCst);
    f.choose_other(cx);
    assert!(!confirm_open(cx));
    assert_eq!(f.selected(cx).as_deref(), Some("dev"));
    assert!(f.shows_error(cx));
    assert!(f.typing(cx));
}

impl Fix {
    /// New environment, a name, Enter; a field still open from a cancelled create is reused.
    fn create(&self, cx: &mut TestAppContext, name: &str) {
        frame(cx, self.win);
        if !present(cx, self.win, "env-name-input") {
            cx.update_window(self.win, |_, w, cx| w.click("env-create", cx))
                .unwrap();
            frame(cx, self.win);
        }
        replace_input(cx, self.win, None, "env-name-input", name);
        cx.update_window(self.win, |_, w, cx| w.press("enter", cx))
            .unwrap();
        cx.run_until_parked();
    }

    fn names(&self, cx: &mut TestAppContext) -> Vec<String> {
        let (ws, root) = self.outside.as_ref().expect("a collection");
        ws.read_with(cx, |w, cx| {
            let snapshot = w.snapshot(root, cx).expect("a snapshot");
            let envs = snapshot.content.environments.iter();
            envs.map(|e| e.name.clone()).collect()
        })
    }
}

// Create asks as Save All does: Cancel keeps the typing and creates nothing, Replace saves.
#[gpui_kit::test]
fn create_asks_over_a_stored_value(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    f.draft(cx, 1, "old", "typed");
    f.create(cx, "qa");
    assert_eq!(
        title(cx).as_deref(),
        Some("Replace the stored value of \"old\"?"),
        "the create asks"
    );
    answer_confirm(cx, CANCEL);
    assert_eq!(
        f.selected(cx).as_deref(),
        Some("dev"),
        "the selection stays"
    );
    assert!(!f.names(cx).contains(&"qa".to_owned()), "nothing created");
    assert!(f.typing(cx), "the typing stays");
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    f.create(cx, "qa");
    answer_confirm(cx, REPLACE);
    assert_eq!(f.selected(cx).as_deref(), Some("qa"));
    assert_eq!(f.held().as_deref(), Some("typed"));
    assert!(f.bytes().contains("old"), "{}", f.bytes());
}

// With nothing stored there is nothing to replace: Create goes ahead unasked and saves nothing.
#[gpui_kit::test]
fn create_with_nothing_stored_asks_nothing(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    f.store.delete(&f.key).unwrap();
    let before = f.bytes();
    f.draft(cx, 1, "old", "typed");
    f.create(cx, "qa");
    assert!(!confirm_open(cx));
    assert_eq!(f.selected(cx).as_deref(), Some("qa"));
    assert_eq!(f.bytes(), before);
    assert_eq!(f.held(), None);
}

// A name core would refuse is refused before the Replace check, so nothing is asked or saved.
#[gpui_kit::test]
fn a_refused_create_name_saves_nothing(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    let before = f.bytes();
    f.draft(cx, 1, "old", "typed");
    f.create(cx, "CON");
    assert!(!confirm_open(cx), "nothing to ask about");
    assert!(f.shows_error(cx));
    assert!(present(cx, f.win, "env-name-input"), "the field stays open");
    assert_eq!(f.selected(cx).as_deref(), Some("dev"));
    assert_eq!(f.bytes(), before);
    assert!(f.typing(cx));
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    f.create(cx, "qa");
    answer_confirm(cx, REPLACE);
    assert_eq!(f.selected(cx).as_deref(), Some("qa"));
}

// A failed read stops the create and keeps the typing, as it stops a Save.
#[gpui_kit::test]
fn a_failed_read_stops_a_create(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    f.draft(cx, 1, "old", "typed");
    f.store.fail_get.store(true, Ordering::SeqCst);
    f.create(cx, "qa");
    assert!(!confirm_open(cx));
    assert!(f.shows_error(cx));
    assert_eq!(f.selected(cx).as_deref(), Some("dev"));
    assert!(f.typing(cx));
    f.store.fail_get.store(false, Ordering::SeqCst);
    assert_eq!(f.held().as_deref(), Some("s3cret"));
}

impl Fix {
    /// A click on the other environment in the editor's list.
    fn click_other(&self, cx: &mut TestAppContext) {
        frame(cx, self.win);
        cx.update_window(self.win, |_, w, cx| w.click(("env-item", 1usize), cx))
            .unwrap();
        cx.run_until_parked();
    }

    /// Add to environment aimed at the other environment, as the response pane sends it.
    fn add_to_other(&self, cx: &mut TestAppContext) {
        let (ws, root) = self.outside.clone().expect("a collection");
        ws.update(cx, |w, cx| {
            w.select_environment(&root, Some("prod".into()), cx)
        });
        cx.run_until_parked();
        ws.update(cx, |w, cx| w.add_variable_to_environment(&root, "x", cx));
        cx.run_until_parked();
    }
}

// A switch leaves a new row's typing behind as Create does, so it asks as Create does.
#[gpui_kit::test]
fn a_switch_asks_before_dropping_a_new_rows_typing(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    let before = f.bytes();
    f.draft(cx, 1, "old", "typed");
    f.click_other(cx);
    assert_eq!(
        title(cx).as_deref(),
        Some("Replace the stored value of \"old\"?"),
        "the switch asks"
    );
    answer_confirm(cx, CANCEL);
    assert_eq!(
        f.selected(cx).as_deref(),
        Some("dev"),
        "the selection stays"
    );
    assert!(f.typing(cx), "the typing stays");
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    assert_eq!(f.bytes(), before);
    f.click_other(cx);
    answer_confirm(cx, REPLACE);
    assert_eq!(f.selected(cx).as_deref(), Some("prod"));
    assert_eq!(f.held().as_deref(), Some("typed"));
    assert!(f.bytes().contains("old"), "{}", f.bytes());
}

#[gpui_kit::test]
fn add_to_environment_asks_before_dropping_a_new_rows_typing(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    let before = f.bytes();
    f.draft(cx, 1, "old", "typed");
    f.add_to_other(cx);
    assert_eq!(
        title(cx).as_deref(),
        Some("Replace the stored value of \"old\"?"),
        "the switch asks"
    );
    answer_confirm(cx, CANCEL);
    assert_eq!(
        f.selected(cx).as_deref(),
        Some("dev"),
        "the selection stays"
    );
    assert!(f.typing(cx), "the typing stays");
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    assert_eq!(f.bytes(), before);
    f.add_to_other(cx);
    answer_confirm(cx, REPLACE);
    assert_eq!(f.selected(cx).as_deref(), Some("prod"));
    assert_eq!(f.held().as_deref(), Some("typed"));
    assert!(f.bytes().contains("old"), "{}", f.bytes());
}

// A second click while the first switch's check reads the store must not switch unasked.
#[gpui_kit::test]
fn a_switch_during_a_check_waits_for_its_answer(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    let before = f.bytes();
    f.draft(cx, 1, "old", "typed");
    frame(cx, f.win);
    cx.update_window(f.win, |_, w, cx| {
        w.click(("env-item", 1usize), cx);
        w.click(("env-item", 2usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        title(cx).as_deref(),
        Some("Replace the stored value of \"old\"?")
    );
    answer_confirm(cx, CANCEL);
    assert!(!confirm_open(cx), "one prompt");
    assert_eq!(
        f.selected(cx).as_deref(),
        Some("dev"),
        "the selection stays"
    );
    assert!(f.typing(cx), "the typing stays");
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    assert_eq!(f.bytes(), before);
}

// With nothing stored there is nothing to replace: the switch goes ahead and saves nothing.
#[gpui_kit::test]
fn a_switch_with_nothing_stored_asks_nothing(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    f.store.delete(&f.key).unwrap();
    let before = f.bytes();
    f.draft(cx, 1, "old", "typed");
    f.click_other(cx);
    assert!(!confirm_open(cx));
    assert_eq!(f.selected(cx).as_deref(), Some("prod"));
    assert_eq!(f.bytes(), before);
    assert_eq!(f.held(), None);
}

fn redo_chord() -> String {
    match cfg!(target_os = "macos") {
        true => "cmd-shift-z".into(),
        false => "ctrl-shift-z".into(),
    }
}

impl Fix {
    /// Undo or redo through its shortcut, pressed in the cell the last typing landed in.
    fn step(&self, cx: &mut TestAppContext, undo: bool) {
        let chord = if undo { secondary("z") } else { redo_chord() };
        press_key(cx, self.win, &chord);
        cx.run_until_parked();
    }

    /// A new secret row `old` with a redo waiting behind it, then `typed` in its value: the
    /// typing comes last, so both undo and redo would take it with them.
    fn draft_with_a_redo(&self, cx: &mut TestAppContext) {
        frame(cx, self.win);
        type_at_end(cx, self.win, None, ("env-name", 1usize), "old");
        cx.run_until_parked();
        click_lock(cx, self.win, 1);
        frame(cx, self.win);
        type_at_end(cx, self.win, None, ("env-value", 0usize), "x");
        cx.run_until_parked();
        self.step(cx, true);
        assert!(!confirm_open(cx), "no typing yet, so nothing to ask");
        type_at_end(cx, self.win, None, ("env-value", 1usize), "typed");
        cx.run_until_parked();
    }

    /// The selected environment's dirty flag and its draft variables, as the snapshot holds them.
    fn draft_state(&self, cx: &mut TestAppContext) -> (bool, String) {
        let (ws, root) = self.outside.as_ref().expect("a collection");
        ws.read_with(cx, |w, cx| {
            let snapshot = w.snapshot(root, cx).expect("a snapshot");
            let envs = snapshot.content.environments.iter();
            let dev = envs.into_iter().find(|e| e.name == "dev").expect("dev");
            (dev.dirty, format!("{:?}", dev.variables))
        })
    }
}

// An undo or redo of a new row's step would take its typing with it, so each asks as Save does.
#[gpui_kit::test]
fn undo_and_redo_ask_before_dropping_a_new_rows_typing(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    let before = f.bytes();
    f.draft_with_a_redo(cx);
    for undo in [true, false] {
        f.step(cx, undo);
        assert_eq!(
            title(cx).as_deref(),
            Some("Replace the stored value of \"old\"?"),
            "undo {undo} asks"
        );
        answer_confirm(cx, CANCEL);
        assert!(f.typing(cx), "the typing stays");
        assert_eq!(f.held().as_deref(), Some("s3cret"));
        assert_eq!(f.bytes(), before);
    }
    f.step(cx, false);
    answer_confirm(cx, REPLACE);
    assert_eq!(f.held().as_deref(), Some("typed"));
    assert!(f.bytes().contains("old"), "{}", f.bytes());
    assert!(f.draft_state(cx).0, "the redone edit follows the save");
}

// Replace in front of an undo is the Save the person could have made first: the undo then steps
// back over it as after any Save, and redo lands on the saved file again.
#[gpui_kit::test]
fn undo_after_replace_is_undo_after_a_save(cx: &mut TestAppContext) {
    let saved_first = {
        let f = fix(cx, Kind::Collection, HOST);
        f.draft(cx, 1, "old", "typed");
        f.click_save(cx);
        answer_confirm(cx, REPLACE);
        assert!(!f.draft_state(cx).0, "the save leaves it clean");
        f.step(cx, true);
        assert!(!confirm_open(cx), "nothing left to ask");
        (f.draft_state(cx), f.bytes(), f.held())
    };
    let f = fix(cx, Kind::Collection, HOST);
    f.draft(cx, 1, "old", "typed");
    f.step(cx, true);
    answer_confirm(cx, REPLACE);
    let replaced = (f.draft_state(cx), f.bytes(), f.held());
    assert_eq!(replaced, saved_first);
    f.step(cx, false);
    assert!(!confirm_open(cx));
    let (dirty, _) = f.draft_state(cx);
    assert!(!dirty, "redo returns to what the file holds");
    assert_eq!(f.bytes(), saved_first.1);
}

// Add to environment selects its target as a switch does: held typing is asked about first.
#[gpui_kit::test]
fn add_to_environment_asks_over_held_typing(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    let (ws, root) = f.outside.clone().expect("a collection");
    f.hold(cx);
    ws.update(cx, |w, cx| {
        w.select_environment(&root, Some("prod".into()), cx)
    });
    cx.run_until_parked();
    ws.update(cx, |w, cx| w.add_variable_to_environment(&root, "x", cx));
    cx.run_until_parked();
    assert!(confirm_open(cx), "the switch asks");
    answer_confirm(cx, CANCEL);
    assert_eq!(f.selected(cx).as_deref(), Some("dev"));
    assert!(f.typing(cx));
    assert_eq!(f.held().as_deref(), Some("s3cret"));
}

// Rename waits for a clean environment, so only held typing can meet it, and it asks.
#[gpui_kit::test]
fn rename_asks_over_held_typing(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    f.hold(cx);
    env_menu(cx, f.win, apinata_app::env_editor::ENV_MENU_RENAME);
    let rename = |cx: &mut TestAppContext| {
        frame(cx, f.win);
        replace_input(cx, f.win, None, "env-name-input", "qa");
        cx.update_window(f.win, |_, w, cx| w.press("enter", cx))
            .unwrap();
        cx.run_until_parked();
    };
    rename(cx);
    assert_eq!(
        title(cx).as_deref(),
        Some("Replace the stored value of \"old\"?")
    );
    answer_confirm(cx, CANCEL);
    assert_eq!(f.selected(cx).as_deref(), Some("dev"));
    assert!(f.typing(cx));
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    rename(cx);
    answer_confirm(cx, REPLACE);
    assert_eq!(f.selected(cx).as_deref(), Some("qa"));
    assert!(!f.typing(cx));
}

// Add to environment's Replace stores the held typing, then switches and adds the row.
#[gpui_kit::test]
fn add_to_environment_over_held_typing_stores_it_once_confirmed(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    f.hold(cx);
    f.add_to_other(cx);
    answer_confirm(cx, REPLACE);
    assert_eq!(f.selected(cx).as_deref(), Some("prod"));
    assert_eq!(f.held().as_deref(), Some("typed"));
    let Ed::Collection(ed) = &f.ed else {
        unreachable!("a collection editor")
    };
    let table = ed.read_with(cx, |e, _| e.table().clone());
    let rows = table.read_with(cx, |t, cx| t.rows(cx));
    assert!(rows.iter().any(|r| r.name == "x"), "the row is added");
}

// Create selects the new environment, which would take held typing with it, so it asks first.
#[gpui_kit::test]
fn create_asks_over_held_typing(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    f.hold(cx);
    f.create(cx, "qa");
    assert_eq!(
        title(cx).as_deref(),
        Some("Replace the stored value of \"old\"?")
    );
    answer_confirm(cx, CANCEL);
    assert_eq!(f.selected(cx).as_deref(), Some("dev"));
    assert!(!f.names(cx).contains(&"qa".to_owned()), "nothing created");
    assert!(f.typing(cx));
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    f.create(cx, "qa");
    answer_confirm(cx, REPLACE);
    assert_eq!(f.selected(cx).as_deref(), Some("qa"));
    assert_eq!(f.held().as_deref(), Some("typed"));
    assert!(!f.typing(cx));
}

// Duplicate copies what the store holds, so held typing is asked about and stored first.
#[gpui_kit::test]
fn duplicate_asks_over_held_typing(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    f.hold(cx);
    let duplicate = |cx: &mut TestAppContext| {
        env_menu(cx, f.win, apinata_app::env_editor::ENV_MENU_DUPLICATE);
    };
    duplicate(cx);
    assert_eq!(
        title(cx).as_deref(),
        Some("Replace the stored value of \"old\"?")
    );
    answer_confirm(cx, CANCEL);
    assert_eq!(f.selected(cx).as_deref(), Some("dev"));
    assert!(!f.names(cx).contains(&"dev copy".to_owned()), "no copy");
    assert!(f.typing(cx));
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    duplicate(cx);
    answer_confirm(cx, REPLACE);
    assert_eq!(f.selected(cx).as_deref(), Some("dev copy"));
    assert_eq!(f.held().as_deref(), Some("typed"));
    let (_, root) = f.outside.as_ref().unwrap();
    let copy = Collection::open(root)
        .unwrap()
        .secret_key("dev copy", "old");
    assert_eq!(f.store.get(&copy).unwrap().as_deref(), Some("typed"));
}

// A click on another environment asks through the close guard, whose Save checks the store.
fn switch_in_the_global_list(cx: &mut TestAppContext, f: &Fix) {
    frame(cx, f.win);
    cx.update_window(f.win, |_, w, cx| w.click(("global-env-item", 1usize), cx))
        .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_global_switch_keeps_held_typing_until_answered(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Global, HOST);
    f.hold(cx);
    switch_in_the_global_list(cx, &f);
    answer_confirm(cx, "confirm-save");
    answer_confirm(cx, CANCEL);
    assert_eq!(f.selected(cx).as_deref(), Some("g"));
    assert!(f.typing(cx));
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    switch_in_the_global_list(cx, &f);
    answer_confirm(cx, "confirm-save");
    answer_confirm(cx, REPLACE);
    assert_eq!(f.selected(cx).as_deref(), Some("h"));
    assert_eq!(f.held().as_deref(), Some("typed"));
}

#[gpui_kit::test]
fn a_global_switch_stores_held_typing_with_nothing_stored(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Global, HOST);
    f.store.delete(&f.key).unwrap();
    f.hold(cx);
    switch_in_the_global_list(cx, &f);
    answer_confirm(cx, "confirm-save");
    assert_eq!(f.selected(cx).as_deref(), Some("h"));
    assert_eq!(f.held().as_deref(), Some("typed"));
}

#[gpui_kit::test]
fn the_global_close_guard_keeps_held_typing_after_a_cancel(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Global, HOST);
    f.hold(cx);
    close_through_save(cx, f.win);
    answer_confirm(cx, CANCEL);
    assert!(present(cx, f.win, "global-env-editor"), "the dialog stays");
    assert!(f.typing(cx));
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    f.store.fail_get.store(true, Ordering::SeqCst);
    close_through_save(cx, f.win);
    assert!(
        present(cx, f.win, "global-env-editor"),
        "a failed read stops it"
    );
    assert!(f.shows_error(cx));
    f.store.fail_get.store(false, Ordering::SeqCst);
    close_through_save(cx, f.win);
    answer_confirm(cx, REPLACE);
    assert!(!present(cx, f.win, "global-env-editor"));
    assert_eq!(f.held().as_deref(), Some("typed"));
}

#[gpui_kit::test]
fn undo_and_redo_keep_held_typing_out_of_harms_way(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    f.draft_with_a_redo(cx);
    f.save_from_outside(cx);
    for undo in [true, false] {
        f.step(cx, undo);
        assert!(
            confirm_open(cx),
            "undo {undo} would take the typing with it"
        );
        answer_confirm(cx, CANCEL);
        assert!(f.typing(cx));
        assert_eq!(f.held().as_deref(), Some("s3cret"));
    }
    f.step(cx, false);
    answer_confirm(cx, REPLACE);
    assert!(!f.typing(cx));
    assert_eq!(f.held().as_deref(), Some("typed"));
}

impl Fix {
    fn empty_the_row(&self, cx: &mut TestAppContext) {
        replace_input(cx, self.win, None, ("env-value", 1usize), "");
        cx.run_until_parked();
    }

    fn holds_typing(&self, cx: &mut TestAppContext) -> bool {
        cx.update(|cx| match &self.ed {
            Ed::Collection(e) => e.read(cx).table().read(cx).holds_typing(cx),
            Ed::Global(e) => e.read(cx).table().read(cx).holds_typing(cx),
        })
    }
}

fn retyping_an_emptied_row_still_asks(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, HOST);
    f.hold(cx);
    f.empty_the_row(cx);
    assert!(!f.typing(cx));
    type_at_end(cx, f.win, None, ("env-value", 1usize), "fresh");
    cx.update_window(f.win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        title(cx).as_deref(),
        Some("Replace the stored value of \"old\"?")
    );
    answer_confirm(cx, CANCEL);
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    f.click_save(cx);
    assert_eq!(
        title(cx).as_deref(),
        Some("Replace the stored value of \"old\"?")
    );
    answer_confirm(cx, CANCEL);
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    assert!(f.typing(cx));
    f.click_save(cx);
    answer_confirm(cx, REPLACE);
    assert_eq!(f.held().as_deref(), Some("fresh"));
}
both!(
    retyping_an_emptied_row_still_asks,
    retyping_an_emptied_row_still_asks_in_a_collection,
    retyping_an_emptied_row_still_asks_in_a_global
);

fn an_emptied_row_leaves_the_stored_value(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, HOST);
    f.hold(cx);
    f.empty_the_row(cx);
    assert!(!f.holds_typing(cx), "nothing is typed");
    f.enter(cx);
    assert!(!confirm_open(cx));
    f.click_save(cx);
    assert!(!confirm_open(cx));
    assert_eq!(f.held().as_deref(), Some("s3cret"));
    assert!(f.bytes().contains("old"), "{}", f.bytes());
}
both!(
    an_emptied_row_leaves_the_stored_value,
    an_emptied_row_leaves_the_stored_value_in_a_collection,
    an_emptied_row_leaves_the_stored_value_in_a_global
);

// `old` is held with nothing stored; a draft row `two` sits over a stored value that only a Save
// would touch.
fn enter_leaves_a_draft_row_out_of_its_prompt(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, HOST);
    f.store.delete(&f.key).unwrap();
    f.store.set(&f.two, "second").unwrap();
    f.hold(cx);
    f.draft(cx, 2, "two", "other");
    f.enter(cx);
    assert!(!confirm_open(cx), "this Enter replaces nothing");
    assert_eq!(f.store.get(&f.two).unwrap().as_deref(), Some("second"));
    assert!(!f.holds_typing(cx), "the held typing went");
}
both!(
    enter_leaves_a_draft_row_out_of_its_prompt,
    enter_leaves_a_draft_row_out_of_its_prompt_in_a_collection,
    enter_leaves_a_draft_row_out_of_its_prompt_in_a_global
);

fn enter_names_only_the_row_it_releases(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, HOST);
    f.store.set(&f.two, "second").unwrap();
    f.hold(cx);
    f.draft(cx, 2, "two", "other");
    f.enter(cx);
    assert_eq!(
        title(cx).as_deref(),
        Some("Replace the stored value of \"old\"?")
    );
    answer_confirm(cx, REPLACE);
    assert_eq!(f.store.get(&f.two).unwrap().as_deref(), Some("second"));
    f.click_save(cx);
    assert_eq!(
        title(cx).as_deref(),
        Some("Replace the stored value of \"two\"?"),
        "the draft row is asked about at its own Save"
    );
    answer_confirm(cx, REPLACE);
    assert_eq!(f.held().as_deref(), Some("typed"));
    assert_eq!(f.store.get(&f.two).unwrap().as_deref(), Some("other"));
}
both!(
    enter_names_only_the_row_it_releases,
    enter_names_only_the_row_it_releases_in_a_collection,
    enter_names_only_the_row_it_releases_in_a_global
);

// A switch drops a draft row's typing as Create does, so the draft row is named in its prompt.
#[gpui_kit::test]
fn a_switch_names_a_draft_row_in_its_prompt(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Collection, HOST);
    f.store.delete(&f.key).unwrap();
    f.store.set(&f.two, "second").unwrap();
    f.hold(cx);
    f.draft(cx, 2, "two", "other");
    f.choose_other(cx);
    assert_eq!(
        title(cx).as_deref(),
        Some("Replace the stored value of \"two\"?")
    );
    answer_confirm(cx, CANCEL);
    assert_eq!(f.selected(cx).as_deref(), Some("dev"));
    assert_eq!(f.store.get(&f.two).unwrap().as_deref(), Some("second"));
}

// The toggle moves the row's typing itself, so its Move prompt is the only question.
#[gpui_kit::test]
fn a_global_lock_does_not_name_the_row_it_toggles(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Global, HOST);
    f.hold(cx);
    click_lock(cx, f.win, 1);
    answer_confirm(cx, MAKE_PLAIN);
    assert!(!confirm_open(cx), "one question");
    assert!(f.bytes().contains("typed"), "{}", f.bytes());
    assert!(!f.bytes().contains("s3cret"), "{}", f.bytes());
    assert_eq!(f.held(), None);
}

// With nothing stored, Make plain keeps what was typed, as the collection editor does.
#[gpui_kit::test]
fn typing_over_nothing_stored_reaches_the_file_unasked_in_a_global(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Global, SECRET);
    f.store.delete(&f.key).unwrap();
    frame(cx, f.win);
    type_at_end(cx, f.win, None, ("env-value", 1usize), "typed");
    cx.run_until_parked();
    click_lock(cx, f.win, 1);
    assert!(!confirm_open(cx));
    assert!(f.bytes().contains("typed"), "{}", f.bytes());
    assert!(!f.bytes().contains("secret: true"), "{}", f.bytes());
    assert_eq!(f.held(), None);
}

fn a_lock_check_that_reads_clears_the_failed_reads_error(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, SECRET);
    f.store.fail_get.store(true, Ordering::SeqCst);
    click_lock(cx, f.win, 1);
    assert!(f.shows_error(cx));
    f.store.fail_get.store(false, Ordering::SeqCst);
    click_lock(cx, f.win, 1);
    answer_confirm(cx, CANCEL);
    assert!(!f.shows_error(cx), "the error outlived a read that worked");
}
both!(
    a_lock_check_that_reads_clears_the_failed_reads_error,
    a_lock_check_that_reads_clears_the_error_in_a_collection,
    a_lock_check_that_reads_clears_the_error_in_a_global
);

fn a_save_check_that_reads_clears_the_failed_reads_error(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, HOST);
    f.draft(cx, 1, "old", "typed");
    f.store.fail_get.store(true, Ordering::SeqCst);
    f.click_save(cx);
    assert!(f.shows_error(cx));
    f.store.fail_get.store(false, Ordering::SeqCst);
    f.click_save(cx);
    answer_confirm(cx, CANCEL);
    assert!(!f.shows_error(cx), "the error outlived a read that worked");
}
both!(
    a_save_check_that_reads_clears_the_failed_reads_error,
    a_save_check_that_reads_clears_the_error_in_a_collection,
    a_save_check_that_reads_clears_the_error_in_a_global
);

// A read that answers ends only a failed read's error; a refusal still in force stays.
#[gpui_kit::test]
fn a_lock_check_keeps_the_duplicate_names_refusal_in_a_global(cx: &mut TestAppContext) {
    let f = fix(cx, Kind::Global, SECRET);
    f.draft(cx, 2, "twin", "a");
    f.draft(cx, 3, "twin", "b");
    f.click_save(cx);
    assert!(!confirm_open(cx));
    assert!(f.shows_error(cx), "the save is refused");
    click_lock(cx, f.win, 1);
    answer_confirm(cx, CANCEL);
    assert!(
        f.shows_error(cx),
        "the refusal went with a read that worked"
    );
}

// The text row `ix`'s value input shows.
fn shown_value(f: &Fix, cx: &mut TestAppContext, ix: usize) -> String {
    cx.update(|cx| {
        let table = match &f.ed {
            Ed::Collection(e) => e.read(cx).table().clone(),
            Ed::Global(e) => e.read(cx).table().clone(),
        };
        let input = table.read(cx).value_input(ix).unwrap().clone();
        input.read(cx).value().to_string()
    })
}

fn reveal_on_an_emptied_row_shows_the_stored_value(cx: &mut TestAppContext, kind: Kind) {
    let f = fix(cx, kind, HOST);
    f.hold(cx);
    f.empty_the_row(cx);
    frame(cx, f.win);
    cx.update_window(f.win, |_, w, cx| w.click(("env-eye", 1usize), cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(shown_value(&f, cx, 1), "s3cret");
    assert_eq!(f.held().as_deref(), Some("s3cret"));
}
both!(
    reveal_on_an_emptied_row_shows_the_stored_value,
    reveal_on_an_emptied_row_shows_the_stored_value_in_a_collection,
    reveal_on_an_emptied_row_shows_the_stored_value_in_a_global
);

mod held {
    use super::*;
    use apinata_app::tab_area::CloseTab;
    use gpui_kit::VisualTestContext;

    fn windows(cx: &mut TestAppContext) -> usize {
        cx.update(|cx| cx.windows().len())
    }

    // The running app with a row declared by a save from outside, holding its typing.
    fn app(
        cx: &mut TestAppContext,
        stored: bool,
    ) -> (tempfile::TempDir, Started, Arc<Listing>, SecretKey) {
        let dev = format!("name: dev\n{HOST}");
        let col = write_tree(&[
            ("opencollection.yml", ROOT),
            ("a.yml", &request("a", "http://x")),
            ("environments/dev.yml", &dev),
        ]);
        let (store, key) = seeded(&col);
        if !stored {
            store.delete(&key).unwrap();
        }
        let s = started_with_store(cx, &col, store.clone());
        cx.update_window(s.win, |_, w, cx| click_environments(w, cx))
            .unwrap();
        frame(cx, s.win);
        type_at_end(cx, s.win, None, ("env-name", 1usize), "old");
        cx.run_until_parked();
        click_lock(cx, s.win, 1);
        frame(cx, s.win);
        type_at_end(cx, s.win, None, ("env-value", 1usize), "typed");
        cx.run_until_parked();
        let root = s.root.clone();
        let command = Command::Save(Target::Environment("dev".into()));
        s.ws.update(cx, |w, cx| w.send(&root, command, cx));
        cx.run_until_parked();
        frame(cx, s.win);
        (col, s, store, key)
    }

    fn close_tab(cx: &mut TestAppContext, s: &Started) {
        cx.dispatch_action(s.win, CloseTab);
        cx.run_until_parked();
    }

    fn close_window(cx: &mut TestAppContext, s: &Started) -> bool {
        let closed = VisualTestContext::from_window(s.win, cx).simulate_close();
        cx.run_until_parked();
        closed
    }

    #[gpui_kit::test]
    fn the_tab_shows_held_typing_as_unsaved(cx: &mut TestAppContext) {
        let (_col, s, _store, _key) = app(cx, false);
        let area = s.shell.read_with(cx, |v, _| v.tab_area().clone());
        let id =
            s.ws.read_with(cx, |w, _| w.tabs().active().unwrap().clone());
        assert!(cx.update(|cx| area.read(cx).holds_typing(&id, cx)));
    }

    #[gpui_kit::test]
    fn a_tab_close_releases_held_typing_when_nothing_is_stored(cx: &mut TestAppContext) {
        let (_col, s, store, key) = app(cx, false);
        close_tab(cx, &s);
        assert!(!confirm_open(cx));
        assert!(!present(cx, s.win, "env-editor"), "the tab went");
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("typed"));
    }

    #[gpui_kit::test]
    fn a_tab_close_leaves_a_draft_row_out_of_its_prompt(cx: &mut TestAppContext) {
        let (col, s, store, _key) = app(cx, false);
        let two = Collection::open(col.path())
            .unwrap()
            .secret_key("dev", "two");
        store.set(&two, "second").unwrap();
        type_at_end(cx, s.win, None, ("env-name", 2usize), "two");
        cx.run_until_parked();
        click_lock(cx, s.win, 2);
        frame(cx, s.win);
        type_at_end(cx, s.win, None, ("env-value", 2usize), "other");
        cx.run_until_parked();
        close_tab(cx, &s);
        assert_ne!(
            title(cx).as_deref(),
            Some("Replace the stored value of \"two\"?"),
            "closing asks about the draft's Save first"
        );
        assert_eq!(store.get(&two).unwrap().as_deref(), Some("second"));
    }

    #[gpui_kit::test]
    fn a_tab_close_asks_over_a_stored_value(cx: &mut TestAppContext) {
        let (_col, s, store, key) = app(cx, true);
        close_tab(cx, &s);
        assert!(confirm_open(cx));
        answer_confirm(cx, CANCEL);
        assert!(present(cx, s.win, "env-editor"), "the tab stays");
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("s3cret"));
        close_tab(cx, &s);
        answer_confirm(cx, REPLACE);
        cx.run_until_parked();
        assert!(!confirm_open(cx), "no second prompt");
        assert!(!present(cx, s.win, "env-editor"));
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("typed"));
    }

    #[gpui_kit::test]
    fn a_failed_read_stops_a_tab_close(cx: &mut TestAppContext) {
        let (_col, s, store, key) = app(cx, true);
        store.fail_get.store(true, Ordering::SeqCst);
        close_tab(cx, &s);
        assert!(!confirm_open(cx));
        assert!(present(cx, s.win, "env-editor"));
        assert!(present(cx, s.win, "env-error"));
        store.fail_get.store(false, Ordering::SeqCst);
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("s3cret"));
    }

    #[gpui_kit::test]
    fn a_window_close_releases_held_typing_when_nothing_is_stored(cx: &mut TestAppContext) {
        let (_col, s, store, key) = app(cx, false);
        assert!(!close_window(cx, &s), "the check runs first");
        assert!(!confirm_open(cx));
        assert_eq!(windows(cx), 0);
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("typed"));
    }

    #[gpui_kit::test]
    fn a_window_close_asks_over_a_stored_value(cx: &mut TestAppContext) {
        let (_col, s, store, key) = app(cx, true);
        assert!(!close_window(cx, &s));
        assert!(confirm_open(cx));
        answer_confirm(cx, CANCEL);
        assert_eq!(windows(cx), 1, "the window stays");
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("s3cret"));
        assert!(!close_window(cx, &s));
        answer_confirm(cx, REPLACE);
        cx.run_until_parked();
        assert_eq!(windows(cx), 0);
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("typed"));
    }

    fn close_collection(cx: &mut TestAppContext, s: &Started) {
        cx.dispatch_action(s.win, apinata_app::shell::CloseCollection);
        cx.run_until_parked();
    }

    fn collections(cx: &mut TestAppContext, s: &Started) -> usize {
        s.ws.read_with(cx, |w, _| w.collections().len())
    }

    #[gpui_kit::test]
    fn a_collection_close_releases_held_typing_when_nothing_is_stored(cx: &mut TestAppContext) {
        let (_col, s, store, key) = app(cx, false);
        close_collection(cx, &s);
        assert!(!confirm_open(cx));
        assert_eq!(collections(cx, &s), 0);
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("typed"));
    }

    #[gpui_kit::test]
    fn a_collection_close_asks_over_a_stored_value(cx: &mut TestAppContext) {
        let (_col, s, store, key) = app(cx, true);
        close_collection(cx, &s);
        assert_eq!(
            title(cx).as_deref(),
            Some("Replace the stored value of \"old\"?")
        );
        answer_confirm(cx, CANCEL);
        assert_eq!(collections(cx, &s), 1, "the collection stays");
        assert!(present(cx, s.win, "env-editor"), "the tab stays");
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("s3cret"));
        close_collection(cx, &s);
        answer_confirm(cx, REPLACE);
        cx.run_until_parked();
        assert!(!confirm_open(cx), "no second prompt");
        assert_eq!(collections(cx, &s), 0);
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("typed"));
    }

    #[gpui_kit::test]
    fn a_failed_read_stops_a_collection_close(cx: &mut TestAppContext) {
        let (_col, s, store, key) = app(cx, true);
        store.fail_get.store(true, Ordering::SeqCst);
        close_collection(cx, &s);
        assert!(!confirm_open(cx));
        assert_eq!(collections(cx, &s), 1);
        assert!(present(cx, s.win, "env-error"));
        store.fail_get.store(false, Ordering::SeqCst);
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("s3cret"));
    }

    // `app`, with a request tab opened over the environments tab, which hides it.
    fn hidden(cx: &mut TestAppContext) -> (tempfile::TempDir, Started, Arc<Listing>, SecretKey) {
        let (col, s, store, key) = app(cx, true);
        let root = s.root.clone();
        s.ws.update(cx, |w, cx| w.open_item(&root, ip("a.yml"), false, cx))
            .expect("a request");
        cx.run_until_parked();
        frame(cx, s.win);
        assert!(
            !present(cx, s.win, "env-editor"),
            "the environments tab is hidden"
        );
        store.fail_get.store(true, Ordering::SeqCst);
        (col, s, store, key)
    }

    // A failed read on a hidden tab brings that tab forward, so its error line says why the
    // close stopped.
    #[gpui_kit::test]
    fn a_failed_read_on_a_hidden_tab_shows_why_a_window_close_stopped(cx: &mut TestAppContext) {
        let (_col, s, store, key) = hidden(cx);
        assert!(!close_window(cx, &s));
        frame(cx, s.win);
        assert_eq!(windows(cx), 1);
        assert!(present(cx, s.win, "env-error"), "the error shows");
        store.fail_get.store(false, Ordering::SeqCst);
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("s3cret"));
    }

    #[gpui_kit::test]
    fn a_failed_read_on_a_hidden_tab_shows_why_a_collection_close_stopped(cx: &mut TestAppContext) {
        let (_col, s, _store, _key) = hidden(cx);
        close_collection(cx, &s);
        frame(cx, s.win);
        assert_eq!(collections(cx, &s), 1);
        assert!(present(cx, s.win, "env-error"), "the error shows");
    }

    #[gpui_kit::test]
    fn a_failed_read_stops_a_window_close(cx: &mut TestAppContext) {
        let (_col, s, store, key) = app(cx, true);
        store.fail_get.store(true, Ordering::SeqCst);
        assert!(!close_window(cx, &s));
        assert_eq!(windows(cx), 1);
        assert!(present(cx, s.win, "env-error"));
        store.fail_get.store(false, Ordering::SeqCst);
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("s3cret"));
    }
}

mod tabs {
    use super::*;
    use apinata_app::keymap::SaveActive;
    use apinata_app::tab_area::{CloseTab, SaveAll};
    use gpui_kit::Action;

    // The running app on the environments tab, with row `old` drafted over a stored value.
    fn app(cx: &mut TestAppContext) -> (tempfile::TempDir, Started, Arc<Listing>, SecretKey) {
        let dev = format!("name: dev\n{HOST}");
        let col = write_tree(&[("opencollection.yml", ROOT), ("environments/dev.yml", &dev)]);
        let (store, key) = seeded(&col);
        let s = started_with_store(cx, &col, store.clone());
        cx.update_window(s.win, |_, w, cx| click_environments(w, cx))
            .unwrap();
        frame(cx, s.win);
        type_at_end(cx, s.win, None, ("env-name", 1usize), "old");
        cx.run_until_parked();
        click_lock(cx, s.win, 1);
        frame(cx, s.win);
        type_at_end(cx, s.win, None, ("env-value", 1usize), "typed");
        cx.run_until_parked();
        (col, s, store, key)
    }

    fn file(col: &tempfile::TempDir) -> String {
        std::fs::read_to_string(col.path().join("environments/dev.yml")).unwrap()
    }

    fn cancel_then_confirm(cx: &mut TestAppContext, act: impl Action + Clone) {
        let (col, s, store, key) = app(cx);
        let before = file(&col);
        cx.dispatch_action(s.win, act.clone());
        cx.run_until_parked();
        assert!(confirm_open(cx), "the save asks");
        answer_confirm(cx, CANCEL);
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("s3cret"));
        assert_eq!(file(&col), before);
        cx.dispatch_action(s.win, act);
        cx.run_until_parked();
        // Two dialogs share the id the helper looks for, so the button is clicked directly.
        cx.update_window(s.win, |_, w, cx| w.click(REPLACE, cx))
            .unwrap();
        cx.run_until_parked();
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("typed"));
        assert!(file(&col).contains("old"), "{}", file(&col));
    }

    #[gpui_kit::test]
    fn save_active_asks(cx: &mut TestAppContext) {
        cancel_then_confirm(cx, SaveActive);
    }

    #[gpui_kit::test]
    fn save_all_asks(cx: &mut TestAppContext) {
        cancel_then_confirm(cx, SaveAll);
    }

    // A Cancel on the Replace prompt keeps only the environment unsaved; a dirty request tab the
    // prompt does not touch is saved anyway.
    #[gpui_kit::test]
    fn a_cancelled_save_all_still_saves_the_other_tabs(cx: &mut TestAppContext) {
        let dev = format!("name: dev\n{HOST}");
        let col = write_tree(&[
            ("opencollection.yml", ROOT),
            ("a.yml", &request("a", "http://x")),
            ("environments/dev.yml", &dev),
        ]);
        let (store, key) = seeded(&col);
        let s = started_with_store(cx, &col, store.clone());
        open_tab(cx, &s.ws, &s.root, "a.yml");
        let root = s.root.clone();
        s.ws.update(cx, |w, cx| w.send(&root, edit_url("a.yml", "http://y"), cx));
        cx.run_until_parked();
        cx.update_window(s.win, |_, w, cx| click_environments(w, cx))
            .unwrap();
        frame(cx, s.win);
        type_at_end(cx, s.win, None, ("env-name", 1usize), "old");
        cx.run_until_parked();
        click_lock(cx, s.win, 1);
        frame(cx, s.win);
        type_at_end(cx, s.win, None, ("env-value", 1usize), "typed");
        cx.run_until_parked();
        let before = file(&col);
        cx.dispatch_action(s.win, SaveAll);
        cx.run_until_parked();
        answer_confirm(cx, CANCEL);
        cx.run_until_parked();
        let request = std::fs::read_to_string(col.path().join("a.yml")).unwrap();
        assert!(request.contains("http://y"), "{request}");
        assert_eq!(file(&col), before);
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("s3cret"));
        assert!(typing(cx, &s), "the typing stays");
    }

    // Types a new secret row `old` into the environments tab of the collection at `root`.
    fn draft_in(cx: &mut TestAppContext, s: &Started, root: &std::path::Path) {
        use apinata_app::tabs::TabKind;
        s.ws.update(cx, |w, cx| w.open_settings(root, TabKind::Environments, cx))
            .unwrap();
        frame(cx, s.win);
        type_at_end(cx, s.win, None, ("env-name", 1usize), "old");
        cx.run_until_parked();
        click_lock(cx, s.win, 1);
        frame(cx, s.win);
        type_at_end(cx, s.win, None, ("env-value", 1usize), "typed");
        cx.run_until_parked();
    }

    // Two collections each holding a stored `old`: the prompt names it once for each, by its
    // environment and collection, in tab order.
    #[gpui_kit::test]
    fn one_name_in_two_collections_is_named_for_each(cx: &mut TestAppContext) {
        let dev = format!("name: dev\n{HOST}");
        let col = write_tree(&[("opencollection.yml", ROOT), ("environments/dev.yml", &dev)]);
        let other = write_tree(&[
            (
                "opencollection.yml",
                "opencollection: 1.0.0\ninfo:\n  name: d\n",
            ),
            ("environments/dev.yml", &dev),
        ]);
        let (store, key) = seeded(&col);
        let two = Collection::open(other.path())
            .unwrap()
            .secret_key("dev", "old");
        store.set(&two, "second").unwrap();
        let s = started_with_store(cx, &col, store.clone());
        let second = other.path().to_path_buf();
        s.ws.update(cx, |w, cx| w.open(second.clone(), cx));
        cx.run_until_parked();
        draft_in(cx, &s, &s.root.clone());
        draft_in(cx, &s, &second);
        cx.dispatch_action(s.win, SaveAll);
        cx.run_until_parked();
        assert_eq!(
            title(cx).as_deref(),
            Some("Replace the stored values of \"old\" in dev of c, \"old\" in dev of d?")
        );
        answer_confirm(cx, CANCEL);
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("s3cret"));
        assert_eq!(store.get(&two).unwrap().as_deref(), Some("second"));
    }

    #[gpui_kit::test]
    fn closing_a_tab_through_save_asks(cx: &mut TestAppContext) {
        let (col, s, store, key) = app(cx);
        let before = file(&col);
        cx.dispatch_action(s.win, CloseTab);
        cx.run_until_parked();
        answer_confirm(cx, "confirm-save");
        assert!(confirm_open(cx), "the save asks");
        answer_confirm(cx, CANCEL);
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("s3cret"));
        assert_eq!(file(&col), before);
        assert!(present(cx, s.win, "env-editor"), "the tab stays");
        cx.dispatch_action(s.win, CloseTab);
        cx.run_until_parked();
        answer_confirm(cx, "confirm-save");
        // Two dialogs share the id the helper looks for, so the button is clicked directly.
        cx.update_window(s.win, |_, w, cx| w.click(REPLACE, cx))
            .unwrap();
        cx.run_until_parked();
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("typed"));
    }

    fn windows(cx: &mut TestAppContext) -> usize {
        cx.update(|cx| cx.windows().len())
    }

    fn typing(cx: &mut TestAppContext, s: &Started) -> bool {
        let area = s.shell.read_with(cx, |v, _| v.tab_area().clone());
        let id = s.ws.read_with(cx, |w, _| w.tabs().active().unwrap().id);
        cx.update(|cx| {
            let editor = area.read(cx).env_editor(id).unwrap().read(cx);
            editor.table().read(cx).has_secret_typing(cx)
        })
    }

    fn close_window_through_save_all(cx: &mut TestAppContext, s: &Started) {
        assert!(!gpui_kit::VisualTestContext::from_window(s.win, cx).simulate_close());
        cx.run_until_parked();
        assert_eq!(title(cx).as_deref(), Some("Save changes before closing?"));
        answer_confirm(cx, "confirm-save");
    }

    #[gpui_kit::test]
    fn closing_the_window_through_save_all_asks(cx: &mut TestAppContext) {
        let (col, s, store, key) = app(cx);
        let before = file(&col);
        close_window_through_save_all(cx, &s);
        assert_eq!(
            title(cx).as_deref(),
            Some("Replace the stored value of \"old\"?"),
            "the save asks"
        );
        answer_confirm(cx, CANCEL);
        assert_eq!(windows(cx), 1, "the window stays");
        assert!(present(cx, s.win, "env-editor"), "the tab stays");
        assert!(typing(cx, &s), "the typing stays");
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("s3cret"));
        assert_eq!(file(&col), before);
        close_window_through_save_all(cx, &s);
        answer_confirm(cx, REPLACE);
        cx.run_until_parked();
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("typed"));
        assert!(file(&col).contains("old"), "{}", file(&col));
        assert_eq!(windows(cx), 0, "the window closed");
    }

    #[gpui_kit::test]
    fn closing_the_collection_through_save_all_asks(cx: &mut TestAppContext) {
        use apinata_app::shell::CloseCollection;
        let (col, s, store, key) = app(cx);
        let before = file(&col);
        let close = |cx: &mut TestAppContext| {
            cx.dispatch_action(s.win, CloseCollection);
            cx.run_until_parked();
            answer_confirm(cx, "confirm-save");
        };
        close(cx);
        assert_eq!(
            title(cx).as_deref(),
            Some("Replace the stored value of \"old\"?")
        );
        answer_confirm(cx, CANCEL);
        assert_eq!(s.ws.read_with(cx, |w, _| w.collections().len()), 1);
        assert!(typing(cx, &s), "the typing stays");
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("s3cret"));
        assert_eq!(file(&col), before);
        close(cx);
        answer_confirm(cx, REPLACE);
        cx.run_until_parked();
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("typed"));
        assert!(file(&col).contains("old"), "{}", file(&col));
        assert!(s.ws.read_with(cx, |w, _| w.collections().is_empty()));
    }

    // The window's Save asks about the stored value before any save; a draft whose name is
    // refused afterwards still keeps the window open.
    #[gpui_kit::test]
    fn the_windows_save_on_closing_asks_before_a_draft_dialog(cx: &mut TestAppContext) {
        let dev = format!("name: dev\n{HOST}");
        let col = write_tree(&[("opencollection.yml", ROOT), ("environments/dev.yml", &dev)]);
        let (store, key) = seeded(&col);
        let held = std::cell::RefCell::new(None);
        let s = started_on(
            cx,
            &col,
            |paths| *held.borrow_mut() = apinata_app::draft_file::lock(&paths.drafts),
            store.clone(),
        );
        let _lock = held.into_inner().expect("the drafts lock is free");
        cx.update_window(s.win, |_, w, cx| click_environments(w, cx))
            .unwrap();
        frame(cx, s.win);
        type_at_end(cx, s.win, None, ("env-name", 1usize), "old");
        cx.run_until_parked();
        click_lock(cx, s.win, 1);
        frame(cx, s.win);
        type_at_end(cx, s.win, None, ("env-value", 1usize), "typed");
        cx.run_until_parked();

        let (draft, _) = new_draft_at(cx, &s, apinata_core::ItemPath::root());
        let edit = Command::Edit {
            target: Target::Request(ip(&draft)),
            edit: apinata_app::command::Edit::Url("http://x/typed".into()),
        };
        let root = s.root.clone();
        s.ws.update(cx, |w, cx| w.send(&root, edit, cx));
        cx.run_until_parked();

        assert!(!gpui_kit::VisualTestContext::from_window(s.win, cx).simulate_close());
        answer_confirm(cx, "confirm-save");
        assert_eq!(
            title(cx).as_deref(),
            Some("Replace the stored value of \"old\"?")
        );
        answer_confirm(cx, REPLACE);
        frame(cx, s.win);
        cx.update_window(s.win, |_, w, cx| w.press("escape", cx))
            .unwrap();
        cx.run_until_parked();
        assert_eq!(windows(cx), 1, "the refused draft keeps the window");
        assert!(
            file(&col).contains("old"),
            "the window's save wrote the row"
        );
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("typed"));
    }

    // Compare on the changed-file banner, then its Overwrite.
    fn overwrite_from_compare(cx: &mut TestAppContext, win: AnyWindowHandle) {
        frame(cx, win);
        cx.update_window(win, |_, w, cx| w.click("banner-compare", cx))
            .unwrap();
        frame(cx, win);
        cx.update_window(win, |_, w, cx| w.click("compare-overwrite", cx))
            .unwrap();
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn compares_overwrite_asks(cx: &mut TestAppContext) {
        let (col, s, store, key) = app(cx);
        let outside = "name: dev\nvariables:\n  - name: host\n    value: outside\n";
        std::fs::write(col.path().join("environments/dev.yml"), outside).unwrap();
        let ws = s.ws.clone();
        ws.update(cx, |w, cx| {
            w.send(col.path(), apinata_app::command::Command::ReloadAll, cx)
        });
        overwrite_from_compare(cx, s.win);
        assert!(confirm_open(cx), "the write asks");
        answer_confirm(cx, CANCEL);
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("s3cret"));
        assert_eq!(file(&col), outside);
        // The prompt comes again only while the typing is still there.
        overwrite_from_compare(cx, s.win);
        // Two dialogs share the id the helper looks for, so the button is clicked directly.
        cx.update_window(s.win, |_, w, cx| w.click(REPLACE, cx))
            .unwrap();
        cx.run_until_parked();
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("typed"));
        assert!(file(&col).contains("old"), "{}", file(&col));
    }

    #[gpui_kit::test]
    fn a_banner_write_asks(cx: &mut TestAppContext) {
        let (col, s, store, key) = app(cx);
        std::fs::write(
            col.path().join("environments/dev.yml"),
            "name: dev\nvariables:\n  - name: host\n    value: outside\n",
        )
        .unwrap();
        let ws = s.ws.clone();
        ws.update(cx, |w, cx| {
            w.send(col.path(), apinata_app::command::Command::ReloadAll, cx)
        });
        frame(cx, s.win);
        cx.update_window(s.win, |_, w, cx| w.click("banner-overwrite", cx))
            .unwrap();
        cx.run_until_parked();
        assert!(confirm_open(cx), "the write asks");
        answer_confirm(cx, CANCEL);
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("s3cret"));
    }
}

mod oauth {
    use super::*;
    use apinata_app::config_editor::ConfigSection;
    use apinata_app::oauth2_editor::OAuth2Field;
    use apinata_app::request_editor::Section;
    use apinata_app::shell::CloseCollection;
    use apinata_app::snapshot::Waiting;
    use apinata_app::tab_area::{CloseAllTabs, CloseOtherTabs, CloseTab, SaveAll};
    use apinata_app::tabs::TabKind;
    use apinata_core::{AuthSpec, OAuth2Flow, OAuth2Spec};

    const REQUEST: &str = "info:\n  name: a\n  type: http\n  seq: 1\n\nhttp:\n  method: GET\n  url: http://x\n  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: http://id/token\n    credentials:\n      clientId: svc\n";
    const MOVED: &str = "{{process.env.APINATA_OAUTH2_CLIENT_SECRET}}";
    const OTHER: &str =
        "info:\n  name: b\n  type: http\n  seq: 2\n\nhttp:\n  method: GET\n  url: http://y\n";
    const OTHER_URL: &str = "http://y/typed";
    const STORED: &str = "APINATA_OAUTH2_CLIENT_SECRET='typed-s3cret'";

    #[derive(Clone, Copy)]
    enum Tab {
        Request,
        Settings,
    }

    fn target_of(tab: Tab) -> Target {
        match tab {
            Tab::Request => Target::Request(ip("a.yml")),
            Tab::Settings => Target::Collection,
        }
    }

    // The unsaved targets after a Cancel: the one still typed in, and `b.yml` when edited.
    fn typing_and(tab: Tab, other: bool) -> Vec<Target> {
        let b = other.then(|| Target::Request(ip("b.yml")));
        match tab {
            Tab::Request => [target_of(tab)].into_iter().chain(b).collect(),
            Tab::Settings => b.into_iter().chain([target_of(tab)]).collect(),
        }
    }

    #[derive(Clone, Copy)]
    enum Close {
        Window,
        Collection,
    }

    // The running app with a client secret typed in `tab`'s OAuth 2.0 form, which still has
    // focus; with `other`, a second request holds an unsaved URL edit too.
    fn app(cx: &mut TestAppContext, tab: Tab, other: bool) -> (tempfile::TempDir, Started) {
        app_with(cx, tab, other, false)
    }

    // As `app`; with `tabbed`, the second request has its own tab, opened first.
    fn app_with(
        cx: &mut TestAppContext,
        tab: Tab,
        other: bool,
        tabbed: bool,
    ) -> (tempfile::TempDir, Started) {
        let col = write_tree(&[
            ("opencollection.yml", ROOT),
            ("a.yml", REQUEST),
            ("b.yml", OTHER),
        ]);
        let s = started(cx, &col);
        let root = s.root.clone();
        if tabbed {
            s.ws.update(cx, |w, cx| w.open_item(&root, ip("b.yml"), false, cx))
                .expect("a second request");
            cx.run_until_parked();
            frame(cx, s.win);
        }
        let scope = match tab {
            Tab::Request => {
                s.ws.update(cx, |w, cx| w.open_item(&root, ip("a.yml"), false, cx))
                    .expect("a request");
                cx.run_until_parked();
                frame(cx, s.win);
                cx.update_window(s.win, |_, w, cx| {
                    w.click(("section", Section::Auth as usize), cx)
                })
                .unwrap();
                "auth"
            }
            Tab::Settings => {
                let mut o = OAuth2Spec::new(OAuth2Flow::ClientCredentials);
                o.access_token_url = "http://id/token".into();
                o.client_id = "svc".into();
                let edit = Command::Edit {
                    target: Target::Collection,
                    edit: apinata_app::command::Edit::Auth(AuthSpec::OAuth2(o)),
                };
                s.ws.update(cx, |w, cx| w.send(&root, edit, cx));
                let save = Command::Save(Target::Collection);
                s.ws.update(cx, |w, cx| w.send(&root, save, cx));
                cx.run_until_parked();
                let tab =
                    s.ws.update(cx, |w, cx| w.open_settings(&root, TabKind::Collection, cx))
                        .unwrap();
                frame(cx, s.win);
                let ed = s
                    .shell
                    .read_with(cx, |v, cx| {
                        v.tab_area().read(cx).config_editor(tab).cloned()
                    })
                    .unwrap();
                ed.update(cx, |e, cx| e.set_section(ConfigSection::Auth, cx));
                "config-auth"
            }
        };
        cx.update_window(s.win, |_, w, _| w.activate_window())
            .unwrap();
        cx.run_until_parked();
        frame(cx, s.win);
        type_at_end(
            cx,
            s.win,
            Some(scope),
            OAuth2Field::ClientSecret.id(),
            "typed-s3cret",
        );
        frame(cx, s.win);
        if other {
            let edit = Command::Edit {
                target: Target::Request(ip("b.yml")),
                edit: apinata_app::command::Edit::Url(OTHER_URL.into()),
            };
            s.ws.update(cx, |w, cx| w.send(&root, edit, cx));
            cx.run_until_parked();
        }
        (col, s)
    }

    fn read(col: &tempfile::TempDir, rel: &str) -> String {
        std::fs::read_to_string(col.path().join(rel)).unwrap_or_default()
    }

    fn file_of(tab: Tab) -> &'static str {
        match tab {
            Tab::Request => "a.yml",
            Tab::Settings => "opencollection.yml",
        }
    }

    fn start_close(cx: &mut TestAppContext, s: &Started, close: Close) {
        match close {
            Close::Window => {
                assert!(!gpui_kit::VisualTestContext::from_window(s.win, cx).simulate_close())
            }
            Close::Collection => cx.dispatch_action(s.win, CloseCollection),
        }
        cx.run_until_parked();
        assert_eq!(title(cx).as_deref(), Some("Save changes before closing?"));
    }

    fn closed(cx: &mut TestAppContext, s: &Started, close: Close) -> bool {
        match close {
            Close::Window => cx.update(|cx| cx.windows().is_empty()),
            Close::Collection => s.ws.read_with(cx, |w, _| w.collections().is_empty()),
        }
    }

    // Saves every tab as Save all does; called on the tab area, since a blurred window
    // routes no action.
    fn save_all_tabs(cx: &mut TestAppContext, s: &Started) {
        let area = s.shell.read_with(cx, |v, _| v.tab_area().clone());
        cx.update_window(s.win, |_, w, cx| {
            area.update(cx, |a, cx| a.save_all(&SaveAll, w, cx))
        })
        .unwrap();
        cx.run_until_parked();
    }

    // The typing still shown in the active tab's client secret field.
    fn shown(cx: &mut TestAppContext, s: &Started, tab: Tab) -> String {
        let area = s.shell.read_with(cx, |v, _| v.tab_area().clone());
        let id = s.ws.read_with(cx, |w, _| w.tabs().active().unwrap().id);
        cx.update(|cx| {
            let a = area.read(cx);
            let auth = match tab {
                Tab::Request => a.editor(id).unwrap().read(cx).auth().clone(),
                Tab::Settings => a.config_editor(id).unwrap().read(cx).auth().clone(),
            };
            let oauth2 = auth.read(cx).oauth2().clone();
            let input = oauth2.read(cx).input(OAuth2Field::ClientSecret).clone();
            input.read(cx).value().to_string()
        })
    }

    fn save_all_keeps_the_secret(cx: &mut TestAppContext, tab: Tab, close: Close, other: bool) {
        let (col, s) = app(cx, tab, other);
        start_close(cx, &s, close);
        answer_confirm(cx, "confirm-save");
        cx.run_until_parked();
        let saved = read(&col, file_of(tab));
        assert!(
            saved.contains(MOVED) && !saved.contains("typed-s3cret"),
            "{saved}"
        );
        let env = read(&col, ".env");
        assert!(env.contains(STORED), "{env}");
        if other {
            assert!(read(&col, "b.yml").contains(OTHER_URL));
        }
        assert!(closed(cx, &s, close));
    }

    // Cancel changes nothing: no file is written, nothing reaches `.env`, the field keeps its
    // typing and the typing stays unsaved with the other edit.
    fn cancel_stores_nothing(cx: &mut TestAppContext, tab: Tab, close: Close, other: bool) {
        let (col, s) = app(cx, tab, other);
        let before = (read(&col, file_of(tab)), read(&col, "b.yml"));
        start_close(cx, &s, close);
        answer_confirm(cx, CANCEL);
        cx.run_until_parked();
        assert!(!closed(cx, &s, close));
        let after = (read(&col, file_of(tab)), read(&col, "b.yml"));
        assert!(after == before, "a file was written");
        let env = read(&col, ".env");
        assert!(!env.contains("typed-s3cret"), "stored in .env");
        let unsaved = cx.update(|cx| s.ws.read(cx).unsaved(None, cx));
        let targets: Vec<Target> = unsaved.into_iter().flat_map(|u| u.targets).collect();
        assert_eq!(targets, typing_and(tab, other));
        let snapshot = ws_snap(cx, &s.ws, &s.root);
        assert_eq!(snapshot.waiting(&target_of(tab)), Some(Waiting::Typing));
        assert!(shown(cx, &s, tab) == "typed-s3cret", "the typing is lost");
    }

    // Don't save closes with nothing written and nothing in `.env`.
    fn discard_stores_nothing(cx: &mut TestAppContext, tab: Tab, close: Close) {
        let (col, s) = app(cx, tab, true);
        let before = (read(&col, file_of(tab)), read(&col, "b.yml"));
        start_close(cx, &s, close);
        answer_confirm(cx, "confirm-discard");
        cx.run_until_parked();
        assert!(closed(cx, &s, close));
        assert_eq!((read(&col, file_of(tab)), read(&col, "b.yml")), before);
        let env = read(&col, ".env");
        assert!(!env.contains("typed-s3cret"), "{env}");
    }

    // One test per tab kind, close route and other-edit case.
    macro_rules! cases {
        ($check:ident: $($name:ident => ($($arg:expr),*);)*) => {$(
            #[gpui_kit::test]
            fn $name(cx: &mut TestAppContext) {
                $check(cx, $($arg),*);
            }
        )*};
    }

    cases! { save_all_keeps_the_secret:
        a_window_close_saves_a_request_tabs_typed_secret => (Tab::Request, Close::Window, false);
        a_window_close_saves_a_settings_tabs_typed_secret => (Tab::Settings, Close::Window, false);
        a_collection_close_saves_a_request_tabs_typed_secret => (Tab::Request, Close::Collection, false);
        a_collection_close_saves_a_settings_tabs_typed_secret => (Tab::Settings, Close::Collection, false);
        a_window_close_saves_a_request_tabs_secret_with_another_edit => (Tab::Request, Close::Window, true);
        a_window_close_saves_a_settings_tabs_secret_with_another_edit => (Tab::Settings, Close::Window, true);
        a_collection_close_saves_a_request_tabs_secret_with_another_edit => (Tab::Request, Close::Collection, true);
        a_collection_close_saves_a_settings_tabs_secret_with_another_edit => (Tab::Settings, Close::Collection, true);
    }

    cases! { cancel_stores_nothing:
        a_cancelled_window_close_keeps_a_request_tabs_typing => (Tab::Request, Close::Window, false);
        a_cancelled_window_close_keeps_a_settings_tabs_typing => (Tab::Settings, Close::Window, false);
        a_cancelled_collection_close_keeps_a_request_tabs_typing => (Tab::Request, Close::Collection, false);
        a_cancelled_collection_close_keeps_a_settings_tabs_typing => (Tab::Settings, Close::Collection, false);
        a_cancelled_window_close_stores_no_request_secret_with_another_edit => (Tab::Request, Close::Window, true);
        a_cancelled_window_close_stores_no_settings_secret_with_another_edit => (Tab::Settings, Close::Window, true);
        a_cancelled_collection_close_stores_no_request_secret_with_another_edit => (Tab::Request, Close::Collection, true);
        a_cancelled_collection_close_stores_no_settings_secret_with_another_edit => (Tab::Settings, Close::Collection, true);
    }

    cases! { discard_stores_nothing:
        a_discarded_window_close_stores_no_request_secret => (Tab::Request, Close::Window);
        a_discarded_window_close_stores_no_settings_secret => (Tab::Settings, Close::Window);
        a_discarded_collection_close_stores_no_request_secret => (Tab::Request, Close::Collection);
        a_discarded_collection_close_stores_no_settings_secret => (Tab::Settings, Close::Collection);
    }

    // A tab close covers the secret tab alone, or with `other` the second request's tab too.
    fn start_tab_close(cx: &mut TestAppContext, s: &Started, other: bool) {
        match other {
            true => cx.dispatch_action(s.win, CloseAllTabs),
            false => cx.dispatch_action(s.win, CloseTab),
        }
        cx.run_until_parked();
        let asked = title(cx).unwrap_or_default();
        assert!(asked.starts_with("Save changes to"), "{asked}");
    }

    fn tabs_open(cx: &mut TestAppContext, s: &Started) -> usize {
        s.ws.read_with(cx, |w, _| w.tabs().entries().len())
    }

    fn tab_save_stores_the_secret(cx: &mut TestAppContext, tab: Tab, other: bool) {
        let (col, s) = app_with(cx, tab, other, other);
        start_tab_close(cx, &s, other);
        answer_confirm(cx, "confirm-save");
        cx.run_until_parked();
        let saved = read(&col, file_of(tab));
        assert!(
            saved.contains(MOVED) && !saved.contains("typed-s3cret"),
            "{saved}"
        );
        let env = read(&col, ".env");
        assert!(env.contains(STORED), "{env}");
        if other {
            assert!(read(&col, "b.yml").contains(OTHER_URL));
        }
        assert_eq!(tabs_open(cx, &s), 0);
    }

    // Cancel at a tab close writes nothing, stores nothing and keeps the typing in its field.
    fn tab_cancel_stores_nothing(cx: &mut TestAppContext, tab: Tab, other: bool) {
        let (col, s) = app_with(cx, tab, other, other);
        let before = (read(&col, file_of(tab)), read(&col, "b.yml"));
        let open = tabs_open(cx, &s);
        start_tab_close(cx, &s, other);
        answer_confirm(cx, CANCEL);
        cx.run_until_parked();
        assert_eq!(tabs_open(cx, &s), open);
        let after = (read(&col, file_of(tab)), read(&col, "b.yml"));
        assert!(after == before, "a file was written");
        let env = read(&col, ".env");
        assert!(!env.contains("typed-s3cret"), "stored in .env");
        let unsaved = cx.update(|cx| s.ws.read(cx).unsaved(None, cx));
        let targets: Vec<Target> = unsaved.into_iter().flat_map(|u| u.targets).collect();
        assert_eq!(targets, typing_and(tab, other));
        let snapshot = ws_snap(cx, &s.ws, &s.root);
        assert_eq!(snapshot.waiting(&target_of(tab)), Some(Waiting::Typing));
        assert!(shown(cx, &s, tab) == "typed-s3cret", "the typing is lost");
    }

    // Don't save at a tab close closes with nothing written and nothing stored.
    fn tab_discard_stores_nothing(cx: &mut TestAppContext, tab: Tab, other: bool) {
        let (col, s) = app_with(cx, tab, other, other);
        let before = (read(&col, file_of(tab)), read(&col, "b.yml"));
        start_tab_close(cx, &s, other);
        answer_confirm(cx, "confirm-discard");
        cx.run_until_parked();
        assert_eq!(tabs_open(cx, &s), 0);
        assert_eq!((read(&col, file_of(tab)), read(&col, "b.yml")), before);
        let env = read(&col, ".env");
        assert!(!env.contains("typed-s3cret"), "{env}");
    }

    cases! { tab_save_stores_the_secret:
        a_tab_close_saves_a_request_tabs_typed_secret => (Tab::Request, false);
        a_tab_close_saves_a_settings_tabs_typed_secret => (Tab::Settings, false);
        a_tab_close_saves_a_request_tabs_secret_with_another_edit => (Tab::Request, true);
        a_tab_close_saves_a_settings_tabs_secret_with_another_edit => (Tab::Settings, true);
    }

    cases! { tab_cancel_stores_nothing:
        a_cancelled_tab_close_keeps_a_request_tabs_typing => (Tab::Request, false);
        a_cancelled_tab_close_keeps_a_settings_tabs_typing => (Tab::Settings, false);
        a_cancelled_tab_close_stores_no_request_secret_with_another_edit => (Tab::Request, true);
        a_cancelled_tab_close_stores_no_settings_secret_with_another_edit => (Tab::Settings, true);
    }

    cases! { tab_discard_stores_nothing:
        a_discarded_tab_close_stores_no_request_secret => (Tab::Request, false);
        a_discarded_tab_close_stores_no_settings_secret => (Tab::Settings, false);
        a_discarded_tab_close_stores_no_request_secret_with_another_edit => (Tab::Request, true);
        a_discarded_tab_close_stores_no_settings_secret_with_another_edit => (Tab::Settings, true);
    }

    // The hold a cancelled tab close set is released, so a plain blur commits the secret to
    // the draft, and the next save stores it.
    fn blur_after_tab_cancel_stores(cx: &mut TestAppContext, tab: Tab) {
        let (col, s) = app_with(cx, tab, false, false);
        start_tab_close(cx, &s, false);
        answer_confirm(cx, CANCEL);
        cx.run_until_parked();
        assert!(!read(&col, ".env").contains("typed-s3cret"));
        cx.update_window(s.win, |_, w, cx| w.blur(cx)).unwrap();
        cx.run_until_parked();
        assert!(!read(&col, ".env").contains("typed-s3cret"));
        assert_eq!(shown(cx, &s, tab), MOVED);
        save_all_tabs(cx, &s);
        let env = read(&col, ".env");
        assert!(env.contains(STORED), "{env}");
        assert_eq!(tabs_open(cx, &s), 1);
    }

    cases! { blur_after_tab_cancel_stores:
        a_blur_after_a_cancelled_tab_close_stores_a_request_tabs_secret => (Tab::Request);
        a_blur_after_a_cancelled_tab_close_stores_a_settings_tabs_secret => (Tab::Settings);
    }

    // Closing the other tabs by keyboard saves them and leaves the focused tab's typing in its
    // field, unstored until its own Save; a blur commits it and the next save stores it once.
    #[gpui_kit::test]
    fn closing_other_tabs_leaves_the_focused_tabs_typing(cx: &mut TestAppContext) {
        let (col, s) = app_with(cx, Tab::Request, true, true);
        cx.dispatch_action(s.win, CloseOtherTabs);
        cx.run_until_parked();
        let asked = title(cx).unwrap_or_default();
        assert!(asked.starts_with("Save changes to"), "{asked}");
        answer_confirm(cx, "confirm-save");
        cx.run_until_parked();
        assert!(read(&col, "b.yml").contains(OTHER_URL));
        assert_eq!(tabs_open(cx, &s), 1);
        assert!(!read(&col, ".env").contains("typed-s3cret"));
        assert_eq!(shown(cx, &s, Tab::Request), "typed-s3cret");
        cx.update_window(s.win, |_, w, cx| w.blur(cx)).unwrap();
        cx.run_until_parked();
        assert!(!read(&col, ".env").contains("typed-s3cret"));
        save_all_tabs(cx, &s);
        let env = read(&col, ".env");
        assert_eq!(env.matches("typed-s3cret").count(), 1, "{env}");
        assert!(env.contains(STORED), "{env}");
    }

    // Whether exactly one dialog is drawn, at any layer: a dialog that just closed keeps its
    // layer through the exit transition, so the next one can sit at layer 1. This flow stacks
    // at most three prompts, so layers 0 to 3 cover it.
    fn one_prompt(cx: &mut TestAppContext, s: &Started) -> bool {
        cx.update_window(s.win, |_, w, _| {
            (0..4)
                .filter(|ix| {
                    let id = gpui_kit::ElementId::Name(format!("dialog-{ix}").into());
                    w.try_find(id).is_some()
                })
                .count()
                == 1
        })
        .unwrap()
    }

    // A tab close whose Save also owes the environment Replace check, with a window close asked
    // while the tab prompt shows, answered Save so the Replace prompt is the only one up.
    fn replace_up_with_a_queued_window_close(
        cx: &mut TestAppContext,
    ) -> (tempfile::TempDir, Started, Arc<Listing>, SecretKey) {
        const DEV: &str = "name: dev\nvariables:\n  - name: host\n    value: a\n";
        let col = write_tree(&[
            ("opencollection.yml", ROOT),
            ("a.yml", REQUEST),
            ("environments/dev.yml", DEV),
        ]);
        let (store, key) = crate::env_orphans::seeded(&col);
        let s = started_with_store(cx, &col, store.clone());
        let root = s.root.clone();
        s.ws.update(cx, |w, cx| {
            w.open_settings(&root, TabKind::Environments, cx)
        })
        .unwrap();
        frame(cx, s.win);
        cx.update_window(s.win, |_, w, _| w.activate_window())
            .unwrap();
        type_at_end(cx, s.win, None, ("env-name", 1usize), "old");
        cx.run_until_parked();
        crate::env_orphans::click_lock(cx, s.win, 1);
        frame(cx, s.win);
        type_at_end(cx, s.win, None, ("env-value", 1usize), "typed");
        cx.run_until_parked();
        s.ws.update(cx, |w, cx| w.open_item(&root, ip("a.yml"), false, cx))
            .expect("a request");
        cx.run_until_parked();
        frame(cx, s.win);
        cx.update_window(s.win, |_, w, cx| {
            w.click(("section", Section::Auth as usize), cx)
        })
        .unwrap();
        frame(cx, s.win);
        type_at_end(
            cx,
            s.win,
            Some("auth"),
            OAuth2Field::ClientSecret.id(),
            "typed-s3cret",
        );
        frame(cx, s.win);

        cx.dispatch_action(s.win, CloseAllTabs);
        cx.run_until_parked();
        assert_eq!(title(cx).as_deref(), Some("Save changes to 2 tabs?"));
        assert!(!gpui_kit::VisualTestContext::from_window(s.win, cx).simulate_close());
        frame(cx, s.win);
        assert_eq!(title(cx).as_deref(), Some("Save changes to 2 tabs?"));
        answer_confirm(cx, "confirm-save");
        frame(cx, s.win);
        assert!(one_prompt(cx, &s));
        assert_eq!(
            title(cx).as_deref(),
            Some("Replace the stored value of \"old\"?")
        );
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("s3cret"));
        assert!(!read(&col, ".env").contains("typed-s3cret"));
        (col, s, store, key)
    }

    // The window close waits for the Replace answer; the tab Save leaves nothing unsaved, so it
    // closes without a second prompt and each secret is stored exactly once.
    #[gpui_kit::test]
    fn a_queued_window_close_waits_for_the_tab_saves_replace_check(cx: &mut TestAppContext) {
        let (col, _s, store, key) = replace_up_with_a_queued_window_close(cx);
        answer_confirm(cx, REPLACE);
        assert!(cx.update(|cx| cx.windows().is_empty()));
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("typed"));
        let env = read(&col, ".env");
        assert_eq!(env.matches("typed-s3cret").count(), 1, "{env}");
        assert!(read(&col, "a.yml").contains(MOVED));
    }

    // Cancel at the Replace prompt keeps both tabs and their typing, stores nothing, and the
    // window close asked meanwhile is asked again rather than lost.
    #[gpui_kit::test]
    fn a_cancelled_replace_check_re_asks_the_queued_window_close(cx: &mut TestAppContext) {
        let (col, s, store, key) = replace_up_with_a_queued_window_close(cx);
        answer_confirm(cx, CANCEL);
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("s3cret"));
        assert!(!read(&col, ".env").contains("typed-s3cret"));
        assert_eq!(tabs_open(cx, &s), 2);
        assert_eq!(title(cx).as_deref(), Some("Save changes before closing?"));
        assert!(one_prompt(cx, &s));
        answer_confirm(cx, CANCEL);
        assert!(!cx.update(|cx| cx.windows().is_empty()));
        assert_eq!(tabs_open(cx, &s), 2);
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("s3cret"));
    }
}
