use crate::support;

use apinata_app::command::{Command, Edit, EnvOp, NoticeKind, Target};
use apinata_app::model::CollectionModel;
use apinata_core::{Collection, EnvVariable, MemoryStore, SecretStore};
use gpui_kit::{Entity, TestAppContext};
use std::sync::Arc;
use support::caseless_store::CaselessStore;
use support::*;
use tempfile::TempDir;

const DEV: &str =
    "name: dev\nvariables:\n  - name: host\n    value: x\n  - secret: true\n    name: token\n";

fn tree() -> tempfile::TempDir {
    write_tree(&[("opencollection.yml", ROOT), ("environments/dev.yml", DEV)])
}

fn stored(dir: &tempfile::TempDir, store: &dyn SecretStore, env: &str) -> Option<String> {
    let key = Collection::open(dir.path())
        .unwrap()
        .secret_key(env, "token");
    store.get(&key).unwrap()
}

fn set_token(cx: &mut TestAppContext, model: &Entity<CollectionModel>, env: &str) {
    send(
        cx,
        model,
        Command::Env(EnvOp::SetSecretValue {
            env: env.into(),
            var: "token".into(),
            value: "v".into(),
        }),
    );
    cx.run_until_parked();
}

/// Send `env`'s current draft without its secret variables.
fn drop_secrets(cx: &mut TestAppContext, model: &Entity<CollectionModel>, env: &str) {
    let s = snap(cx, model);
    let view = s
        .content
        .environments
        .iter()
        .find(|e| e.name == env)
        .expect("an environment");
    let plain = view
        .variables
        .iter()
        .filter(|v| !v.secret)
        .cloned()
        .collect();
    send(
        cx,
        model,
        Command::Edit {
            target: Target::Environment(env.into()),
            edit: Edit::Variables(plain),
        },
    );
    cx.run_until_parked();
}

fn save(cx: &mut TestAppContext, model: &Entity<CollectionModel>, env: &str) {
    send(cx, model, Command::Save(Target::Environment(env.into())));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_saved_draft_without_a_secret_deletes_its_value_after_other_operations(
    cx: &mut TestAppContext,
) {
    let dir = tree();
    let store = Arc::new(MemoryStore::new());
    let model = open_with(cx, &dir, store.clone());
    set_token(cx, &model, "dev");
    drop_secrets(cx, &model, "dev");
    send(
        cx,
        &model,
        Command::Env(EnvOp::Create { name: "qa".into() }),
    );
    cx.run_until_parked();
    assert_eq!(
        stored(&dir, &*store, "dev").as_deref(),
        Some("v"),
        "a draft deletes nothing"
    );
    send(
        cx,
        &model,
        Command::Revert(Target::Environment("dev".into())),
    );
    cx.run_until_parked();
    assert_eq!(
        stored(&dir, &*store, "dev").as_deref(),
        Some("v"),
        "a revert loses nothing"
    );
    drop_secrets(cx, &model, "dev");
    save(cx, &model, "dev");
    assert_eq!(stored(&dir, &*store, "dev"), None);
    let n = notices(cx, &model);
    assert!(
        n.iter()
            .all(|k| !matches!(k, NoticeKind::Warnings(_) | NoticeKind::Failed { .. })),
        "{n:?}"
    );
}

#[gpui_kit::test]
fn an_environment_added_by_a_reload_is_covered(cx: &mut TestAppContext) {
    let dir = write_tree(&[("opencollection.yml", ROOT)]);
    let store = Arc::new(MemoryStore::new());
    let model = open_with(cx, &dir, store.clone());
    std::fs::create_dir_all(dir.path().join("environments")).unwrap();
    std::fs::write(
        dir.path().join("environments/stage.yml"),
        DEV.replace("dev", "stage"),
    )
    .unwrap();
    send(cx, &model, Command::ReloadAll);
    cx.run_until_parked();
    set_token(cx, &model, "stage");
    drop_secrets(cx, &model, "stage");
    save(cx, &model, "stage");
    assert_eq!(stored(&dir, &*store, "stage"), None);
}

#[gpui_kit::test]
fn a_failed_save_deletes_nothing(cx: &mut TestAppContext) {
    let dir = tree();
    let store = Arc::new(MemoryStore::new());
    let model = open_with(cx, &dir, store.clone());
    set_token(cx, &model, "dev");
    drop_secrets(cx, &model, "dev");
    // A disk change the actor has not reloaded makes the save a conflict.
    std::fs::write(
        dir.path().join("environments/dev.yml"),
        format!("{DEV}color: \"#ff0000\"\n"),
    )
    .unwrap();
    save(cx, &model, "dev");
    assert_eq!(stored(&dir, &*store, "dev").as_deref(), Some("v"));
    assert!(
        std::fs::read_to_string(dir.path().join("environments/dev.yml"))
            .unwrap()
            .contains("token")
    );
}

#[gpui_kit::test]
fn a_failed_secret_delete_is_a_warning(cx: &mut TestAppContext) {
    let dir = tree();
    let mut store = CountingStore::new(std::time::Duration::ZERO);
    store.fail_deletes = true;
    let model = open_with(cx, &dir, Arc::new(store));
    set_token(cx, &model, "dev");
    drop_secrets(cx, &model, "dev");
    save(cx, &model, "dev");
    let n = notices(cx, &model);
    assert!(
        matches!(&n[..], [NoticeKind::Warnings(w)] if w.len() == 1 && w[0].contains("token")),
        "{n:?}"
    );
    assert!(
        !std::fs::read_to_string(dir.path().join("environments/dev.yml"))
            .unwrap()
            .contains("token"),
        "the save stands"
    );
}

#[gpui_kit::test]
fn a_save_that_writes_nothing_deletes_nothing(cx: &mut TestAppContext) {
    // The actor holds `token` as plain; a checkout makes it secret on disk with a stored value,
    // and Save runs on the clean draft before any reload.
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "environments/dev.yml",
            &DEV.replace("  - secret: true\n", "  - "),
        ),
    ]);
    let store = Arc::new(MemoryStore::new());
    let model = open_with(cx, &dir, store.clone());
    std::fs::write(dir.path().join("environments/dev.yml"), DEV).unwrap();
    let key = Collection::open(dir.path())
        .unwrap()
        .secret_key("dev", "token");
    store.set(&key, "v").unwrap();
    save(cx, &model, "dev");
    assert_eq!(stored(&dir, &*store, "dev").as_deref(), Some("v"));
}

