//! `apinata <folder>` and `apinata open <folder>`. The launch tests run a copy of the binary
//! beside a fake `apinata-app` script that records its argv, so the real app never starts.

use crate::common::{apinata, write_tree};
use std::path::Path;

fn stderr(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn run_in(dir: &Path, args: &[&str]) -> std::process::Output {
    apinata()
        .current_dir(dir)
        .env("DISPLAY", ":99")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn a_typo_suggests_the_nearest_subcommand() {
    let dir = write_tree(&[]);
    let out = run_in(dir.path(), &["chekc"]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("no such file or command 'chekc'"), "{err}");
    assert!(err.contains("did you mean 'check'?"), "{err}");
}

#[test]
fn an_unknown_word_says_no_such_file_or_command() {
    let dir = write_tree(&[]);
    let out = run_in(dir.path(), &["zzzzzzzz"]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("no such file or command 'zzzzzzzz'"), "{err}");
    assert!(!err.contains("did you mean"), "{err}");
}

#[test]
fn a_mistyped_command_never_prints_the_words_after_it() {
    let dir = write_tree(&[]);
    let out = run_in(dir.path(), &["secrte", "set", "k", "hunter2"]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("no such file or command 'secrte'"), "{err}");
    assert!(!err.contains("hunter2"), "{err}");
}

#[test]
fn a_file_is_refused_and_nothing_starts() {
    let dir = write_tree(&[("get.yml", "info: {}\n")]);
    for args in [&["get.yml"][..], &["open", "get.yml"][..]] {
        let out = run_in(dir.path(), args);
        assert_eq!(out.status.code(), Some(3), "{args:?}: {}", stderr(&out));
        assert!(stderr(&out).contains("is not a folder"), "{}", stderr(&out));
    }
}

#[test]
fn open_with_a_missing_folder_exits_3() {
    let dir = write_tree(&[]);
    let out = run_in(dir.path(), &["open", "gone"]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(stderr(&out).contains("no such folder"), "{}", stderr(&out));
}

#[test]
fn a_second_word_after_a_folder_is_counted_not_printed() {
    let dir = write_tree(&[("api/opencollection.yml", crate::common::ROOT)]);
    let out = run_in(dir.path(), &["api", "hunter2"]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("exactly one folder, got 1 more"), "{err}");
    assert!(!err.contains("hunter2"), "{err}");
}

#[test]
fn without_a_display_nothing_starts() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let dir = write_tree(&[("api/opencollection.yml", crate::common::ROOT)]);
    let out = apinata()
        .current_dir(dir.path())
        .args(["open", "api"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(stderr(&out).contains("no display"), "{}", stderr(&out));
}

#[cfg(unix)]
mod launch {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    // A copy of the CLI with a fake app beside it that writes its arguments, one per line.
    fn install(dir: &Path) -> (PathBuf, PathBuf) {
        let bin = dir.join("bin");
        std::fs::create_dir(&bin).unwrap();
        let cli = bin.join("apinata");
        std::fs::copy(assert_cmd::cargo::cargo_bin("apinata"), &cli).unwrap();
        let record = dir.join("argv.txt");
        let app = bin.join("apinata-app");
        let script = format!(
            "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\"; done > '{}.tmp'\nmv '{0}.tmp' '{0}'\n",
            record.display()
        );
        std::fs::write(&app, script).unwrap();
        std::fs::set_permissions(&app, std::fs::Permissions::from_mode(0o755)).unwrap();
        (cli, record)
    }

    fn recorded(record: &Path) -> String {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            if let Ok(text) = std::fs::read_to_string(record) {
                return text;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the fake app never ran");
    }

    // The pinned test environment, aimed at the copy beside the fake app.
    fn cli(path: &Path, cwd: &Path, args: &[&str]) -> std::process::Output {
        let pinned = crate::common::apinata_std();
        let mut cmd = std::process::Command::new(path);
        for (key, value) in pinned.get_envs() {
            match value {
                Some(value) => cmd.env(key, value),
                None => cmd.env_remove(key),
            };
        }
        cmd.current_dir(cwd)
            .env("DISPLAY", ":99")
            .env("PATH", "/usr/bin:/bin")
            .args(args)
            .output()
            .unwrap()
    }

    #[test]
    fn a_folder_word_starts_the_sibling_app_on_its_absolute_path() {
        let dir = tempfile::tempdir().unwrap();
        let (exe, record) = install(dir.path());
        let api = dir.path().join("run");
        std::fs::create_dir(&api).unwrap();
        let out = cli(&exe, dir.path(), &["./run"]);
        assert!(out.status.success(), "{}", stderr(&out));
        let expected = std::path::absolute(dir.path().join("./run")).unwrap();
        assert_eq!(recorded(&record), format!("{}\n", expected.display()));
    }

    #[test]
    fn open_starts_the_sibling_app() {
        let dir = tempfile::tempdir().unwrap();
        let (exe, record) = install(dir.path());
        std::fs::create_dir(dir.path().join("my-api")).unwrap();
        let out = cli(&exe, dir.path(), &["open", "my-api"]);
        assert!(out.status.success(), "{}", stderr(&out));
        let expected = dir.path().join("my-api");
        assert_eq!(recorded(&record), format!("{}\n", expected.display()));
    }

    #[test]
    fn a_missing_app_lists_the_places_looked() {
        let dir = tempfile::tempdir().unwrap();
        let (exe, _) = install(dir.path());
        std::fs::remove_file(dir.path().join("bin/apinata-app")).unwrap();
        std::fs::create_dir(dir.path().join("my-api")).unwrap();
        let out = cli(&exe, dir.path(), &["open", "my-api"]);
        assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
        let err = stderr(&out);
        assert!(err.contains("cannot find the desktop app"), "{err}");
        let sibling = dir.path().join("bin/apinata-app");
        assert!(err.contains(&sibling.display().to_string()), "{err}");
    }
}
