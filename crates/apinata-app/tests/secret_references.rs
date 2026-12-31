//! A held `.env` secret is stored when the saved text refers to it anywhere, and said to be left
//! out when it does not.

use crate::support;

use apinata_app::command::{Command, Edit, NoticeKind, Target};
use apinata_app::model::CollectionModel;
use apinata_core::{AuthSpec, KeyValue, OAuth2Flow, OAuth2Spec};
use gpui_kit::{Entity, TestAppContext};
use support::*;
use tempfile::TempDir;

const NAME: &str = "APINATA_OAUTH2_CLIENT_SECRET";
const TYPED: &str = "typed-s3cret";

fn target() -> Target {
    Target::Request(ip("r.yml"))
}

fn run(cx: &mut TestAppContext, model: &Entity<CollectionModel>, command: Command) {
    send(cx, model, command);
    cx.run_until_parked();
}

fn auth(client_secret: &str, password: &str) -> Command {
    let mut o = OAuth2Spec::new(OAuth2Flow::Password);
    o.access_token_url = "http://127.0.0.1:9/token".into();
    o.client_id = "svc".into();
    o.username = "ann".into();
    o.client_secret = client_secret.into();
    o.password = password.into();
    Command::Edit {
        target: target(),
        edit: Edit::Auth(AuthSpec::OAuth2(o)),
    }
}

fn reference(name: &str) -> String {
    format!("{{{{process.env.{name}}}}}")
}

fn opened(cx: &mut TestAppContext, env: &str) -> (TempDir, Entity<CollectionModel>) {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("r.yml", &request("Get post", "http://127.0.0.1:9/")),
        (".gitignore", ".env\n"),
        (".env", env),
    ]);
    let model = open(cx, &dir);
    notices(cx, &model);
    (dir, model)
}

fn dotenv(dir: &TempDir) -> String {
    std::fs::read_to_string(dir.path().join(".env")).unwrap_or_default()
}

fn holds(cx: &mut TestAppContext, model: &Entity<CollectionModel>, name: &str) -> bool {
    let s = snap(cx, model);
    s.dotenv_held
        .get(&target())
        .is_some_and(|h| h.contains(name))
}

#[gpui_kit::test]
fn a_secret_inside_a_longer_value_is_stored(cx: &mut TestAppContext) {
    let (dir, model) = opened(cx, "X=1\n");
    run(cx, &model, auth(TYPED, ""));
    run(cx, &model, auth(&format!("pre-{}", reference(NAME)), ""));
    assert!(snap(cx, &model).secrets_unsaved.contains(&target()));
    run(cx, &model, Command::Save(target()));
    assert!(
        dotenv(&dir) == format!("X=1\n{NAME}='{TYPED}'\n"),
        "other text in .env"
    );
    assert!(!holds(cx, &model, NAME));
    let told = notices(cx, &model);
    assert!(told.is_empty(), "{told:?}");
}

// The password still uses SHARED inside a longer value, so a new client secret needs a name of
// its own.
#[gpui_kit::test]
fn a_name_another_field_uses_in_a_longer_value_is_not_reused(cx: &mut TestAppContext) {
    let (dir, model) = opened(cx, "SHARED=old\n");
    let password = format!("pre-{}", reference("SHARED"));
    run(cx, &model, auth(&reference("SHARED"), &password));
    run(cx, &model, auth(TYPED, &password));
    run(cx, &model, Command::Save(target()));
    assert!(
        dotenv(&dir) == format!("SHARED=old\n{NAME}='{TYPED}'\n"),
        "other text in .env"
    );
}

#[gpui_kit::test]
fn a_secret_nothing_refers_to_is_told_once_and_kept(cx: &mut TestAppContext) {
    let (dir, model) = opened(cx, "X=1\n");
    run(cx, &model, auth(TYPED, ""));
    run(cx, &model, auth("", ""));
    run(cx, &model, Command::Save(target()));
    let text = format!(
        "The secret for {NAME} was not stored, because nothing in \"Get post\" refers to it. The \
         app holds it until you refer to it as {} and save. Discarding later changes there, or \
         closing the collection, drops it.",
        reference(NAME)
    );
    assert_eq!(notices(cx, &model), [NoticeKind::Warnings(vec![text])]);
    assert!(dotenv(&dir) == "X=1\n", "other text in .env");
    assert!(holds(cx, &model, NAME));
    run(cx, &model, edit_url("r.yml", "http://127.0.0.1:9/2"));
    run(cx, &model, Command::Save(target()));
    let told = notices(cx, &model);
    assert!(told.is_empty(), "not again: {told:?}");
    run(cx, &model, auth(&reference(NAME), ""));
    run(cx, &model, Command::Save(target()));
    assert!(
        dotenv(&dir) == format!("X=1\n{NAME}='{TYPED}'\n"),
        "other text in .env"
    );
}

// The secret left the auth for a header, which is as good a place to refer to it.
#[gpui_kit::test]
fn a_secret_only_a_header_refers_to_is_stored(cx: &mut TestAppContext) {
    let (dir, model) = opened(cx, "X=1\n");
    run(cx, &model, auth(TYPED, ""));
    run(cx, &model, auth("", ""));
    let edit = Edit::Headers(vec![KeyValue::new("X-Key", reference(NAME))]);
    let target = target();
    run(cx, &model, Command::Edit { target, edit });
    assert!(snap(cx, &model).secrets_unsaved.contains(&self::target()));
    run(cx, &model, Command::Save(self::target()));
    assert!(
        dotenv(&dir) == format!("X=1\n{NAME}='{TYPED}'\n"),
        "other text in .env"
    );
    let told = notices(cx, &model);
    assert!(told.is_empty(), "{told:?}");
}

