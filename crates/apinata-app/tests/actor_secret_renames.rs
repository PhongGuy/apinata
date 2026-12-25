//! The actor finds pulled secret renames, moves them in order, and finishes re-entered values.

use crate::git_support::Sandbox;
use crate::support::caseless_store::CaselessStore;
use crate::support::*;
use apinata_app::command::{Command, Edit, EnvOp, Target};
use apinata_app::model::CollectionModel;
use apinata_core::{
    Collection, EnvVariable, MemoryStore, PullRange, SecretError, SecretKey, SecretName,
    SecretRenames, SecretStore,
};
use gpui_kit::{Entity, TestAppContext};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const DEV: &str =
    "name: dev\nvariables:\n  - name: a\n    secret: true\n  - name: b\n    secret: true\n";
const STAGING: &str =
    "name: staging\nvariables:\n  - name: a\n    secret: true\n  - name: b\n    secret: true\n";

/// A store that answers `Unavailable` to every `set` once `locked` is on.
#[derive(Default)]
struct Lockable {
    inner: MemoryStore,
    locked: AtomicBool,
}

impl SecretStore for Lockable {
    fn get(&self, key: &SecretKey) -> Result<Option<String>, SecretError> {
        self.inner.get(key)
    }
    fn set(&self, key: &SecretKey, value: &str) -> Result<(), SecretError> {
        if self.locked.load(Ordering::SeqCst) {
            return Err(SecretError::Unavailable {
                message: "locked".into(),
            });
        }
        self.inner.set(key, value)
    }
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        self.inner.delete(key)
    }
    fn list(&self, root: &std::path::Path) -> Result<Vec<SecretKey>, SecretError> {
        self.inner.list(root)
    }
}

/// A committed collection whose second commit renames `dev` to `staging`; the range between.
fn renamed(sb: &Sandbox) -> (tempfile::TempDir, PullRange) {
    let dir = write_tree(&[("opencollection.yml", ROOT), ("environments/dev.yml", DEV)]);
    sb.git(dir.path(), &["init", "-q", "-b", "main"]);
    sb.commit_all(dir.path(), "base");
    let from = sb.git(dir.path(), &["rev-parse", "HEAD"]).trim().to_owned();
    std::fs::remove_file(dir.path().join("environments/dev.yml")).unwrap();
    std::fs::write(dir.path().join("environments/staging.yml"), STAGING).unwrap();
    sb.commit_all(dir.path(), "rename");
    let to = sb.git(dir.path(), &["rev-parse", "HEAD"]).trim().to_owned();
    (dir, PullRange::new(from, to))
}

fn recv<T>(cx: &mut TestAppContext, rx: &async_channel::Receiver<T>) -> T {
    wait_for(cx, "the actor's reply", |_| !rx.is_empty());
    rx.try_recv().unwrap()
}

fn n(env: &str, var: &str) -> SecretName {
    SecretName::new(env, var)
}

#[gpui_kit::test]
fn the_actor_finds_and_moves_pulled_renames(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (dir, range) = renamed(&sb);
    let c = Collection::open(dir.path()).unwrap();
    let store = Arc::new(Lockable::default());
    store.inner.set(&c.secret_key("dev", "a"), "va").unwrap();
    store.inner.set(&c.secret_key("dev", "b"), "vb").unwrap();
    let model = open_with(cx, &dir, store.clone());
    let (reply, rx) = async_channel::bounded(1);
    send(
        cx,
        &model,
        Command::FindSecretRenames {
            range,
            copies: None,
            git: sb.options(),
            reply,
        },
    );
    let found: SecretRenames = recv(cx, &rx).unwrap();
    assert_eq!(found.renames.len(), 2);
    let moves = vec![
        (n("dev", "a"), n("staging", "a")),
        (n("dev", "b"), n("staging", "b")),
    ];
    let (reply, rx) = async_channel::bounded(1);
    send(cx, &model, Command::MoveSecretRenames { moves, reply });
    assert_eq!(recv(cx, &rx), vec![Ok(()), Ok(())]);
    assert_eq!(
        store.get(&c.secret_key("staging", "b")).unwrap().as_deref(),
        Some("vb")
    );
    assert_eq!(store.get(&c.secret_key("dev", "a")).unwrap(), None);
}

#[gpui_kit::test]
fn move_all_stops_at_an_unavailable_store(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (dir, _) = renamed(&sb);
    let c = Collection::open(dir.path()).unwrap();
    let store = Arc::new(Lockable::default());
    // A value no error text could contain by chance, as "va" sits inside "unavailable".
    store
        .inner
        .set(&c.secret_key("dev", "a"), "s3cr3t-a")
        .unwrap();
    store.inner.set(&c.secret_key("dev", "b"), "vb").unwrap();
    store.locked.store(true, Ordering::SeqCst);
    let model = open_with(cx, &dir, store.clone());
    let moves = vec![
        (n("dev", "a"), n("staging", "a")),
        (n("dev", "b"), n("staging", "b")),
    ];
    let (reply, rx) = async_channel::bounded(1);
    send(cx, &model, Command::MoveSecretRenames { moves, reply });
    let results = recv(cx, &rx);
    assert!(results[0].is_err());
    assert!(
        results[1].as_ref().unwrap_err().starts_with("not tried"),
        "{results:?}"
    );
    assert!(
        !format!("{results:?}").contains("s3cr3t-a"),
        "no value in an error"
    );
    assert_eq!(
        store.get(&c.secret_key("dev", "b")).unwrap().as_deref(),
        Some("vb")
    );
}

