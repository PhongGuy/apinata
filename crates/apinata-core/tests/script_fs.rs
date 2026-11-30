//! The `fs` module in scripts: grants, reads, writes and refusals.

use crate::script_support;

use apinata_core::{
    ContextOptions, Outcome, RefusalReason, RequestResult, ScriptCapability, ScriptFs, ScriptPhase,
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
    let writing = format!(
        "{code}\ntry {{ fs.writeFileSync(\"out/w\", \"x\"); }} catch (e) {{ console.log(e.code); }}"
    );
    // A hand-edited trust file can name any folder; only the use-time check decides, and a
    // folder that fails it leaves reads working and refuses the first write as read-only.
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
        let result = send_fs(dir.path(), &script("tests", &writing), grant).await;
        assert_eq!(console(&result), ["log:{}", "log:EROFS"], "{folder}");
        assert_eq!(
            refusals(&result),
            [(
                ScriptCapability::Files,
                ScriptPhase::Tests,
                RefusalReason::ReadOnly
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writes_under_read_fail_read_only() {
    let dir = write_tree(&[("out/keep", "")]);
    let code = format!(
        "{TRY}const fs = require(\"fs\");\nt(() => fs.writeFileSync(\"out/x.txt\", \"hi\"));"
    );
    let result = send_fs(dir.path(), &script("tests", &code), ScriptFs::Read).await;
    assert_eq!(
        console(&result),
        ["log:true EROFS EROFS: read-only file system, open 'out/x.txt'"]
    );
    assert!(!dir.path().join("out/x.txt").exists());
    assert_eq!(
        refusals(&result),
        [(
            ScriptCapability::Files,
            ScriptPhase::Tests,
            RefusalReason::ReadOnly
        )]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writes_land_in_the_write_folder_only() {
    let dir = write_tree(&[("out/keep", ""), ("data/a.json", "{}")]);
    let code = format!(
        "{TRY}{}",
        r#"const fs = require("fs");
fs.mkdirSync("out/a/b", { recursive: true });
fs.writeFileSync("out/a/b/x.txt", "one");
fs.appendFileSync("out/a/b/x.txt", "+two");
fs.writeFileSync("out/bin", new Uint8Array([0, 255]));
console.log(fs.readFileSync("out/a/b/x.txt", "utf8"), fs.readFileSync("out/bin").toString("hex"));
fs.renameSync("out/a/b/x.txt", "out/y.txt");
fs.unlinkSync("out/bin");
console.log(JSON.stringify(fs.readdirSync("out")));
t(() => fs.writeFileSync("out/n.txt", 5));
t(() => fs.writeFileSync("data/x.txt", "x"));
t(() => fs.renameSync("r.yml", "out/r.yml"));
t(() => fs.writeFileSync("out/../../package.json", "{}"));"#
    );
    let result = send_fs(
        dir.path(),
        &script("tests", &code),
        ScriptFs::ReadWrite("out".into()),
    )
    .await;
    assert_eq!(
        console(&result),
        [
            "log:one+two 00ff",
            "log:[\"a\",\"keep\",\"y.txt\"]",
            "log:true undefined data must be a string or a Uint8Array",
            "log:true EACCES writing data/x.txt is refused: it is outside the write folder out",
            "log:true EACCES writing r.yml is refused: it is outside the write folder out",
            "log:true EACCES writing out/../../package.json is refused: the path climbs above the collection",
        ]
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("out/y.txt")).unwrap(),
        "one+two"
    );
    assert!(dir.path().join("r.yml").exists());
    assert!(!dir.path().join("data/x.txt").exists());
    assert_eq!(
        refusals(&result),
        [(
            ScriptCapability::Files,
            ScriptPhase::Tests,
            RefusalReason::Path
        )]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_folder_failing_its_rules_runs_read_only() {
    for folder in ["", ".git", "node_modules", "missing"] {
        let dir = write_tree(&[(".git/keep", ""), ("node_modules/keep", "")]);
        let target = if folder.is_empty() {
            "x.txt".to_owned()
        } else {
            format!("{folder}/x.txt")
        };
        let code = format!(
            "{TRY}const fs = require(\"fs\");\nt(() => fs.writeFileSync(\"{target}\", \"x\"));"
        );
        let result = send_fs(
            dir.path(),
            &script("tests", &code),
            ScriptFs::ReadWrite(folder.into()),
        )
        .await;
        let lines = console(&result);
        assert!(
            lines[0].starts_with("log:true EROFS "),
            "{folder}: {lines:?}"
        );
        assert_eq!(
            refusals(&result),
            [(
                ScriptCapability::Files,
                ScriptPhase::Tests,
                RefusalReason::ReadOnly
            )],
            "{folder}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_path_that_is_not_a_string_reads_as_nodes_type_error() {
    let dir = write_tree(&[]);
    let code = format!(
        "{TRY}const fs = require(\"fs\");\nt(() => fs.readFileSync(5));\nt(() => fs.renameSync(\"a\"));\nt(() => fs.readFileSync());\nt(() => fs.readFileSync(null));"
    );
    let result = send_fs(dir.path(), &script("tests", &code), ScriptFs::Read).await;
    assert_eq!(
        console(&result),
        [
            "log:true ERR_INVALID_ARG_TYPE The \"path\" argument must be of type string or an instance of Buffer or URL. Received type number (5)",
            "log:true ERR_INVALID_ARG_TYPE The \"newPath\" argument must be of type string or an instance of Buffer or URL. Received undefined",
            "log:true ERR_INVALID_ARG_TYPE The \"path\" argument must be of type string or an instance of Buffer or URL. Received undefined",
            "log:true ERR_INVALID_ARG_TYPE The \"path\" argument must be of type string or an instance of Buffer or URL. Received null",
        ]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn promise_calls_mirror_the_sync_ones() {
    let dir = write_tree(&[("out/keep", "")]);
    let code = r#"const fsp = require("fs/promises");
console.log(fsp === require("node:fs/promises"), fsp === require("fs").promises);
await fsp.mkdir("out/p", { recursive: true });
await fsp.writeFile("out/p/a.txt", "one");
await fsp.appendFile("out/p/a.txt", "+two");
console.log(await fsp.readFile("out/p/a.txt", "utf8"));
const s = await fsp.stat("out/p/a.txt");
console.log(s.isFile(), s.size);
console.log(JSON.stringify(await fsp.readdir("out/p")));
await fsp.rename("out/p/a.txt", "out/b.txt");
await fsp.unlink("out/b.txt");
try { await fsp.readFile("out/none"); } catch (e) { console.log(e.code); }
try { await fsp.writeFile("data.txt", "x"); } catch (e) { console.log(e.code); }"#;
    let result = send_fs(
        dir.path(),
        &script("tests", code),
        ScriptFs::ReadWrite("out".into()),
    )
    .await;
    assert_eq!(
        console(&result),
        [
            "log:true true",
            "log:one+two",
            "log:true 7",
            "log:[\"a.txt\"]",
            "log:ENOENT",
            "log:EACCES"
        ]
    );
    assert!(!dir.path().join("out/b.txt").exists());
    assert!(!dir.path().join("data.txt").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsupported_promise_members_reject() {
    let dir = write_tree(&[("out/keep", "")]);
    let code = r#"const fsp = require("fs/promises");
try { await fsp.rm("out/keep"); } catch (e) { console.log(e.message); }"#;
    let result = send_fs(
        dir.path(),
        &script("tests", code),
        ScriptFs::ReadWrite("out".into()),
    )
    .await;
    assert_eq!(
        console(&result),
        ["log:fs.promises.rm is not supported in scripts"]
    );
    assert!(dir.path().join("out/keep").exists());
}

// The only blocking thread is held past the phase's time limit, so the script's write is
// still queued when the phase ends; it must not land once the thread frees up.
#[test]
fn a_promise_write_queued_when_the_phase_ends_never_lands() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    rt.block_on(async {
        let dir = write_tree(&[("out/keep", "")]);
        let code = r#"const fsp = require("fs/promises");
fsp.writeFile("out/late.txt", "x");
await new Promise((r) => setTimeout(r, 20));
while (true) {}"#;
        std::fs::write(dir.path().join("opencollection.yml"), ROOT).expect("root");
        std::fs::write(
            dir.path().join("r.yml"),
            scripted(
                "R",
                "http://127.0.0.1:9/r",
                &script("before-request", code),
                "",
            ),
        )
        .expect("request");
        let hold = std::time::Duration::from_millis(3000);
        let start = std::time::Instant::now();
        let hog = tokio::task::spawn_blocking(move || std::thread::sleep(hold));
        let opts = apinata_core::RunOptions::new().scripts(
            apinata_core::ScriptOptions::new()
                .enabled(true)
                .timeout(std::time::Duration::from_millis(200))
                .files(ScriptFs::ReadWrite("out".into())),
        );
        let (result, _) = send_full(
            dir.path(),
            "r.yml",
            opts,
            apinata_core::ContextOptions::new(),
            apinata_core::ExecOptions::new(),
        )
        .await;
        assert_eq!(result.outcome, Outcome::Errored);
        assert!(start.elapsed() < hold, "the phase ended after the hold");
        hog.await.expect("hog");
        // Give a late write time to land before judging.
        let late = dir.path().join("out/late.txt");
        for _ in 0..20 {
            assert!(!late.exists(), "a write landed after its phase ended");
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    });
}

const SECRET: &str = "S3cret-tok-77";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_holding_a_secret_is_refused_without_quoting_it() {
    let dir = write_tree(&[("out/keep", "")]);
    let code = format!(
        "{TRY}{}",
        r#"const fs = require("fs");
const v = bru.getEnvVar("tok");
t(() => fs.writeFileSync("out/a.json", JSON.stringify({ token: v })));
t(() => fs.writeFileSync("out/b.txt", Buffer.from(v).toString("base64")));
t(() => fs.appendFileSync("out/c.txt", "x" + v));
fs.writeFileSync("out/ok.txt", "nothing secret");
console.log(fs.existsSync("out/a.json"), fs.existsSync("out/b.txt"), fs.existsSync("out/c.txt"), fs.existsSync("out/ok.txt"));"#
    );
    let ctx = ContextOptions::new().sensitive_env_var("tok", SECRET);
    let result = send_fs_with(
        dir.path(),
        &script("tests", &code),
        ScriptFs::ReadWrite("out".into()),
        ctx,
    )
    .await;
    let lines = console(&result);
    assert_eq!(
        lines,
        [
            "log:true EACCES writing out/a.json is refused: it holds the value of secret variable tok",
            "log:true EACCES writing out/b.txt is refused: it holds the value of secret variable tok",
            "log:true EACCES writing out/c.txt is refused: it holds the value of secret variable tok",
            "log:false false false true",
        ]
    );
    assert!(lines.iter().all(|l| !l.contains(SECRET)));
    assert_eq!(
        refusals(&result),
        [(
            ScriptCapability::Files,
            ScriptPhase::Tests,
            RefusalReason::Secret
        )]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_value_under_four_characters_is_not_matched() {
    let dir = write_tree(&[("out/keep", "")]);
    let code = r#"require("fs").writeFileSync("out/pin.txt", bru.getEnvVar("pin"));"#;
    let ctx = ContextOptions::new().sensitive_env_var("pin", "abc");
    let result = send_fs_with(
        dir.path(),
        &script("tests", code),
        ScriptFs::ReadWrite("out".into()),
        ctx,
    )
    .await;
    assert_eq!(
        std::fs::read_to_string(dir.path().join("out/pin.txt")).unwrap(),
        "abc",
        "{:?}",
        console(&result)
    );
    assert!(result.capability_refusals().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_is_refused_when_the_secret_set_cannot_be_built() {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("out/keep", ""),
        (
            "r.yml",
            &scripted(
                "R",
                "http://127.0.0.1:9/{{nope}}",
                &script(
                    "before-request",
                    "try { require(\"fs\").writeFileSync(\"out/a.txt\", \"x\"); } catch (e) { console.log(e.code, e.message); }",
                ),
                "",
            ),
        ),
    ]);
    let opts = apinata_core::RunOptions::new().scripts(
        apinata_core::ScriptOptions::new()
            .enabled(true)
            .files(ScriptFs::ReadWrite("out".into())),
    );
    let result = send(dir.path(), "r.yml", opts).await;
    let lines = console(&result);
    assert!(
        lines.iter().any(|l| l.starts_with(
            "log:EACCES writing out/a.txt is refused: cannot check the write for secret values: "
        )),
        "{lines:?}"
    );
    assert!(!dir.path().join("out/a.txt").exists());
    assert!(refusals(&result).contains(&(
        ScriptCapability::Files,
        ScriptPhase::PreRequest,
        RefusalReason::Secret
    )));
}
