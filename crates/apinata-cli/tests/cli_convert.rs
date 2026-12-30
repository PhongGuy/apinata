//! `apinata convert` and the refusal of legacy roots by `run` and `mcp`.

use crate::common;

use common::apinata;
use predicates::prelude::*;
use predicates::str::contains;
use std::fs;
use std::path::Path;
use std::time::Duration;

const REQUEST: &str =
    "meta {\n  name: a\n  type: http\n  seq: 1\n}\n\nget {\n  url: https://example.com\n}\n";

fn legacy() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (rel, text) in [
        (
            "bruno.json",
            r#"{"version": "1", "name": "Legacy", "type": "collection"}"#.to_owned(),
        ),
        ("a.bru", REQUEST.to_owned()),
        ("f/b.bru", REQUEST.replace("name: a", "name: b")),
        (".env", "TOKEN=x\n".to_owned()),
    ] {
        let path = dir.path().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    dir
}

fn canonical(path: &Path) -> String {
    fs::canonicalize(path).unwrap().display().to_string()
}

#[test]
fn out_converts_into_a_new_folder_and_prints_its_root() {
    let src = legacy();
    let parent = tempfile::tempdir().unwrap();
    let target = parent.path().join("new");
    let out = apinata()
        .arg("convert")
        .arg(src.path())
        .arg("--out")
        .arg(&target)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("{}\n", canonical(&target))
    );
    assert!(target.join("opencollection.yml").is_file() && target.join("f/b.yml").is_file());
    assert!(src.path().join("a.bru").is_file());
}

#[test]
fn dry_run_lists_the_plan_and_writes_nothing() {
    let src = legacy();
    let parent = tempfile::tempdir().unwrap();
    let target = parent.path().join("new");
    apinata()
        .arg("convert")
        .arg(src.path())
        .arg("--out")
        .arg(&target)
        .arg("--dry-run")
        .assert()
        .code(0)
        .stdout("create a.yml\ncreate f/b.yml\ncreate opencollection.yml\ncopy .env\n");
    assert!(!target.exists());
    apinata().arg("convert").arg(src.path()).args(["--in-place", "--dry-run"])
        .assert().code(0)
        .stdout("create a.yml\ncreate f/b.yml\ncreate opencollection.yml\ndelete a.bru\ndelete bruno.json\ndelete f/b.bru\n");
    assert!(src.path().join("a.bru").is_file() && !src.path().join("a.yml").exists());
}

#[test]
fn in_place_without_a_terminal_needs_yes() {
    let src = legacy();
    apinata()
        .arg("convert")
        .arg(src.path())
        .arg("--in-place")
        .assert()
        .code(3)
        .stderr(contains("--yes"));
    assert!(src.path().join("a.bru").is_file() && !src.path().join("opencollection.yml").exists());
}

#[test]
fn in_place_with_yes_lists_the_changes_and_converts() {
    let src = legacy();
    let out = apinata()
        .arg("convert")
        .arg(src.path())
        .args(["--in-place", "--yes"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("delete a.bru\n") && stdout.contains("create opencollection.yml\n"),
        "{stdout}"
    );
    assert!(
        stdout.ends_with(&format!("{}\n", canonical(src.path()))),
        "{stdout}"
    );
    assert!(!src.path().join("a.bru").exists() && src.path().join(".env").is_file());
    assert!(src.path().join("opencollection.yml").is_file());
}

#[test]
fn exactly_one_target_is_required() {
    let src = legacy();
    apinata().arg("convert").arg(src.path()).assert().code(3);
    apinata()
        .arg("convert")
        .arg(src.path())
        .args(["--in-place", "--out", "x"])
        .assert()
        .code(3);
}

#[test]
fn failures_list_their_files_and_exit_3() {
    let src = legacy();
    fs::write(src.path().join("bad.bru"), "meta {\n  name: a\n").unwrap();
    let parent = tempfile::tempdir().unwrap();
    apinata()
        .arg("convert")
        .arg(src.path())
        .arg("--out")
        .arg(parent.path().join("n"))
        .assert()
        .code(3)
        .stderr(contains("1 of the legacy files could not be read").and(contains("bad.bru:")));
    let ok = legacy();
    apinata()
        .arg("convert")
        .arg(ok.path())
        .arg("--out")
        .arg(parent.path())
        .assert()
        .code(3)
        .stderr(contains("would overwrite existing paths (1)"));
}

#[test]
fn run_and_mcp_refuse_a_legacy_root_and_point_at_convert() {
    let src = legacy();
    let message = "is in the legacy .bru format; convert it with `apinata convert ";
    apinata()
        .arg("run")
        .arg(src.path())
        .assert()
        .code(3)
        .stderr(contains(message));
    apinata()
        .arg("run")
        .arg(src.path().join("a.bru"))
        .assert()
        .code(3)
        .stderr(contains(message));
    apinata()
        .args(["mcp", "--collection"])
        .arg(src.path())
        .timeout(Duration::from_secs(30))
        .assert()
        .code(3)
        .stderr(contains(message));
}

// The expected text is POSIX quoting; Windows quotes with double quotes instead.
#[cfg(unix)]
#[test]
fn the_convert_hint_quotes_a_root_with_spaces() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("my old api");
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("bruno.json"),
        r#"{"version": "1", "name": "Legacy", "type": "collection"}"#,
    )
    .unwrap();
    let quoted = format!("`apinata convert '{}' --out <new dir>`", root.display());
    apinata()
        .arg("run")
        .arg(&root)
        .assert()
        .code(3)
        .stderr(contains(quoted));
}

