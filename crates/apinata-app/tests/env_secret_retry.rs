//! An environment secret the keychain refused stays with its request until it is stored.

use crate::actor_case_names::ignores_case;
use crate::env_orphans::Listing;
use crate::support;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use apinata_app::command::{
    Command, Edit, EnvOp, MOVE_SLOT, NoticeKind, SecretRef, Target, TreeOp,
};
use apinata_app::model::CollectionModel;
use apinata_core::{AuthSpec, Collection, ItemPath, SecretStore};
use gpui_kit::{Entity, TestAppContext};
use support::*;
use tempfile::TempDir;

const TYPED: &str = "typed-s3cret";
const NOT_KEPT: &str = "The secret x_token was not kept in the dev environment; save again to \
     retry, or enter its value there and discard the changes here";

fn target() -> Target {
    Target::Request(ip("x.yml"))
}

fn run(cx: &mut TestAppContext, model: &Entity<CollectionModel>, command: Command) {
    send(cx, model, command);
    cx.run_until_parked();
}

fn bearer(token: &str) -> AuthSpec {
    AuthSpec::Bearer {
        token: token.into(),
    }
}

/// Every file under `dir`, at any depth, whose bytes hold `text`.
pub(crate) fn files_with(dir: &Path, text: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).expect("lists") {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            found.extend(files_with(&path, text));
        } else {
            let bytes = fs::read(&path).expect("reads");
            if bytes.windows(text.len()).any(|w| w == text.as_bytes()) {
                found.push(path);
            }
        }
    }
    found
}

fn with_dev() -> TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("x.yml", &request("x", "http://127.0.0.1:9/")),
        ("environments/dev.yml", "name: dev\n"),
    ])
}

/// The commands that type a token into `target` and move it to a secret of `dev`.
fn move_token(target: Target) -> [Command; 3] {
    let moved = Edit::MoveToSecret {
        slotted: Box::new(bearer(MOVE_SLOT)),
        pinned: None,
    };
    let typed = Edit::Auth(bearer(TYPED));
    [
        Command::SelectEnvironment(Some("dev".into())),
        Command::Edit {
            target: target.clone(),
            edit: typed,
        },
        Command::Edit {
            target,
            edit: moved,
        },
    ]
}

fn undo_move(target: Target, name: &str) -> Command {
    Command::Edit {
        target,
        edit: Edit::ReturnFromSecret {
            auth: Box::new(bearer(TYPED)),
            reference: SecretRef::Environment {
                env: "dev".into(),
                name: name.into(),
            },
        },
    }
}

/// `x.yml` with a moved token, saved while the store is locked.
fn refused(cx: &mut TestAppContext) -> (TempDir, Arc<Listing>, Entity<CollectionModel>) {
    let dir = with_dev();
    let store = Arc::new(Listing::default());
    let model = open_with(cx, &dir, store.clone());
    for command in move_token(target()) {
        run(cx, &model, command);
    }
    notices(cx, &model);
    store.fail_set.store(true, Ordering::SeqCst);
    run(cx, &model, Command::Save(target()));
    (dir, store, model)
}

fn stored(dir: &TempDir, store: &Listing) -> Option<String> {
    let c = Collection::open(dir.path()).expect("opens");
    store.get(&c.secret_key("dev", "x_token")).expect("reads")
}

// Compared here, so that a failing test never prints the value.
fn holds_typed(value: Option<String>) -> bool {
    value.as_deref() == Some(TYPED)
}

fn unsaved(cx: &mut TestAppContext, model: &Entity<CollectionModel>) -> bool {
    snap(cx, model).secrets_unsaved.contains(&target())
}

#[gpui_kit::test]
fn a_refused_secret_is_stored_by_the_next_save(cx: &mut TestAppContext) {
    let (dir, store, model) = refused(cx);
    assert_eq!(
        notices(cx, &model),
        [NoticeKind::Warnings(vec![NOT_KEPT.into()])]
    );
    assert!(stored(&dir, &store).is_none(), "nothing is stored");
    assert!(!snap(cx, &model).content.requests[&ip("x.yml")].dirty);
    assert!(unsaved(cx, &model), "the file is saved, the secret is not");
    store.fail_set.store(false, Ordering::SeqCst);
    run(cx, &model, Command::Save(target()));
    assert!(holds_typed(stored(&dir, &store)), "the store has the token");
    assert!(!unsaved(cx, &model));
    let told = notices(cx, &model);
    assert!(told.is_empty(), "{told:?}");
    assert_eq!(files_with(dir.path(), TYPED), [""; 0].map(PathBuf::from));
}

