//! The `fs` module in scripts: grants, reads, writes and refusals.

use crate::script_support;

use apinata_core::{
    Outcome, RefusalReason, RequestResult, ScriptCapability, ScriptFs, ScriptPhase,
};
use script_support::*;

fn refusals(result: &RequestResult) -> Vec<(ScriptCapability, ScriptPhase, RefusalReason)> {
    result
        .capability_refusals()
        .iter()
        .map(|r| (r.capability(), r.phase(), r.reason()))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fs_off_refuses_every_name_and_keeps_the_refusal_when_caught() {
    let code = r#"for (const n of ["fs", "node:fs", "fs/promises", "node:fs/promises"]) {
  try { require(n); console.log("loaded " + n); } catch (e) { console.log(n + ": " + e.message); }
}"#;
    let dir = write_tree(&[]);
    let result = send_fs(dir.path(), &script("tests", code), ScriptFs::Off).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", tests(&result));
    assert_eq!(
        console(&result),
        [
            "log:fs: fs is not enabled for this collection",
            "log:node:fs: fs is not enabled for this collection",
            "log:fs/promises: fs is not enabled for this collection",
            "log:node:fs/promises: fs is not enabled for this collection",
        ]
    );
    assert_eq!(
        refusals(&result),
        [(
            ScriptCapability::Files,
            ScriptPhase::Tests,
            RefusalReason::NotGranted
        )]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refusals_are_kept_per_phase() {
    let code = r#"try { require("fs"); } catch (e) {}"#;
    let scripts = format!(
        "{}{}",
        script("before-request", code),
        script("tests", code)
    );
    let dir = write_tree(&[]);
    let result = send_fs(dir.path(), &scripts, ScriptFs::Off).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(
        refusals(&result),
        [
            (
                ScriptCapability::Files,
                ScriptPhase::PreRequest,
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
