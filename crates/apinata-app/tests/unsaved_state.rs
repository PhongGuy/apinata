//! What counts as unsaved: a changed document, edits held back after a reload, and a secret
//! only the app holds.

use crate::support;

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use apinata_app::actor::Faults;
use apinata_app::autosave::{AUTOSAVE_DELAY, Autosave};
use apinata_app::command::{Command, Edit, MOVE_SLOT, Target};
use apinata_app::snapshot::Waiting;
use apinata_app::workspace::Workspace;
use apinata_core::import::{RequestFormat, parse_request};
use apinata_core::{
    AuthSpec, ItemPath, OAuth2Flow, OAuth2Spec, SecretError, SecretKey, SecretStore,
};
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use support::*;

pub(crate) const OLD: &str = "old-s3cret";
pub(crate) const NEW: &str = "new-s3cret";

pub(crate) fn a() -> Target {
    Target::Request(ip("a.yml"))
}

pub(crate) fn apply(
    cx: &mut TestAppContext,
    ws: &Entity<Workspace>,
    root: &Path,
    command: Command,
) {
    ws.update(cx, |w, cx| w.send(root, command, cx));
    cx.run_until_parked();
}

/// An OAuth 2.0 auth with `secret` typed as its client secret.
pub(crate) fn typed_secret(target: Target, secret: &str) -> Command {
    let mut auth = OAuth2Spec::new(OAuth2Flow::ClientCredentials);
    auth.access_token_url = "http://127.0.0.1:9/token".into();
    auth.client_id = "svc".into();
    auth.client_secret = secret.into();
    let edit = Edit::Auth(AuthSpec::OAuth2(auth));
    Command::Edit { target, edit }
}

/// Replaces the saved client secret of `target`, which then reads as saved.
pub(crate) fn replace_secret(
    cx: &mut TestAppContext,
    ws: &Entity<Workspace>,
    root: &Path,
    target: &Target,
) {
    apply(cx, ws, root, typed_secret(target.clone(), OLD));
    apply(cx, ws, root, Command::Save(target.clone()));
    apply(cx, ws, root, typed_secret(target.clone(), NEW));
    let s = ws_snap(cx, ws, root);
    assert!(s.secrets_unsaved.contains(target), "only held");
}

/// Sends an edit of `rel` that is held back, since its file changed on disk first.
pub(crate) fn hold_back(cx: &mut TestAppContext, ws: &Entity<Workspace>, root: &Path, rel: &str) {
    let file = root.join(rel);
    fs::write(&file, request("a", "http://x/disk")).expect("writes");
    ws.update(cx, |w, cx| {
        w.send(root, Command::Reload(vec![file]), cx);
        w.send(root, edit_url(rel, "http://x/mine"), cx);
    });
    cx.run_until_parked();
    let s = ws_snap(cx, ws, root);
    assert!(s.stale.contains_key(&Target::Request(ip(rel))), "held");
}

fn unsaved(cx: &mut TestAppContext, ws: &Entity<Workspace>, root: &Path) -> Vec<Target> {
    let found = ws.read_with(cx, |w, cx| w.unsaved(Some(root), cx));
    found.into_iter().flat_map(|u| u.targets).collect()
}

fn unsaved_files(cx: &mut TestAppContext, ws: &Entity<Workspace>, root: &Path) -> bool {
    ws.read_with(cx, |w, cx| w.has_unsaved_files(root, cx))
}

#[gpui_kit::test]
fn a_replaced_secret_counts_though_its_file_reads_as_saved(cx: &mut TestAppContext) {
    let col = two_requests();
    let (_state, ws, root) = open_dir(cx, &col);
    replace_secret(cx, &ws, &root, &a());
    let s = ws_snap(cx, &ws, &root);
    assert!(!s.content.requests[&ip("a.yml")].dirty);
    assert_eq!(s.unsaved_targets(), [a()]);
    assert_eq!(s.waiting(&a()), Some(Waiting::Secret));
    assert_eq!(unsaved(cx, &ws, &root), [a()]);
    assert!(!unsaved_files(cx, &ws, &root), "no file has unsaved edits");
    apply(cx, &ws, &root, Command::Save(a()));
    assert_eq!(unsaved(cx, &ws, &root), []);
}