// Undo after the refused save would put the token back into the draft, and the next save would
// write it to the request's file.
#[gpui_kit::test]
fn undo_after_a_refused_save_writes_the_token_nowhere(cx: &mut TestAppContext) {
    let mut leaks = Vec::new();
    for new in [false, true] {
        let col = with_dev();
        let store = Arc::new(Listing::default());
        let s = started_with_store(cx, &col, store.clone());
        let draft = new.then(|| ip(&new_draft_at(cx, &s, ItemPath::root()).0));
        let from = draft.clone().map_or(target(), Target::Request);
        let (to, name) = match new {
            true => (Target::Request(ip("new.yml")), "untitled_request_token"),
            false => (target(), "x_token"),
        };
        let send = |cx: &mut TestAppContext, command: Command| {
            s.ws.update(cx, |w, cx| w.send(&s.root, command, cx));
            cx.run_until_parked();
        };
        for command in move_token(from) {
            send(cx, command);
        }
        store.fail_set.store(true, Ordering::SeqCst);
        send(
            cx,
            match draft {
                Some(draft) => Command::Tree(TreeOp::SaveDraft {
                    draft,
                    parent: ItemPath::root(),
                    name: "new".into(),
                }),
                None => Command::Save(to.clone()),
            },
        );
        let held = ws_snap(cx, &s.ws, &s.root).secrets_unsaved.contains(&to);
        assert!(held, "the value waits for the next save; new: {new}");
        send(cx, undo_move(to.clone(), name));
        send(cx, Command::Save(to));
        wait_save(cx);
        for dir in [col.path(), s.files.path()] {
            leaks.extend(files_with(dir, TYPED).into_iter().map(|file| (new, file)));
        }
    }
    assert!(leaks.is_empty(), "(new, file): {leaks:?}");
}

#[gpui_kit::test]
fn a_renamed_environment_takes_the_held_secret_along(cx: &mut TestAppContext) {
    let (dir, store, model) = refused(cx);
    store.fail_set.store(false, Ordering::SeqCst);
    let rename = EnvOp::Rename {
        from: "dev".into(),
        to: "stage".into(),
    };
    run(cx, &model, Command::Env(rename));
    notices(cx, &model);
    run(cx, &model, Command::Save(target()));
    let c = Collection::open(dir.path()).expect("opens");
    let kept = store.get(&c.secret_key("stage", "x_token"));
    assert!(holds_typed(kept.expect("reads")), "the store has the token");
    assert!(!unsaved(cx, &model));
}

// The undo step still names the environment as it was when the token moved.
#[gpui_kit::test]
fn a_rename_keeps_the_move_undoable_before_a_save(cx: &mut TestAppContext) {
    let dir = with_dev();
    let model = open_with(cx, &dir, Arc::new(Listing::default()));
    for command in move_token(target()) {
        run(cx, &model, command);
    }
    let rename = EnvOp::Rename {
        from: "dev".into(),
        to: "stage".into(),
    };
    run(cx, &model, Command::Env(rename));
    run(cx, &model, undo_move(target(), "x_token"));
    let s = snap(cx, &model);
    assert!(
        s.content.requests[&ip("x.yml")].auth == bearer(TYPED),
        "the token is back in the draft"
    );
}

#[gpui_kit::test]
fn a_secret_of_an_environment_that_is_gone_says_what_helps(cx: &mut TestAppContext) {
    let (dir, store, model) = refused(cx);
    notices(cx, &model);
    store.fail_set.store(false, Ordering::SeqCst);
    let at = |name: &str| dir.path().join("environments").join(name);
    fs::rename(at("dev.yml"), at("stage.yml")).expect("renames");
    run(cx, &model, Command::ReloadAll);
    notices(cx, &model);
    run(cx, &model, Command::Save(target()));
    let text = "The secret x_token was not kept, because the environment dev is gone. Add dev \
                again and save, or enter the value in another environment and discard the \
                changes here.";
    assert_eq!(
        notices(cx, &model),
        [NoticeKind::Warnings(vec![text.into()])]
    );
    let name = "dev".into();
    run(cx, &model, Command::Env(EnvOp::Create { name }));
    run(cx, &model, Command::Save(target()));
    assert!(holds_typed(stored(&dir, &store)), "the store has the token");
}

