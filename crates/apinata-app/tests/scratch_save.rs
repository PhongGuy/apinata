//! Saving a scratch draft into a collection.

use crate::support;
use crate::unsaved_state::{NEW, apply, typed_secret};

use std::cell::RefCell;
use std::rc::Rc;

use apinata_app::command::{Command, Edit, EnvOp, MOVE_SLOT, Target};
use apinata_app::save_draft::SaveDraftForm;
use apinata_app::workspace::WorkspaceEvent;
use apinata_core::{AuthSpec, ItemPath, KeyValue};
use gpui_kit::{AppContext as _, TestAppContext};
use support::*;

fn scratch_draft(cx: &mut TestAppContext, s: &Started) -> (std::path::PathBuf, ItemPath) {
    s.ws.update(cx, |w, cx| w.new_scratch_request(cx));
    cx.run_until_parked();
    active_draft(cx, &s.ws)
}

fn names(cx: &mut TestAppContext, s: &Started, root: &std::path::Path) -> Vec<String> {
    let snap = s.ws.read_with(cx, |w, cx| w.snapshot(root, cx)).unwrap();
    snap.content
        .requests
        .values()
        .map(|r| r.name.clone())
        .collect()
}

#[gpui_kit::test]
fn save_writes_into_the_chosen_collection_then_drops_the_draft(cx: &mut TestAppContext) {
    let s = started_blank(cx, blank_data_dir());
    let (from, draft) = scratch_draft(cx, &s);
    let col = collection();
    let target = col.path().to_path_buf();
    s.ws.update(cx, |w, cx| w.open(target.clone(), cx));
    cx.run_until_parked();
    s.ws.update(cx, |w, cx| {
        w.save_draft_into(
            &from,
            draft,
            &target,
            ItemPath::root(),
            "Echo".into(),
            Vec::new(),
            cx,
        )
    });
    cx.run_until_parked();
    assert!(names(cx, &s, &target).contains(&"Echo".to_string()));
    s.ws.read_with(cx, |w, _| {
        assert!(
            w.tabs()
                .entries()
                .iter()
                .all(|e| e.root != from || e.item().is_none())
        );
    });
}

#[gpui_kit::test]
fn a_failed_save_keeps_the_scratch_draft(cx: &mut TestAppContext) {
    let s = started_blank(cx, blank_data_dir());
    let (from, draft) = scratch_draft(cx, &s);
    let col = collection();
    let target = col.path().to_path_buf();
    s.ws.update(cx, |w, cx| w.open(target.clone(), cx));
    cx.run_until_parked();
    s.ws.update(cx, |w, cx| {
        w.save_draft_into(
            &from,
            draft.clone(),
            &target,
            ItemPath::new("missing").unwrap(),
            "Echo".into(),
            Vec::new(),
            cx,
        )
    });
    cx.run_until_parked();
    assert!(!names(cx, &s, &target).contains(&"Echo".to_string()));
    let still = s.ws.read_with(cx, |w, cx| w.request(&from, &draft, cx));
    assert!(still.is_some(), "the draft survives a failed save");
}

fn open_dialog(cx: &mut TestAppContext, s: &Started) {
    use apinata_app::keymap::SaveActive;
    use gpui_kit::component::WindowExt as _;
    cx.update_window(s.win, |_, w, cx| {
        w.dispatch_action(Box::new(SaveActive), cx)
    })
    .unwrap();
    frame(cx, s.win);
    assert!(
        cx.update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
            .unwrap()
    );
}

#[gpui_kit::test]
fn the_dialog_for_a_scratch_draft_lists_open_collections_and_the_open_entry(
    cx: &mut TestAppContext,
) {
    let s = started_blank(cx, blank_data_dir());
    let (_from, _draft) = scratch_draft(cx, &s);
    let col = collection();
    let target = col.path().to_path_buf();
    s.ws.update(cx, |w, cx| w.open(target, cx));
    cx.run_until_parked();
    open_dialog(cx, &s);
    assert!(present(cx, s.win, "save-draft-collection"));
}

