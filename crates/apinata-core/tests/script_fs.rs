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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reads_answer_inside_the_collection() {
    let dir = write_tree(&[
        ("data/a.json", "{\"a\":1}"),
        ("data/sub/b.txt", "b"),
        (".env", "X=1"),
    ]);
    let code = r#"const fs = require("fs");
console.log(fs === require("node:fs"));
console.log(fs.readFileSync("data/a.json", "utf8"));
console.log(fs.readFileSync("data/a.json", { encoding: "utf8" }));
console.log(Buffer.isBuffer(fs.readFileSync("data/a.json")), fs.readFileSync("data/a.json").toString("hex"));
console.log(fs.readFileSync(bru.cwd() + "/data/a.json", "utf8"));
console.log(fs.existsSync("data/a.json"), fs.existsSync("data/none"));
const s = fs.statSync("data/a.json");
console.log(s.isFile(), s.isDirectory(), s.size, s.mtime instanceof Date, typeof s.mtimeMs);
console.log(fs.statSync("data").isDirectory());
console.log(JSON.stringify(fs.readdirSync(".")), JSON.stringify(fs.readdirSync("data")));"#;
    let result = send_fs(dir.path(), &script("tests", code), ScriptFs::Read).await;
    assert_eq!(
        console(&result),
        [
            "log:true",
            "log:{\"a\":1}",
            "log:{\"a\":1}",
            "log:true 7b2261223a317d",
            "log:{\"a\":1}",
            "log:true false",
            "log:true false 7 true number",
            "log:true",
            "log:[\"data\",\"opencollection.yml\",\"r.yml\"] [\"a.json\",\"sub\"]",
        ]
    );
    assert!(result.capability_refusals().is_empty());
}

const TRY: &str = "const t = (f) => { try { f(); console.log(\"ok\"); } catch (e) { console.log(e instanceof Error, e.code, e.message); } };\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn errors_carry_node_codes_and_refusals_are_recorded() {
    let dir = write_tree(&[("data/a.json", "{}"), (".git/config", "c")]);
    let code = format!(
        "{TRY}{}",
        r#"const fs = require("fs");
t(() => fs.readFileSync("data/none.json"));
t(() => fs.readFileSync("data"));
t(() => fs.readdirSync("data/a.json"));
t(() => fs.readFileSync(".git/config"));
t(() => fs.readFileSync("../outside.txt"));
t(() => fs.readFileSync("/etc/hostname"));
console.log(fs.existsSync(".git/config"), typeof fs.rmSync, typeof fs.watch);
t(() => fs.rmSync("data"));
t(() => fs.createReadStream("data/a.json"));"#
    );
    let result = send_fs(dir.path(), &script("tests", &code), ScriptFs::Read).await;
    assert_eq!(
        console(&result),
        [
            "log:true ENOENT ENOENT: no such file or directory, open 'data/none.json'",
            "log:true EISDIR EISDIR: illegal operation on a directory, open 'data'",
            "log:true ENOTDIR ENOTDIR: not a directory, scandir 'data/a.json'",
            "log:true EACCES EACCES: permission denied, open '.git/config' (names starting with a dot are refused)",
            "log:true EACCES EACCES: permission denied, open '../outside.txt' (the path climbs above the collection)",
            "log:true EACCES EACCES: permission denied, open '/etc/hostname' (the path is outside the collection)",
            "log:false function function",
            "log:true undefined fs.rmSync is not supported in scripts",
            "log:true undefined fs.createReadStream is not supported in scripts",
        ]
    );
    assert_eq!(
        refusals(&result),
        [(
            ScriptCapability::Files,
            ScriptPhase::Tests,
            RefusalReason::Path
        )]
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_symlinked_path_is_refused_end_to_end() {
    let dir = write_tree(&[("data/a.json", "{}")]);
    std::os::unix::fs::symlink(dir.path().join("data"), dir.path().join("link")).unwrap();
    let code =
        format!("{TRY}const fs = require(\"fs\");\nt(() => fs.readFileSync(\"link/a.json\"));");
    let result = send_fs(dir.path(), &script("tests", &code), ScriptFs::Read).await;
    assert_eq!(
        console(&result),
        [
            "log:true EACCES EACCES: permission denied, open 'link/a.json' (symbolic links are not followed)"
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tampered_stored_write_folder_reads_only_and_is_recorded() {
    let dir = write_tree(&[("data/a.json", "{}"), ("out/x", ""), (".git/config", "c")]);
    let state = tempfile::TempDir::new().unwrap();
    let file = state.path().join("script-trust.json");
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let code =
        "const fs = require(\"fs\");\nconsole.log(fs.readFileSync(\"data/a.json\", \"utf8\"));";
    // A hand-edited trust file can name any folder; only the use-time check decides.
    for folder in ["../outside", ".git", "missing", "data/a.json", ""] {
        let text = serde_json::json!({
            "version": 1,
            "collections": { root.to_string_lossy(): { "fs": { "write": folder } } },
        });
        std::fs::write(&file, text.to_string()).unwrap();
        let grant = apinata_core::ScriptTrust::load(&file)
            .unwrap()
            .script_fs(dir.path());
        assert_eq!(grant, ScriptFs::ReadWrite(folder.into()), "{folder}");
        let result = send_fs(dir.path(), &script("tests", code), grant).await;
        assert_eq!(console(&result), ["log:{}"], "{folder}");
        assert_eq!(
            refusals(&result),
            [(
                ScriptCapability::Files,
                ScriptPhase::Tests,
                RefusalReason::Path
            )],
            "{folder}"
        );
    }
    let result = send_fs(
        dir.path(),
        &script("tests", code),
        ScriptFs::ReadWrite("out".into()),
    )
    .await;
    assert_eq!(console(&result), ["log:{}"]);
    assert!(result.capability_refusals().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_nested_requests_refusals_reach_the_callers_result() {
    let nested = "info:\n  name: n\n  type: http\n  seq: 2\nhttp:\n  method: GET\n  url: \"http://127.0.0.1:9/n\"\nruntime:\n  scripts:\n";
    let nested = format!(
        "{nested}{}",
        script("before-request", "try { require(\"fs\"); } catch (e) {}")
    );
    let dir = write_tree(&[("n.yml", &nested)]);
    let code = "await bru.runRequest(\"n.yml\");";
    let result = send_fs(dir.path(), &script("before-request", code), ScriptFs::Off).await;
    assert_eq!(
        refusals(&result),
        [(
            ScriptCapability::Files,
            ScriptPhase::PreRequest,
            RefusalReason::NotGranted
        )]
    );
}