#[gpui_kit::test]
fn discarding_the_changes_drops_a_refused_secret(cx: &mut TestAppContext) {
    let (dir, store, model) = refused(cx);
    run(cx, &model, Command::Revert(target()));
    assert!(!unsaved(cx, &model));
    store.fail_set.store(false, Ordering::SeqCst);
    run(cx, &model, Command::Save(target()));
    assert!(stored(&dir, &store).is_none(), "nothing is stored");
}

#[gpui_kit::test]
fn a_refused_secret_the_request_drops_is_not_stored_by_the_next_save(cx: &mut TestAppContext) {
    let (dir, store, model) = refused(cx);
    notices(cx, &model);
    let edit = Edit::Auth(AuthSpec::None);
    run(
        cx,
        &model,
        Command::Edit {
            target: target(),
            edit,
        },
    );
    store.fail_set.store(false, Ordering::SeqCst);
    run(cx, &model, Command::Save(target()));
    assert!(stored(&dir, &store).is_none(), "nothing is stored");
    assert!(!unsaved(cx, &model));
}

/// What the app says once the file that waited for `x_token` is gone.
fn lost(item: &str, why: &str) -> [NoticeKind; 1] {
    let text = format!(
        "The secret x_token was not kept in the dev environment, and the file of \"{item}\" {why}. \
         Enter the value in dev to keep it."
    );
    [NoticeKind::Warnings(vec![text])]
}

// Nobody can save or discard a request that has no row, so it must not count as unsaved. The
// value stays, in case the file comes back.
#[gpui_kit::test]
fn a_refused_secret_of_a_request_whose_file_goes_is_told_once_and_waits(cx: &mut TestAppContext) {
    let (dir, store, model) = refused(cx);
    notices(cx, &model);
    let file = dir.path().join("x.yml");
    let saved = fs::read(&file).expect("reads");
    for (broken, why) in [(false, "is gone"), (true, "no longer loads")] {
        match broken {
            true => fs::write(&file, "info: [\n").expect("writes"),
            false => fs::remove_file(&file).expect("rm"),
        }
        run(cx, &model, Command::ReloadAll);
        assert!(!unsaved(cx, &model), "nothing to act on; {why}");
        assert_eq!(notices(cx, &model), lost("x", why));
        run(cx, &model, Command::ReloadAll);
        assert_eq!(notices(cx, &model), [], "told once; {why}");
        fs::write(&file, &saved).expect("writes");
        run(cx, &model, Command::ReloadAll);
        assert!(unsaved(cx, &model), "it counts again; {why}");
    }
    store.fail_set.store(false, Ordering::SeqCst);
    run(cx, &model, Command::Save(target()));
    assert!(holds_typed(stored(&dir, &store)), "the store has the token");
}

#[gpui_kit::test]
fn a_refused_secret_of_a_folder_whose_file_goes_is_told(cx: &mut TestAppContext) {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("x/folder.yml", &folder("x")),
        ("environments/dev.yml", "name: dev\n"),
    ]);
    let store = Arc::new(Listing::default());
    let model = open_with(cx, &dir, store.clone());
    let target = Target::Folder(ip("x"));
    for command in move_token(target.clone()) {
        run(cx, &model, command);
    }
    store.fail_set.store(true, Ordering::SeqCst);
    run(cx, &model, Command::Save(target.clone()));
    assert!(snap(cx, &model).secrets_unsaved.contains(&target));
    notices(cx, &model);
    fs::remove_file(dir.path().join("x/folder.yml")).expect("rm");
    run(cx, &model, Command::ReloadAll);
    assert!(!snap(cx, &model).secrets_unsaved.contains(&target));
    assert_eq!(notices(cx, &model), lost("x", "is gone"));
}