#[gpui_kit::test]
fn the_actor_finishes_a_reentered_value(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (dir, _) = renamed(&sb);
    let c = Collection::open(dir.path()).unwrap();
    let store = Arc::new(Lockable::default());
    store.inner.set(&c.secret_key("dev", "a"), "va").unwrap();
    store
        .inner
        .set(&c.secret_key("staging", "a"), "typed")
        .unwrap();
    let model = open_with(cx, &dir, store.clone());
    let (reply, rx) = async_channel::bounded(1);
    send(
        cx,
        &model,
        Command::FinishReentered {
            from: n("dev", "a"),
            to: n("staging", "a"),
            reply,
        },
    );
    assert_eq!(recv(cx, &rx), Ok(true));
    assert_eq!(store.get(&c.secret_key("dev", "a")).unwrap(), None);
}

const FRESH: &str = "name: dev\nvariables:\n  - name: fresh\n    secret: true\n";

/// A pull renamed `dev`'s secret `old` to `fresh`. A draft adds the secret `Old`, whose value is
/// stored in the entry of `old`, and saving the file fails.
fn old_in_use(
    cx: &mut TestAppContext,
    store: &Arc<CaselessStore>,
) -> (tempfile::TempDir, Entity<CollectionModel>) {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", FRESH),
    ]);
    let c = Collection::open(dir.path()).unwrap();
    store.set(&c.secret_key("dev", "old"), "left over").unwrap();
    let model = open_with(cx, &dir, store.clone());
    let drafted = ["fresh", "Old"].map(EnvVariable::secret).to_vec();
    let target = Target::Environment("dev".into());
    let edit = Edit::Variables(drafted);
    send(
        cx,
        &model,
        Command::Edit {
            target: target.clone(),
            edit,
        },
    );
    let typed = EnvOp::SetSecretValue {
        env: "dev".into(),
        var: "Old".into(),
        value: "typed".into(),
    };
    send(cx, &model, Command::Env(typed));
    // A disk change the actor has not reloaded makes the save a conflict.
    let changed = format!("{FRESH}color: \"#ff0000\"\n");
    std::fs::write(dir.path().join("environments/dev.yml"), changed).unwrap();
    send(cx, &model, Command::Save(target));
    cx.run_until_parked();
    (dir, model)
}

const OLD_IN_USE: &str = "an unsaved secret uses the value stored for `old` in environment `dev`; \
                          save or discard that change first";

#[gpui_kit::test]
fn finishing_a_reentered_value_waits_while_an_unsaved_secret_uses_the_old_one(
    cx: &mut TestAppContext,
) {
    let store = Arc::new(CaselessStore::new());
    let (dir, model) = old_in_use(cx, &store);
    let c = Collection::open(dir.path()).unwrap();
    store.set(&c.secret_key("dev", "fresh"), "again").unwrap();
    let finish = |cx: &mut TestAppContext| {
        let (reply, rx) = async_channel::bounded(1);
        let (from, to) = (n("dev", "old"), n("dev", "fresh"));
        send(cx, &model, Command::FinishReentered { from, to, reply });
        recv(cx, &rx)
    };
    assert_eq!(finish(cx), Err(OLD_IN_USE.to_owned()));
    let old = c.secret_key("dev", "old");
    assert_eq!(store.get(&old).unwrap().as_deref(), Some("typed"));

    let discard = Command::Revert(Target::Environment("dev".into()));
    send(cx, &model, discard);
    assert_eq!(finish(cx), Ok(true));
    assert_eq!(store.get(&old).unwrap(), None);
}

#[gpui_kit::test]
fn a_move_waits_while_an_unsaved_secret_uses_the_old_value(cx: &mut TestAppContext) {
    let store = Arc::new(CaselessStore::new());
    let (dir, model) = old_in_use(cx, &store);
    let c = Collection::open(dir.path()).unwrap();
    let read = |var: &str| store.get(&c.secret_key("dev", var)).unwrap();
    let go = |cx: &mut TestAppContext| {
        let (reply, rx) = async_channel::bounded(1);
        let moves = vec![(n("dev", "old"), n("dev", "fresh"))];
        send(cx, &model, Command::MoveSecretRenames { moves, reply });
        recv(cx, &rx)
    };
    assert_eq!(go(cx), [Err(OLD_IN_USE.to_owned())]);
    assert_eq!(
        (read("Old").as_deref(), read("fresh")),
        (Some("typed"), None)
    );

    let discard = Command::Revert(Target::Environment("dev".into()));
    send(cx, &model, discard);
    assert_eq!(go(cx), [Ok(())]);
    assert_eq!(
        (read("Old"), read("fresh").as_deref()),
        (None, Some("typed"))
    );
}