#[gpui_kit::test]
fn the_dialog_with_no_collection_open_still_offers_to_open_one_and_will_not_save(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;
    let s = started_blank(cx, blank_data_dir());
    let (from, draft) = scratch_draft(cx, &s);
    open_dialog(cx, &s);
    assert!(present(cx, s.win, "save-draft-open-collection"));
    cx.update_window(s.win, |_, w, cx| {
        w.input("Echo", cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let still = s.ws.read_with(cx, |w, cx| w.request(&from, &draft, cx));
    assert!(still.is_some(), "nothing was saved without a collection");
}

#[gpui_kit::test]
fn the_dialog_saves_into_the_open_collection(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    let s = started_blank(cx, blank_data_dir());
    let (_from, _draft) = scratch_draft(cx, &s);
    let col = collection();
    let target = col.path().to_path_buf();
    s.ws.update(cx, |w, cx| w.open(target.clone(), cx));
    cx.run_until_parked();
    open_dialog(cx, &s);
    cx.update_window(s.win, |_, w, cx| {
        w.input("Echo", cx);
        w.press("enter", cx);
    })
    .unwrap();
    wait_real(cx, |_| target.join("Echo.yml").exists());
    cx.run_until_parked();
    assert!(names(cx, &s, &target).contains(&"Echo".to_string()));
}

#[gpui_kit::test]
fn a_cross_collection_save_approves_the_typed_scripts_for_the_target(cx: &mut TestAppContext) {
    use apinata_core::{ScriptTrust, script_hash};
    let s = started_blank(cx, blank_data_dir());
    let (from, draft) = scratch_draft(cx, &s);
    let col = collection();
    let target = col.path().to_path_buf();
    s.ws.update(cx, |w, cx| w.open(target.clone(), cx));
    cx.run_until_parked();
    s.ws.update(cx, |w, cx| {
        w.save_draft_into(
            &from,
            draft,
            &target,
            ItemPath::root(),
            "Echo".into(),
            vec![apinata_app::script_approve::SavedScript::new(
                "let h = 8",
                "",
            )],
            cx,
        )
    });
    wait_real(cx, |_| target.join("Echo.yml").exists());
    settle(cx);
    let trust = s.files.path().join("script-trust.json");
    let t = ScriptTrust::load(trust).unwrap();
    assert!(t.is_approved(&target, &script_hash("let h = 8")));
    assert_eq!(t.decision(&target), None);
}

fn scratch_form(cx: &mut TestAppContext, s: &Started) -> gpui_kit::Entity<SaveDraftForm> {
    cx.update_window(s.win, |_, w, cx| {
        cx.new(|cx| SaveDraftForm::for_scratch(&s.ws, "Echo", w, cx))
    })
    .unwrap()
}

#[gpui_kit::test]
fn the_dialog_with_no_collection_says_so(cx: &mut TestAppContext) {
    let s = started_blank(cx, blank_data_dir());
    let (_from, _draft) = scratch_draft(cx, &s);
    open_dialog(cx, &s);
    assert!(present(cx, s.win, "save-draft-no-collection"));
}

#[gpui_kit::test]
fn the_dialog_with_a_collection_open_has_no_such_line(cx: &mut TestAppContext) {
    let s = started_blank(cx, blank_data_dir());
    let (_from, _draft) = scratch_draft(cx, &s);
    let col = collection();
    s.ws.update(cx, |w, cx| w.open(col.path().to_path_buf(), cx));
    cx.run_until_parked();
    open_dialog(cx, &s);
    assert!(!present(cx, s.win, "save-draft-no-collection"));
}

#[gpui_kit::test]
fn the_open_entry_comes_first_with_no_collection_open(cx: &mut TestAppContext) {
    let s = started_blank(cx, blank_data_dir());
    let form = scratch_form(cx, &s);
    let labels = form.read_with(cx, |f, _| f.collection_labels());
    assert_eq!(
        labels.first().map(|l| l.as_ref()),
        Some("Open or new collection...")
    );
    let picked = form.read_with(cx, |f, cx| f.answer(cx));
    assert!(
        picked.is_none(),
        "Save stays off until a collection is picked"
    );
}

#[gpui_kit::test]
fn the_open_entry_stays_first_beside_open_collections_and_a_pick_still_saves(
    cx: &mut TestAppContext,
) {
    let s = started_blank(cx, blank_data_dir());
    let col = collection();
    s.ws.update(cx, |w, cx| w.open(col.path().to_path_buf(), cx));
    cx.run_until_parked();
    let form = scratch_form(cx, &s);
    let labels = form.read_with(cx, |f, _| f.collection_labels());
    assert_eq!(labels.len(), 2);
    assert_eq!(labels[0].as_ref(), "Open or new collection...");
    let answer = form
        .read_with(cx, |f, cx| f.answer(cx))
        .expect("the open collection is picked");
    assert_eq!(answer.target.as_deref(), Some(col.path()));
}

// Answers the dialog's folder prompts with `dir`, as the user picking it would.
fn answer_prompts_with(cx: &mut TestAppContext, dir: &std::path::Path) {
    use apinata_app::save_draft::FolderPickSeam;
    let chosen = dir.to_path_buf();
    cx.update(|cx| {
        cx.set_global(FolderPickSeam(std::rc::Rc::new(move || {
            Some(chosen.clone())
        })))
    });
}

fn click(cx: &mut TestAppContext, s: &Started, id: &'static str) {
    use gpui_kit::test::TestWindowExt as _;
    cx.update_window(s.win, |_, w, cx| w.click(id, cx)).unwrap();
    cx.run_until_parked();
}

fn is_open(cx: &mut TestAppContext, s: &Started, dir: &std::path::Path) -> bool {
    s.ws.read_with(cx, |w, _| {
        w.user_collections().iter().any(|c| c.root() == dir)
    })
}

#[gpui_kit::test]
fn save_with_no_collection_open_offers_open_and_new_in_place_of_the_picker(
    cx: &mut TestAppContext,
) {
    use gpui_kit::test::TestWindowExt as _;
    let s = started_blank(cx, blank_data_dir());
    scratch_draft(cx, &s);
    open_dialog(cx, &s);
    assert!(present(cx, s.win, "save-draft-open-collection"));
    assert!(present(cx, s.win, "save-draft-new-collection"));
    assert!(
        !present(cx, s.win, "save-draft-collection"),
        "no empty picker"
    );
    cx.update_window(s.win, |_, w, _| {
        assert_eq!(w.find("save-draft-folder").disabled(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn the_open_button_opens_a_collection_and_the_draft_saves_into_it(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    let s = started_blank(cx, blank_data_dir());
    let (from, draft) = scratch_draft(cx, &s);
    let col = collection();
    let target = col.path().to_path_buf();
    answer_prompts_with(cx, &target);
    open_dialog(cx, &s);
    click(cx, &s, "save-draft-open-collection");
    wait_real(cx, |cx| is_open(cx, &s, &target));
    let kept = s.ws.read_with(cx, |w, cx| w.request(&from, &draft, cx));
    assert!(kept.is_some(), "the draft survives opening a collection");
    assert!(present(cx, s.win, "save-draft-dialog"), "the dialog stays");
    assert!(
        present(cx, s.win, "save-draft-collection"),
        "the picker returns"
    );
    cx.update_window(s.win, |_, w, cx| {
        assert_ne!(w.find("save-draft-folder").disabled(), Some(true));
        w.input("Echo", cx);
        w.press("enter", cx);
    })
    .unwrap();
    wait_real(cx, |_| target.join("Echo.yml").exists());
}

#[gpui_kit::test]
fn the_new_button_creates_a_collection_and_picks_it(cx: &mut TestAppContext) {
    let s = started_blank(cx, blank_data_dir());
    scratch_draft(cx, &s);
    let parent = tempfile::tempdir().unwrap();
    let dir = parent.path().join("made");
    answer_prompts_with(cx, &dir);
    open_dialog(cx, &s);
    click(cx, &s, "save-draft-new-collection");
    wait_real(cx, |cx| is_open(cx, &s, &dir));
    assert!(dir.join("opencollection.yml").is_file());
    assert!(
        present(cx, s.win, "save-draft-collection"),
        "the new one is picked"
    );
}

#[gpui_kit::test]
fn a_refused_name_keeps_a_scratch_drafts_dialog_open(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    let s = started_blank(cx, blank_data_dir());
    scratch_draft(cx, &s);
    let col = collection();
    let target = col.path().to_path_buf();
    s.ws.update(cx, |w, cx| w.open(target.clone(), cx));
    cx.run_until_parked();
    open_dialog(cx, &s);
    let press = |cx: &mut TestAppContext, text: &str| {
        cx.update_window(s.win, |_, w, cx| {
            w.input(text, cx);
            w.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        frame(cx, s.win);
    };
    press(cx, "folder");
    assert!(present(cx, s.win, "save-draft-dialog"));
    assert!(present(cx, s.win, "save-draft-name-error"));
    press(cx, " list");
    assert!(!present(cx, s.win, "save-draft-dialog"));
    wait_real(cx, |_| target.join("folder list.yml").exists());
}

const NAME: &str = "APINATA_OAUTH2_CLIENT_SECRET";
const THEIRS: &str = "APINATA_OAUTH2_CLIENT_SECRET='theirs'\n";

type Seen = Rc<RefCell<Vec<WorkspaceEvent>>>;

/// A scratch draft and an open collection that has its own secret of the standard name.
struct Crossing {
    s: Started,
    col: tempfile::TempDir,
    from: std::path::PathBuf,
    draft: ItemPath,
    seen: Seen,
}

impl Crossing {
    fn new(cx: &mut TestAppContext) -> Self {
        let s = started_blank(cx, blank_data_dir());
        let col = collection();
        std::fs::write(col.path().join(".env"), THEIRS).expect("writes");
        s.ws.update(cx, |w, cx| w.open(col.path().to_path_buf(), cx));
        cx.run_until_parked();
        let (from, draft) = scratch_draft(cx, &s);
        let seen = events(cx, &s.ws);
        Crossing {
            s,
            col,
            from,
            draft,
            seen,
        }
    }

    fn target(&self) -> Target {
        Target::Request(self.draft.clone())
    }

    fn apply(&self, cx: &mut TestAppContext, command: Command) {
        apply(cx, &self.s.ws, &self.from, command);
    }

    fn edit(&self, cx: &mut TestAppContext, edit: Edit) {
        let target = self.target();
        self.apply(cx, Command::Edit { target, edit });
    }

    // Asks for the save without waiting for it.
    fn ask(&self, cx: &mut TestAppContext) -> Option<u64> {
        self.s.ws.update(cx, |w, cx| {
            w.save_draft_into(
                &self.from,
                self.draft.clone(),
                self.col.path(),
                ItemPath::root(),
                "Echo".into(),
                Vec::new(),
                cx,
            )
        })
    }

    fn save(&self, cx: &mut TestAppContext) {
        self.ask(cx);
        cx.run_until_parked();
    }

    fn written(&self) -> usize {
        let files = std::fs::read_dir(self.col.path()).expect("lists");
        files
            .filter(|e| {
                let name = e.as_ref().expect("an entry").file_name();
                name.to_string_lossy().starts_with("Echo")
            })
            .count()
    }

    fn env_is_theirs(&self) -> bool {
        std::fs::read_to_string(self.col.path().join(".env")).expect("reads") == THEIRS
    }

    fn is_open(&self, cx: &mut TestAppContext) -> bool {
        self.s.ws.read_with(cx, |w, cx| {
            w.request(&self.from, &self.draft, cx).is_some()
                && (w.tabs().entries().iter()).any(|e| e.item() == Some(&self.draft))
        })
    }

    fn is_in_front(&self, cx: &mut TestAppContext) -> bool {
        (self.s.ws).read_with(cx, |w, _| {
            w.tabs().active().and_then(|e| e.item()) == Some(&self.draft)
        })
    }

    // The notices since the last call.
    fn told(&self) -> Vec<String> {
        (self.seen.take().into_iter())
            .filter_map(|e| match e {
                WorkspaceEvent::FolderNotice(text) => Some(text),
                _ => None,
            })
            .collect()
    }

    fn answer_dialog(&self, cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;
        frame(cx, self.s.win);
        assert!(present(cx, self.s.win, "save-draft-dialog"), "asks a name");
        cx.update_window(self.s.win, |_, w, cx| {
            w.input("Echo", cx);
            w.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        frame(cx, self.s.win);
    }

    fn assert_refused(&self, cx: &mut TestAppContext) {
        let refused = "\"Echo\" was not saved: it has a secret that is not stored yet, which can't \
             move to another collection. Take the secret out of the draft, save it, then enter \
             the secret in the saved request.";
        assert_eq!(self.told(), [refused]);
        assert_eq!(self.written(), 0, "nothing is written");
        assert!(self.env_is_theirs(), "their secret is untouched");
        assert!(self.is_open(cx), "the draft stays");
        assert!(self.is_in_front(cx), "its tab is in front");
    }
}

#[gpui_kit::test]
fn a_draft_with_a_typed_secret_is_not_saved_until_it_is_taken_out(cx: &mut TestAppContext) {
    let c = Crossing::new(cx);
    c.apply(cx, typed_secret(c.target(), NEW));
    for _ in 0..2 {
        c.save(cx);
        c.assert_refused(cx);
    }
    c.apply(cx, typed_secret(c.target(), ""));
    c.save(cx);
    assert_eq!(c.told(), [""; 0]);
    assert_eq!(c.written(), 1);
    assert!(c.env_is_theirs() && !c.is_open(cx));
}

// The draft can refer to a held secret from anywhere, not only from where it was typed.
#[gpui_kit::test]
fn a_secret_only_a_header_refers_to_keeps_the_draft_too(cx: &mut TestAppContext) {
    let c = Crossing::new(cx);
    c.apply(cx, typed_secret(c.target(), NEW));
    let header = KeyValue::new("X-Key", format!("{{{{process.env.{NAME}}}}}"));
    c.edit(cx, Edit::Headers(vec![header]));
    c.edit(cx, Edit::Auth(AuthSpec::None));
    c.save(cx);
    c.assert_refused(cx);
}

#[gpui_kit::test]
fn a_draft_with_an_environment_secret_is_saved_once_it_is_taken_out(cx: &mut TestAppContext) {
    let c = Crossing::new(cx);
    let name = String::from("dev");
    c.apply(cx, Command::Env(EnvOp::Create { name: name.clone() }));
    c.apply(cx, Command::SelectEnvironment(Some(name)));
    let bearer = |token: &str| AuthSpec::Bearer {
        token: token.into(),
    };
    c.edit(cx, Edit::Auth(bearer(NEW)));
    c.edit(
        cx,
        Edit::MoveToSecret {
            slotted: Box::new(bearer(MOVE_SLOT)),
            pinned: None,
        },
    );
    c.save(cx);
    c.assert_refused(cx);
    c.edit(cx, Edit::Auth(AuthSpec::None));
    c.save(cx);
    assert_eq!(c.told(), [""; 0]);
    assert_eq!(c.written(), 1);
}

#[gpui_kit::test]
fn the_save_key_and_a_tab_closed_with_save_keep_a_draft_with_a_secret(cx: &mut TestAppContext) {
    for close in [false, true] {
        let c = Crossing::new(cx);
        c.apply(cx, typed_secret(c.target(), NEW));
        frame(cx, c.s.win);
        if close {
            cx.dispatch_action(c.s.win, apinata_app::tab_area::CloseTab);
            cx.run_until_parked();
            answer_confirm(cx, "confirm-save");
            cx.run_until_parked();
        } else {
            open_dialog(cx, &c.s);
        }
        c.answer_dialog(cx);
        c.assert_refused(cx);
        cx.dispatch_action(c.s.win, apinata_app::tab_area::CloseTab);
        cx.run_until_parked();
        answer_confirm(cx, "confirm-discard");
        cx.run_until_parked();
        assert!(!c.is_open(cx), "Don't save closes it");
        cx.update_window(c.s.win, |_, w, _| w.remove_window())
            .unwrap();
        cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn save_all_keeps_the_window_open_for_a_draft_with_a_secret(cx: &mut TestAppContext) {
    let windows = |cx: &mut TestAppContext| cx.update(|cx| cx.windows().len());
    let c = Crossing::new(cx);
    c.apply(cx, typed_secret(c.target(), NEW));
    // Another tab is in front, so the draft has to come forward.
    s_open(cx, &c);
    let close = |cx: &mut TestAppContext| {
        gpui_kit::VisualTestContext::from_window(c.s.win, cx).simulate_close();
        cx.run_until_parked();
        assert!(confirm_open(cx), "asks first");
    };
    close(cx);
    answer_confirm(cx, "confirm-save");
    cx.run_until_parked();
    c.answer_dialog(cx);
    c.assert_refused(cx);
    assert_eq!(windows(cx), 1, "the window stays and asks nothing more");
    close(cx);
    answer_confirm(cx, "confirm-discard");
    cx.run_until_parked();
    assert_eq!(windows(cx), 0);
}

fn s_open(cx: &mut TestAppContext, c: &Crossing) {
    let first = {
        let snap =
            c.s.ws
                .read_with(cx, |w, cx| w.snapshot(c.col.path(), cx))
                .expect("open");
        snap.content.requests.keys().next().cloned().expect("one")
    };
    (c.s.ws).update(cx, |w, cx| w.open_item(c.col.path(), first, false, cx));
    cx.run_until_parked();
    assert!(!c.is_in_front(cx));
}

fn assert_kept_late(cx: &mut TestAppContext, c: &Crossing) {
    assert_eq!(c.written(), 1);
    assert!(c.is_open(cx), "the draft stays");
    assert!(c.is_in_front(cx), "its tab is in front");
    let held = ws_snap(cx, &c.s.ws, &c.from).secrets_unsaved.clone();
    assert!(held.contains(&c.target()), "the secret is held");
    let kept = "\"Echo\" was saved, but its draft stays open: a secret typed since is not stored \
                yet. Enter the secret in the saved request, then close the draft and choose \
                Don't save.";
    assert_eq!(c.told(), [kept]);
    assert!(c.env_is_theirs());
    c.save(cx);
    assert_eq!(c.written(), 1, "no second copy");
}

#[gpui_kit::test]
fn a_secret_sent_while_the_draft_is_saved_keeps_the_draft(cx: &mut TestAppContext) {
    let c = Crossing::new(cx);
    assert!(c.ask(cx).is_some());
    c.apply(cx, typed_secret(c.target(), NEW));
    assert_kept_late(cx, &c);
}

// The box sends a secret only when it loses focus, so the typing has to be asked for.
#[gpui_kit::test]
fn a_secret_still_in_its_box_when_the_draft_is_saved_keeps_the_draft(cx: &mut TestAppContext) {
    use apinata_app::oauth2_editor::OAuth2Field;
    use apinata_app::request_editor::Section;
    use gpui_kit::test::TestWindowExt as _;
    let c = Crossing::new(cx);
    c.apply(cx, typed_secret(c.target(), ""));
    frame(cx, c.s.win);
    cx.update_window(c.s.win, |_, w, cx| {
        w.activate_window();
        w.click(("section", Section::Auth as usize), cx);
        w.render_frame(cx)
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, c.s.win);
    let secret = OAuth2Field::ClientSecret.id();
    type_at_end(cx, c.s.win, Some("auth"), secret, NEW);
    let held = ws_snap(cx, &c.s.ws, &c.from).secrets_unsaved.clone();
    assert!(held.is_empty(), "only the box has it");
    c.save(cx);
    assert_kept_late(cx, &c);
}

// The value can't move along, so Save all says so and leaves the window open for once.
#[gpui_kit::test]
fn save_all_tells_of_a_secret_that_does_not_move_along(cx: &mut TestAppContext) {
    let c = Crossing::new(cx);
    c.apply(cx, typed_secret(c.target(), NEW));
    c.edit(cx, Edit::Auth(AuthSpec::None));
    wait_save(cx);
    let close = |cx: &mut TestAppContext| {
        let at_once = gpui_kit::VisualTestContext::from_window(c.s.win, cx).simulate_close();
        cx.run_until_parked();
        at_once
    };
    assert!(!close(cx));
    assert!(confirm_open(cx), "asks first");
    answer_confirm(cx, "confirm-save");
    cx.run_until_parked();
    c.answer_dialog(cx);
    assert_eq!(c.written(), 1);
    assert!(c.env_is_theirs() && !c.is_open(cx));
    let text = "A secret typed in the draft of \"Echo\" is not stored and does not move along, \
                because nothing in it refers to the secret. Enter it in the saved request if you \
                still need it.";
    assert!(crate::sidebar_delete_for_good::logged(cx, text));
    assert_eq!(cx.update(|cx| cx.windows().len()), 1, "it has to be seen");
    assert!(close(cx), "asks nothing more");
}
