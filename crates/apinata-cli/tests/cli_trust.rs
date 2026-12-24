//! `apinata trust`: the per-user trust list from the command line, in a temporary trust file.

use crate::common;

use apinata_core::TrustStore;
use common::{ROOT, apinata, apinata_std, write_tree};
use predicates::str::contains;
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

struct Fx {
    coll: TempDir,
    state: TempDir,
}

impl Fx {
    fn new() -> Fx {
        Fx {
            coll: write_tree(&[("opencollection.yml", ROOT), ("users/a.yml", "x")]),
            state: TempDir::new().unwrap(),
        }
    }
    fn file(&self) -> PathBuf {
        self.state.path().join("trusted-hosts.json")
    }
    fn root(&self) -> PathBuf {
        fs::canonicalize(self.coll.path()).unwrap()
    }
    fn store(&self) -> TrustStore {
        TrustStore::load(self.file()).unwrap()
    }
    fn trust(&self, args: &[&str]) -> assert_cmd::assert::Assert {
        apinata()
            .arg("trust")
            .args(args)
            .arg("--collection")
            .arg(self.coll.path())
            .arg("--trust-file")
            .arg(self.file())
            .assert()
    }
    fn list(&self) -> String {
        let out = self.trust(&["list"]).code(0).get_output().stdout.clone();
        String::from_utf8(out).unwrap()
    }
}

#[test]
fn add_trusts_a_normalised_host_and_list_shows_it() {
    let fx = Fx::new();
    fx.trust(&["add", "API.Example.com."])
        .code(0)
        .stdout(contains("trusted api.example.com"));
    assert!(fx.store().is_trusted(&fx.root(), "api.example.com"));
    assert_eq!(fx.list(), "trusted api.example.com\n");
}

#[test]
fn deny_moves_a_host_to_the_denied_list() {
    let fx = Fx::new();
    fx.trust(&["add", "api.example.com"]).code(0);
    fx.trust(&["deny", "api.example.com"])
        .code(0)
        .stdout(contains("denied api.example.com"));
    assert!(fx.store().is_denied(&fx.root(), "api.example.com"));
    assert!(!fx.store().is_trusted(&fx.root(), "api.example.com"));
    assert_eq!(fx.list(), "denied api.example.com\n");
}

#[test]
fn remove_takes_a_host_off_either_list() {
    let fx = Fx::new();
    fx.trust(&["add", "a.example"]).code(0);
    fx.trust(&["deny", "b.example"]).code(0);
    assert_eq!(fx.list(), "trusted a.example\ndenied b.example\n");
    fx.trust(&["remove", "a.example"])
        .code(0)
        .stdout(contains("removed a.example"));
    fx.trust(&["remove", "B.example"])
        .code(0)
        .stdout(contains("removed b.example"));
    fx.trust(&["remove", "b.example"])
        .code(0)
        .stdout(contains("was not listed"));
    assert_eq!(fx.list(), "");
}

#[test]
fn the_collection_is_found_from_a_subdirectory() {
    let fx = Fx::new();
    apinata()
        .current_dir(fx.coll.path().join("users"))
        .args(["trust", "add", "api.example.com", "--trust-file"])
        .arg(fx.file())
        .assert()
        .code(0);
    assert_eq!(fx.store().trusted(&fx.root()), ["api.example.com"]);
}

#[test]
fn other_collections_entries_survive_a_write() {
    let fx = Fx::new();
    let other = TempDir::new().unwrap();
    let mut s = TrustStore::empty(fx.file());
    s.trust(other.path(), "elsewhere.example").unwrap();
    s.save().unwrap();
    fx.trust(&["add", "api.example.com"]).code(0);
    assert!(fx.store().is_trusted(other.path(), "elsewhere.example"));
}

#[test]
fn errors_exit_3_and_write_nothing() {
    let fx = Fx::new();
    fx.trust(&["add", "exa mple"])
        .code(3)
        .stderr(contains("Not a host"));
    assert!(!fx.file().exists());
    let bare = TempDir::new().unwrap();
    apinata()
        .args(["trust", "list", "--collection"])
        .arg(bare.path())
        .arg("--trust-file")
        .arg(fx.file())
        .assert()
        .code(3)
        .stderr(contains("opencollection.yml"));
    fs::write(fx.file(), "{ broken").unwrap();
    fx.trust(&["add", "api.example.com"]).code(3);
    fx.trust(&["list"]).code(3);
    assert_eq!(fs::read_to_string(fx.file()).unwrap(), "{ broken");
}

#[test]
fn a_bad_host_is_reported_before_a_broken_file() {
    let fx = Fx::new();
    fs::write(fx.file(), "{ broken").unwrap();
    for action in ["add", "deny"] {
        fx.trust(&[action, "exa mple"])
            .code(3)
            .stderr(contains("Not a host"));
    }
    assert_eq!(fs::read_to_string(fx.file()).unwrap(), "{ broken");
}