#[gpui_kit::test]
fn storing_one_secret_keeps_another_that_nothing_refers_to(cx: &mut TestAppContext) {
    let (dir, model) = opened(cx, "X=1\n");
    run(cx, &model, auth(TYPED, "pw-s3cret"));
    run(cx, &model, auth(&reference(NAME), ""));
    run(cx, &model, Command::Save(target()));
    assert!(
        dotenv(&dir) == format!("X=1\n{NAME}='{TYPED}'\n"),
        "other text in .env"
    );
    assert!(holds(cx, &model, "APINATA_OAUTH2_PASSWORD") && !holds(cx, &model, NAME));
    let told = format!("{:?}", notices(cx, &model));
    assert!(!told.contains("s3cret"), "no value is shown");
    assert!(told.contains("APINATA_OAUTH2_PASSWORD"), "{told}");
}

// Each value of the file is read by itself, as a send does, so a stray `{{` in the URL does not
// hide the references after it.
#[gpui_kit::test]
fn an_unclosed_brace_pair_elsewhere_does_not_hide_a_reference(cx: &mut TestAppContext) {
    let (dir, model) = opened(cx, "X=1\n");
    run(cx, &model, edit_url("r.yml", "http://127.0.0.1:9/{{open"));
    run(cx, &model, auth(TYPED, ""));
    assert!(snap(cx, &model).secrets_unsaved.contains(&target()));
    run(cx, &model, Command::Save(target()));
    assert!(
        dotenv(&dir) == format!("X=1\n{NAME}='{TYPED}'\n"),
        "other text in .env"
    );
}

// The reference comes from outside, so the request is unchanged and goes with its file.
#[gpui_kit::test]
fn a_waiting_secret_whose_file_goes_is_told_once(cx: &mut TestAppContext) {
    let (dir, model) = opened(cx, "X=1\n");
    run(cx, &model, auth(TYPED, ""));
    run(cx, &model, auth("", ""));
    run(cx, &model, Command::Save(target()));
    let file = dir.path().join("r.yml");
    let url = format!("http://127.0.0.1:9/{}", reference(NAME));
    std::fs::write(&file, request("Get post", &url)).expect("writes");
    run(cx, &model, Command::ReloadAll);
    assert!(snap(cx, &model).secrets_unsaved.contains(&target()));
    notices(cx, &model);
    std::fs::remove_file(&file).expect("rm");
    run(cx, &model, Command::ReloadAll);
    assert!(!snap(cx, &model).secrets_unsaved.contains(&target()));
    let text = format!(
        "The secret for {NAME} was not stored in .env, and the file of \"Get post\" is gone. Enter \
         {NAME} in .env to keep it."
    );
    assert_eq!(notices(cx, &model), [NoticeKind::Warnings(vec![text])]);
    run(cx, &model, Command::ReloadAll);
    assert_eq!(notices(cx, &model), []);
}

// Two rows become one when a folder goes and its name leads to the other. The order of what is
// held is random, so one round could pass by luck.
#[cfg(unix)]
#[gpui_kit::test]
fn the_secret_a_row_holds_itself_wins_over_one_that_moves_there(cx: &mut TestAppContext) {
    for _ in 0..8 {
        let text = request("Get post", "http://127.0.0.1:9/");
        let dir = write_tree(&[
            ("opencollection.yml", ROOT),
            ("f/r.yml", &text),
            (".gitignore", ".env\n"),
            (".env", "X=1\n"),
        ]);
        if dir.path().join("F").exists() {
            return;
        }
        std::fs::create_dir(dir.path().join("F")).expect("creates");
        std::fs::write(dir.path().join("F/r.yml"), text).expect("writes");
        let model = open(cx, &dir);
        let (old, new) = (
            Target::Request(ip("f/r.yml")),
            Target::Request(ip("F/r.yml")),
        );
        let typed = |target: &Target, secret: &str| match auth(secret, "") {
            Command::Edit { edit, .. } => Command::Edit {
                target: target.clone(),
                edit,
            },
            _ => unreachable!("an edit"),
        };
        for command in [
            typed(&old, "moved-s3cret"),
            typed(&old, ""),
            Command::Save(old.clone()),
            typed(&new, &reference(NAME)),
            Command::Save(new.clone()),
            typed(&new, TYPED),
        ] {
            run(cx, &model, command);
        }
        let held = snap(cx, &model).dotenv_held.clone();
        let holds = |t: &Target| held.get(t).is_some_and(|h| h.contains(NAME));
        assert!(holds(&old) && holds(&new), "one name in both rows");
        std::fs::remove_dir_all(dir.path().join("f")).expect("rm");
        std::os::unix::fs::symlink("F", dir.path().join("f")).expect("links");
        run(cx, &model, Command::ReloadAll);
        run(cx, &model, Command::Save(new));
        assert!(
            dotenv(&dir) == format!("X=1\n{NAME}='{TYPED}'\n"),
            "other text in .env"
        );
    }
}
