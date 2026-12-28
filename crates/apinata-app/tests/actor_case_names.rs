//! What the app does with edits kept under a name that is gone, or that another program gave
//! another case.

use crate::support;

use apinata_app::command::{Command, Edit, EnvOp, MOVE_SLOT, NoticeKind, Target, TreeOp};
use apinata_app::model::CollectionModel;
use apinata_app::snapshot::{CollectionSnapshot, DiskState};
use apinata_core::{AuthSpec, Collection, MemoryStore, SecretStore};
use gpui_kit::AppContext as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, TestAppContext};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use support::{
    ROOT, edit_url, env_editor, folder, frame, ip, notices, open_dir_with, open_with, request,
    send, snap, type_at_end, write_tree,
};
use tempfile::TempDir;

const DEV: &str = "name: dev\nvariables:\n  - secret: true\n    name: token\n";

fn tree() -> TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", &folder("f")),
        ("f/x.yml", &request("x", "http://127.0.0.1:9/x")),
        ("environments/dev.yml", DEV),
    ])
}

/// Whether a name leads to the same entry in any case in `dir`. Tests about such names have
/// nothing to do elsewhere, but on Windows they must run.
fn ignores_case(dir: &TempDir) -> bool {
    let found = dir.path().join("OPENCOLLECTION.YML").exists();
    assert!(found || !cfg!(windows), "names ignore case on Windows");
    found
}

/// Renames `from` to `to`, which differ only in case. It goes through a third name, as Linux
/// leaves the entry as it is otherwise.
fn respell(dir: &TempDir, from: &str, to: &str) {
    let (from, to) = (dir.path().join(from), dir.path().join(to));
    let aside = from.with_file_name("respelled");
    fs::rename(&from, &aside).expect("set aside");
    fs::rename(&aside, &to).expect("respelled");
}

/// Every file below `dir` with its text.
fn listing(dir: &Path) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).expect("lists") {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            found.extend(listing(&path));
        } else {
            let text = fs::read_to_string(&path).expect("reads");
            found.push((path.display().to_string(), text));
        }
    }
    found.sort();
    found
}

fn run(cx: &mut TestAppContext, model: &Entity<CollectionModel>, command: Command) {
    send(cx, model, command);
    cx.run_until_parked();
}

fn stored(dir: &TempDir, store: &MemoryStore, env: &str, name: &str) -> Option<String> {
    let key = Collection::open(dir.path())
        .expect("opens")
        .secret_key(env, name);
    store.get(&key).expect("reads")
}

fn store_token(dir: &TempDir, store: &MemoryStore) {
    let c = Collection::open(dir.path()).expect("opens");
    store.set(&c.secret_key("dev", "token"), "v").expect("sets");
}

fn color_dev(cx: &mut TestAppContext, model: &Entity<CollectionModel>) {
    let edit = Edit::Color(Some("#ff0000".into()));
    let target = Target::Environment("dev".into());
    run(cx, model, Command::Edit { target, edit });
}

fn requests(s: &CollectionSnapshot) -> Vec<String> {
    let mut found: Vec<_> = (s.content.requests.keys())
        .map(ToString::to_string)
        .collect();
    found.sort();
    found
}

fn environments(s: &CollectionSnapshot) -> Vec<(String, DiskState)> {
    let all = s.content.environments.iter();
    all.map(|e| (e.name.clone(), e.disk)).collect()
}

/// Types a token into `f/x.yml` and moves it to a secret of the selected environment, which holds
/// it until a save. Returns the auth that refers to it.
fn hold_typed_token(cx: &mut TestAppContext, model: &Entity<CollectionModel>) -> AuthSpec {
    let bearer = |token: &str| AuthSpec::Bearer {
        token: token.into(),
    };
    let slotted = Box::new(bearer(MOVE_SLOT));
    for edit in [
        Edit::Auth(bearer("typed")),
        Edit::MoveToSecret {
            slotted,
            pinned: None,
        },
    ] {
        let target = Target::Request(ip("f/x.yml"));
        run(cx, model, Command::Edit { target, edit });
    }
    let auth = snap(cx, model).content.requests[&ip("f/x.yml")]
        .auth
        .clone();
    assert_eq!(auth, bearer("{{x_token}}"));
    auth
}