#[test]
fn usage_errors_exit_3_and_help_hides_the_test_seam() {
    apinata().arg("trust").assert().code(3);
    apinata().args(["trust", "add"]).assert().code(3);
    let help = apinata().args(["trust", "--help"]).assert().code(0);
    let text = String::from_utf8(help.get_output().stdout.clone()).unwrap();
    for word in ["add", "deny", "remove", "list", "--collection"] {
        assert!(text.contains(word), "{word} in {text}");
    }
    assert!(!text.contains("--trust-file"), "{text}");
}

#[test]
fn a_url_or_authority_never_trusts_a_different_host() {
    let fx = Fx::new();
    for input in [
        "http://good.example@evil.example",
        "good.example@evil.example",
        "evil.example#.good.example",
        "evil.example/.good",
        "ex\tample.com",
    ] {
        fx.trust(&["add", input])
            .code(3)
            .stderr(contains("bare host"));
        fx.trust(&["deny", input]).code(3);
        assert!(!fx.file().exists(), "{input:?} wrote the trust file");
    }
}

#[test]
fn control_characters_never_reach_the_terminal() {
    let fx = Fx::new();
    for input in ["evil\u{1b}[2J.example", "a.example\u{202e}"] {
        let out = fx.trust(&["add", input]).code(3).stderr(contains("host"));
        let stderr = String::from_utf8(out.get_output().stderr.clone()).unwrap();
        assert!(!stderr.contains(['\u{1b}', '\u{202e}']), "{stderr:?}");
    }
    let coll = write_tree(&[("c\u{1b}[2J/opencollection.yml", ROOT)]);
    let out = apinata()
        .args(["trust", "add", "api.example.com", "--collection"])
        .arg(coll.path().join("c\u{1b}[2J"))
        .arg("--trust-file")
        .arg(fx.file())
        .assert()
        .code(0)
        .stdout(contains("trusted api.example.com for"));
    let stdout = String::from_utf8(out.get_output().stdout.clone()).unwrap();
    assert!(!stdout.contains('\u{1b}'), "{stdout:?}");
}

#[test]
fn tag_characters_never_reach_the_terminal() {
    let fx = Fx::new();
    let out = fx.trust(&["add", "a.example\u{e0041}"]).code(3);
    let stderr = String::from_utf8(out.get_output().stderr.clone()).unwrap();
    assert!(!stderr.contains('\u{e0041}'), "{stderr:?}");
}

#[test]
fn a_pasted_url_is_stored_as_its_host() {
    let fx = Fx::new();
    fx.trust(&["add", "https://api.example.com:8443/v1?page=2"])
        .code(0)
        .stdout(contains("trusted api.example.com"));
    fx.trust(&["deny", "http://evil.example/x"])
        .code(0)
        .stdout(contains("denied evil.example"));
    assert!(fx.store().is_trusted(fx.coll.path(), "api.example.com"));
    assert!(fx.store().is_denied(fx.coll.path(), "evil.example"));
    fx.trust(&["remove", "https://api.example.com/"])
        .code(0)
        .stdout(contains("removed api.example.com"));
}

impl Fx {
    /// Writes the trust file by hand for this collection.
    fn by_hand(&self, trusted: &[&str], denied: &[&str]) {
        let mut file = serde_json::json!({"version": 1, "collections": {}});
        file["collections"][self.root().to_string_lossy().as_ref()] =
            serde_json::json!({"trusted": trusted, "denied": denied});
        fs::write(self.file(), file.to_string()).unwrap();
    }
}

#[test]
fn a_denied_entry_that_names_no_host_is_listed_with_a_warning_and_can_be_removed() {
    let fx = Fx::new();
    fx.by_hand(&["api.example.com"], &["*.example.com", "evil.example"]);
    fx.trust(&["list"])
        .code(0)
        .stdout("trusted api.example.com\ndenied evil.example\ndenied *.example.com\n")
        .stderr(contains(
            "warning: the denied entry \"*.example.com\" names no host",
        ))
        .stderr(contains("paused"));
    fx.trust(&["add", "b.example"])
        .code(3)
        .stderr(contains("remove the denied entry \"*.example.com\" first"));
    fx.trust(&["remove", "*.example.com"])
        .code(0)
        .stdout(contains("removed *.example.com for"));
    fx.trust(&["list"])
        .code(0)
        .stdout("trusted api.example.com\ndenied evil.example\n")
        .stderr(format!(
            "stored under {} in {}\n",
            serde_json::json!(fx.root().to_str().unwrap()),
            fx.file().display()
        ));
    assert!(fx.store().is_trusted(&fx.root(), "api.example.com"));
    // Text that is no entry is still refused as before.
    fx.trust(&["remove", "*.example.com"]).code(3);
}

