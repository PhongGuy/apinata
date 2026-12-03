//! `apinata export`: the Postman file on stdout or in a file, environments, notes, exit codes.

use crate::common;

use common::{ROOT, apinata, check, get, write_tree};
use serde_json::{Value, json};
use std::path::Path;

fn collection() -> tempfile::TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "a.yml",
            &get("a", 1, "http://x.test/a", &check("res.status", "eq", "200")),
        ),
        (
            "environments/dev.yml",
            "name: dev\nvariables:\n  - name: host\n    value: http://x.test\n  - name: token\n    secret: true\n",
        ),
    ])
}

fn export(dir: &Path, out: &Path) -> std::process::Output {
    apinata()
        .arg("export")
        .arg(dir)
        .args(["--format", "postman", "--out"])
        .arg(out)
        .output()
        .expect("runs")
}

#[test]
fn stdout_holds_the_collection_and_stderr_the_notes() {
    let col = collection();
    let out = export(col.path(), Path::new("-"));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let v: Value = serde_json::from_slice(&out.stdout).expect("JSON");
    assert_eq!(v["info"]["name"], "t");
    assert_eq!(v["item"][0]["name"], "a");
    assert_eq!(v["item"][0]["request"]["url"]["raw"], "http://x.test/a");
    assert!(
        stderr.contains("note: a / assertions: assertions turned into Postman tests"),
        "{stderr}"
    );
}

#[test]
fn out_writes_the_same_bytes_and_nothing_else() {
    let col = collection();
    let dest = tempfile::tempdir().unwrap();
    let file = dest.path().join("c.postman_collection.json");
    assert_eq!(export(col.path(), &file).status.code(), Some(0));
    assert_eq!(
        std::fs::read(&file).unwrap(),
        export(col.path(), Path::new("-")).stdout
    );
    let names: Vec<String> = std::fs::read_dir(dest.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["c.postman_collection.json"]);
}

// A new export gets the mode any other new file in that directory gets under the current
// umask; a replaced one keeps its mode.
#[cfg(unix)]
#[test]
fn out_gets_ordinary_permissions() {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let col = collection();
    let dest = tempfile::tempdir().unwrap();
    let plain = dest.path().join("plain");
    std::fs::write(&plain, b"").unwrap();
    let file = dest.path().join("c.postman_collection.json");
    assert_eq!(export(col.path(), &file).status.code(), Some(0));
    assert_eq!(mode(&file), mode(&plain));
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
    assert_eq!(export(col.path(), &file).status.code(), Some(0));
    assert_eq!(mode(&file), 0o640);
}

#[test]
fn env_dir_writes_each_environment_with_secrets_empty() {
    let col = collection();
    let dest = tempfile::tempdir().unwrap();
    let envs = dest.path().join("nested/envs");
    let out = apinata()
        .arg("export")
        .arg(col.path())
        .args(["--format", "postman", "--out"])
        .arg(dest.path().join("c.json"))
        .arg("--env-dir")
        .arg(&envs)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value =
        serde_json::from_slice(&std::fs::read(envs.join("dev.postman_environment.json")).unwrap())
            .unwrap();
    assert_eq!(v["name"], "dev");
    assert_eq!(
        v["values"],
        json!([
        {"key": "host", "value": "http://x.test", "type": "default", "enabled": true},
        {"key": "token", "value": "", "type": "secret", "enabled": true}])
    );
}

