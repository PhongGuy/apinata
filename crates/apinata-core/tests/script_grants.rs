//! Grants reach only phases whose every segment a human granted.

use crate::script_support;
use script_support::*;

use apinata_core::{
    ModuleGuard, ModuleRecord, RefusalReason, ScriptCapability, ScriptFs, ScriptOptions,
    ScriptPhase,
};
use std::collections::BTreeSet;

fn fresh() -> ModuleGuard {
    ModuleGuard::new(ModuleRecord::new())
}

#[test]
fn options_compare_guards_by_identity() {
    let guard = fresh();
    let a = ScriptOptions::new().grants_only(BTreeSet::new(), guard.clone());
    let b = ScriptOptions::new().grants_only(BTreeSet::new(), guard);
    let c = ScriptOptions::new().grants_only(BTreeSet::new(), fresh());
    assert_eq!(a, b);
    assert_ne!(a, c);
    assert_ne!(a, ScriptOptions::new());
    assert_eq!(ScriptOptions::new(), ScriptOptions::new());
}

const PROBE: &str = r#"try { require("left-pad"); console.log("package loaded"); } catch (e) { console.log(e.message); }
try { require("fs").readFileSync("data.txt", "utf8"); console.log("file read"); } catch (e) { console.log(e.message); }"#;
fn tree() -> tempfile::TempDir {
    write_tree(&[
        ("node_modules/left-pad/index.js", "module.exports = 1;"),
        ("data.txt", "d"),
    ])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_phase_with_every_segment_granted_gets_packages_and_files() {
    let dir = tree();
    let result = send_granted(
        dir.path(),
        &script("tests", PROBE),
        ScriptFs::Read,
        &fresh(),
    )
    .await;
    assert_eq!(console(&result), ["log:package loaded", "log:file read"]);
    assert!(refused(&result).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ungranted_phase_gets_neither_grant() {
    let dir = tree();
    let s = ok_server().await;
    write_request(dir.path(), &s.uri(), &script("tests", PROBE));
    let opts = grant_opts(true, ScriptFs::Read, BTreeSet::new(), &fresh());
    let lines = console(&send(dir.path(), "r.yml", opts).await);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        !lines
            .iter()
            .any(|l| l == "log:package loaded" || l == "log:file read"),
        "{lines:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_any_grant_the_old_refusals_stand() {
    let dir = tree();
    let s = ok_server().await;
    write_request(dir.path(), &s.uri(), &script("tests", PROBE));
    let result = send(
        dir.path(),
        "r.yml",
        grant_opts(false, ScriptFs::Off, BTreeSet::new(), &fresh()),
    )
    .await;
    assert_eq!(
        console(&result),
        [
            "log:Cannot find module left-pad: packages are not enabled for this collection",
            "log:fs is not enabled for this collection",
        ]
    );
    assert_eq!(
        refused(&result),
        [
            (
                ScriptCapability::Packages,
                ScriptPhase::Tests,
                RefusalReason::NotGranted
            ),
            (
                ScriptCapability::Files,
                ScriptPhase::Tests,
                RefusalReason::NotGranted
            ),
        ]
    );
}