#[gpui_kit::test]
fn held_back_edits_count_until_they_are_answered(cx: &mut TestAppContext) {
    let col = two_requests();
    let (_state, ws, root) = open_dir(cx, &col);
    hold_back(cx, &ws, &root, "a.yml");
    let s = ws_snap(cx, &ws, &root);
    assert_eq!(s.waiting(&a()), Some(Waiting::Held));
    assert!(s.is_unsaved(&a()) && !s.is_unsaved(&Target::Request(ip("b.yml"))));
    assert_eq!(unsaved(cx, &ws, &root), [a()]);
    assert!(!unsaved_files(cx, &ws, &root));
    apply(cx, &ws, &root, edit_url("a.yml", "http://x/newer"));
    assert_eq!(ws_snap(cx, &ws, &root).waiting(&a()), Some(Waiting::Edits));
    assert_eq!(unsaved(cx, &ws, &root), [a()], "named once");
    assert!(unsaved_files(cx, &ws, &root));
    apply(cx, &ws, &root, Command::Save(a()));
    assert_eq!(
        unsaved(cx, &ws, &root),
        [a()],
        "a save does not answer them"
    );
    apply(cx, &ws, &root, Command::DiscardStale(a()));
    assert_eq!(unsaved(cx, &ws, &root), []);
}

// Nobody could apply or discard these, so they must not refuse a switch or a pull for good.
#[gpui_kit::test]
fn edits_held_for_a_file_that_is_gone_are_listed_apart(cx: &mut TestAppContext) {
    let col = two_requests();
    let (_state, ws, root) = open_dir(cx, &col);
    hold_back(cx, &ws, &root, "a.yml");
    fs::remove_file(root.join("a.yml")).expect("removes");
    apply(cx, &ws, &root, Command::ReloadAll);
    let s = ws_snap(cx, &ws, &root);
    assert!(!s.content.requests.contains_key(&ip("a.yml")));
    assert_eq!(s.unsaved_targets(), []);
    assert_eq!(s.held_for_gone(), [a()]);
    assert_eq!(unsaved(cx, &ws, &root), []);
    // A file that no longer loads is the same case, and its edits return with it.
    fs::write(root.join("a.yml"), "info: [").expect("writes");
    apply(cx, &ws, &root, Command::ReloadAll);
    assert_eq!(ws_snap(cx, &ws, &root).held_for_gone(), [a()]);
    fs::write(root.join("a.yml"), request("a", "http://x/back")).expect("writes");
    apply(cx, &ws, &root, Command::ReloadAll);
    let s = ws_snap(cx, &ws, &root);
    assert_eq!(s.held_for_gone(), []);
    assert_eq!(s.waiting(&a()), Some(Waiting::Held));
}

// The draft store keeps a draft's text, never a secret typed in it.
#[gpui_kit::test]
fn a_kept_draft_counts_once_it_holds_a_secret(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let (draft, _key) = new_draft_at(cx, &s, ItemPath::root());
    let target = Target::Request(ip(&draft));
    apply(cx, &s.ws, &s.root, edit_url(&draft, "http://x/typed"));
    wait_save(cx);
    assert_eq!(unsaved(cx, &s.ws, &s.root), [], "a kept draft is safe");
    let kept = |cx: &mut TestAppContext| s.ws.read_with(cx, |w, cx| w.kept_drafts(None, cx).len());
    assert_eq!(kept(cx), 1);
    apply(cx, &s.ws, &s.root, typed_secret(target.clone(), NEW));
    wait_save(cx);
    assert_eq!(unsaved(cx, &s.ws, &s.root), [target]);
    assert_eq!(kept(cx), 0, "not promised to come back whole");
}

#[gpui_kit::test]
fn autosave_stores_a_replaced_secret(cx: &mut TestAppContext) {
    let col = two_requests();
    let (_state, ws, root) = open_dir(cx, &col);
    let shared = ws.clone();
    let saver = cx.new(|cx| Autosave::new(shared, None, cx));
    replace_secret(cx, &ws, &root, &a());
    saver.update(cx, |s, cx| s.set_enabled(true, cx));
    cx.executor().advance_clock(AUTOSAVE_DELAY * 2);
    cx.run_until_parked();
    let env = fs::read_to_string(root.join(".env")).expect("reads");
    assert!(env.contains(NEW) && !env.contains(OLD));
}