// The secret is read back through the saved file, so its row has to outlive the write.
#[gpui_kit::test]
fn overwriting_a_request_kept_under_its_old_name_stores_its_held_secret(cx: &mut TestAppContext) {
    let (dir, store) = (tree(), Arc::new(MemoryStore::new()));
    if !ignores_case(&dir) {
        return;
    }
    let model = open_with(cx, &dir, store.clone());
    run(cx, &model, Command::SelectEnvironment(Some("dev".into())));
    let auth = hold_typed_token(cx, &model);
    respell(&dir, "f", "F");
    run(cx, &model, Command::ReloadAll);
    assert_eq!(requests(&snap(cx, &model)), ["F/x.yml", "f/x.yml"]);
    notices(cx, &model);

    run(
        cx,
        &model,
        Command::Overwrite(Target::Request(ip("f/x.yml"))),
    );
    let kept = stored(&dir, &store, "dev", "x_token");
    assert_eq!(kept.as_deref(), Some("typed"));
    let found = notices(cx, &model);
    assert!(found.is_empty(), "{found:?}");
    let s = snap(cx, &model);
    assert_eq!(requests(&s), ["F/x.yml"], "one row is left");
    assert_eq!(s.content.requests[&ip("F/x.yml")].auth, auth);
}

// As above for a save, which writes only when the respelled folder has no such file.
#[gpui_kit::test]
fn saving_a_request_kept_under_its_old_name_stores_its_held_secret(cx: &mut TestAppContext) {
    let (dir, store) = (tree(), Arc::new(MemoryStore::new()));
    if !ignores_case(&dir) {
        return;
    }
    let model = open_with(cx, &dir, store.clone());
    run(cx, &model, Command::SelectEnvironment(Some("dev".into())));
    let auth = hold_typed_token(cx, &model);
    respell(&dir, "f", "F");
    fs::remove_file(dir.path().join("F/x.yml")).expect("rm");
    run(cx, &model, Command::ReloadAll);
    assert_eq!(requests(&snap(cx, &model)), ["f/x.yml"]);
    notices(cx, &model);

    run(cx, &model, Command::Save(Target::Request(ip("f/x.yml"))));
    let kept = stored(&dir, &store, "dev", "x_token");
    assert_eq!(kept.as_deref(), Some("typed"));
    let found = notices(cx, &model);
    assert!(found.is_empty(), "{found:?}");
    let s = snap(cx, &model);
    assert_eq!(requests(&s), ["F/x.yml"], "one row is left");
    assert_eq!(s.content.requests[&ip("F/x.yml")].auth, auth);
}

#[gpui_kit::test]
fn saving_into_a_respelled_folder_leaves_one_row_or_the_file_as_it_is(cx: &mut TestAppContext) {
    for missing in [true, false] {
        let dir = tree();
        if !ignores_case(&dir) {
            return;
        }
        let model = open_with(cx, &dir, Arc::new(MemoryStore::new()));
        run(cx, &model, edit_url("f/x.yml", "http://127.0.0.1:9/mine"));
        respell(&dir, "f", "F");
        if missing {
            fs::remove_file(dir.path().join("F/x.yml")).expect("rm");
        }
        run(cx, &model, Command::ReloadAll);
        let before = listing(dir.path());
        run(cx, &model, Command::Save(Target::Request(ip("f/x.yml"))));
        let s = snap(cx, &model);
        if missing {
            let text = fs::read_to_string(dir.path().join("F/x.yml")).expect("written");
            assert!(text.contains("/mine"), "{text}");
            assert_eq!(requests(&s), ["F/x.yml"], "one row is left");
        } else {
            assert_eq!(listing(dir.path()), before, "a save never overwrites");
            assert_eq!(requests(&s), ["F/x.yml", "f/x.yml"], "the edits stay");
        }
    }
}

