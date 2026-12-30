//! What the app does with edits kept under a name that is gone, or that another program gave
//! another case.

use crate::support;

use apinata_app::command::{Command, Edit, EnvOp, MOVE_SLOT, NoticeKind, Target, TreeOp};
use apinata_app::model::CollectionModel;
use apinata_app::snapshot::{CollectionSnapshot, DiskState};
use apinata_app::tabs::TabKind;
use apinata_core::team::ConflictCopies;
use apinata_core::{
    AuthSpec, Collection, EnvVariable, MemoryStore, SecretError, SecretKey, SecretStore,
};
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
pub(crate) fn ignores_case(dir: &TempDir) -> bool {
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

/// The command that opens a conflict copy of `f/x.yml`, kept in `side`, as its edits.
fn adopt_x(side: &TempDir) -> Command {
    let (copies, rel) = (side.path().join("copies"), "f/x.yml".to_owned());
    fs::create_dir_all(copies.join("f")).expect("mkdir");
    fs::write(copies.join(&rel), request("x", "http://127.0.0.1:9/copy")).expect("writes");
    Command::AdoptCopy {
        item: ip(&rel),
        copies: ConflictCopies::new(copies),
        rel,
        reply: async_channel::bounded(1).0,
    }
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

/// `NOT_STORED` for an environment that unsaved edits keep listed.
const KEPT: &str = "The value of token was not stored: environment `dev` changed on disk, so \
                    nothing was saved. Clear the field, or enter the value in the environment \
                    under its new name";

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
    let text = "The secret x_token was not kept in the dev environment; save again to retry, or \
                enter its value there and discard the changes here";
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
            assert_eq!(failures(cx, &model), [KEPT, KEPT]);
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
        let shown = KEPT.replace('`', "\"");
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

mod closes {
    use super::*;
    use crate::env_orphans::Listing;
    use apinata_app::actor::Faults;
    use apinata_app::env_editor::EnvEditor;
    use apinata_app::shell::CloseCollection;
    use apinata_app::tab_area::{CloseSavedTabs, CloseTab};
    use gpui_kit::VisualTestContext;
    use std::sync::atomic::{AtomicBool, Ordering};
    use support::{Started, answer_confirm, confirm_open, present, started_with_store};

    const TWO: &str = "name: dev\nvariables:\n  - secret: true\n    name: token\n  - secret: true\n    name: other\n";

    /// Why a typed value is not stored; only the first needs names that ignore case.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Fault {
        Respelled,
        Locked,
    }

    struct App {
        dir: TempDir,
        store: Arc<Listing>,
        s: Started,
    }

    /// The running app on its environments tab with a secret typed in `dev`, and then the
    /// fault. `None` where the fault cannot happen.
    fn app(cx: &mut TestAppContext, fault: Fault) -> Option<App> {
        let dir = write_tree(&[
            ("opencollection.yml", ROOT),
            ("a.yml", &request("a", "http://x")),
            ("environments/dev.yml", TWO),
        ]);
        if fault == Fault::Respelled && !ignores_case(&dir) {
            return None;
        }
        let store = Arc::new(Listing::default());
        let s = started_with_store(cx, &dir, store.clone());
        open_environments(cx, s.win);
        type_at_end(cx, s.win, None, ("env-value", 0usize), "typed");
        let app = App { dir, store, s };
        match fault {
            Fault::Respelled => {
                respell(&app.dir, "environments/dev.yml", "environments/Dev.yml");
            }
            Fault::Locked => app.store.fail_set.store(true, Ordering::SeqCst),
        }
        Some(app)
    }

    /// As `app`, with the typed value sent to a store that does not answer.
    fn unanswered(cx: &mut TestAppContext) -> App {
        let app = app(cx, Fault::Locked).expect("a store can be locked anywhere");
        app.store.fail_set.store(false, Ordering::SeqCst);
        let stall = Arc::new(AtomicBool::new(false));
        let faults = Faults {
            stall: Some(stall.clone()),
            ..Default::default()
        };
        let root = app.s.root.clone();
        app.s.ws.update(cx, |w, cx| {
            w.close(&root, cx);
            w.set_open_faults(faults);
            w.open(root.clone(), cx);
        });
        frame(cx, app.s.win);
        open_environments(cx, app.s.win);
        type_at_end(cx, app.s.win, None, ("env-value", 0usize), "typed");
        stall.store(true, Ordering::SeqCst);
        app.blur(cx);
        cx.run_until_parked();
        assert_eq!(app.stored("token"), None);
        app
    }

    fn open_environments(cx: &mut TestAppContext, win: gpui_kit::AnyWindowHandle) {
        cx.update_window(win, |_, w, cx| {
            w.activate_window();
            crate::support::click_environments(w, cx)
        })
        .expect("clicks");
        frame(cx, win);
    }

    fn wait(cx: &mut TestAppContext) {
        cx.executor()
            .advance_clock(apinata_app::closing::SETTLE * 2);
        cx.run_until_parked();
    }

    impl App {
        fn editor(&self, cx: &mut TestAppContext) -> Entity<EnvEditor> {
            let id = (self.s.ws).read_with(cx, |w, _| w.tabs().active().expect("a tab").id);
            let area = self.s.shell.read_with(cx, |v, _| v.tab_area().clone());
            area.read_with(cx, |a, _| a.env_editor(id).cloned())
                .expect("an environments tab")
        }

        fn error(&self, cx: &mut TestAppContext) -> String {
            let ed = self.editor(cx);
            ed.read_with(cx, |e, _| e.error()).unwrap_or_default()
        }

        fn dispatch(&self, cx: &mut TestAppContext, action: impl gpui_kit::Action) {
            // A window without focus hands its actions to nobody.
            cx.update_window(self.s.win, |_, w, cx| {
                if w.focused(cx).is_none() {
                    w.click(("env-name", 0usize), cx);
                }
            })
            .expect("focuses");
            cx.dispatch_action(self.s.win, action);
            cx.run_until_parked();
        }

        /// The blur that sends the typed value, then the store's refusal of it.
        fn refused(&self, cx: &mut TestAppContext) {
            self.blur(cx);
            cx.run_until_parked();
            assert!(!self.error(cx).is_empty(), "refused");
        }

        fn stored(&self, var: &str) -> Option<String> {
            let c = Collection::open(self.dir.path()).expect("opens");
            self.store.get(&c.secret_key("dev", var)).expect("gets")
        }

        fn edit_request(&self, cx: &mut TestAppContext) {
            let edit = edit_url("a.yml", "http://x/9");
            self.s.ws.update(cx, |w, cx| w.send(&self.s.root, edit, cx));
            cx.run_until_parked();
        }

        // In one update, so that a close can come before the actor answers.
        fn blur(&self, cx: &mut TestAppContext) {
            cx.update_window(self.s.win, |_, w, cx| {
                w.blur(cx);
                w.render_frame(cx);
            })
            .expect("blurs");
        }

        /// Whether the window goes, at once or by the app after the platform was refused.
        fn close_window(&self, cx: &mut TestAppContext) -> bool {
            let at_once = VisualTestContext::from_window(self.s.win, cx).simulate_close();
            cx.run_until_parked();
            at_once || windows(cx) == 0
        }

        fn stopped(&self, cx: &mut TestAppContext, what: &str) {
            assert!(!confirm_open(cx), "{what}");
            assert_eq!(cx.update(|cx| cx.windows().len()), 1, "{what}");
            frame(cx, self.s.win);
            assert!(present(cx, self.s.win, "env-editor"), "{what}: in front");
            assert!(present(cx, self.s.win, "env-error"), "{what}: says why");
            assert!(!self.error(cx).contains("typed"), "{what}: not the value");
            assert_eq!(self.stored("token"), None, "{what}");
        }

        fn env_tabs(&self, cx: &mut TestAppContext) -> usize {
            usize::from(present(cx, self.s.win, "env-editor"))
        }
    }

    fn save_if_asked(cx: &mut TestAppContext) {
        if confirm_open(cx) {
            answer_confirm(cx, "confirm-save");
            cx.run_until_parked();
        }
    }

    fn windows(cx: &mut TestAppContext) -> usize {
        cx.update(|cx| cx.windows().len())
    }

    fn each(cx: &mut TestAppContext, check: impl Fn(&mut TestAppContext, App, Fault)) {
        for fault in [Fault::Respelled, Fault::Locked] {
            if let Some(app) = app(cx, fault) {
                check(cx, app, fault);
            }
            remove_windows(cx);
        }
    }

    fn remove_windows(cx: &mut TestAppContext) {
        cx.update(|cx| {
            for w in cx.windows() {
                w.update(cx, |_, w, _| w.remove_window()).expect("closes");
            }
        });
        cx.run_until_parked();
    }

    #[gpui_kit::test]
    fn save_all_keeps_the_window_once_when_a_secret_is_not_stored(cx: &mut TestAppContext) {
        each(cx, |cx, app, fault| {
            app.edit_request(cx);
            assert!(!app.close_window(cx), "{fault:?}");
            assert!(confirm_open(cx), "{fault:?}: a.yml is unsaved");
            save_if_asked(cx);
            app.stopped(cx, &format!("{fault:?}"));
            assert!(app.close_window(cx), "{fault:?}: the second goes through");
        });
    }

    #[gpui_kit::test]
    fn a_close_that_stops_brings_the_tab_of_the_secret_to_the_front(cx: &mut TestAppContext) {
        each(cx, |cx, app, fault| {
            let (root, item) = (app.s.root.clone(), ip("a.yml"));
            (app.s.ws)
                .update(cx, |w, cx| w.open_item(&root, item, false, cx))
                .expect("a request");
            frame(cx, app.s.win);
            assert_eq!(app.env_tabs(cx), 0, "hidden");
            assert!(!app.close_window(cx), "{fault:?}");
            app.stopped(cx, &format!("{fault:?}"));
            assert!(app.close_window(cx), "{fault:?}: the second goes through");
        });
    }

    #[gpui_kit::test]
    fn a_window_closed_right_after_a_blur_waits_for_the_answer(cx: &mut TestAppContext) {
        each(cx, |cx, app, fault| {
            app.blur(cx);
            assert!(!app.close_window(cx), "{fault:?}");
            app.stopped(cx, &format!("{fault:?}"));
            assert!(app.close_window(cx), "{fault:?}: the second goes through");
        });
    }

    #[gpui_kit::test]
    fn a_tab_closed_with_save_stays_once_when_a_secret_is_not_stored(cx: &mut TestAppContext) {
        each(cx, |cx, app, fault| {
            cx.dispatch_action(app.s.win, CloseTab);
            cx.run_until_parked();
            save_if_asked(cx);
            app.stopped(cx, &format!("{fault:?}"));
            cx.dispatch_action(app.s.win, CloseTab);
            cx.run_until_parked();
            save_if_asked(cx);
            assert_eq!(app.env_tabs(cx), 0, "{fault:?}: the second close goes");
        });
    }

    #[gpui_kit::test]
    fn close_saved_tabs_keeps_a_tab_once_when_its_secret_is_not_stored(cx: &mut TestAppContext) {
        each(cx, |cx, app, fault| {
            cx.dispatch_action(app.s.win, CloseSavedTabs);
            cx.run_until_parked();
            app.stopped(cx, &format!("{fault:?}"));
            cx.dispatch_action(app.s.win, CloseSavedTabs);
            cx.run_until_parked();
            assert_eq!(app.env_tabs(cx), 0, "{fault:?}: the second close goes");
        });
    }

    #[gpui_kit::test]
    fn a_collection_close_stops_once_when_a_secret_is_not_stored(cx: &mut TestAppContext) {
        each(cx, |cx, app, fault| {
            app.edit_request(cx);
            cx.dispatch_action(app.s.win, CloseCollection);
            cx.run_until_parked();
            save_if_asked(cx);
            app.stopped(cx, &format!("{fault:?}"));
            cx.dispatch_action(app.s.win, CloseCollection);
            cx.run_until_parked();
            save_if_asked(cx);
            let open = app.s.ws.read_with(cx, |w, _| w.collections().len());
            assert_eq!(open, 0, "{fault:?}: the second close goes through");
        });
    }

    // One stop answers for both, or each would hold the window in its turn.
    #[gpui_kit::test]
    fn two_secrets_that_are_not_stored_stop_one_close(cx: &mut TestAppContext) {
        let app = app(cx, Fault::Locked).expect("a store can be locked anywhere");
        type_at_end(cx, app.s.win, None, ("env-value", 1usize), "typed");
        app.blur(cx);
        assert!(!app.close_window(cx));
        app.stopped(cx, "two");
        assert!(app.close_window(cx));
    }

    #[gpui_kit::test]
    fn a_close_is_not_stopped_for_a_value_stored_since(cx: &mut TestAppContext) {
        let app = app(cx, Fault::Locked).expect("a store can be locked anywhere");
        app.blur(cx);
        cx.run_until_parked();
        assert_eq!(app.stored("token"), None);
        app.store.fail_set.store(false, Ordering::SeqCst);
        app.editor(cx).update(cx, |e, cx| e.save(cx));
        cx.run_until_parked();
        assert_eq!(app.stored("token").as_deref(), Some("typed"));
        assert!(app.close_window(cx));
    }

    #[gpui_kit::test]
    fn a_store_that_does_not_answer_stops_one_close(cx: &mut TestAppContext) {
        for what in ["saved tabs", "tab", "edited tab", "collection", "window"] {
            let app = unanswered(cx);
            if what == "edited tab" {
                type_at_end(cx, app.s.win, None, ("env-name", 0usize), "2");
            }
            let close = |cx: &mut TestAppContext| {
                match what {
                    "saved tabs" => app.dispatch(cx, CloseSavedTabs),
                    "collection" => app.dispatch(cx, CloseCollection),
                    "window" => assert!(!app.close_window(cx)),
                    _ => app.dispatch(cx, CloseTab),
                }
                wait(cx);
            };
            close(cx);
            app.stopped(cx, what);
            assert!(app.error(cx).contains("has not answered"), "{what}");
            close(cx);
            if confirm_open(cx) {
                let save = what.ends_with("tab");
                answer_confirm(
                    cx,
                    if save {
                        "confirm-save"
                    } else {
                        "confirm-discard"
                    },
                );
            }
            match what {
                "window" => assert_eq!(windows(cx), 0),
                _ => assert_eq!(app.env_tabs(cx), 0, "{what}: the second close goes"),
            }
            remove_windows(cx);
        }
    }

    /// A keychain library that panics on a write, which stops the actor.
    struct Panics;

    impl SecretStore for Panics {
        fn get(&self, _: &SecretKey) -> Result<Option<String>, SecretError> {
            Ok(None)
        }
        fn set(&self, _: &SecretKey, value: &str) -> Result<(), SecretError> {
            assert_ne!(value, "typed", "keychain exploded");
            Ok(())
        }
        fn delete(&self, _: &SecretKey) -> Result<(), SecretError> {
            Ok(())
        }
    }

    #[gpui_kit::test]
    fn a_stopped_collection_stops_one_close(cx: &mut TestAppContext) {
        for window in [false, true] {
            let dir = write_tree(&[("opencollection.yml", ROOT), ("environments/dev.yml", TWO)]);
            let s = started_with_store(cx, &dir, Arc::new(Panics));
            open_environments(cx, s.win);
            type_at_end(cx, s.win, None, ("env-value", 0usize), "typed");
            let store = Arc::new(Listing::default());
            let app = App { dir, store, s };
            app.blur(cx);
            cx.run_until_parked();
            if window {
                assert!(!app.close_window(cx));
                app.stopped(cx, "window");
                assert!(app.close_window(cx));
            } else {
                app.dispatch(cx, CloseSavedTabs);
                app.stopped(cx, "tab");
                app.dispatch(cx, CloseSavedTabs);
                assert_eq!(app.env_tabs(cx), 0);
            }
            remove_windows(cx);
        }
    }

    #[gpui_kit::test]
    fn a_window_close_asked_for_during_a_tab_close_stops_with_it(cx: &mut TestAppContext) {
        each(cx, |cx, app, fault| {
            let id = (app.s.ws).read_with(cx, |w, _| w.tabs().active().expect("a tab").id);
            let area = app.s.shell.read_with(cx, |v, _| v.tab_area().clone());
            app.blur(cx);
            cx.update_window(app.s.win, |_, w, cx| {
                area.update(cx, |a, cx| a.close(vec![id], w, cx))
            })
            .expect("closes");
            assert!(!app.close_window(cx), "{fault:?}");
            app.stopped(cx, &format!("{fault:?}"));
            assert!(app.close_window(cx), "{fault:?}: the second goes through");
        });
    }

    #[gpui_kit::test]
    fn each_tab_with_a_lost_secret_is_shown_before_the_window_goes(cx: &mut TestAppContext) {
        let app = app(cx, Fault::Locked).expect("a store can be locked anywhere");
        app.refused(cx);
        let other = tree();
        let root = other.path().to_path_buf();
        (app.s.ws).update(cx, |w, cx| {
            w.open(root.clone(), cx);
        });
        cx.run_until_parked();
        (app.s.ws).update(cx, |w, cx| {
            w.open_settings(&root, TabKind::Environments, cx)
        });
        frame(cx, app.s.win);
        type_at_end(cx, app.s.win, None, ("env-value", 0usize), "typed");
        app.refused(cx);
        let shown = |cx: &mut TestAppContext| {
            (app.s.ws).read_with(cx, |w, _| w.tabs().active().expect("a tab").root.clone())
        };
        assert!(!app.close_window(cx));
        app.stopped(cx, "first");
        let first = shown(cx);
        assert!(!app.close_window(cx));
        app.stopped(cx, "second");
        assert_ne!(shown(cx), first, "the other tab");
        assert!(app.close_window(cx));
    }

    #[gpui_kit::test]
    fn a_value_entered_again_under_the_new_name_stops_no_close(cx: &mut TestAppContext) {
        let Some(app) = app(cx, Fault::Respelled) else {
            return;
        };
        app.refused(cx);
        let store = |app: &App| {
            let c = Collection::open(app.dir.path()).expect("opens");
            app.store.get(&c.secret_key("Dev", "token")).expect("gets")
        };
        frame(cx, app.s.win);
        type_at_end(cx, app.s.win, None, ("env-value", 0usize), "typed");
        app.blur(cx);
        cx.run_until_parked();
        assert_eq!(store(&app).as_deref(), Some("typed"));
        assert!(app.close_window(cx));
    }

    // What the person took out is no loss, so it stops no close.
    #[gpui_kit::test]
    fn a_value_taken_out_stops_no_close(cx: &mut TestAppContext) {
        for how in ["cleared", "row", "environment"] {
            let app = app(cx, Fault::Locked).expect("a store can be locked anywhere");
            app.refused(cx);
            match how {
                "cleared" => {
                    cx.update_window(app.s.win, |_, w, cx| {
                        w.click(("env-value", 0usize), cx);
                        w.press("secondary-a", cx);
                        w.press("backspace", cx);
                    })
                    .expect("clears");
                    app.blur(cx);
                }
                "row" => {
                    cx.update_window(app.s.win, |_, w, cx| w.click(("env-delete", 0usize), cx))
                        .expect("deletes");
                    cx.run_until_parked();
                    app.editor(cx).update(cx, |e, cx| e.save(cx));
                }
                _ => {
                    let ed = app.editor(cx);
                    cx.update_window(app.s.win, |_, w, cx| ed.update(cx, |e, cx| e.delete(w, cx)))
                        .expect("asks");
                    answer_confirm(cx, "confirm-delete");
                }
            }
            cx.run_until_parked();
            assert!(app.close_window(cx), "{how}");
            remove_windows(cx);
        }
    }

    // Hiding empties the field too, but takes nothing back.
    #[gpui_kit::test]
    fn a_hidden_value_that_is_not_stored_stops_a_close(cx: &mut TestAppContext) {
        let app = app(cx, Fault::Locked).expect("a store can be locked anywhere");
        // Show answers with the empty store, so the value is typed again to be hidden.
        for button in ["env-reveal", "env-hide"] {
            type_at_end(cx, app.s.win, None, ("env-value", 0usize), "typed");
            frame(cx, app.s.win);
            cx.update_window(app.s.win, |_, w, cx| w.click((button, 0usize), cx))
                .expect("clicks");
            frame(cx, app.s.win);
        }
        assert!(!app.close_window(cx));
        app.stopped(cx, "hidden");
        assert!(app.close_window(cx));
    }

    // Two environments may both have a `token`; storing one answers nothing for the other.
    #[gpui_kit::test]
    fn a_value_stored_in_another_environment_does_not_count(cx: &mut TestAppContext) {
        let app = app(cx, Fault::Locked).expect("a store can be locked anywhere");
        app.refused(cx);
        let op = EnvOp::Create {
            name: "prod".into(),
        };
        (app.s.ws).update(cx, |w, cx| w.send(&app.s.root, Command::Env(op), cx));
        cx.run_until_parked();
        let ed = app.editor(cx);
        let edit = Command::Edit {
            target: Target::Environment("prod".into()),
            edit: Edit::Variables(vec![EnvVariable::secret("token")]),
        };
        let save = Command::Save(Target::Environment("prod".into()));
        for command in [edit, save] {
            (app.s.ws).update(cx, |w, cx| w.send(&app.s.root, command, cx));
            cx.run_until_parked();
        }
        cx.update_window(app.s.win, |_, w, cx| {
            ed.update(cx, |e, cx| e.select("prod", w, cx))
        })
        .expect("selects");
        cx.run_until_parked();
        app.store.fail_set.store(false, Ordering::SeqCst);
        frame(cx, app.s.win);
        type_at_end(cx, app.s.win, None, ("env-value", 0usize), "prod's");
        app.blur(cx);
        cx.run_until_parked();
        assert!(!app.close_window(cx));
        app.stopped(cx, "dev's token");
        assert!(app.close_window(cx));
    }

    // The answer to the question is the last word: no message holds what was discarded.
    #[gpui_kit::test]
    fn discard_in_the_question_closes_at_once(cx: &mut TestAppContext) {
        each(cx, |cx, app, fault| {
            app.dispatch(cx, CloseTab);
            answer_confirm(cx, "confirm-discard");
            assert_eq!(app.env_tabs(cx), 0, "{fault:?}: the tab");
        });
        each(cx, |cx, app, fault| {
            app.edit_request(cx);
            assert!(!app.close_window(cx), "{fault:?}");
            answer_confirm(cx, "confirm-discard");
            assert_eq!(windows(cx), 0, "{fault:?}: the window");
        });
    }
}

#[gpui_kit::test]
fn a_reload_that_drops_an_environment_says_that_its_typing_went(cx: &mut TestAppContext) {
    for to in ["environments/live.yml", "environments/Dev.yml"] {
        let (dir, store) = (tree(), Arc::new(MemoryStore::new()));
        if to.contains("Dev") && !ignores_case(&dir) {
            return;
        }
        let (_state, ws, root) = open_dir_with(cx, &dir, store.clone());
        let (win, _ed) = env_editor(cx, &ws, &root);
        assert!(!support::present(cx, win, "env-notice"));
        type_at_end(cx, win, None, ("env-value", 0usize), "typed");
        respell(&dir, "environments/dev.yml", to);
        ws.update(cx, |w, cx| w.send(&root, Command::ReloadAll, cx));
        frame(cx, win);
        assert!(support::present(cx, win, "env-notice"), "{to}");
        assert_eq!(stored(&dir, &store, "dev", "token"), None);
    }
}

#[gpui_kit::test]
fn overwriting_with_a_conflict_copy_for_an_old_name_leaves_one_row(cx: &mut TestAppContext) {
    for noticed in [false, true] {
        let (dir, side) = (tree(), TempDir::new().expect("tempdir"));
        if !ignores_case(&dir) {
            return;
        }
        let model = open_with(cx, &dir, Arc::new(MemoryStore::new()));
        respell(&dir, "f", "F");
        if noticed {
            run(cx, &model, Command::ReloadAll);
        }
        run(cx, &model, adopt_x(&side));
        let x = Target::Request(ip("f/x.yml"));
        run(cx, &model, Command::Overwrite(x));
        assert_eq!(notices(cx, &model), []);
        assert_eq!(requests(&snap(cx, &model)), ["F/x.yml"], "{noticed}");
        let text = fs::read_to_string(dir.path().join("F/x.yml")).expect("reads");
        assert!(text.contains("/copy"), "{text}");
    }
}

// The person typed before the app could show that the folder has another name.
#[gpui_kit::test]
fn an_edit_sent_along_with_a_conflict_copy_is_held(cx: &mut TestAppContext) {
    let (dir, side) = (tree(), TempDir::new().expect("tempdir"));
    if !ignores_case(&dir) {
        return;
    }
    let y = request("y", "http://127.0.0.1:9/y");
    fs::write(dir.path().join("f/y.yml"), y).expect("writes");
    let model = open_with(cx, &dir, Arc::new(MemoryStore::new()));
    respell(&dir, "f", "F");
    send(cx, &model, adopt_x(&side));
    run(cx, &model, edit_url("f/y.yml", "http://127.0.0.1:9/typed"));
    let y = Target::Request(ip("f/y.yml"));
    assert_eq!(notices(cx, &model), [NoticeKind::Stale(y.clone())]);
    assert!(snap(cx, &model).stale.contains_key(&y));
}
