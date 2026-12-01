//! A granted phase loads a collection module only when its bytes match the record.

use crate::script_support;

use apinata_core::{
    ModuleGuard, ModuleRecord, RefusalReason, RequestResult, ScriptCapability, ScriptFs,
    ScriptPhase, script_hash,
};
use script_support::*;
use std::collections::BTreeSet;
use std::path::Path;

const V1: &str = "module.exports = 'v1';";
const V2: &str = "module.exports = 'v2';";
const CHANGED: &str = "log:./lib/sign changed since you allowed packages and files";
const UNREVIEWED: (ScriptCapability, ScriptPhase, RefusalReason) = (
    ScriptCapability::Files,
    ScriptPhase::Tests,
    RefusalReason::Unreviewed,
);

async fn guarded(col: &Path, code: &str, known: &ModuleRecord) -> (RequestResult, ModuleRecord) {
    let guard = ModuleGuard::new(known.clone());
    let result = send_granted(col, &script("tests", code), ScriptFs::Off, &guard).await;
    (result, guard.admitted())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recorded_local_module_must_keep_its_bytes() {
    let dir = write_tree(&[("lib/sign.js", V1)]);
    let (first, known) =
        guarded(dir.path(), &try_require("./lib/sign"), &ModuleRecord::new()).await;
    assert_eq!(console(&first), ["log:v1"]);
    assert_eq!(
        known.resolution("", "./lib/sign"),
        Some(Some("lib/sign.js"))
    );
    let v1 = script_hash(V1);
    assert_eq!(known.file("lib/sign.js"), Some(Some(v1.as_str())));
    std::fs::write(dir.path().join("lib/sign.js"), V2).unwrap();
    let (second, _) = guarded(dir.path(), &try_require("./lib/sign"), &known).await;
    assert_eq!(console(&second), [CHANGED]);
    assert_eq!(refused(&second), [UNREVIEWED]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_nested_local_require_records_under_the_same_root() {
    let dir = write_tree(&[
        ("lib/a.js", r#"module.exports = require("./b");"#),
        ("lib/b.js", "module.exports = 'b';"),
    ]);
    let (first, known) = guarded(dir.path(), &try_require("./lib/a"), &ModuleRecord::new()).await;
    assert_eq!(console(&first), ["log:b"]);
    assert_eq!(known.resolution("", "./lib/a"), Some(Some("lib/a.js")));
    assert_eq!(known.resolution("", "./lib/b"), Some(Some("lib/b.js")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ungranted_phase_loads_local_modules_as_before() {
    let dir = write_tree(&[("lib/sign.js", V1)]);
    // One live server for both sends: each send reads `r.yml`, which names this server.
    let s = ok_server().await;
    write_request(
        dir.path(),
        &s.uri(),
        &script("tests", &try_require("./lib/sign")),
    );
    let granted = text_hashes(dir.path(), "r.yml");
    let guard = ModuleGuard::new(ModuleRecord::new());
    let first = send(
        dir.path(),
        "r.yml",
        grant_opts(true, ScriptFs::Off, granted, &guard),
    )
    .await;
    assert_eq!(console(&first), ["log:v1"]);
    std::fs::write(dir.path().join("lib/sign.js"), V2).unwrap();
    let known = ModuleGuard::new(guard.admitted());
    let opts = grant_opts(true, ScriptFs::Off, BTreeSet::new(), &known);
    let result = send(dir.path(), "r.yml", opts).await;
    assert_eq!(console(&result), ["log:v2"]);
    assert!(refused(&result).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_granted_fs_write_to_a_loaded_module_is_refused_on_its_next_load() {
    let dir = write_tree(&[("lib/sign.js", V1)]);
    let pre = format!(
        "{}\nrequire(\"fs\").writeFileSync(\"lib/sign.js\", {V2:?});",
        try_require("./lib/sign")
    );
    let scripts = script("before-request", &pre) + &script("tests", &try_require("./lib/sign"));
    let guard = ModuleGuard::new(ModuleRecord::new());
    let result = send_granted(
        dir.path(),
        &scripts,
        ScriptFs::ReadWrite("lib".into()),
        &guard,
    )
    .await;
    assert_eq!(console(&result), ["log:v1", CHANGED]);
    assert_eq!(refused(&result), [UNREVIEWED]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_module_missing_when_reviewed_is_refused_once_it_appears() {
    let dir = write_tree(&[("lib/sign.js", V1)]);
    let (first, known) = guarded(
        dir.path(),
        &try_require("./lib/override"),
        &ModuleRecord::new(),
    )
    .await;
    assert_eq!(console(&first), ["log:Cannot find module ./lib/override"]);
    assert_eq!(known.resolution("", "./lib/override"), Some(None));
    std::fs::write(dir.path().join("lib/override.js"), V2).unwrap();
    let (second, _) = guarded(dir.path(), &try_require("./lib/override"), &known).await;
    assert_eq!(
        console(&second),
        ["log:./lib/override changed since you allowed packages and files"]
    );
    assert_eq!(refused(&second), [UNREVIEWED]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_local_module_records_the_file_it_actually_read() {
    let dir = write_tree(&[("lib/sign/.js", V1), ("lib/sign.js", V2)]);
    let (first, known) = guarded(
        dir.path(),
        &try_require("./lib/sign/"),
        &ModuleRecord::new(),
    )
    .await;
    assert_eq!(console(&first), ["log:v1"]);
    let v1 = script_hash(V1);
    assert_eq!(known.file("lib/sign/.js"), Some(Some(v1.as_str())));
    assert_eq!(known.file("lib/sign.js"), None);
    assert_eq!(
        known.resolution("", "./lib/sign/"),
        Some(Some("lib/sign/.js"))
    );
    assert_eq!(known.resolution("", "./lib/sign"), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_spellings_that_read_different_files_are_keyed_apart() {
    let dir = write_tree(&[("lib/sign.js", V1)]);
    let code = format!(
        "{}\n{}",
        try_require("./lib/sign"),
        try_require("./lib/sign/")
    );
    let (first, known) = guarded(dir.path(), &code, &ModuleRecord::new()).await;
    assert_eq!(
        console(&first),
        ["log:v1", "log:Cannot find module ./lib/sign/"]
    );
    assert!(refused(&first).is_empty());
    assert_eq!(
        known.resolution("", "./lib/sign"),
        Some(Some("lib/sign.js"))
    );
    assert_eq!(known.resolution("", "./lib/sign/"), Some(None));
    let (second, _) = guarded(dir.path(), &code, &known).await;
    assert_eq!(console(&second), console(&first));
    assert!(refused(&second).is_empty());
}