/// Renames the folder `f` to `F` and leaves `f` a way to it, as a disk that ignores case does.
fn respell_f(dir: &TempDir) {
    let (old, new) = (dir.path().join("f"), dir.path().join("F"));
    let aside = dir.path().join("aside");
    fs::rename(&old, &aside).expect("set aside");
    fs::rename(&aside, &new).expect("respelled");
    #[cfg(unix)]
    if !old.exists() {
        std::os::unix::fs::symlink("F", &old).expect("links");
    }
}

/// A collection with `f/x.yml`, whose token was moved to a secret of `dev`.
fn moved_in_f(cx: &mut TestAppContext) -> (TempDir, Arc<Listing>, Entity<CollectionModel>) {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", &folder("f")),
        ("f/x.yml", &request("x", "http://127.0.0.1:9/")),
        ("environments/dev.yml", "name: dev\n"),
    ]);
    let store = Arc::new(Listing::default());
    let model = open_with(cx, &dir, store.clone());
    for command in move_token(Target::Request(ip("f/x.yml"))) {
        run(cx, &model, command);
    }
    store.fail_set.store(true, Ordering::SeqCst);
    (dir, store, model)
}

#[gpui_kit::test]
fn what_a_kept_request_holds_goes_to_the_row_that_replaces_it(cx: &mut TestAppContext) {
    let (dir, store, model) = moved_in_f(cx);
    // Only such a disk drops the old row when the write went to the new name.
    if !ignores_case(&dir) {
        return;
    }
    let (old, new) = (
        Target::Request(ip("f/x.yml")),
        Target::Request(ip("F/x.yml")),
    );
    respell_f(&dir);
    // Typed before the app could show the reload, so the URL is held back.
    send(cx, &model, Command::ReloadAll);
    run(cx, &model, edit_url("f/x.yml", "http://127.0.0.1:9/held"));
    assert!(snap(cx, &model).stale.contains_key(&old));
    notices(cx, &model);

    run(cx, &model, Command::Overwrite(old.clone()));
    let s = snap(cx, &model);
    assert!(!s.content.requests.contains_key(&ip("f/x.yml")));
    assert!(s.secrets_unsaved.contains(&new) && !s.secrets_unsaved.contains(&old));
    assert!(s.stale.contains_key(&new) && !s.stale.contains_key(&old));
    let waiting = "\"x\" was saved, but edits held back when its file changed on disk are still \
                   waiting. Choose Apply mine or Discard.";
    let told = [NOT_KEPT, waiting].map(|text| NoticeKind::Warnings(vec![text.into()]));
    assert_eq!(notices(cx, &model), told);

    store.fail_set.store(false, Ordering::SeqCst);
    run(cx, &model, Command::Save(new.clone()));
    assert!(holds_typed(stored(&dir, &store)), "the store has the token");
    assert!(!snap(cx, &model).secrets_unsaved.contains(&new));
}

#[gpui_kit::test]
fn a_refused_secret_follows_a_saved_request_to_its_new_spelling(cx: &mut TestAppContext) {
    let (dir, _store, model) = moved_in_f(cx);
    run(cx, &model, Command::Save(Target::Request(ip("f/x.yml"))));
    notices(cx, &model);
    respell_f(&dir);
    // Typed before the app could show the reload, so the URL is held back.
    send(cx, &model, Command::ReloadAll);
    let edit = edit_url("f/x.yml", "http://127.0.0.1:9/held");
    run(cx, &model, edit);
    let held = snap(cx, &model).secrets_unsaved.clone();
    assert!(held.contains(&Target::Request(ip("F/x.yml"))) && held.len() == 1);
    let (old, new) = (
        Target::Request(ip("f/x.yml")),
        Target::Request(ip("F/x.yml")),
    );
    assert_eq!(notices(cx, &model), [NoticeKind::Stale(old.clone())]);
    run(cx, &model, Command::ReloadAll);
    let stale = snap(cx, &model).stale.clone();
    assert!(stale.contains_key(&new) && !stale.contains_key(&old));
    assert_eq!(notices(cx, &model), [], "its file is not gone");
    // A save already tried to store it, which the new row must still know.
    run(
        cx,
        &model,
        undo_move(Target::Request(ip("F/x.yml")), "x_token"),
    );
    assert_eq!(files_with(dir.path(), TYPED), [""; 0].map(PathBuf::from));
    let auth = &snap(cx, &model).content.requests[&ip("F/x.yml")].auth;
    assert!(*auth == bearer("{{x_token}}"), "undo keeps the reference");
}

