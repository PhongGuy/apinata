//! Launch consent: the approved-launch record in the script trust file, its key, and which
//! code may make a consent.

use crate::common::ROOT;
use crate::common::mcp::mcp_item;
use apinata_core::{
    ContextOptions, KeyValue, McpTarget, RequestFile, ScriptDecision, ScriptTrust, prepare_mcp,
    script_hash,
};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// A trust-file directory, the collection root the approvals name, and two shared work dirs.
struct Fixture {
    state: TempDir,
    root: TempDir,
    work: TempDir,
    elsewhere: TempDir,
}

fn fixture() -> Fixture {
    let dir = || TempDir::new().unwrap();
    Fixture {
        state: dir(),
        root: dir(),
        work: dir(),
        elsewhere: dir(),
    }
}

impl Fixture {
    fn trust_path(&self) -> PathBuf {
        self.state.path().join("script-trust.json")
    }
    fn key_path(&self) -> PathBuf {
        self.state.path().join("script-trust.key")
    }
}

fn quote(text: &str) -> String {
    serde_json::to_string(text).unwrap()
}

/// A stdio target with `args`, the env rows `env` (name, value) and cwd `cwd`, where `{{tok}}`
/// reads the secret `tok`.
fn target(cwd: &Path, args: &[&str], env: &[(&str, &str)], tok: &str) -> McpTarget {
    let args: Vec<String> = args.iter().map(|a| quote(a)).collect();
    let mut under = format!(
        "  command: node\n  args: [{}]\n  cwd: {}\n  env:\n",
        args.join(", "),
        quote(&cwd.to_string_lossy())
    );
    for (name, value) in env {
        under.push_str(&format!(
            "    - name: {name}\n      value: {}\n",
            quote(value)
        ));
    }
    let options = ContextOptions::new().sensitive_env_var("tok", tok);
    let it = mcp_item(ROOT, "stdio", &under, "", options);
    prepare_mcp(&it.file, &it.ctx, it.dir.path()).expect("resolves")
}

fn base(f: &Fixture) -> McpTarget {
    target(
        f.work.path(),
        &["server.js"],
        &[("A", "1"), ("TOKEN", "{{tok}}")],
        "t-one",
    )
}

#[test]
fn an_approved_launch_consents_for_its_root_only_and_survives_reload() {
    let f = fixture();
    let t = base(&f);
    let mut trust = ScriptTrust::empty(f.trust_path());
    assert!(trust.launch_consent(f.root.path(), &t).is_none());
    trust.approve_launch(f.root.path(), &t).unwrap();
    assert!(trust.launch_consent(f.root.path(), &t).is_some());
    assert!(trust.launch_consent(f.elsewhere.path(), &t).is_none());
    trust.save().unwrap();
    let back = ScriptTrust::load(f.trust_path()).unwrap();
    assert!(back.launch_consent(f.root.path(), &t).is_some());
}

#[test]
fn any_change_to_the_command_line_asks_again() {
    let f = fixture();
    let mut trust = ScriptTrust::empty(f.trust_path());
    trust.approve_launch(f.root.path(), &base(&f)).unwrap();
    let reordered = target(
        f.work.path(),
        &["server.js"],
        &[("TOKEN", "{{tok}}"), ("A", "1")],
        "t-one",
    );
    assert!(trust.launch_consent(f.root.path(), &reordered).is_some());
    for (what, changed) in [
        (
            "an arg",
            target(
                f.work.path(),
                &["evil.js"],
                &[("A", "1"), ("TOKEN", "{{tok}}")],
                "t-one",
            ),
        ),
        (
            "the cwd",
            target(
                f.elsewhere.path(),
                &["server.js"],
                &[("A", "1"), ("TOKEN", "{{tok}}")],
                "t-one",
            ),
        ),
        (
            "an env value",
            target(
                f.work.path(),
                &["server.js"],
                &[("A", "2"), ("TOKEN", "{{tok}}")],
                "t-one",
            ),
        ),
        (
            "an env name",
            target(
                f.work.path(),
                &["server.js"],
                &[("NODE_OPTIONS", "1"), ("TOKEN", "{{tok}}")],
                "t-one",
            ),
        ),
        (
            "a rotated secret",
            target(
                f.work.path(),
                &["server.js"],
                &[("A", "1"), ("TOKEN", "{{tok}}")],
                "t-two",
            ),
        ),
    ] {
        assert!(
            trust.launch_consent(f.root.path(), &changed).is_none(),
            "{what}"
        );
    }
}