/// Renames the secret `token` to `Token` in the draft and saves it.
fn save_token_in_another_case(cx: &mut TestAppContext, store: Arc<dyn SecretStore>) -> TempDir {
    let dir = tree();
    let model = open_with(cx, &dir, store);
    set_token(cx, &model, "dev");
    let s = snap(cx, &model);
    let view = (s.content.environments.iter())
        .find(|e| e.name == "dev")
        .expect("an environment");
    let mut variables = view.variables.to_vec();
    for v in variables.iter_mut().filter(|v| v.name == "token") {
        v.name = "Token".into();
    }
    let edit = Command::Edit {
        target: Target::Environment("dev".into()),
        edit: Edit::Variables(variables),
    };
    send(cx, &model, edit);
    cx.run_until_parked();
    save(cx, &model, "dev");
    let text = std::fs::read_to_string(dir.path().join("environments/dev.yml")).unwrap();
    assert!(text.contains("name: Token"), "{text}");
    assert!(notices(cx, &model).is_empty());
    dir
}

#[gpui_kit::test]
fn a_secret_saved_in_another_case_keeps_its_value_where_both_are_one_entry(
    cx: &mut TestAppContext,
) {
    let store = Arc::new(CaselessStore::new());
    let dir = save_token_in_another_case(cx, store.clone());
    let kept = stored(&dir, &*store, "dev");
    assert_eq!(kept.as_deref(), Some("v"));
}

#[gpui_kit::test]
fn a_secret_saved_in_another_case_leaves_no_value_where_they_are_two_entries(
    cx: &mut TestAppContext,
) {
    let store = Arc::new(MemoryStore::new());
    let dir = save_token_in_another_case(cx, store.clone());
    assert_eq!(stored(&dir, &*store, "dev"), None);
}

type RemoveAnswer = Result<Vec<String>, String>;

/// Sends the removal that `command` makes for `dev` and `name`, and waits for its answer.
fn remove(
    cx: &mut TestAppContext,
    model: &Entity<CollectionModel>,
    name: &str,
    command: fn(String, Vec<String>, async_channel::Sender<RemoveAnswer>) -> Command,
) -> RemoveAnswer {
    let (reply, answer) = async_channel::bounded(1);
    send(cx, model, command("dev".into(), vec![name.into()], reply));
    cx.run_until_parked();
    answer.try_recv().expect("an answer")
}