#[test]
fn failures_exit_3_and_write_nothing() {
    let col = collection();
    let dest = tempfile::tempdir().unwrap();
    let missing = dest.path().join("missing/c.json");
    let out = export(col.path(), &missing);
    assert_eq!(out.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let folder = dest.path().join("missing");
    let plain = format!("the folder {} does not exist", folder.display());
    assert!(stderr.contains(&plain), "{stderr}");
    assert!(!stderr.contains("os error"), "{stderr}");
    assert!(!missing.exists());
    let empty = tempfile::tempdir().unwrap();
    assert_eq!(export(empty.path(), Path::new("-")).status.code(), Some(3));
    let out = apinata()
        .arg("export")
        .arg(col.path())
        .args(["--format", "insomnia", "--out", "-"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
}

#[test]
fn environments_whose_stems_collide_get_a_number() {
    // ` dev` sorts before `dev` and trims to the same stem, so `dev` takes the ` (2)`.
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "environments/dev.yml",
            "name: dev
variables: []
",
        ),
        (
            "environments/ dev.yml",
            "name: spaced
variables: []
",
        ),
    ]);
    let dest = tempfile::tempdir().unwrap();
    let out = apinata()
        .arg("export")
        .arg(col.path())
        .args(["--format", "postman", "--out"])
        .arg(dest.path().join("c.json"))
        .arg("--env-dir")
        .arg(dest.path())
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let name = |file: &str| -> Value {
        let v: Value =
            serde_json::from_slice(&std::fs::read(dest.path().join(file)).expect(file)).unwrap();
        v["name"].clone()
    };
    assert_eq!(name("dev.postman_environment.json"), " dev");
    assert_eq!(name("dev (2).postman_environment.json"), "dev");
}

#[test]
fn load_errors_are_warnings_and_the_rest_still_exports() {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "a.yml",
            &get("a", 1, "http://x.test/a", &check("res.status", "eq", "200")),
        ),
        ("bad.yml", "info: [\n"),
    ]);
    let out = export(col.path(), Path::new("-"));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(
        stderr
            .lines()
            .any(|l| l.starts_with("warning: ") && l.contains("bad.yml")),
        "{stderr}"
    );
    let v: Value = serde_json::from_slice(&out.stdout).expect("JSON");
    assert_eq!(v["item"].as_array().unwrap().len(), 1);
}

fn export_openapi(dir: &Path, out: &Path) -> std::process::Output {
    apinata()
        .arg("export")
        .arg(dir)
        .args(["--format", "openapi", "--out"])
        .arg(out)
        .output()
        .expect("runs")
}

#[test]
fn openapi_goes_to_stdout_with_notes_on_stderr() {
    let col = collection();
    let out = export_openapi(col.path(), Path::new("-"));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let v: Value = serde_json::from_slice(&out.stdout).expect("JSON");
    assert_eq!(v["openapi"], "3.1.0");
    assert_eq!(v["info"]["title"], "t");
    assert_eq!(v["servers"], json!([{"url": "http://x.test"}]));
    assert_eq!(v["paths"]["/a"]["get"]["summary"], "a");
    assert!(
        stderr.contains(
            "note: collection / assertions: 1 item has assertions; OpenAPI has no place for them"
        ),
        "{stderr}"
    );
}

#[test]
fn openapi_out_writes_the_same_bytes() {
    let col = collection();
    let dest = tempfile::tempdir().unwrap();
    let file = dest.path().join("c.openapi.json");
    assert_eq!(export_openapi(col.path(), &file).status.code(), Some(0));
    assert_eq!(
        std::fs::read(&file).unwrap(),
        export_openapi(col.path(), Path::new("-")).stdout
    );
}

#[test]
fn env_dir_with_openapi_is_a_usage_error() {
    let col = collection();
    let dest = tempfile::tempdir().unwrap();
    let file = dest.path().join("c.openapi.json");
    let envs = dest.path().join("envs");
    let out = apinata()
        .arg("export")
        .arg(col.path())
        .args(["--format", "openapi", "--out"])
        .arg(&file)
        .arg("--env-dir")
        .arg(&envs)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(
            "--env-dir does not apply to --format openapi; environments are carried as servers"
        ),
        "{stderr}"
    );
    assert!(!file.exists() && !envs.exists());
}

fn credential_collection() -> tempfile::TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        (
            "a.yml",
            "info:\n  name: a\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"http://x.test/a\"\n  headers:\n    - name: Authorization\n      value: Basic abc\n",
        ),
    ])
}

fn export_html(dir: &Path, out: &Path) -> std::process::Output {
    apinata()
        .arg("export")
        .arg(dir)
        .args(["--format", "html", "--out"])
        .arg(out)
        .output()
        .expect("runs")
}