// A locked keychain would prompt, and `.env` would warn, after every burst of typing elsewhere.
#[gpui_kit::test]
fn autosave_tries_a_refused_secret_once_per_edit_of_its_request(cx: &mut TestAppContext) {
    let col = two_requests();
    let (_state, ws, root) = open_dir(cx, &col);
    let shared = ws.clone();
    let saver = cx.new(|cx| Autosave::new(shared, None, cx));
    replace_secret(cx, &ws, &root, &a());
    let pass = |cx: &mut TestAppContext| {
        cx.executor().advance_clock(AUTOSAVE_DELAY * 2);
        cx.run_until_parked();
        fs::read_to_string(root.join(".env")).expect("reads")
    };
    // A folder at the temporary file's name refuses the write.
    let block = root.join("..env.apinata-tmp");
    fs::create_dir(&block).expect("creates");
    saver.update(cx, |s, cx| s.set_enabled(true, cx));
    assert!(pass(cx).contains(OLD));
    fs::remove_dir(&block).expect("removes");
    apply(cx, &ws, &root, edit_url("b.yml", "http://x/other"));
    assert!(pass(cx).contains(OLD), "not tried again for another file");
    let b = fs::read_to_string(root.join("b.yml")).expect("reads");
    assert!(b.contains("http://x/other"));
    apply(cx, &ws, &root, typed_secret(a(), "newer-s3cret"));
    assert!(pass(cx).contains("newer-s3cret"));
}

/// A keychain that counts how often it is asked to store, and refuses.
#[derive(Default)]
struct Locked(AtomicUsize);

impl SecretStore for Locked {
    fn get(&self, _: &SecretKey) -> Result<Option<String>, SecretError> {
        Ok(None)
    }
    fn set(&self, _: &SecretKey, _: &str) -> Result<(), SecretError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(SecretError::Unavailable {
            message: "locked".into(),
        })
    }
    fn delete(&self, _: &SecretKey) -> Result<(), SecretError> {
        Ok(())
    }
}

#[gpui_kit::test]
fn autosave_asks_a_locked_keychain_once(cx: &mut TestAppContext) {
    let col = two_requests();
    fs::create_dir_all(col.path().join("environments")).expect("creates");
    fs::write(col.path().join("environments/dev.yml"), "name: dev\n").expect("writes");
    let store = Arc::new(Locked::default());
    let (_state, ws, root) = open_dir_with(cx, &col, store.clone());
    let shared = ws.clone();
    let saver = cx.new(|cx| Autosave::new(shared, None, cx));
    saver.update(cx, |s, cx| s.set_enabled(true, cx));
    let select = Command::SelectEnvironment(Some("dev".into()));
    apply(cx, &ws, &root, select);
    let bearer = |token: &str| AuthSpec::Bearer {
        token: token.into(),
    };
    let moved = Edit::MoveToSecret {
        slotted: Box::new(bearer(MOVE_SLOT)),
        pinned: None,
    };
    for edit in [Edit::Auth(bearer(NEW)), moved] {
        apply(cx, &ws, &root, Command::Edit { target: a(), edit });
    }
    for url in ["http://x/1", "http://x/2", "http://x/3"] {
        cx.executor().advance_clock(AUTOSAVE_DELAY * 2);
        cx.run_until_parked();
        assert_eq!(store.0.load(Ordering::SeqCst), 1, "before {url}");
        assert_eq!(unsaved(cx, &ws, &root), [a()], "it still waits");
        apply(cx, &ws, &root, edit_url("b.yml", url));
    }
}

// The keychain can take seconds to answer, and a second save would ask it once more.
#[gpui_kit::test]
fn autosave_does_not_repeat_a_save_that_has_no_answer_yet(cx: &mut TestAppContext) {
    let col = two_requests();
    let (_state, ws, root) = open_dir(cx, &col);
    let stall = Arc::new(AtomicBool::new(false));
    let faults = Faults {
        stall: Some(stall.clone()),
        ..Default::default()
    };
    ws.update(cx, |w, cx| {
        w.close(&root, cx);
        w.set_open_faults(faults);
        w.open(root.clone(), cx);
    });
    cx.run_until_parked();
    let shared = ws.clone();
    let saver = cx.new(|cx| Autosave::new(shared, None, cx));
    saver.update(cx, |s, cx| s.set_enabled(true, cx));
    apply(cx, &ws, &root, edit_url("a.yml", "http://x/typed"));
    // From here on the actor answers nothing, as while the keychain asks.
    stall.store(true, Ordering::SeqCst);
    let sent = |cx: &mut TestAppContext| {
        cx.executor().advance_clock(AUTOSAVE_DELAY * 2);
        cx.run_until_parked();
        let found = ws.read_with(cx, |w, cx| w.unsaved(Some(&root), cx));
        found.iter().map(|u| u.pending).sum::<u64>()
    };
    assert_eq!(sent(cx), 1, "the save");
    apply(cx, &ws, &root, edit_url("b.yml", "http://x/other"));
    assert_eq!(sent(cx), 2, "the edit of b.yml and no second save");
    apply(cx, &ws, &root, edit_url("a.yml", "http://x/newer"));
    assert_eq!(sent(cx), 4, "the edit of a.yml and a save for it");
}