/// Opens a collection whose only environment is `env`, with `dev/token` and `dev/other` left
/// over. A draft adds the secret `var`, its value is stored, and saving the file fails.
fn type_a_secret_and_fail_to_save(
    cx: &mut TestAppContext,
    store: &Arc<CaselessStore>,
    env: &str,
    var: &str,
) -> (TempDir, Entity<CollectionModel>) {
    let path = format!("environments/{env}.yml");
    let file = format!("name: {env}\nvariables: []\n");
    let dir = write_tree(&[("opencollection.yml", ROOT), (&path, &file)]);
    let c = Collection::open(dir.path()).unwrap();
    for name in ["token", "other"] {
        store.set(&c.secret_key("dev", name), "left over").unwrap();
    }
    let model = open_with(cx, &dir, store.clone());
    let edit = Command::Edit {
        target: Target::Environment(env.into()),
        edit: Edit::Variables(vec![EnvVariable::secret(var)]),
    };
    send(cx, &model, edit);
    let typed = EnvOp::SetSecretValue {
        env: env.into(),
        var: var.into(),
        value: "typed".into(),
    };
    send(cx, &model, Command::Env(typed));
    // A disk change the actor has not reloaded makes the save a conflict.
    std::fs::write(
        dir.path().join(&path),
        format!("{file}color: \"#ff0000\"\n"),
    )
    .unwrap();
    save(cx, &model, env);
    assert_eq!(stored(&dir, &**store, env).as_deref(), Some("typed"));
    (dir, model)
}

const IN_USE: &str = "an unsaved secret uses the value stored for `token` in environment `dev`; \
                      save or discard that change first";

#[gpui_kit::test]
fn a_leftover_cannot_take_the_value_typed_for_an_unsaved_secret(cx: &mut TestAppContext) {
    let store = Arc::new(CaselessStore::new());
    let (dir, model) = type_a_secret_and_fail_to_save(cx, &store, "dev", "Token");
    // The file declares neither name, so the leftover is still listed.
    let c = Collection::open(dir.path()).unwrap();
    let listed = c.orphaned_secrets("dev", &*store).unwrap();
    assert_eq!(listed, ["other", "token"]);

    let command = |env, names, reply| Command::RemoveOrphanedSecrets { env, names, reply };
    let refused = remove(cx, &model, "token", command).unwrap_err();
    assert_eq!(refused, IN_USE);
    assert_eq!(stored(&dir, &*store, "dev").as_deref(), Some("typed"));
    assert_eq!(remove(cx, &model, "other", command), Ok(vec![]));
    assert_eq!(store.get(&c.secret_key("dev", "other")).unwrap(), None);
}

#[gpui_kit::test]
fn a_secret_with_no_file_cannot_take_the_value_typed_for_an_unsaved_one(cx: &mut TestAppContext) {
    let store = Arc::new(CaselessStore::new());
    let (dir, model) = type_a_secret_and_fail_to_save(cx, &store, "Dev", "token");
    // Only `Dev` has a file, and it declares nothing yet.
    let c = Collection::open(dir.path()).unwrap();
    let listed = c.fileless_secrets("dev", &*store).unwrap();
    assert_eq!(listed, ["other", "token"]);

    let command = |env, names, reply| Command::RemoveFilelessSecrets { env, names, reply };
    let refused = remove(cx, &model, "token", command).unwrap_err();
    assert_eq!(refused, IN_USE);
    assert_eq!(stored(&dir, &*store, "Dev").as_deref(), Some("typed"));
    assert_eq!(remove(cx, &model, "other", command), Ok(vec![]));
    assert_eq!(store.get(&c.secret_key("dev", "other")).unwrap(), None);
}