#[gpui_kit::test]
fn undo_after_a_refused_save_says_what_was_saved(cx: &mut TestAppContext) {
    let (_dir, store, model) = refused(cx);
    notices(cx, &model);
    for (undo, text) in [
        (
            true,
            "The request was saved with the reference already, so undo keeps it",
        ),
        (false, "The secret was saved already, so undo keeps it"),
    ] {
        if !undo {
            store.fail_set.store(false, Ordering::SeqCst);
            run(cx, &model, Command::Save(target()));
        }
        run(cx, &model, undo_move(target(), "x_token"));
        let told = notices(cx, &model);
        let [NoticeKind::Failed { message, .. }] = told.as_slice() else {
            panic!("one refusal, stored: {}", !undo)
        };
        assert_eq!(message, text);
    }
}

// Whether the file still refers to the secret can't be told, so the value must not be let go.
#[gpui_kit::test]
fn a_save_whose_file_cannot_be_read_back_keeps_the_secret(cx: &mut TestAppContext) {
    let (dir, store, model) = refused(cx);
    let file = dir.path().join("x.yml");
    let saved = fs::read(&file).expect("reads");
    fs::write(&file, b"\xff").expect("writes");
    run(cx, &model, Command::Save(target()));
    fs::write(&file, &saved).expect("writes");
    run(cx, &model, Command::ReloadAll);
    assert!(unsaved(cx, &model), "still held");
    store.fail_set.store(false, Ordering::SeqCst);
    run(cx, &model, Command::Save(target()));
    assert!(holds_typed(stored(&dir, &store)), "the store has the token");
}

// Placing a capture reads the disk again, so no reload is left to find the file gone.
#[gpui_kit::test]
fn a_file_another_command_finds_gone_is_told_too(cx: &mut TestAppContext) {
    let (dir, _store, model) = refused(cx);
    notices(cx, &model);
    fs::remove_file(dir.path().join("x.yml")).expect("rm");
    assert!(crate::capture_import::import(cx, &model, &[]).is_ok());
    assert!(!unsaved(cx, &model));
    assert_eq!(notices(cx, &model), lost("x", "is gone"));
    run(cx, &model, Command::ReloadAll);
    assert_eq!(notices(cx, &model), [], "told once");
}

#[gpui_kit::test]
fn a_new_spelling_another_command_finds_takes_the_secret_along(cx: &mut TestAppContext) {
    let (dir, _store, model) = moved_in_f(cx);
    run(cx, &model, Command::Save(Target::Request(ip("f/x.yml"))));
    notices(cx, &model);
    respell_f(&dir);
    assert!(crate::capture_import::import(cx, &model, &[]).is_ok());
    let held = snap(cx, &model).secrets_unsaved.clone();
    assert!(held.contains(&Target::Request(ip("F/x.yml"))) && held.len() == 1);
    assert_eq!(notices(cx, &model), []);
}

fn set_auth(cx: &mut TestAppContext, model: &Entity<CollectionModel>, auth: AuthSpec) {
    let edit = Edit::Auth(auth);
    run(
        cx,
        model,
        Command::Edit {
            target: target(),
            edit,
        },
    );
}

/// `x.yml` saved without auth after its token moved to `dev`, which the store never saw.
fn left_out(cx: &mut TestAppContext) -> (TempDir, Arc<Listing>, Entity<CollectionModel>) {
    let dir = with_dev();
    let store = Arc::new(Listing::default());
    let model = open_with(cx, &dir, store.clone());
    for command in move_token(target()) {
        run(cx, &model, command);
    }
    set_auth(cx, &model, AuthSpec::None);
    assert!(!unsaved(cx, &model), "a save would not store it");
    notices(cx, &model);
    run(cx, &model, Command::Save(target()));
    (dir, store, model)
}

// The text of the one refusal among the notices.
fn refusal(cx: &mut TestAppContext, model: &Entity<CollectionModel>) -> String {
    let told = notices(cx, model);
    let [NoticeKind::Failed { message, .. }] = told.as_slice() else {
        panic!("one refusal, not {}", told.len())
    };
    message.clone()
}

