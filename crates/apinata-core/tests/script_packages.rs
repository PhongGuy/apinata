//! Packages from the collection's own `node_modules` in scripts.

use crate::script_support;

use apinata_core::{
    Outcome, RefusalReason, RequestResult, RunOptions, ScriptCapability, ScriptOptions, ScriptPhase,
};
use script_support::*;
use std::path::Path;

/// Sends `r.yml` from `col` with `code` as its tests script, packages granted or not.
async fn run(col: &Path, code: &str, packages: bool) -> RequestResult {
    run_scripts(col, &script("tests", code), packages).await
}

/// Sends `r.yml` from `col` with `scripts` as its script blocks, packages granted or not.
async fn run_scripts(col: &Path, scripts: &str, packages: bool) -> RequestResult {
    let s = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::path("/r"))
        .respond_with(wiremock::ResponseTemplate::new(200))
        .mount(&s)
        .await;
    std::fs::write(col.join("opencollection.yml"), ROOT).expect("root");
    let text = scripted("R", &format!("{}/r", s.uri()), scripts, "");
    std::fs::write(col.join("r.yml"), text).expect("request");
    let opts = RunOptions::new().scripts(ScriptOptions::new().enabled(true).packages(packages));
    send(col, "r.yml", opts).await
}

fn refusals(result: &RequestResult) -> Vec<(ScriptCapability, ScriptPhase, RefusalReason)> {
    result
        .capability_refusals()
        .iter()
        .map(|r| (r.capability(), r.phase(), r.reason()))
        .collect()
}