// The draft of a file deleted outside the app stays loaded, and a value typed for a secret it had
// is stored at once.
#[gpui_kit::test]
fn a_secret_of_a_deleted_file_stays_while_its_draft_is_open(cx: &mut TestAppContext) {
    let dir = tree();
    let store = Arc::new(MemoryStore::new());
    let c = Collection::open(dir.path()).unwrap();
    let other = c.secret_key("dev", "other");
    store.set(&other, "left over").unwrap();
    let model = open_with(cx, &dir, store.clone());
    let edit = Command::Edit {
        target: Target::Environment("dev".into()),
        edit: Edit::Variables(vec![EnvVariable::secret("token")]),
    };
    send(cx, &model, edit);
    std::fs::remove_file(dir.path().join("environments/dev.yml")).unwrap();
    send(cx, &model, Command::ReloadAll);
    set_token(cx, &model, "dev");
    let listed = c.fileless_secrets("dev", &*store).unwrap();
    assert_eq!(listed, ["other", "token"]);

    let command = |env, names, reply| Command::RemoveFilelessSecrets { env, names, reply };
    assert_eq!(remove(cx, &model, "token", command), Err(IN_USE.into()));
    assert_eq!(stored(&dir, &*store, "dev").as_deref(), Some("v"));
    // The draft has nothing to do with this one.
    assert_eq!(remove(cx, &model, "other", command), Ok(vec![]));
    assert_eq!(store.get(&other).unwrap(), None);

    send(
        cx,
        &model,
        Command::Revert(Target::Environment("dev".into())),
    );
    assert_eq!(remove(cx, &model, "token", command), Ok(vec![]));
    assert_eq!(stored(&dir, &*store, "dev"), None);
}

// Two files whose names differ only in case, which only some file systems can hold.
#[cfg(target_os = "linux")]
mod twins {
    use super::*;

    /// Opens `dev` and `Dev`, each marking `token` secret, and saves `Dev` without it.
    fn save_dev_without_its_twin(cx: &mut TestAppContext, store: Arc<dyn SecretStore>) -> TempDir {
        let dir = tree();
        let twin = dir.path().join("environments/Dev.yml");
        std::fs::write(twin, DEV.replace("dev", "Dev")).unwrap();
        let model = open_with(cx, &dir, store);
        set_token(cx, &model, "Dev");
        set_token(cx, &model, "dev");
        drop_secrets(cx, &model, "Dev");
        save(cx, &model, "Dev");
        let text = std::fs::read_to_string(dir.path().join("environments/Dev.yml")).unwrap();
        assert!(!text.contains("token"), "{text}");
        assert!(notices(cx, &model).is_empty());
        dir
    }

    #[gpui_kit::test]
    fn a_save_leaves_the_value_that_another_environment_still_uses(cx: &mut TestAppContext) {
        let store = Arc::new(CaselessStore::new());
        let dir = save_dev_without_its_twin(cx, store.clone());
        assert_eq!(stored(&dir, &*store, "dev").as_deref(), Some("v"));
    }

    #[gpui_kit::test]
    fn a_save_still_deletes_the_value_where_case_makes_two_entries(cx: &mut TestAppContext) {
        let store = Arc::new(MemoryStore::new());
        let dir = save_dev_without_its_twin(cx, store.clone());
        assert_eq!(stored(&dir, &*store, "Dev"), None);
        assert_eq!(stored(&dir, &*store, "dev").as_deref(), Some("v"));
    }

    // The draft of `Dev` stays loaded beside `dev` when its file is renamed outside the app.
    #[gpui_kit::test]
    fn a_save_leaves_the_value_that_an_unsaved_draft_uses(cx: &mut TestAppContext) {
        let dir = write_tree(&[
            ("opencollection.yml", ROOT),
            ("environments/Dev.yml", &DEV.replace("dev", "Dev")),
        ]);
        let store = Arc::new(CaselessStore::new());
        let model = open_with(cx, &dir, store.clone());
        set_token(cx, &model, "Dev");
        let edit = Command::Edit {
            target: Target::Environment("Dev".into()),
            edit: Edit::Color(Some("#ff0000".into())),
        };
        send(cx, &model, edit);
        let file = |name: &str| dir.path().join("environments").join(name);
        std::fs::rename(file("Dev.yml"), file("dev.yml")).unwrap();
        send(cx, &model, Command::ReloadAll);
        cx.run_until_parked();
        let loaded = snap(cx, &model);
        let names = loaded.content.environments.iter().map(|e| e.name.as_str());
        let mut names: Vec<_> = names.collect();
        names.sort_unstable();
        assert_eq!(names, ["Dev", "dev"]);

        drop_secrets(cx, &model, "dev");
        save(cx, &model, "dev");
        let text = std::fs::read_to_string(file("dev.yml")).unwrap();
        assert!(!text.contains("token"), "{text}");
        assert_eq!(stored(&dir, &*store, "Dev").as_deref(), Some("v"));
    }
}
