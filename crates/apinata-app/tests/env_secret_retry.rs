//! An environment secret the keychain refused stays with its request until it is stored.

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
fn a_refused_secret_the_request_drops_is_let_go_by_the_next_save(cx: &mut TestAppContext) {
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