#[cfg(unix)]
fn link(target: &str, at: &Path) {
    std::os::unix::fs::symlink(target, at).expect("link");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn packages_load_from_node_modules() {
    let dir = write_tree(&[
        (
            "node_modules/left-pad/package.json",
            r#"{"main": "lib/pad.js"}"#,
        ),
        (
            "node_modules/left-pad/lib/pad.js",
            r#"const util = require("./util"); module.exports = (s, n) => util.fill(n - s.length) + s;"#,
        ),
        (
            "node_modules/left-pad/lib/util.js",
            r#"exports.fill = (n) => " ".repeat(Math.max(0, n));"#,
        ),
        (
            "node_modules/@acme/conf/index.js",
            r#"module.exports = { data: require("./data.json"), file: __filename.replace(/\\/g, "/").endsWith("/node_modules/@acme/conf/index.js"), dir: __dirname.replace(/\\/g, "/").endsWith("/node_modules/@acme/conf"), self: this === module.exports };"#,
        ),
        ("node_modules/@acme/conf/data.json", r#"{"port": 8080}"#),
    ]);
    let code = r#"const pad = require("left-pad");
const conf = require("@acme/conf");
console.log(JSON.stringify(pad("7", 3)), conf.data.port, conf.file, conf.dir, conf.self);
console.log(require("left-pad") === pad, require("left-pad/lib/util").fill(2).length);"#;
    let result = run(dir.path(), code, true).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(
        console(&result),
        [r#"log:"  7" 8080 true true true"#, "log:true 2"]
    );
    assert!(result.capability_refusals().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cycle_sees_partial_exports_and_each_file_runs_once() {
    let dir = write_tree(&[
        (
            "node_modules/cyc/index.js",
            r#"exports.a = 1; exports.fromB = require("./b").sawA; globalThis.loads = (globalThis.loads || 0) + 1;"#,
        ),
        (
            "node_modules/cyc/b.js",
            r#"exports.sawA = require("./index").a;"#,
        ),
        (
            "node_modules/user/index.js",
            r#"module.exports = require("cyc");"#,
        ),
    ]);
    let code = r#"const c = require("cyc");
console.log(c.fromB, require("user") === c, globalThis.loads);"#;
    let result = run(dir.path(), code, true).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(console(&result), ["log:1 true 1"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_load_is_not_cached_and_does_not_leak_its_folder() {
    let dir = write_tree(&[
        (
            "node_modules/flaky/index.js",
            r#"globalThis.n = (globalThis.n || 0) + 1; if (globalThis.n === 1) throw new Error("first"); module.exports = globalThis.n;"#,
        ),
        (
            "node_modules/a/index.js",
            r#"try { require("missing-dep"); } catch (e) {} module.exports = require("b");"#,
        ),
        (
            "node_modules/a/node_modules/b/index.js",
            r#"module.exports = "nested";"#,
        ),
        ("node_modules/b/index.js", r#"module.exports = "top";"#),
    ]);
    let code = r#"try { require("flaky"); } catch (e) { console.log(e.message); }
console.log(require("flaky"));
console.log(require("a"), require("b"));"#;
    let result = run(dir.path(), code, true).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(console(&result), ["log:first", "log:2", "log:nested top"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refusals_name_their_cause() {
    let dir = write_tree(&[
        (
            "node_modules/esm/package.json",
            r#"{"type": "module", "main": "index.js"}"#,
        ),
        ("node_modules/esm/index.js", "export default 1;"),
        (
            "node_modules/addon/package.json",
            r#"{"main": "build/addon.node"}"#,
        ),
        ("node_modules/addon/build/addon.node", "x"),
        (
            "node_modules/inner/index.js",
            r#"module.exports = require("./gone");"#,
        ),
    ]);
    let code = r##"for (const n of ["esm", "addon", "nope", "a/../b", "#x", "inner"]) {
  try { require(n); console.log(n, "loaded"); } catch (e) { console.log(e.message, e.code); }
}"##;
    let result = run(dir.path(), code, true).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(
        console(&result),
        [
            "log:esm is an ES module; scripts load CommonJS packages undefined",
            "log:native addon refused: addon undefined",
            "log:Cannot find module nope MODULE_NOT_FOUND",
            "log:Cannot find module a/../b: invalid package name MODULE_NOT_FOUND",
            "log:Cannot find module #x: invalid package name MODULE_NOT_FOUND",
            "log:Cannot find module ./gone MODULE_NOT_FOUND",
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn limits_are_refusals_kept_when_caught() {
    let dir = write_tree(&[(
        "node_modules/many/index.js",
        "for (let i = 0; i < 2000; i++) require('./m' + i);",
    )]);
    let many = dir.path().join("node_modules/many");
    for i in 0..2000 {
        std::fs::write(many.join(format!("m{i}.js")), "").expect("write");
    }
    let big = dir.path().join("node_modules/big");
    std::fs::create_dir_all(&big).expect("mkdir");
    std::fs::write(big.join("index.js"), vec![b' '; 10 * 1024 * 1024 + 1]).expect("write");
    let huge = dir.path().join("node_modules/huge");
    std::fs::create_dir_all(&huge).expect("mkdir");
    let manifest = format!(
        r#"{{"main": "index.js", "pad": "{}"}}"#,
        "x".repeat(1024 * 1024)
    );
    std::fs::write(huge.join("package.json"), manifest).expect("write");
    std::fs::write(huge.join("index.js"), "").expect("write");
    let code = r#"for (const n of ["big", "huge", "many"]) {
  try { require(n); console.log(n, "loaded"); } catch (e) { console.log(e.message); }
}"#;
    let result = run(dir.path(), code, true).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(
        console(&result),
        [
            "log:node_modules/big/index.js is over the 10 MiB module limit",
            "log:node_modules/huge/package.json is over the 1 MiB package.json limit",
            "log:scripts may load at most 2000 package files per phase",
        ]
    );
    assert_eq!(
        refusals(&result),
        [(
            ScriptCapability::Packages,
            ScriptPhase::Tests,
            RefusalReason::Limit
        )]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_node_modules_a_granted_name_is_missing() {
    let dir = write_tree(&[]);
    let code = r#"try { require("left-pad"); } catch (e) { console.log(e.message); }"#;
    let result = run(dir.path(), code, true).await;
    assert_eq!(console(&result), ["log:Cannot find module left-pad"]);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pnpm_layout_loads_and_links_out_are_refused() {
    let outside = tempfile::TempDir::new().expect("tempdir");
    std::fs::write(
        outside.path().join("index.js"),
        "module.exports = 'leaked';",
    )
    .expect("write");
    let dir = write_tree(&[
        (
            "node_modules/.pnpm/foo@1.0.0/node_modules/foo/index.js",
            r#"module.exports = "foo+" + require("bar");"#,
        ),
        (
            "node_modules/.pnpm/bar@2.0.0/node_modules/bar/index.js",
            r#"module.exports = "bar2";"#,
        ),
        (
            "node_modules/bar/index.js",
            r#"module.exports = "hoisted-bar";"#,
        ),
        ("packages/ws/index.js", r#"module.exports = "ws";"#),
    ]);
    let nm = dir.path().join("node_modules");
    link(".pnpm/foo@1.0.0/node_modules/foo", &nm.join("foo"));
    link(
        "../../bar@2.0.0/node_modules/bar",
        &nm.join(".pnpm/foo@1.0.0/node_modules/bar"),
    );
    link("../packages/ws", &nm.join("ws"));
    link(outside.path().to_str().expect("utf-8"), &nm.join("evil"));
    let code = r#"console.log(require("foo"), require("bar"));
for (const n of ["ws", "evil"]) { try { require(n); console.log(n, "loaded"); } catch (e) { console.log(e.message); } }"#;
    let result = run(dir.path(), code, true).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(
        console(&result),
        [
            "log:foo+bar2 hoisted-bar",
            "log:Cannot find module ws: linked workspace packages are not supported",
            "log:Cannot find module evil",
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_the_grant_the_refusal_is_named_and_kept_when_caught() {
    let dir = write_tree(&[("node_modules/left-pad/index.js", "module.exports = 1;")]);
    let code = r#"try { require("left-pad"); } catch (e) { console.log(e.message, e.code); }"#;
    let result = run(dir.path(), code, false).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(
        console(&result),
        [
            "log:Cannot find module left-pad: packages are not enabled for this collection MODULE_NOT_FOUND"
        ]
    );
    assert_eq!(
        refusals(&result),
        [(
            ScriptCapability::Packages,
            ScriptPhase::Tests,
            RefusalReason::NotGranted
        )]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_node_modules_no_grant_refusal_is_recorded() {
    let dir = write_tree(&[]);
    let code = r#"try { require("left-pad"); } catch (e) { console.log(e.message); }"#;
    let result = run(dir.path(), code, false).await;
    assert_eq!(
        console(&result),
        ["log:Cannot find module left-pad: packages are not enabled for this collection"]
    );
    assert!(refusals(&result).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn node_built_ins_are_refused_whatever_node_modules_holds() {
    let dir = write_tree(&[(
        "node_modules/events/index.js",
        r#"module.exports = "polyfill";"#,
    )]);
    let names =
        r#"["events", "stream", "node:events", "node:sqlite", "child_process", "util/types"]"#;
    let code = format!(
        r#"for (const n of {names}) {{ try {{ require(n); console.log(n, "loaded"); }} catch (e) {{ console.log(e.message); }} }}"#
    );
    let refused: Vec<String> = [
        "events",
        "stream",
        "node:events",
        "node:sqlite",
        "child_process",
        "util/types",
    ]
    .iter()
    .map(|n| format!("log:Node built-in '{n}' is not available in scripts"))
    .collect();
    let off = run(dir.path(), &code, false).await;
    assert_eq!(console(&off), refused);
    assert!(refusals(&off).is_empty());
    let on = run(
        dir.path(),
        &format!("{code}\nconsole.log(require(\"events/\"));"),
        true,
    )
    .await;
    let mut expected = refused.clone();
    expected.push("log:polyfill".to_owned());
    assert_eq!(console(&on), expected);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bundled_modules_win_over_node_modules() {
    let names = [
        "chai",
        "axios",
        "moment",
        "lodash",
        "crypto-js",
        "tv4",
        "buffer",
        "ajv",
        "ajv-formats",
        "cheerio",
        "xml2js",
        "uuid",
        "nanoid",
        "crypto",
        "atob",
        "btoa",
        "jsonwebtoken",
        "url",
        "querystring",
        "path",
        "fs",
    ];
    let shadow = "globalThis.shadowed = (globalThis.shadowed || []).concat(__filename); module.exports = {};";
    let owned: Vec<(String, &str)> = names
        .iter()
        .map(|n| (format!("node_modules/{n}/index.js"), shadow))
        .collect();
    let files: Vec<(&str, &str)> = owned.iter().map(|(p, t)| (p.as_str(), *t)).collect();
    let dir = write_tree(&files);
    let list = serde_json::to_string(&names).expect("json");
    let code = format!(
        "for (const n of {list}) {{ try {{ require(n); }} catch (e) {{}} }}\nconsole.log(String(globalThis.shadowed), typeof require(\"chai\").expect);"
    );
    let result = run(dir.path(), &code, true).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(console(&result), ["log:undefined function"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn node_aliases_answer_the_bundled_modules() {
    let dir = write_tree(&[]);
    let code = r#"console.log(require("node:path") === require("path"), require("node:buffer").Buffer === Buffer, require("node:crypto") === require("crypto"));"#;
    let result = run(dir.path(), code, false).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(console(&result), ["log:true true true"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_phase_starts_with_an_empty_package_budget() {
    let dir = write_tree(&[(
        "node_modules/many/index.js",
        "for (let i = 0; i < 1499; i++) require('./m' + i); module.exports = 'many';",
    )]);
    let many = dir.path().join("node_modules/many");
    for i in 0..1499 {
        std::fs::write(many.join(format!("m{i}.js")), "").expect("write");
    }
    let load = "console.log(require('many'));";
    let scripts = script("before-request", load) + &script("tests", load);
    let result = run_scripts(dir.path(), &scripts, true).await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(console(&result), ["log:many", "log:many"]);
    assert!(refusals(&result).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn package_code_resolves_path_names_only_inside_node_modules() {
    let dir = write_tree(&[
        (".foo.js", r#"module.exports = "leaked";"#),
        ("secret.js", r#"module.exports = "leaked";"#),
        (
            "node_modules/leaky/index.js",
            r#"const root = __dirname.replace(/\\/g, "/").replace(/\/node_modules\/leaky$/, "");
module.exports = [[".foo", ".foo"], ["absolute", "/secret.js"], ["root", root + "/secret.js"]].map(([label, n]) => {
  try { return label + " " + require(n); } catch (e) { return label + " " + e.code; }
});"#,
        ),
    ]);
    let result = run(
        dir.path(),
        r#"console.log(require("leaky").join(", "));"#,
        true,
    )
    .await;
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(
        console(&result),
        ["log:.foo MODULE_NOT_FOUND, absolute MODULE_NOT_FOUND, root MODULE_NOT_FOUND"]
    );
}
