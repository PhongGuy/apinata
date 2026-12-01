//! What changed since a module record was taken, and what accepting it records.

use crate::script_support;

use apinata_core::{
    ModuleChangeKind, ModuleGuard, ModuleRecord, ScriptFs, accepted_record, module_changes,
    script_hash,
};
use script_support::*;
use std::path::Path;
use std::time::{Duration, Instant};

const SCRIPT: &str = r#"console.log(require("a"), require("./lib/sign"));"#;

fn tree() -> tempfile::TempDir {
    write_tree(&[
        (
            "node_modules/a/index.js",
            r#"module.exports = require("b");"#,
        ),
        ("node_modules/b/index.js", "module.exports = 'b';"),
        ("lib/sign.js", "module.exports = 's';"),
    ])
}

/// What a granted send of `code` from `col` admits through an empty guard.
async fn record_of(col: &Path, code: &str) -> ModuleRecord {
    let guard = ModuleGuard::new(ModuleRecord::new());
    let result = send_granted(col, &script("tests", code), ScriptFs::Off, &guard).await;
    assert_eq!(
        result.outcome,
        apinata_core::Outcome::Passed,
        "{:?}",
        tests(&result)
    );
    guard.admitted()
}

fn kinds(root: &Path, record: &ModuleRecord) -> Vec<ModuleChangeKind> {
    module_changes(root, record)
        .into_iter()
        .map(|c| c.kind)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_changed_reports_nothing() {
    let dir = tree();
    let record = record_of(dir.path(), SCRIPT).await;
    assert!(!record.is_empty());
    assert_eq!(kinds(dir.path(), &record), []);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_moved_resolution_and_an_edited_file_are_reported() {
    let dir = tree();
    let record = record_of(dir.path(), SCRIPT).await;
    std::fs::create_dir_all(dir.path().join("node_modules/a/node_modules/b")).unwrap();
    std::fs::write(
        dir.path().join("node_modules/a/node_modules/b/index.js"),
        "x",
    )
    .unwrap();
    std::fs::write(dir.path().join("lib/sign.js"), "module.exports = 't';").unwrap();
    assert_eq!(
        kinds(dir.path(), &record),
        [
            ModuleChangeKind::Resolution {
                from: "node_modules/a".into(),
                specifier: "b".into(),
                was: Some("node_modules/b/index.js".into()),
                now: Some("node_modules/a/node_modules/b/index.js".into()),
            },
            ModuleChangeKind::File {
                path: "lib/sign.js".into(),
                now: Some(script_hash("module.exports = 't';")),
            },
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missing_file_and_an_added_manifest_are_reported_and_accepted() {
    let dir = tree();
    let record = record_of(dir.path(), SCRIPT).await;
    std::fs::remove_file(dir.path().join("node_modules/b/index.js")).unwrap();
    std::fs::write(dir.path().join("node_modules/a/package.json"), "{}").unwrap();
    assert_eq!(
        kinds(dir.path(), &record),
        [
            ModuleChangeKind::Resolution {
                from: "node_modules/a".into(),
                specifier: "b".into(),
                was: Some("node_modules/b/index.js".into()),
                now: None,
            },
            ModuleChangeKind::File {
                path: "node_modules/a/package.json".into(),
                now: Some(script_hash("{}")),
            },
            ModuleChangeKind::File {
                path: "node_modules/b/index.js".into(),
                now: None
            },
        ]
    );
    let accepted = accepted_record(&record, &module_changes(dir.path(), &record));
    assert_eq!(accepted.file("node_modules/b/index.js"), Some(None));
    assert_eq!(accepted.resolution("node_modules/a", "b"), Some(None));
    assert_eq!(kinds(dir.path(), &accepted), []);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_over_the_cap_reads_as_missing() {
    let dir = tree();
    let record = record_of(dir.path(), SCRIPT).await;
    std::fs::write(
        dir.path().join("lib/sign.js"),
        vec![b' '; 10 * 1024 * 1024 + 1],
    )
    .unwrap();
    assert_eq!(
        kinds(dir.path(), &record),
        [ModuleChangeKind::File {
            path: "lib/sign.js".into(),
            now: None
        }]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changes_after_the_check_are_still_refused_at_load() {
    let dir = tree();
    let record = record_of(dir.path(), SCRIPT).await;
    assert_eq!(kinds(dir.path(), &record), []);
    std::fs::write(dir.path().join("lib/sign.js"), "module.exports = 't';").unwrap();
    std::fs::create_dir_all(dir.path().join("node_modules/a/node_modules/b")).unwrap();
    std::fs::write(
        dir.path().join("node_modules/a/node_modules/b/index.js"),
        "x",
    )
    .unwrap();
    let code = format!("{}\n{}", try_require("./lib/sign"), try_require("a"));
    let guard = ModuleGuard::new(record);
    let result = send_granted(dir.path(), &script("tests", &code), ScriptFs::Off, &guard).await;
    assert_eq!(
        console(&result),
        [
            "log:./lib/sign changed since you allowed packages and files",
            "log:b changed since you allowed packages and files",
        ]
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_root_reached_through_a_link_reads_the_same() {
    let dir = tree();
    let record = record_of(dir.path(), SCRIPT).await;
    let outer = tempfile::TempDir::new().unwrap();
    let link = outer.path().join("col");
    std::os::unix::fs::symlink(dir.path(), &link).unwrap();
    assert_eq!(kinds(&link, &record), []);
    std::fs::write(dir.path().join("lib/sign.js"), "module.exports = 't';").unwrap();
    assert_eq!(
        kinds(&link, &record),
        [ModuleChangeKind::File {
            path: "lib/sign.js".into(),
            now: Some(script_hash("module.exports = 't';")),
        }]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_module_that_appears_is_reported_and_loads_once_accepted() {
    let dir = tree();
    let code = try_require("./lib/override");
    let record = record_of(dir.path(), &code).await;
    assert_eq!(record.resolution("", "./lib/override"), Some(None));
    std::fs::write(dir.path().join("lib/override.js"), "module.exports = 'o';").unwrap();
    let changes = module_changes(dir.path(), &record);
    assert_eq!(
        changes.iter().map(|c| c.kind.clone()).collect::<Vec<_>>(),
        [ModuleChangeKind::Resolution {
            from: "".into(),
            specifier: "./lib/override".into(),
            was: None,
            now: Some("lib/override.js".into()),
        }]
    );
    let guard = ModuleGuard::new(accepted_record(&record, &changes));
    let result = send_granted(dir.path(), &script("tests", &code), ScriptFs::Off, &guard).await;
    assert_eq!(console(&result), ["log:o"]);
    assert!(refused(&result).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_missed_trailing_slash_spelling_is_not_matched_to_its_sibling_file() {
    let dir = tree();
    let code = try_require("./lib/sign/");
    let record = record_of(dir.path(), &code).await;
    assert_eq!(kinds(dir.path(), &record), []);
    let guard = ModuleGuard::new(record);
    let result = send_granted(dir.path(), &script("tests", &code), ScriptFs::Off, &guard).await;
    assert_eq!(console(&result), ["log:Cannot find module ./lib/sign/"]);
    assert!(refused(&result).is_empty());
}

/// A package of 300 small files plus one of 540 KiB, near lodash's single-file build.
fn synthetic() -> tempfile::TempDir {
    let pad = "x".repeat(2048);
    let mut files: Vec<(String, String)> = (0..300)
        .map(|i| {
            (
                format!("node_modules/big/m{i}.js"),
                format!("module.exports = {i}; // {pad}"),
            )
        })
        .collect();
    let main: String = (0..300).map(|i| format!("require('./m{i}');\n")).collect();
    files.push((
        "node_modules/big/package.json".into(),
        r#"{"main": "main.js"}"#.into(),
    ));
    files.push((
        "node_modules/big/main.js".into(),
        main + "module.exports = require('./huge');",
    ));
    files.push((
        "node_modules/big/huge.js".into(),
        format!("module.exports = 1; // {}", "y".repeat(540 * 1024)),
    ));
    let borrowed: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    write_tree(&borrowed)
}

// Measures the pre-send check. APINATA_MEASURE_ROOT points it at a real collection instead,
// with APINATA_MEASURE_REQUIRES naming the packages to load (comma-separated).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "timing measurement, run by hand"]
async fn module_changes_cost() {
    let owned: tempfile::TempDir;
    let root = match std::env::var_os("APINATA_MEASURE_ROOT") {
        Some(dir) => std::path::PathBuf::from(dir),
        None => {
            owned = synthetic();
            owned.path().to_path_buf()
        }
    };
    let names = std::env::var("APINATA_MEASURE_REQUIRES").unwrap_or_else(|_| "big".to_owned());
    let code: String = names
        .split(',')
        .map(try_require)
        .collect::<Vec<_>>()
        .join("\n");
    let guard = ModuleGuard::new(ModuleRecord::new());
    let result = send_granted(&root, &script("tests", &code), ScriptFs::Off, &guard).await;
    println!("console: {:?}", console(&result));
    let record = guard.admitted();
    assert!(!record.is_empty());
    let mut times: Vec<Duration> = (0..21)
        .map(|_| {
            let start = Instant::now();
            assert!(module_changes(&root, &record).is_empty());
            start.elapsed()
        })
        .collect();
    times.sort();
    let state = tempfile::TempDir::new().unwrap();
    let mut trust = apinata_core::ScriptTrust::empty(state.path().join("t.json"));
    trust.record_modules(&root, &record);
    trust.save().unwrap();
    let saved = std::fs::read_to_string(state.path().join("t.json")).unwrap();
    println!(
        "module_changes: median {:?}, max {:?}, record {} bytes of JSON",
        times[10],
        times[20],
        saved.len()
    );
}