// The key is used as printed, so what a person pastes counts.
#[cfg(unix)]
#[test]
fn the_list_prints_a_key_that_can_be_pasted_into_the_file() {
    let fx = Fx::new();
    let name = "a \"b\" \u{1b}[2J\u{202e}\u{e0041}\u{fe0f}\u{e0100}\u{e9}";
    let coll = fx.coll.path().join(name);
    fs::create_dir(&coll).unwrap();
    fs::write(coll.join("opencollection.yml"), ROOT).unwrap();
    let list = |quiet: &[&str]| {
        let out = apinata()
            .args(["trust", "list", "--collection"])
            .arg(&coll)
            .arg("--trust-file")
            .arg(fx.file())
            .args(quiet)
            .assert()
            .code(0)
            .get_output()
            .clone();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (text(out.stdout), text(out.stderr))
    };

    let (_, err) = list(&[]);
    let line = err.strip_suffix('\n').expect("one line");
    let end = format!(" in {}", fx.file().display());
    let key = line
        .strip_prefix("stored under ")
        .and_then(|rest| rest.strip_suffix(&end))
        .unwrap_or_else(|| panic!("{err:?}"));
    assert!(
        !key.contains(['\u{1b}', '\u{202e}', '\u{e0041}', '\u{fe0f}', '\u{e0100}']),
        "{key:?}"
    );
    let root = fs::canonicalize(&coll).unwrap();
    let parsed: String = serde_json::from_str(key).unwrap();
    assert_eq!(Some(parsed.as_str()), root.to_str());

    let file =
        format!(r#"{{"version": 1, "collections": {{{key}: {{"denied": ["evil.example"]}}}}}}"#);
    fs::write(fx.file(), file).unwrap();
    assert_eq!(list(&[]).0, "denied evil.example\n");
    assert_eq!(list(&["--quiet"]).1, "");

    // An entry kept under another spelling is named as the file has it.
    let odd = serde_json::json!(format!("{parsed}/"));
    let file =
        format!(r#"{{"version": 1, "collections": {{{odd}: {{"denied": ["evil.example"]}}}}}}"#);
    fs::write(fx.file(), file).unwrap();
    let (out, err) = list(&[]);
    assert_eq!(out, "denied evil.example\n");
    let shown = err.trim_end().strip_prefix("stored under ").unwrap();
    let shown: String = serde_json::from_str(shown.strip_suffix(&end).unwrap()).unwrap();
    assert_eq!(shown, format!("{parsed}/"));
}

#[test]
fn a_hand_written_denied_entry_never_drives_the_terminal() {
    let fx = Fx::new();
    fx.by_hand(&[], &["*.\u{1b}[2J\u{202e}example"]);
    let out = fx.trust(&["list"]).code(0).get_output().clone();
    for bytes in [out.stdout, out.stderr] {
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("\\u{1b}[2J\\u{202e}example"), "{text:?}");
        assert!(!text.contains(['\u{1b}', '\u{202e}']), "{text:?}");
    }
}

#[test]
fn removing_an_unreadable_entry_leaves_a_host_it_also_parses_to() {
    let fx = Fx::new();
    fx.by_hand(&[], &["https:/evil.example", "evil.example"]);
    fx.trust(&["remove", "https:/evil.example"]).code(0);
    let store = fx.store();
    assert!(store.is_denied(&fx.root(), "evil.example"));
    assert!(store.unreadable_denied(&fx.root()).is_empty());
}

/// Holds the lock of the trust file, as another program in the middle of a write does.
fn hold(fx: &Fx) -> fs::File {
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(fx.state.path().join("trusted-hosts.json.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    lock
}

// This test is the app halfway through a change: it has loaded the file and not saved yet. A
// command that ignores the lock writes meanwhile, and the save below erases what it wrote. The
// longest pause is 1 s, so a command that takes turns is still inside its 2 s wait.
#[test]
fn a_command_and_another_program_keep_each_others_denials() {
    use std::time::{Duration, Instant};
    let fx = Fx::new();
    let lock = hold(&fx);
    let mut store = fx.store();
    let mut child = apinata_std()
        .args(["trust", "deny", "b.example", "--collection"])
        .arg(fx.coll.path())
        .arg("--trust-file")
        .arg(fx.file())
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let pause = Instant::now() + Duration::from_secs(1);
    while !fx.file().exists() && Instant::now() < pause {
        std::thread::sleep(Duration::from_millis(20));
    }
    store.deny(&fx.root(), "a.example").unwrap();
    store.save().unwrap();
    lock.unlock().unwrap();

    let limit = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() > limit {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("the command never ended");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(status.success(), "{status}");
    assert_eq!(fx.store().denied(&fx.root()), ["a.example", "b.example"]);
}

#[test]
fn a_busy_trust_file_exits_3_and_can_still_be_listed() {
    let fx = Fx::new();
    fx.trust(&["add", "a.example"]).code(0);
    let lock = hold(&fx);
    let text = format!(
        "error: {}: another program is changing this file; try again",
        fx.file().display()
    );
    for args in [["deny", "a.example"], ["remove", "a.example"]] {
        fx.trust(&args).code(3).stderr(contains(text.as_str()));
    }
    assert_eq!(fx.list(), "trusted a.example\n");
    lock.unlock().unwrap();
    fx.trust(&["deny", "a.example"]).code(0);
    assert_eq!(fx.list(), "denied a.example\n");
}