#[test]
fn launch_approvals_and_script_approvals_never_mix() {
    let f = fixture();
    let t = base(&f);
    let mut trust = ScriptTrust::empty(f.trust_path());
    trust.approve(f.root.path(), [script_hash("console.log(1)")]);
    assert!(trust.launch_consent(f.root.path(), &t).is_none());
    trust.approve_launch(f.root.path(), &t).unwrap();
    assert_eq!(
        trust.approved(f.root.path()).len(),
        1,
        "a launch is not a script hash"
    );
    trust.save().unwrap();
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(f.trust_path()).unwrap()).unwrap();
    let entry = json["collections"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .clone();
    let launches = entry["approved_launches"]
        .as_array()
        .expect("approved_launches");
    assert_eq!(launches.len(), 1);
    let digest = launches[0].as_str().unwrap();
    assert_eq!(digest.len(), 64);
    assert!(
        !entry["approved"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h == digest)
    );
    let text = fs::read_to_string(f.trust_path()).unwrap();
    assert!(
        !text.contains("t-one"),
        "the secret value reached the trust file"
    );
}

#[test]
fn the_key_is_private_kept_and_a_lost_key_asks_again() {
    let f = fixture();
    let t = base(&f);
    let mut trust = ScriptTrust::empty(f.trust_path());
    trust.approve_launch(f.root.path(), &t).unwrap();
    trust.save().unwrap();
    let key = fs::read_to_string(f.key_path()).expect("the key file exists");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(f.key_path()).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    trust.approve_launch(f.root.path(), &t).unwrap();
    assert_eq!(
        fs::read_to_string(f.key_path()).unwrap(),
        key,
        "a valid key is never rewritten"
    );

    fs::remove_file(f.key_path()).unwrap();
    let back = ScriptTrust::load(f.trust_path()).unwrap();
    assert!(
        back.launch_consent(f.root.path(), &t).is_none(),
        "a missing key asks again"
    );
    fs::write(f.key_path(), "not a key\n").unwrap();
    assert!(
        back.launch_consent(f.root.path(), &t).is_none(),
        "a malformed key asks again"
    );

    let mut again = ScriptTrust::load(f.trust_path()).unwrap();
    again.approve_launch(f.root.path(), &t).unwrap();
    assert!(again.launch_consent(f.root.path(), &t).is_some());
    assert_ne!(
        fs::read_to_string(f.key_path()).unwrap(),
        key,
        "a new key was made"
    );
}

#[test]
fn forgetting_launches_keeps_the_other_trust() {
    let f = fixture();
    let t = base(&f);
    let mut trust = ScriptTrust::empty(f.trust_path());
    trust.set_decision(f.root.path(), Some(ScriptDecision::Allowed));
    trust.approve_launch(f.root.path(), &t).unwrap();
    trust.forget_launches(f.root.path());
    trust.save().unwrap();
    let back = ScriptTrust::load(f.trust_path()).unwrap();
    assert!(back.launch_consent(f.root.path(), &t).is_none());
    assert_eq!(back.decision(f.root.path()), Some(ScriptDecision::Allowed));
}

#[test]
fn an_http_target_has_no_launch_to_approve() {
    let f = fixture();
    let it = mcp_item(
        ROOT,
        "http",
        "  url: http://127.0.0.1:9/mcp\n",
        "",
        ContextOptions::new(),
    );
    let t = prepare_mcp(&it.file, &it.ctx, it.dir.path()).expect("resolves");
    let mut trust = ScriptTrust::empty(f.trust_path());
    trust.approve_launch(f.root.path(), &t).unwrap();
    assert!(trust.launch_consent(f.root.path(), &t).is_none());
    assert!(!f.key_path().exists(), "no key is made for nothing");
}

/// Every `.rs` file under `dir`, skipping build output and hidden directories.
fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if name != "target" && !name.starts_with('.') {
                sources(&path, out);
            }
        } else if name.ends_with(".rs") {
            out.push(path);
        }
    }
}

#[test]
fn only_the_cli_names_the_flag_consent_constructor() {
    // Built from pieces so this file does not name it.
    let needle = ["from_cli", "_flag"].concat();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = fs::canonicalize(repo).unwrap();
    let mut files = Vec::new();
    sources(&repo.join("crates"), &mut files);
    sources(&repo.join("tools"), &mut files);
    // Joined per segment: a canonical Windows path is verbatim and takes no `/` separators.
    let defining = ["crates", "apinata-core", "src", "mcp", "launch.rs"]
        .iter()
        .fold(repo.clone(), |path, part| path.join(part));
    let cli = repo.join("crates").join("apinata-cli");
    let mut found_definition = false;
    let mut offenders = Vec::new();
    for file in files {
        let text = fs::read_to_string(&file).unwrap_or_default();
        if !text.contains(&needle) {
            continue;
        }
        if file == defining {
            found_definition = true;
        } else if !file.starts_with(&cli) {
            offenders.push(file);
        }
    }
    assert!(
        found_definition,
        "the scan did not find the constructor's definition"
    );
    assert!(offenders.is_empty(), "outside the CLI: {offenders:?}");
}

