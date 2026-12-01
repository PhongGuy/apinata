//! A granted phase reads a package file only when its bytes match the record.

use crate::script_support;

use apinata_core::{
    ModuleGuard, ModuleRecord, RefusalReason, RequestResult, ScriptCapability, ScriptFs,
    ScriptPhase, script_hash,
};
use script_support::*;
use std::path::{Path, PathBuf};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const V1: &str = "module.exports = 'v1';";
const V2: &str = "module.exports = 'v2';";
const FILE: &str = "node_modules/left-pad/index.js";

async fn guarded(col: &Path, known: &ModuleRecord) -> (RequestResult, ModuleRecord) {
    let guard = ModuleGuard::new(known.clone());
    let code = script("tests", &try_require("left-pad"));
    let result = send_granted(col, &code, ScriptFs::Off, &guard).await;
    (result, guard.admitted())
}

fn changed(what: &str) -> String {
    format!("log:{what} changed since you allowed packages and files")
}

const UNREVIEWED: (ScriptCapability, ScriptPhase, RefusalReason) = (
    ScriptCapability::Packages,
    ScriptPhase::Tests,
    RefusalReason::Unreviewed,
);

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_edited_package_file_is_refused_until_recorded_again() {
    let dir = write_tree(&[(FILE, V1)]);
    let (first, admitted) = guarded(dir.path(), &ModuleRecord::new()).await;
    assert_eq!(console(&first), ["log:v1"]);
    let v1 = script_hash(V1);
    assert_eq!(admitted.file(FILE), Some(Some(v1.as_str())));
    let known = merged(dir.path(), &ModuleRecord::new(), &admitted);
    std::fs::write(dir.path().join(FILE), V2).unwrap();
    let (second, _) = guarded(dir.path(), &known).await;
    assert_eq!(console(&second), [changed(FILE)]);
    assert_eq!(refused(&second), [UNREVIEWED]);
    let mut fresh = ModuleRecord::new();
    fresh.set_file(FILE.into(), Some(script_hash(V2)));
    let (third, _) = guarded(dir.path(), &accepted(dir.path(), &known, &fresh)).await;
    assert_eq!(console(&third), ["log:v2"]);
    assert!(refused(&third).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deleted_then_recreated_file_is_refused() {
    let dir = write_tree(&[(FILE, V1)]);
    let (_, admitted) = guarded(dir.path(), &ModuleRecord::new()).await;
    let known = merged(dir.path(), &ModuleRecord::new(), &admitted);
    std::fs::remove_file(dir.path().join(FILE)).unwrap();
    let (gone, during) = guarded(dir.path(), &known).await;
    assert_eq!(console(&gone), [changed("left-pad")]);
    assert_eq!(during.resolution("", "left-pad"), None);
    assert_eq!(during.file(FILE), None);
    let known = merged(dir.path(), &known, &during);
    std::fs::write(dir.path().join(FILE), V2).unwrap();
    let (back, _) = guarded(dir.path(), &known).await;
    assert_eq!(console(&back), [changed(FILE)]);
    assert_eq!(refused(&back), [UNREVIEWED]);
}

/// Answers 200 after writing `text` over `file`, so the file changes between phases.
struct Rewrite(PathBuf, &'static str);
impl Respond for Rewrite {
    fn respond(&self, _: &Request) -> ResponseTemplate {
        std::fs::write(&self.0, self.1).expect("rewrite");
        ResponseTemplate::new(200)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_swapped_mid_run_is_refused() {
    let dir = write_tree(&[(FILE, V1)]);
    let s = MockServer::start().await;
    Mock::given(wiremock::matchers::path("/r"))
        .respond_with(Rewrite(dir.path().join(FILE), V2))
        .mount(&s)
        .await;
    let load = try_require("left-pad");
    write_request(
        dir.path(),
        &s.uri(),
        &(script("before-request", &load) + &script("tests", &load)),
    );
    let granted = text_hashes(dir.path(), "r.yml");
    let guard = ModuleGuard::new(ModuleRecord::new());
    let result = send(
        dir.path(),
        "r.yml",
        grant_opts(true, ScriptFs::Off, granted, &guard),
    )
    .await;
    assert_eq!(console(&result), ["log:v1".to_owned(), changed(FILE)]);
    assert_eq!(refused(&result), [UNREVIEWED]);
}
