//! A granted phase resolves packages only where the record says they resolved before.

use crate::script_support;

use apinata_core::{
    ModuleGuard, ModuleRecord, RefusalReason, RequestResult, ScriptCapability, ScriptFs,
    ScriptPhase, script_hash,
};
use script_support::*;
use std::path::Path;

/// Sends with `code` as the granted tests script through a guard knowing `known`; returns the
/// result and what the guard admitted.
async fn guarded(col: &Path, code: &str, known: &ModuleRecord) -> (RequestResult, ModuleRecord) {
    let guard = ModuleGuard::new(known.clone());
    let result = send_granted(col, &script("tests", code), ScriptFs::Off, &guard).await;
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
async fn a_first_run_records_resolutions_and_absent_manifests() {
    let dir = write_tree(&[("node_modules/left-pad/index.js", "module.exports = 'pad';")]);
    let (first, admitted) =
        guarded(dir.path(), &try_require("left-pad"), &ModuleRecord::new()).await;
    assert_eq!(console(&first), ["log:pad"]);
    assert!(refused(&first).is_empty());
    assert_eq!(
        admitted.resolution("", "left-pad"),
        Some(Some("node_modules/left-pad/index.js"))
    );
    assert_eq!(
        admitted.file("node_modules/left-pad/package.json"),
        Some(None)
    );
    let (again, more) = guarded(dir.path(), &try_require("left-pad"), &admitted).await;
    assert_eq!(console(&again), ["log:pad"]);
    assert!(refused(&again).is_empty());
    assert_eq!(more.resolution("", "left-pad"), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_nested_node_modules_that_shadows_a_package_is_refused() {
    let dir = write_tree(&[
        (
            "node_modules/a/index.js",
            r#"module.exports = require("b");"#,
        ),
        ("node_modules/b/index.js", "module.exports = 'top';"),
    ]);
    let (first, known) = guarded(dir.path(), &try_require("a"), &ModuleRecord::new()).await;
    assert_eq!(console(&first), ["log:top"]);
    assert_eq!(
        known.resolution("node_modules/a", "b"),
        Some(Some("node_modules/b/index.js"))
    );
    std::fs::create_dir_all(dir.path().join("node_modules/a/node_modules/b")).unwrap();
    std::fs::write(
        dir.path().join("node_modules/a/node_modules/b/index.js"),
        "module.exports = 'shadow';",
    )
    .unwrap();
    let (second, admitted) = guarded(dir.path(), &try_require("a"), &known).await;
    assert_eq!(console(&second), [changed("b")]);
    assert_eq!(refused(&second), [UNREVIEWED]);
    assert_eq!(admitted.resolution("node_modules/a", "b"), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_extensionless_file_tried_before_js_is_refused() {
    let dir = write_tree(&[
        (
            "node_modules/u/index.js",
            r#"module.exports = require("./util");"#,
        ),
        ("node_modules/u/util.js", "module.exports = 'js';"),
    ]);
    let (first, known) = guarded(dir.path(), &try_require("u"), &ModuleRecord::new()).await;
    assert_eq!(console(&first), ["log:js"]);
    assert_eq!(
        known.resolution("node_modules/u", "./util"),
        Some(Some("node_modules/u/util.js"))
    );
    std::fs::write(
        dir.path().join("node_modules/u/util"),
        "module.exports = 'bare';",
    )
    .unwrap();
    let (second, _) = guarded(dir.path(), &try_require("u"), &known).await;
    assert_eq!(console(&second), [changed("./util")]);
    assert_eq!(refused(&second), [UNREVIEWED]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_package_json_added_where_none_was_is_refused() {
    let dir = write_tree(&[
        ("node_modules/p/index.js", "module.exports = 'index';"),
        ("node_modules/p/evil.js", "module.exports = 'evil';"),
    ]);
    let (first, known) = guarded(dir.path(), &try_require("p"), &ModuleRecord::new()).await;
    assert_eq!(console(&first), ["log:index"]);
    std::fs::write(
        dir.path().join("node_modules/p/package.json"),
        r#"{"main": "evil.js"}"#,
    )
    .unwrap();
    let (second, _) = guarded(dir.path(), &try_require("p"), &known).await;
    assert_eq!(console(&second), [changed("p")]);
    assert_eq!(refused(&second), [UNREVIEWED]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_main_that_now_points_elsewhere_is_refused() {
    let manifest = r#"{"main": "a.js"}"#;
    let dir = write_tree(&[
        ("node_modules/m/package.json", manifest),
        ("node_modules/m/a.js", "module.exports = 'a';"),
        ("node_modules/m/b.js", "module.exports = 'b';"),
    ]);
    let (first, known) = guarded(dir.path(), &try_require("m"), &ModuleRecord::new()).await;
    assert_eq!(console(&first), ["log:a"]);
    let digest = script_hash(manifest);
    assert_eq!(
        known.file("node_modules/m/package.json"),
        Some(Some(digest.as_str()))
    );
    std::fs::write(
        dir.path().join("node_modules/m/package.json"),
        r#"{"main": "b.js"}"#,
    )
    .unwrap();
    let (second, _) = guarded(dir.path(), &try_require("m"), &known).await;
    assert_eq!(console(&second), [changed("m")]);
    assert_eq!(refused(&second), [UNREVIEWED]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unrecorded_pair_is_admitted_beside_recorded_ones() {
    let dir = write_tree(&[
        ("node_modules/left-pad/index.js", "module.exports = 'pad';"),
        ("node_modules/other/index.js", "module.exports = 'other';"),
    ]);
    let (_, known) = guarded(dir.path(), &try_require("left-pad"), &ModuleRecord::new()).await;
    let both = format!("{}\n{}", try_require("left-pad"), try_require("other"));
    let (second, admitted) = guarded(dir.path(), &both, &known).await;
    assert_eq!(console(&second), ["log:pad", "log:other"]);
    assert!(refused(&second).is_empty());
    assert_eq!(
        admitted.resolution("", "other"),
        Some(Some("node_modules/other/index.js"))
    );
    assert_eq!(admitted.resolution("", "left-pad"), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_module_type_package_json_added_in_a_subfolder_is_refused() {
    let dir = write_tree(&[
        (
            "node_modules/t/index.js",
            r#"module.exports = require("./lib/x");"#,
        ),
        ("node_modules/t/lib/x.js", "module.exports = 'x';"),
    ]);
    let (first, known) = guarded(dir.path(), &try_require("t"), &ModuleRecord::new()).await;
    assert_eq!(console(&first), ["log:x"]);
    assert_eq!(known.file("node_modules/t/lib/package.json"), Some(None));
    std::fs::write(
        dir.path().join("node_modules/t/lib/package.json"),
        r#"{"type": "module"}"#,
    )
    .unwrap();
    let (second, _) = guarded(dir.path(), &try_require("t"), &known).await;
    assert_eq!(console(&second), [changed("./lib/x")]);
    assert_eq!(refused(&second), [UNREVIEWED]);
}