#[gpui_kit::test]
fn deleting_what_is_kept_under_an_old_name_drops_only_the_edits(cx: &mut TestAppContext) {
    for what in ["f/x.yml", "f", "dev"] {
        let (dir, store) = (tree(), Arc::new(MemoryStore::new()));
        if !ignores_case(&dir) {
            return;
        }
        store_token(&dir, &store);
        let model = open_with(cx, &dir, store.clone());
        run(cx, &model, edit_url("f/x.yml", "http://127.0.0.1:9/mine"));
        color_dev(cx, &model);
        respell(&dir, "f", "F");
        respell(&dir, "environments/dev.yml", "environments/Dev.yml");
        run(cx, &model, Command::ReloadAll);
        let before = listing(dir.path());
        notices(cx, &model);
        let command = match what {
            "dev" => Command::Env(EnvOp::Delete { name: what.into() }),
            item => Command::Tree(TreeOp::Trash { item: ip(item) }),
        };
        run(cx, &model, command);
        assert_eq!(listing(dir.path()), before, "{what}");
        let found = notices(cx, &model);
        let failed = |kind: &NoticeKind| matches!(kind, NoticeKind::Failed { .. });
        assert!(!found.iter().any(failed), "{what}: {found:?}");
        assert_eq!(stored(&dir, &store, "dev", "token").as_deref(), Some("v"));
        let s = snap(cx, &model);
        if what == "dev" {
            assert_eq!(environments(&s), [("Dev".into(), DiskState::Present)]);
        } else {
            assert_eq!(requests(&s), ["F/x.yml"], "{what}");
            assert!(!s.content.folders.contains_key(&ip("f")), "{what}");
        }
    }
}

// Core refuses this delete, as its own would take the stored secrets along.
#[gpui_kit::test]
fn deleting_an_environment_whose_file_is_gone_drops_its_edits_and_keeps_its_secrets(
    cx: &mut TestAppContext,
) {
    let (dir, store) = (tree(), Arc::new(MemoryStore::new()));
    store_token(&dir, &store);
    let model = open_with(cx, &dir, store.clone());
    run(cx, &model, Command::SelectEnvironment(Some("dev".into())));
    color_dev(cx, &model);
    fs::remove_file(dir.path().join("environments/dev.yml")).expect("rm");
    run(cx, &model, Command::ReloadAll);
    let kept = [("dev".into(), DiskState::Removed)];
    assert_eq!(environments(&snap(cx, &model)), kept);
    notices(cx, &model);

    let name = "dev".into();
    run(cx, &model, Command::Env(EnvOp::Delete { name }));
    let found = notices(cx, &model);
    assert!(found.is_empty(), "{found:?}");
    let s = snap(cx, &model);
    assert_eq!(environments(&s), []);
    assert_eq!(s.selected_environment, None);
    assert_eq!(stored(&dir, &store, "dev", "token").as_deref(), Some("v"));
}

fn typed_token() -> Command {
    let (env, var) = ("dev".into(), "token".into());
    let value = "typed".into();
    Command::Env(EnvOp::SetSecretValue { env, var, value })
}

const NOT_STORED: &str = "The value of token was not stored: environment `dev` changed on disk, \
                          so nothing was saved";

/// The messages of the failures among what was told since the last call; anything else told fails.
fn failures(cx: &mut TestAppContext, model: &Entity<CollectionModel>) -> Vec<String> {
    let told = notices(cx, model).into_iter().map(|kind| match kind {
        NoticeKind::Failed { message, .. } => message,
        other => panic!("{other:?}"),
    });
    told.collect()
}