// The second paste changes nothing in the file, but its token is held again.
#[gpui_kit::test]
fn autosave_stores_the_secret_of_a_command_pasted_twice(cx: &mut TestAppContext) {
    let col = two_requests();
    fs::create_dir_all(col.path().join("environments")).expect("creates");
    fs::write(col.path().join("environments/dev.yml"), "name: dev\n").expect("writes");
    let (_state, ws, root) = open_dir(cx, &col);
    let shared = ws.clone();
    let saver = cx.new(|cx| Autosave::new(shared, None, cx));
    saver.update(cx, |s, cx| s.set_enabled(true, cx));
    let select = Command::SelectEnvironment(Some("dev".into()));
    apply(cx, &ws, &root, select);
    let curl = format!("curl https://x.test/u -H 'Authorization: Bearer {NEW}'");
    for paste in 1..=2 {
        let request = parse_request(Some(RequestFormat::Curl), &curl)
            .expect("parses")
            .request;
        let item = ip("a.yml");
        apply(cx, &ws, &root, Command::ApplyImport { item, request });
        let (item, reply) = (ip("a.yml"), async_channel::bounded(1).0);
        apply(cx, &ws, &root, Command::HoldImportSecrets { item, reply });
        assert_eq!(unsaved(cx, &ws, &root), [a()], "paste {paste}");
        cx.executor().advance_clock(AUTOSAVE_DELAY * 2);
        cx.run_until_parked();
        assert_eq!(unsaved(cx, &ws, &root), [], "paste {paste}");
    }
}

fn waiting(ws: &Workspace, root: &Path, cx: &gpui_kit::App) -> Option<(Waiting, Target)> {
    let (why, target, _) = ws.waiting(root, cx)?;
    Some((why, target))
}

// Requests are listed first, so the changed collection has to be looked for.
#[gpui_kit::test]
fn a_changed_document_is_named_before_held_back_edits(cx: &mut TestAppContext) {
    let col = two_requests();
    let (_state, ws, root) = open_dir(cx, &col);
    hold_back(cx, &ws, &root, "a.yml");
    let found = ws.read_with(cx, |w, cx| waiting(w, &root, cx));
    assert_eq!(found, Some((Waiting::Held, a())));
    let edit = Edit::Docs("mine".into());
    let target = Target::Collection;
    apply(cx, &ws, &root, Command::Edit { target, edit });
    assert_eq!(unsaved(cx, &ws, &root), [a(), Target::Collection]);
    let found = ws.read_with(cx, |w, cx| waiting(w, &root, cx));
    assert_eq!(found, Some((Waiting::Edits, Target::Collection)));
}

#[gpui_kit::test]
fn a_command_not_applied_yet_counts_before_held_back_edits(cx: &mut TestAppContext) {
    let col = two_requests();
    let (_state, ws, root) = open_dir(cx, &col);
    hold_back(cx, &ws, &root, "a.yml");
    let found = ws.update(cx, |w, cx| {
        w.send(&root, edit_url("b.yml", "http://x/typed"), cx);
        waiting(w, &root, cx)
    });
    assert_eq!(found, Some((Waiting::Edits, Target::Collection)));
}

#[gpui_kit::test]
fn a_collection_with_a_blank_name_is_named_by_its_folder(cx: &mut TestAppContext) {
    let blank = "opencollection: 1.0.0\ninfo:\n  name: \" \"\n";
    let col = write_tree(&[("opencollection.yml", blank)]);
    let (_state, ws, root) = open_dir(cx, &col);
    replace_secret(cx, &ws, &root, &Target::Collection);
    let (why, _, name) = ws
        .read_with(cx, |w, cx| w.waiting(&root, cx))
        .expect("waits");
    assert_eq!(why, Waiting::Secret);
    let folder = root.file_name().expect("a folder").to_string_lossy();
    assert_eq!(name, folder);
}