#[test]
fn html_goes_to_stdout_with_notes_on_stderr() {
    let col = credential_collection();
    let out = export_html(col.path(), Path::new("-"));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let page = String::from_utf8(out.stdout).expect("UTF-8");
    assert!(page.starts_with("<!doctype html>\n"), "{page}");
    assert!(page.contains("<title>t</title>"), "{page}");
    assert!(
        page.contains("<a href=\"#r-1\"><span class=\"method m-get\">GET</span> a</a>"),
        "{page}"
    );
    assert!(
        stderr.contains("note: a / headers: header Authorization holds a literal credential, written into the page"),
        "{stderr}"
    );
}

#[test]
fn html_out_writes_the_same_bytes() {
    let col = credential_collection();
    let dest = tempfile::tempdir().unwrap();
    let file = dest.path().join("c.docs.html");
    assert_eq!(export_html(col.path(), &file).status.code(), Some(0));
    assert_eq!(
        std::fs::read(&file).unwrap(),
        export_html(col.path(), Path::new("-")).stdout
    );
}

#[test]
fn env_dir_with_html_is_a_usage_error() {
    let col = credential_collection();
    let dest = tempfile::tempdir().unwrap();
    let file = dest.path().join("c.docs.html");
    let envs = dest.path().join("envs");
    let out = apinata()
        .arg("export")
        .arg(col.path())
        .args(["--format", "html", "--out"])
        .arg(&file)
        .arg("--env-dir")
        .arg(&envs)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(
            "--env-dir does not apply to --format html; the page lists environments only with --include-environments"
        ),
        "{stderr}"
    );
    assert!(!file.exists() && !envs.exists());
}

fn openapi_export(dir: &Path, format: &str, out: &Path) -> std::process::Output {
    apinata()
        .arg("export")
        .arg(dir)
        .args(["--format", format])
        .arg("--out")
        .arg(out)
        .output()
        .expect("runs")
}

#[test]
fn openapi_yaml_format_writes_yaml_to_any_path() {
    let col = collection();
    let json = openapi_export(col.path(), "openapi", Path::new("-"));
    let yaml = openapi_export(col.path(), "openapi-yaml", Path::new("-"));
    assert_eq!(yaml.status.code(), Some(0));
    let want: Value = serde_json::from_slice(&json.stdout).unwrap();
    let got: Value = yaml_serde::from_slice(&yaml.stdout).expect("YAML");
    assert_eq!(got, want);
    assert!(!yaml.stdout.starts_with(b"{"));
}

#[test]
fn openapi_yaml_and_yml_out_paths_pick_yaml_and_json_stays_the_default() {
    let col = collection();
    let dest = tempfile::tempdir().unwrap();
    let json = openapi_export(col.path(), "openapi", &dest.path().join("a.openapi.json"));
    assert_eq!(json.status.code(), Some(0));
    let want: Value =
        serde_json::from_slice(&std::fs::read(dest.path().join("a.openapi.json")).unwrap())
            .unwrap();
    for name in ["a.openapi.yaml", "a.openapi.yml"] {
        let file = dest.path().join(name);
        assert_eq!(
            openapi_export(col.path(), "openapi", &file).status.code(),
            Some(0)
        );
        let got: Value = yaml_serde::from_slice(&std::fs::read(&file).unwrap()).expect("YAML");
        assert_eq!(got, want, "{name}");
    }
}

#[test]
fn openapi_yaml_format_writes_yaml_to_a_json_named_file() {
    let col = collection();
    let dest = tempfile::tempdir().unwrap();
    let file = dest.path().join("a.json");
    assert_eq!(
        openapi_export(col.path(), "openapi-yaml", &file)
            .status
            .code(),
        Some(0)
    );
    let _: Value = yaml_serde::from_slice(&std::fs::read(&file).unwrap()).expect("YAML");
    assert!(!std::fs::read(&file).unwrap().starts_with(b"{"));
}

fn html_with_flag(flag: &str) -> (String, String, Option<i32>) {
    let col = collection();
    std::fs::write(col.path().join(".env"), "token=dotenv-secret-value\n").unwrap();
    let out = apinata()
        .arg("export")
        .arg(col.path())
        .args(["--format", "html", "--out", "-", flag])
        .output()
        .expect("runs");
    (
        String::from_utf8(out.stdout).expect("UTF-8"),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.code(),
    )
}