#[gpui_kit::test]
fn a_secret_typed_for_a_respelled_environment_is_not_stored_and_says_so(cx: &mut TestAppContext) {
    let (dir, store) = (tree(), Arc::new(MemoryStore::new()));
    if !ignores_case(&dir) {
        return;
    }
    let model = open_with(cx, &dir, store.clone());
    respell(&dir, "environments/dev.yml", "environments/Dev.yml");
    let before = listing(dir.path());
    run(cx, &model, typed_token());
    assert_eq!(failures(cx, &model), [NOT_STORED]);
    assert_eq!(stored(&dir, &store, "dev", "token"), None);
    assert_eq!(listing(dir.path()), before);
    let shown = environments(&snap(cx, &model));
    assert_eq!(shown, [("Dev".into(), DiskState::Present)], "read again");
}

#[gpui_kit::test]
fn a_held_secret_of_a_respelled_environment_is_not_stored_and_says_so(cx: &mut TestAppContext) {
    let (dir, store) = (tree(), Arc::new(MemoryStore::new()));
    if !ignores_case(&dir) {
        return;
    }
    let model = open_with(cx, &dir, store.clone());
    run(cx, &model, Command::SelectEnvironment(Some("dev".into())));
    hold_typed_token(cx, &model);
    respell(&dir, "environments/dev.yml", "environments/Dev.yml");
    let before = listing(&dir.path().join("environments"));
    notices(cx, &model);
    run(cx, &model, Command::Save(Target::Request(ip("f/x.yml"))));
    let found = notices(cx, &model);
    let [NoticeKind::Warnings(told)] = found.as_slice() else {
        panic!("{found:?}")
    };
    let text = "The secret x_token was not kept in the dev environment; enter its value there";
    assert_eq!(told.as_slice(), [text]);
    assert_eq!(stored(&dir, &store, "dev", "x_token"), None);
    assert_eq!(listing(&dir.path().join("environments")), before);
}

/// Edits `dev`, gives its file another case, and reloads when `noticed`, so that `dev` is kept.
fn respell_edited_dev(
    cx: &mut TestAppContext,
    dir: &TempDir,
    model: &Entity<CollectionModel>,
    noticed: bool,
) {
    color_dev(cx, model);
    respell(dir, "environments/dev.yml", "environments/Dev.yml");
    if noticed {
        run(cx, model, Command::ReloadAll);
    }
    notices(cx, model);
}

// The editor sends both at once, before it can know that the value was refused.
#[gpui_kit::test]
fn a_write_sent_along_with_a_refused_secret_is_held_back(cx: &mut TestAppContext) {
    let dev = || Target::Environment("dev".into());
    for (noticed, write) in [
        (false, Command::Save as fn(Target) -> Command),
        (false, Command::Overwrite),
        (true, Command::Save),
        (true, Command::Overwrite),
    ] {
        let (dir, store) = (tree(), Arc::new(MemoryStore::new()));
        if !ignores_case(&dir) {
            return;
        }
        let model = open_with(cx, &dir, store.clone());
        respell_edited_dev(cx, &dir, &model, noticed);
        let before = listing(dir.path());
        for _ in 0..2 {
            send(cx, &model, typed_token());
            run(cx, &model, write(dev()));
            assert_eq!(failures(cx, &model), [NOT_STORED, NOT_STORED]);
            assert_eq!(listing(dir.path()), before);
            assert_eq!(stored(&dir, &store, "dev", "token"), None);
            let rows = [
                ("Dev".into(), DiskState::Present),
                ("dev".into(), DiskState::Removed),
            ];
            assert_eq!(environments(&snap(cx, &model)), rows, "the edits stay");
        }
        // Sent by someone who was told, so it goes ahead without the value.
        run(cx, &model, Command::Overwrite(dev()));
        assert_eq!(failures(cx, &model), [""; 0]);
        let rows = [("Dev".into(), DiskState::Present)];
        assert_eq!(environments(&snap(cx, &model)), rows);
        let text = fs::read_to_string(dir.path().join("environments/Dev.yml")).expect("reads");
        assert!(text.contains("#ff0000"), "{text}");
    }
}

