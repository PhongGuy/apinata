//! A URL that does not parse because of a hidden character says which one: on the failing row
//! of `run` and in its JSON.

use crate::common::{ROOT, apinata, write_tree};
use serde_json::Value;

fn run(args: &[&str]) -> String {
    let request = "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"http://exa\u{202e}mple.test/a\"\n";
    let dir = write_tree(&[("opencollection.yml", ROOT), ("r.yml", request)]);
    let home = tempfile::TempDir::new().expect("home");
    let out = apinata()
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("XDG_CACHE_HOME", home.path().join("cache"))
        .env_remove("XDG_RUNTIME_DIR")
        .arg("run")
        .arg("--no-keychain")
        .arg(dir.path())
        .args(args)
        .output()
        .expect("runs");
    assert!(!out.status.success());
    String::from_utf8(out.stdout).expect("utf-8")
}

#[test]
fn run_json_names_the_character_in_the_rows_error() {
    let json: Value = serde_json::from_str(&run(&["--format", "json"])).expect("json");
    let error = json["results"][0]["error"].as_str().expect("error");
    // The override is spelled out so the snapshot holds no invisible character.
    insta::assert_snapshot!(error.replace('\u{202e}', "<U+202E>"), @"`http://exa<U+202E>mple.test/a` is not a valid URL (hidden character U+202E before its path)");
}

#[test]
fn run_says_it_under_the_failing_row() {
    let text = run(&[]);
    assert!(
        text.contains("is not a valid URL (hidden character U+202E before its path)"),
        "{text}"
    );
}