#[test]
fn html_include_scripts_adds_the_assertions() {
    let (page, stderr, code) = html_with_flag("--include-scripts");
    assert_eq!(code, Some(0), "{stderr}");
    assert!(
        page.contains("<li><code>res.status eq 200</code></li>"),
        "{page}"
    );
    assert!(!page.contains("id=\"environments\""), "{page}");
}

#[test]
fn html_include_environments_masks_secrets() {
    let (page, stderr, code) = html_with_flag("--include-environments");
    assert_eq!(code, Some(0), "{stderr}");
    assert!(
        page.contains("<tr><td>host</td><td>http://x.test</td></tr>"),
        "{page}"
    );
    assert!(
        page.contains("<tr><td>token</td><td><span class=\"tag\">secret</span></td></tr>"),
        "{page}"
    );
    assert!(!page.contains("dotenv-secret-value"), "{page}");
    assert!(!page.contains("res.status"), "{page}");
}

#[test]
fn html_section_flags_are_a_usage_error_for_other_formats() {
    let col = collection();
    let out = apinata()
        .arg("export")
        .arg(col.path())
        .args(["--format", "postman", "--out", "-", "--include-scripts"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("--include-scripts does not apply"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn scripted() -> tempfile::TempDir {
    let a = get("a", 1, "http://x.test/a", &check("res.status", "eq", "200"))
        + "  scripts:\n    - type: before-request\n      code: \"bru.setVar('k', 1);\"\n";
    write_tree(&[("opencollection.yml", ROOT), ("a.yml", &a)])
}

fn postman_stdout(dir: &Path, extra: &[&str]) -> (Value, String) {
    let out = apinata()
        .arg("export")
        .arg(dir)
        .args(["--format", "postman", "--out", "-"])
        .args(extra)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    (serde_json::from_slice(&out.stdout).expect("JSON"), stderr)
}

#[test]
fn postman_scripts_are_translated_by_default() {
    let col = scripted();
    let (v, stderr) = postman_stdout(col.path(), &[]);
    assert_eq!(
        v["item"][0]["event"][0]["script"]["exec"],
        json!(["pm.variables.set('k', 1);"])
    );
    assert!(
        stderr.contains(
            "note: a / pre-request script: script translated; 1 call rewritten for Postman"
        ),
        "{stderr}"
    );
}

#[test]
fn keep_scripts_writes_them_as_written() {
    let col = scripted();
    let (v, stderr) = postman_stdout(col.path(), &["--keep-scripts"]);
    assert_eq!(
        v["item"][0]["event"][0]["script"]["exec"],
        json!(["bru.setVar('k', 1);"])
    );
    assert!(
        stderr.contains(
            "note: scripts: scripts exported as written; their API calls are not translated"
        ),
        "{stderr}"
    );
}

#[test]
fn keep_scripts_is_a_usage_error_for_other_formats() {
    let col = scripted();
    for format in ["openapi", "openapi-yaml", "html"] {
        let out = apinata()
            .arg("export")
            .arg(col.path())
            .args(["--format", format, "--out", "-", "--keep-scripts"])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(3), "{format}: {stderr}");
        assert!(
            stderr.contains(
                "--keep-scripts does not apply to this format; it applies to --format postman"
            ),
            "{format}: {stderr}"
        );
    }
}

#[test]
fn a_websocket_item_is_a_note_in_every_format_and_the_export_exits_0() {
    let ws = "info:\n  name: Echo\n  type: websocket\n  seq: 2\n\nwebsocket:\n  url: ws://127.0.0.1:1/ws\n  auth: inherit\n";
    let col = collection();
    std::fs::write(col.path().join("ws.yml"), ws).expect("writes");
    for format in ["postman", "openapi", "html"] {
        let out = apinata()
            .arg("export")
            .arg(col.path())
            .args(["--format", format, "--out", "-"])
            .output()
            .expect("runs");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{format}: {stderr}");
        assert!(stderr.contains("Echo"), "{format}: {stderr}");
        assert!(!stderr.contains("warning"), "{format}: {stderr}");
    }
}