#[gpui_kit::test]
fn an_environment_secret_nothing_refers_to_is_told_once_and_kept(cx: &mut TestAppContext) {
    let (dir, store, model) = left_out(cx);
    let text = "The secret x_token was not kept in the dev environment, because nothing in \"x\" \
                refers to it. The app holds it until you refer to it as {{x_token}} and save. \
                Discarding later changes there, or closing the collection, drops it.";
    assert_eq!(
        notices(cx, &model),
        [NoticeKind::Warnings(vec![text.into()])]
    );
    assert!(stored(&dir, &store).is_none(), "nothing is stored");
    assert!(!unsaved(cx, &model));
    run(cx, &model, edit_url("x.yml", "http://127.0.0.1:9/2"));
    run(cx, &model, Command::Save(target()));
    assert_eq!(notices(cx, &model), [], "told once");
    set_auth(cx, &model, bearer("{{x_token}}"));
    assert!(unsaved(cx, &model), "the next save stores it");
    run(cx, &model, Command::Save(target()));
    assert!(holds_typed(stored(&dir, &store)), "the store has the token");
    assert_eq!(files_with(dir.path(), TYPED), [""; 0].map(PathBuf::from));
}

// The file never held the reference and the store was never asked, so this is as before a save.
#[gpui_kit::test]
fn undo_after_a_save_left_the_secret_out_gives_the_text_back(cx: &mut TestAppContext) {
    let (_dir, _store, model) = left_out(cx);
    notices(cx, &model);
    set_auth(cx, &model, bearer("{{x_token}}"));
    run(cx, &model, undo_move(target(), "x_token"));
    assert!(notices(cx, &model).is_empty(), "undo is not refused");
    let auth = &snap(cx, &model).content.requests[&ip("x.yml")].auth;
    assert!(*auth == bearer(TYPED), "the token is back in the draft");
}

#[gpui_kit::test]
fn undo_after_a_refused_secret_was_left_out_does_not_call_it_saved(cx: &mut TestAppContext) {
    let (dir, _store, model) = refused(cx);
    set_auth(cx, &model, AuthSpec::None);
    run(cx, &model, Command::Save(target()));
    set_auth(cx, &model, bearer("{{x_token}}"));
    notices(cx, &model);
    run(cx, &model, undo_move(target(), "x_token"));
    assert_eq!(
        refusal(cx, &model),
        "The request was saved with the reference already, so undo keeps it"
    );
    run(cx, &model, Command::Save(target()));
    assert_eq!(files_with(dir.path(), TYPED), [""; 0].map(PathBuf::from));
}

#[gpui_kit::test]
fn undo_after_the_secret_was_discarded_does_not_call_it_saved(cx: &mut TestAppContext) {
    let dir = with_dev();
    let model = open_with(cx, &dir, Arc::new(Listing::default()));
    for command in move_token(target()) {
        run(cx, &model, command);
    }
    run(cx, &model, Command::Revert(target()));
    notices(cx, &model);
    run(cx, &model, undo_move(target(), "x_token"));
    assert_eq!(
        refusal(cx, &model),
        "The app no longer holds the secret, so undo can't bring it back"
    );
}

#[gpui_kit::test]
fn a_refused_secret_of_a_request_that_became_another_kind_is_told(cx: &mut TestAppContext) {
    let (dir, _store, model) = refused(cx);
    notices(cx, &model);
    let file = dir.path().join("x.yml");
    let saved = fs::read_to_string(&file).expect("reads");
    let other = saved.replacen("type: http", "type: soap", 1);
    assert_ne!(saved, other);
    fs::write(&file, other).expect("writes");
    run(cx, &model, Command::ReloadAll);
    assert!(!snap(cx, &model).content.requests.contains_key(&ip("x.yml")));
    assert!(!unsaved(cx, &model), "nothing to act on");
    let why = "is no longer a request the app can open";
    assert_eq!(notices(cx, &model), lost("x", why));
    fs::write(&file, &saved).expect("writes");
    run(cx, &model, Command::ReloadAll);
    assert!(unsaved(cx, &model), "it counts again");
}