// A file that is gone has no other name, so nothing is held back.
#[gpui_kit::test]
fn a_secret_typed_for_an_environment_whose_file_is_gone_is_stored(cx: &mut TestAppContext) {
    for write in [
        Command::Save as fn(Target) -> Command,
        Command::Overwrite as fn(Target) -> Command,
    ] {
        let (dir, store) = (tree(), Arc::new(MemoryStore::new()));
        let model = open_with(cx, &dir, store.clone());
        color_dev(cx, &model);
        fs::remove_file(dir.path().join("environments/dev.yml")).expect("rm");
        run(cx, &model, Command::ReloadAll);
        notices(cx, &model);
        send(cx, &model, typed_token());
        run(cx, &model, write(Target::Environment("dev".into())));
        assert_eq!(failures(cx, &model), [""; 0]);
        let value = stored(&dir, &store, "dev", "token");
        assert_eq!(value.as_deref(), Some("typed"));
        let rows = [("dev".into(), DiskState::Present)];
        assert_eq!(environments(&snap(cx, &model)), rows);
    }
}

#[gpui_kit::test]
fn a_refused_secret_stays_in_its_field_until_the_user_takes_it_out(cx: &mut TestAppContext) {
    let (dir, store) = (tree(), Arc::new(MemoryStore::new()));
    if !ignores_case(&dir) {
        return;
    }
    let (_state, ws, root) = open_dir_with(cx, &dir, store.clone());
    let (win, ed) = env_editor(cx, &ws, &root);
    ed.update(cx, |e, cx| e.set_color("#ff0000", cx));
    cx.run_until_parked();
    type_at_end(cx, win, None, ("env-value", 0usize), "typed");
    respell(&dir, "environments/dev.yml", "environments/Dev.yml");
    ws.update(cx, |w, cx| w.send(&root, Command::ReloadAll, cx));
    frame(cx, win);
    let before = listing(dir.path());
    let input = |cx: &mut TestAppContext| {
        let table = ed.read_with(cx, |e, _| e.table().clone());
        let input = table.read_with(cx, |t, _| t.value_input(0).cloned());
        input.expect("a value field")
    };
    let click = |cx: &mut TestAppContext, id: gpui_kit::ElementId| {
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.click(id, cx);
        })
        .expect("clicks");
        frame(cx, win);
    };
    let clear = |cx: &mut TestAppContext| {
        let input = input(cx);
        cx.update_window(win, |_, w, cx| {
            input.update(cx, |i, cx| i.set_value("", w, cx));
        })
        .expect("clears");
    };
    let refused = |cx: &mut TestAppContext, what: &str| {
        let text = input(cx).read_with(cx, |i, _| i.value().to_string());
        assert_eq!(text, "typed", "{what}");
        let table = ed.read_with(cx, |e, _| e.table().clone());
        assert!(table.read_with(cx, |t, cx| t.has_secret_typing(cx)));
        let error = ed.read_with(cx, |e, _| e.error());
        // The editor draws the marks around a name as quotes.
        let shown = NOT_STORED.replace('`', "\"");
        assert_eq!(error, Some(shown), "{what}");
        assert_eq!(
            ed.read_with(cx, |e, _| e.selected().map(str::to_owned)),
            Some("dev".into())
        );
        assert_eq!(listing(dir.path()), before, "{what}");
    };
    // The second click finds the text uncommitted again, so it is refused as the first was.
    for what in ["save", "save again"] {
        click(cx, "banner-save".into());
        refused(cx, what);
    }
    click(cx, ("env-reveal", 0usize).into());
    refused(cx, "reveal");

    clear(cx);
    click(cx, "banner-save".into());
    assert_eq!(listing(dir.path()), before, "a save never overwrites");
    type_at_end(cx, win, None, ("env-value", 0usize), "typed");
    click(cx, "banner-overwrite".into());
    refused(cx, "overwrite");

    clear(cx);
    click(cx, "banner-overwrite".into());
    assert_eq!(ed.read_with(cx, |e, _| e.error()), None);
    let s = ws
        .read_with(cx, |w, cx| w.snapshot(&root, cx))
        .expect("open");
    assert_eq!(environments(&s), [("Dev".into(), DiskState::Present)]);
    let text = fs::read_to_string(dir.path().join("environments/Dev.yml")).expect("reads");
    assert!(text.contains("#ff0000"), "{text}");
    assert_eq!(stored(&dir, &store, "dev", "token"), None);
}

