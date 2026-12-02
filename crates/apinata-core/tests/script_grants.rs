//! Grants reach only phases whose every segment a human granted.

use crate::script_support;
use script_support::*;

use apinata_core::{
    ModuleGuard, ModuleRecord, Outcome, RefusalReason, ScriptCapability, ScriptFs, ScriptOptions,
    ScriptPhase, ScriptTextKind, script_texts,
};
use std::collections::BTreeSet;
use std::path::Path;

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

const NO_PKG: &str = "log:Cannot find module left-pad: this script is not reviewed for packages";
const NO_FS: &str = "log:fs is off until this script is reviewed for files";

/// The hashes of `rel`'s script segments that `keep` accepts.
fn segment_hashes(
    col: &Path,
    rel: &str,
    keep: impl Fn(ScriptPhase, &str) -> bool,
) -> BTreeSet<String> {
    let c = apinata_core::Collection::open(col).expect("opens");
    let ctx = apinata_core::VarContext::new(&c, apinata_core::ContextOptions::new()).expect("ctx");
    let req = apinata_core::RequestFile::load(col.join(rel)).expect("loads");
    script_texts(&req, &ctx)
        .into_iter()
        .filter(
            |t| matches!(&t.kind, ScriptTextKind::Script { phase, .. } if keep(*phase, &t.text)),
        )
        .map(|t| t.hash)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ungranted_segment_withholds_both_and_records_unreviewed() {
    let dir = tree();
    let s = ok_server().await;
    write_request(dir.path(), &s.uri(), &script("tests", PROBE));
    let opts = grant_opts(true, ScriptFs::Read, BTreeSet::new(), &fresh());
    let result = send(dir.path(), "r.yml", opts).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", tests(&result));
    assert_eq!(console(&result), [NO_PKG, NO_FS]);
    assert_eq!(
        refused(&result),
        [
            (
                ScriptCapability::Packages,
                ScriptPhase::Tests,
                RefusalReason::Unreviewed
            ),
            (
                ScriptCapability::Files,
                ScriptPhase::Tests,
                RefusalReason::Unreviewed
            ),
        ]
    );
}

// An unreviewed phase names the review only for the grant the collection allows; the other
// capability keeps its plain not-enabled refusal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreviewed_phase_names_only_the_grant_the_collection_allows() {
    for (packages, fs, lines, reasons) in [
        (
            false,
            ScriptFs::Read,
            [
                "log:Cannot find module left-pad: packages are not enabled for this collection",
                NO_FS,
            ],
            [RefusalReason::NotGranted, RefusalReason::Unreviewed],
        ),
        (
            true,
            ScriptFs::Off,
            [NO_PKG, "log:fs is not enabled for this collection"],
            [RefusalReason::Unreviewed, RefusalReason::NotGranted],
        ),
    ] {
        let dir = tree();
        let s = ok_server().await;
        write_request(dir.path(), &s.uri(), &script("tests", PROBE));
        let opts = grant_opts(packages, fs, BTreeSet::new(), &fresh());
        let result = send(dir.path(), "r.yml", opts).await;
        assert_eq!(console(&result), lines, "packages: {packages}");
        assert_eq!(
            refused(&result),
            [
                (ScriptCapability::Packages, ScriptPhase::Tests, reasons[0]),
                (ScriptCapability::Files, ScriptPhase::Tests, reasons[1]),
            ],
            "packages: {packages}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_ungranted_segment_withholds_the_whole_phase() {
    let dir = tree();
    let s = ok_server().await;
    write_request(dir.path(), &s.uri(), &script("tests", PROBE));
    std::fs::write(
        dir.path().join("opencollection.yml"),
        root(&script("tests", "bru.setVar('c', 1);"), None),
    )
    .expect("root");
    let granted = segment_hashes(dir.path(), "r.yml", |_, text| text.contains("setVar('c'"));
    assert_eq!(granted.len(), 1);
    let result = send(
        dir.path(),
        "r.yml",
        grant_opts(true, ScriptFs::Read, granted, &fresh()),
    )
    .await;
    assert_eq!(console(&result), [NO_PKG, NO_FS]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn grants_follow_each_phase_on_its_own() {
    let dir = tree();
    let s = ok_server().await;
    let scripts = script("before-request", PROBE) + &script("tests", &format!("{PROBE}\n// tests"));
    write_request(dir.path(), &s.uri(), &scripts);
    let granted = segment_hashes(dir.path(), "r.yml", |phase, _| {
        phase == ScriptPhase::PreRequest
    });
    let result = send(
        dir.path(),
        "r.yml",
        grant_opts(true, ScriptFs::Read, granted, &fresh()),
    )
    .await;
    assert_eq!(
        console(&result),
        ["log:package loaded", "log:file read", NO_PKG, NO_FS]
    );
    assert_eq!(
        refused(&result),
        [
            (
                ScriptCapability::Packages,
                ScriptPhase::Tests,
                RefusalReason::Unreviewed
            ),
            (
                ScriptCapability::Files,
                ScriptPhase::Tests,
                RefusalReason::Unreviewed
            ),
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_nested_run_request_is_judged_by_its_own_segments() {
    let nested = r#"try { require("left-pad"); bru.setVar("nested", "loaded"); } catch (e) { bru.setVar("nested", e.message); }"#;
    for (grant_child, expected) in [
        (
            false,
            "log:Cannot find module left-pad: this script is not reviewed for packages",
        ),
        (true, "log:loaded"),
    ] {
        let dir = tree();
        let s = ok_server().await;
        write_request(
            dir.path(),
            &s.uri(),
            &script(
                "before-request",
                "await bru.runRequest('t');\nconsole.log(bru.getVar('nested'));",
            ),
        );
        let child = scripted("T", &format!("{}/r", s.uri()), &script("tests", nested), "");
        std::fs::write(dir.path().join("t.yml"), child).expect("child");
        let mut granted = text_hashes(dir.path(), "r.yml");
        if grant_child {
            granted.extend(text_hashes(dir.path(), "t.yml"));
        }
        let result = send(
            dir.path(),
            "r.yml",
            grant_opts(true, ScriptFs::Off, granted, &fresh()),
        )
        .await;
        assert_eq!(console(&result), [expected], "child granted: {grant_child}");
    }
}