#[test]
fn the_mcp_server_crate_never_names_launch_approval() {
    // The AI-facing server may only ask; approving a launch stays with the app and the CLI.
    let needle = ["approve", "_launch"].concat();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repo = fs::canonicalize(repo).unwrap();
    let mut core = Vec::new();
    sources(
        &repo.join("crates").join("apinata-core").join("src"),
        &mut core,
    );
    assert!(
        core.iter()
            .any(|f| fs::read_to_string(f).unwrap_or_default().contains(&needle)),
        "the scan did not find the approval's definition"
    );
    let mut files = Vec::new();
    sources(&repo.join("crates").join("apinata-mcp"), &mut files);
    assert!(!files.is_empty(), "the scan found no MCP server sources");
    let offenders: Vec<_> = files
        .into_iter()
        .filter(|f| fs::read_to_string(f).unwrap_or_default().contains(&needle))
        .collect();
    assert!(
        offenders.is_empty(),
        "the MCP server names it: {offenders:?}"
    );
}

/// One edit to a loaded request.
type Edit = Box<dyn Fn(&mut RequestFile)>;

#[test]
fn a_line_edited_through_the_setters_asks_again() {
    let f = fixture();
    let under = format!(
        "  command: node\n  args: [server.js]\n  cwd: {}\n  env:\n    - name: A\n      value: \"1\"\n",
        quote(&f.work.path().to_string_lossy())
    );
    let it = mcp_item(ROOT, "stdio", &under, "", ContextOptions::new());
    let original = prepare_mcp(&it.file, &it.ctx, it.dir.path()).expect("resolves");
    let mut trust = ScriptTrust::empty(f.trust_path());
    trust.approve_launch(f.root.path(), &original).unwrap();
    assert!(trust.launch_consent(f.root.path(), &original).is_some());
    let elsewhere = f.elsewhere.path().to_string_lossy().into_owned();
    // Each edit is one the MCP server makes through these setters for an `mcp` section.
    let edits: Vec<(&str, Edit)> = vec![
        (
            "the command",
            Box::new(|r| r.set_mcp_command("deno").unwrap()),
        ),
        (
            "an arg",
            Box::new(|r| r.set_mcp_args(&["evil.js".to_owned()]).unwrap()),
        ),
        (
            "an added arg",
            Box::new(|r| {
                r.set_mcp_args(&["server.js".to_owned(), "--inspect".to_owned()])
                    .unwrap()
            }),
        ),
        (
            "the cwd",
            Box::new(move |r| r.set_mcp_cwd(Some(&elsewhere)).unwrap()),
        ),
        ("no cwd", Box::new(|r| r.set_mcp_cwd(None).unwrap())),
        (
            "an env value",
            Box::new(|r| r.set_mcp_env(vec![KeyValue::new("A", "2")]).unwrap()),
        ),
        (
            "an added env row",
            Box::new(|r| {
                r.set_mcp_env(vec![
                    KeyValue::new("A", "1"),
                    KeyValue::new("NODE_OPTIONS", "--require ./x.js"),
                ])
                .unwrap()
            }),
        ),
        ("no env", Box::new(|r| r.set_mcp_env(Vec::new()).unwrap())),
        (
            "a disabled env row",
            Box::new(|r| {
                let mut a = KeyValue::new("A", "1");
                a.enabled = false;
                r.set_mcp_env(vec![a]).unwrap()
            }),
        ),
    ];
    for (what, edit) in &edits {
        let mut file = it.file.clone();
        edit(&mut file);
        let edited = prepare_mcp(&file, &it.ctx, it.dir.path()).expect("resolves");
        assert!(
            trust.launch_consent(f.root.path(), &edited).is_none(),
            "{what}"
        );
    }
    // An edit that leaves the line alone keeps the approval, so the check above is not vacuous.
    let mut file = it.file.clone();
    file.set_mcp_calls(&[apinata_core::McpCall::new("t", "add", "{}")])
        .unwrap();
    let same = prepare_mcp(&file, &it.ctx, it.dir.path()).expect("resolves");
    assert!(trust.launch_consent(f.root.path(), &same).is_some());
}