#[gpui_kit::test]
fn overwriting_a_kept_folder_or_environment_leaves_one_row(cx: &mut TestAppContext) {
    let (dir, store) = (tree(), Arc::new(MemoryStore::new()));
    if !ignores_case(&dir) {
        return;
    }
    let model = open_with(cx, &dir, store.clone());
    let edit = Edit::Docs("mine".into());
    let target = Target::Folder(ip("f"));
    run(cx, &model, Command::Edit { target, edit });
    respell(&dir, "f", "F");
    respell_edited_dev(cx, &dir, &model, true);
    let folders = |s: &CollectionSnapshot| {
        let keys = s.content.folders.keys().map(ToString::to_string);
        keys.collect::<std::collections::BTreeSet<_>>()
    };
    assert_eq!(
        folders(&snap(cx, &model)),
        ["F", "f"].map(String::from).into()
    );
    run(cx, &model, Command::Overwrite(Target::Folder(ip("f"))));
    assert_eq!(folders(&snap(cx, &model)), ["F".to_owned()].into());
    let text = fs::read_to_string(dir.path().join("F/folder.yml")).expect("reads");
    assert!(text.contains("mine"), "{text}");
    // That reload takes the other kept row for what it is and leaves it.
    let rows = [
        ("Dev".into(), DiskState::Present),
        ("dev".into(), DiskState::Removed),
    ];
    assert_eq!(environments(&snap(cx, &model)), rows);
    let target = Target::Environment("dev".into());
    run(cx, &model, Command::Overwrite(target));
    assert_eq!(environments(&snap(cx, &model)), rows[..1]);
    assert_eq!(failures(cx, &model), [""; 0]);
}

// The reload that settles a kept row can read any file, so what sends use is built anew.
#[gpui_kit::test]
fn settling_a_kept_request_lets_the_next_send_use_what_the_disk_says(cx: &mut TestAppContext) {
    let (dir, store) = (tree(), Arc::new(MemoryStore::new()));
    if !ignores_case(&dir) {
        return;
    }
    let dev = dir.path().join("environments/dev.yml");
    fs::write(&dev, "name: dev\nvariables: []\n").expect("writes");
    let c = Collection::open(dir.path()).expect("opens");
    let key = c.secret_key("dev", "token");
    store.set(&key, "from-the-store").expect("sets");
    let model = open_with(cx, &dir, store.clone());
    run(cx, &model, Command::SelectEnvironment(Some("dev".into())));
    run(cx, &model, edit_url("f/x.yml", "http://127.0.0.1:9/mine"));
    respell(&dir, "f", "F");
    run(cx, &model, Command::ReloadAll);
    let secrets = |cx: &mut TestAppContext| {
        let (reply, answer) = async_channel::bounded(1);
        let item = ip("F/x.yml");
        run(cx, &model, Command::Plan { item, reply });
        match answer.try_recv().expect("answers") {
            Ok(planned) => planned.context.secret_values(),
            Err(_) => panic!("no plan"),
        }
    };
    assert_eq!(secrets(cx), [""; 0]);
    fs::write(&dev, DEV).expect("writes");
    let target = Target::Request(ip("f/x.yml"));
    run(cx, &model, Command::Overwrite(target));
    assert_eq!(secrets(cx), ["from-the-store"]);
}
