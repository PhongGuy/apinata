//! `apinata run` says why a variable is undefined and how to supply it, in text and JSON.

use crate::common;
use common::{ROOT, write_tree};
use serde_json::Value;

const DEV: &str =
    "name: dev\nvariables:\n  - name: base\n    value: b\n  - secret: true\n    name: tok\n";
const TOK_HINT: &str = "tok is a secret in environment dev with no value; pass --env-var tok=VALUE or set it in the app's environment editor";
const BASE_HINT: &str = "base is defined in environment dev; pass --env dev";

/// The binary with a throwaway HOME and XDG dirs, so nothing reads the real keyring or config.
fn apinata() -> (assert_cmd::Command, tempfile::TempDir) {
    let home = tempfile::TempDir::new().expect("home");
    let mut cmd = common::apinata();
    cmd.env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("XDG_CACHE_HOME", home.path().join("cache"))
        .env_remove("XDG_RUNTIME_DIR");
    (cmd, home)
}

fn req(var: &str) -> String {
    format!(
        "info:\n  name: {var}\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"http://127.0.0.1:1/{{{{{var}}}}}\"\n"
    )
}

fn collection(var: &str) -> tempfile::TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", DEV),
        ("r.yml", &req(var)),
    ])
}

fn run(var: &str, args: &[&str]) -> String {
    let dir = collection(var);
    let (mut cmd, _home) = apinata();
    let out = cmd
        .arg("run")
        .arg("--no-keychain")
        .arg(dir.path())
        .args(args)
        .output()
        .expect("runs");
    assert!(!out.status.success());
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn text_shows_the_secret_hint_under_the_failing_row() {
    let text = run("tok", &["--env", "dev"]);
    assert!(text.contains(&format!("\n   hint: {TOK_HINT}\n")), "{text}");
}

#[test]
fn text_shows_the_environment_hint_when_none_is_selected() {
    let text = run("base", &[]);
    assert!(
        text.contains(&format!("\n   hint: {BASE_HINT}\n")),
        "{text}"
    );
}

#[test]
fn json_carries_the_hint_key() {
    let json: Value =
        serde_json::from_str(&run("tok", &["--env", "dev", "--format", "json"])).unwrap();
    assert_eq!(json["results"][0]["hint"], TOK_HINT, "{json}");
    let json: Value = serde_json::from_str(&run("base", &["--format", "json"])).unwrap();
    assert_eq!(json["results"][0]["hint"], BASE_HINT, "{json}");
}

#[test]
fn json_leaves_the_key_out_when_there_is_no_hint() {
    // A dynamic name is never a variable to declare, so nothing is hinted.
    let json: Value =
        serde_json::from_str(&run("$nowhere", &["--env", "dev", "--format", "json"])).unwrap();
    assert_eq!(json["results"][0]["outcome"], "errored", "{json}");
    assert!(json["results"][0].get("hint").is_none(), "{json}");
}

#[test]
fn a_name_nothing_defines_points_at_a_collection_variable_and_env_var() {
    let text = run("nowhere", &[]);
    let hint = "no environment or collection variable defines nowhere; add it to the collection's variables or pass --env-var nowhere=VALUE";
    assert!(text.contains(&format!("\n   hint: {hint}\n")), "{text}");
    // The remedy works as printed, with no environment selected.
    let text = run("nowhere", &["--env-var", "nowhere=x"]);
    assert!(!text.contains("is not defined"), "{text}");
}

#[test]
fn a_variable_another_request_captures_names_that_request() {
    let login = "info:\n  name: login\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: http://127.0.0.1:1/login\nruntime:\n  actions:\n    - type: set-variable\n      phase: after-response\n      selector:\n        expression: res.body.token\n      variable:\n        name: token\n";
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("auth/login.yml", login),
        ("me.yml", &req("token")),
    ]);
    let (mut cmd, _home) = apinata();
    let out = cmd
        .arg("run")
        .arg("--no-keychain")
        .arg(dir.path().join("me.yml"))
        .args(["--format", "json"])
        .output()
        .expect("runs");
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        json["results"][0]["hint"],
        "token is captured from the response of request auth/login.yml; run that request first, or pass --env-var token=VALUE",
        "{json}"
    );
}

#[test]
fn a_defined_name_holding_a_hidden_character_is_hinted_without_a_value() {
    let dev = "name: dev\nvariables:\n  - name: \"to\u{200b}ken\"\n    value: v4lue-of-it\n";
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", dev),
        ("r.yml", &req("token")),
    ]);
    let (mut cmd, _home) = apinata();
    let out = cmd
        .args(["run", "--no-keychain", "--env", "dev"])
        .arg(dir.path())
        .output()
        .expect("runs");
    assert!(!out.status.success());
    let text = String::from_utf8(out.stdout).expect("utf-8");
    let hint = "environment dev defines a name that looks like token but holds hidden character U+200B; retype that name";
    assert!(text.contains(&format!("\n   hint: {hint}\n")), "{text}");
    assert!(!text.contains("v4lue"), "{text}");
}