#[test]
fn a_dry_run_into_an_existing_folder_fails_like_the_real_run() {
    let src = legacy();
    let parent = tempfile::tempdir().unwrap();
    for extra in [&[][..], &["--dry-run"][..]] {
        apinata()
            .arg("convert")
            .arg(src.path())
            .arg("--out")
            .arg(parent.path())
            .args(extra)
            .assert()
            .code(3)
            .stdout("")
            .stderr(contains("would overwrite existing paths (1)"));
    }
}

#[test]
fn yes_with_out_is_a_usage_error() {
    let src = legacy();
    let parent = tempfile::tempdir().unwrap();
    let target = parent.path().join("new");
    apinata()
        .arg("convert")
        .arg(src.path())
        .arg("--out")
        .arg(&target)
        .arg("--yes")
        .assert()
        .code(3)
        .stderr(contains("cannot be used with"));
    assert!(!target.exists());
}

// The reason names the folder and never shows the hidden staging folder.
#[cfg(unix)]
#[test]
fn a_read_only_out_folder_is_named_in_plain_words() {
    use std::os::unix::fs::PermissionsExt;
    let src = legacy();
    let parent = tempfile::tempdir().unwrap();
    let mode = |m| fs::set_permissions(parent.path(), fs::Permissions::from_mode(m)).unwrap();
    mode(0o555);
    if fs::write(parent.path().join("probe"), "").is_ok() {
        mode(0o755);
        return; // running as root, which ignores directory permissions
    }
    let target = parent.path().join("new");
    let out = apinata()
        .arg("convert")
        .arg(src.path())
        .arg("--out")
        .arg(&target)
        .output()
        .unwrap();
    mode(0o755);
    assert_eq!(
        String::from_utf8_lossy(&out.stderr),
        format!(
            "error: cannot create {}: you do not have permission to save files in {}\n",
            target.display(),
            parent.path().display()
        )
    );
    assert_eq!(out.status.code(), Some(3));
}

#[test]
fn a_request_named_like_settings_gets_a_number_and_a_note() {
    let src = legacy();
    let text = REQUEST.replace("name: a", "name: workspace");
    fs::write(src.path().join("workspace.bru"), text).unwrap();
    let note = "note: `workspace.bru` becomes `workspace 1.yml`, because the file name \
                `workspace.yml` is kept for settings; the display name is kept\n";
    let parent = tempfile::tempdir().unwrap();
    let target = parent.path().join("new");
    let convert = |args: &[&str]| {
        let mut run = apinata();
        run.arg("convert").arg(src.path()).args(args);
        run
    };
    (convert(&["--in-place", "--dry-run"]).assert().success())
        .stdout(contains("create workspace 1.yml\n"))
        .stderr(note);
    (convert(&["--out"]).arg(&target).assert().success()).stderr(note);
    (convert(&["--in-place", "--yes"]).assert().success()).stderr(note);
    for root in [&target, src.path()] {
        (apinata().arg("ls").arg(root).assert().success()).stdout(contains("workspace 1.yml"));
    }
}
