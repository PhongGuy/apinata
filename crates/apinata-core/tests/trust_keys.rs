//! Trust file entries whose keys spell one folder in several ways count as one entry, and a
//! refusal in any of them wins for good.

use apinata_core::{
    DescriptionOrigin, FileAccess, ScriptDecision, ScriptFs, ScriptTrust, TrustStore, script_hash,
};
use serde_json::{Value, json};
use std::fs;
use std::path::{MAIN_SEPARATOR as SEP, Path, PathBuf};
use tempfile::TempDir;

/// The key the app writes for `dir`.
fn key_of(dir: &Path) -> String {
    let root = fs::canonicalize(dir).unwrap();
    root.to_string_lossy().into_owned()
}

/// `root` itself, then every other spelling whose text alone shows the same folder.
fn spellings(root: &str) -> Vec<String> {
    let (parent, name) = root.rsplit_once(SEP).unwrap();
    let mut all = vec![
        root.to_owned(),
        format!("{root}{SEP}"),
        format!("{root}{SEP}."),
        format!("{parent}{SEP}{SEP}{name}"),
        format!("{parent}{SEP}.{SEP}{name}"),
    ];
    // The plain form of a resolved Windows name, as a person writes it.
    if let Some(plain) = root.strip_prefix(r"\\?\") {
        let (drive, rest) = plain.split_at(1);
        all.push(plain.to_owned());
        all.push(format!("{}{rest}", drive.to_lowercase()).replace('\\', "/"));
    }
    all
}

/// One trust file, the collection it is about and another collection.
struct Case {
    state: TempDir,
    coll: TempDir,
    other: TempDir,
    label: String,
}

impl Case {
    fn new() -> Case {
        Case {
            state: TempDir::new().unwrap(),
            coll: TempDir::new().unwrap(),
            other: TempDir::new().unwrap(),
            label: String::new(),
        }
    }

    fn root(&self) -> String {
        key_of(self.coll.path())
    }

    fn file(&self) -> PathBuf {
        self.state.path().join("trust.json")
    }

    /// Writes the entries in this order. It is text, since a JSON value cannot hold one key twice.
    fn write(&self, entries: &[(&str, &Value)]) {
        let entries: Vec<String> = entries
            .iter()
            .map(|(key, entry)| format!("{}: {entry}", json!(key)))
            .collect();
        let text = format!(
            r#"{{"version": 1, "collections": {{{}}}}}"#,
            entries.join(", ")
        );
        fs::write(self.file(), text).unwrap();
    }

    fn hosts(&self) -> TrustStore {
        TrustStore::load(self.file()).unwrap()
    }

    /// Saves a change to the other collection only.
    fn save_other_host(&self) {
        TrustStore::update(self.file(), |s| s.trust(self.other.path(), "other.example")).unwrap();
    }

    /// The collection's entry on disk, once no other spelling of its key is left there.
    fn entry_on_disk(&self) -> Value {
        let file: Value = serde_json::from_slice(&fs::read(self.file()).unwrap()).unwrap();
        let (root, other) = (self.root(), key_of(self.other.path()));
        let entries = file["collections"].as_object().unwrap();
        assert!(
            entries.keys().all(|k| *k == root || *k == other),
            "{}: {file}",
            self.label
        );
        entries.get(&root).cloned().unwrap_or(Value::Null)
    }
}

/// Runs `check` on a file that holds `a` under the collection's own key and `b` under each
/// spelling of it, in both orders. The first spelling is the very same key.
fn each_pair(a: &Value, b: &Value, check: impl Fn(&Case)) {
    for n in 0..spellings(&Case::new().root()).len() {
        for b_first in [false, true] {
            let mut case = Case::new();
            let root = case.root();
            let spelling = spellings(&root)[n].clone();
            case.label = format!("{b} under {spelling:?}, first: {b_first}");
            let mut entries = [(root.as_str(), a), (spelling.as_str(), b)];
            if b_first {
                entries.reverse();
            }
            case.write(&entries);
            check(&case);
        }
    }
}

#[test]
fn a_denial_counts_under_every_spelling_of_the_folder() {
    let trusted = json!({"trusted": ["a.example", "b.example"]});
    let denied = json!({"denied": ["https://A.example/x"]});
    each_pair(&trusted, &denied, |c| {
        let store = c.hosts();
        assert!(store.is_denied(c.coll.path(), "a.example"), "{}", c.label);
        assert!(!store.is_trusted(c.coll.path(), "a.example"), "{}", c.label);
        assert!(store.is_trusted(c.coll.path(), "b.example"), "{}", c.label);
    });
}

#[test]
fn lifting_a_denial_revives_nothing() {
    let trusted = json!({"trusted": ["a.example", "b.example"]});
    let denied = json!({"denied": ["a.example"]});
    each_pair(&trusted, &denied, |c| {
        c.save_other_host();
        assert_eq!(
            c.entry_on_disk(),
            json!({"trusted": ["b.example"], "denied": ["a.example"]}),
            "{}",
            c.label
        );
        let lifted = TrustStore::update(c.file(), |s| Ok(s.remove(c.coll.path(), "a.example")));
        assert_eq!(lifted, Ok(true), "{}", c.label);
        let store = c.hosts();
        assert!(!store.is_denied(c.coll.path(), "a.example"), "{}", c.label);
        assert!(!store.is_trusted(c.coll.path(), "a.example"), "{}", c.label);
        assert!(store.is_trusted(c.coll.path(), "b.example"), "{}", c.label);
    });
}

// That the hosts resume is the one thing lifting a refusal brings back.
#[test]
fn an_unreadable_denial_pauses_the_hosts_of_every_spelling_until_it_is_removed() {
    let trusted = json!({"trusted": ["a.example"]});
    let unreadable = json!({"denied": ["*.example.com"]});
    each_pair(&trusted, &unreadable, |c| {
        assert!(
            !c.hosts().is_trusted(c.coll.path(), "a.example"),
            "{}",
            c.label
        );
        c.save_other_host();
        let store = c.hosts();
        assert!(!store.is_trusted(c.coll.path(), "a.example"), "{}", c.label);
        assert_eq!(
            store.unreadable_denied(c.coll.path()),
            ["*.example.com"],
            "{}",
            c.label
        );
        TrustStore::update(c.file(), |s| Ok(s.remove(c.coll.path(), "*.example.com"))).unwrap();
        assert!(
            c.hosts().is_trusted(c.coll.path(), "a.example"),
            "{}",
            c.label
        );
    });
}

#[test]
fn a_lone_key_counts_in_any_spelling_and_is_saved_as_it_was_found() {
    let c = Case::new();
    for spelling in spellings(&c.root()) {
        c.write(&[(spelling.as_str(), &json!({"denied": ["a.example"]}))]);
        assert!(
            c.hosts().is_denied(c.coll.path(), "a.example"),
            "{spelling:?}"
        );
        c.save_other_host();
        TrustStore::update(c.file(), |s| s.deny(c.coll.path(), "b.example")).unwrap();
        assert_eq!(c.hosts().stored_key(c.coll.path()), spelling);
        let file: Value = serde_json::from_slice(&fs::read(c.file()).unwrap()).unwrap();
        assert_eq!(
            file["collections"][spelling.as_str()]["denied"],
            json!(["a.example", "b.example"]),
            "{file}"
        );
        assert_eq!(file["collections"].as_object().unwrap().len(), 2, "{file}");
    }
}

/// Keys that name another folder than `root`, or that text alone cannot tie to it.
fn strangers(root: &str) -> Vec<String> {
    let name = root.rsplit(SEP).next().unwrap();
    let mut all = vec![
        format!("{root}."),
        format!("{root} "),
        format!("{root}{SEP}.."),
        format!("{root}{SEP}x{SEP}.."),
        root.to_uppercase(),
        name.to_owned(),
        ".".to_owned(),
    ];
    if let Some(plain) = root.strip_prefix(r"\\?\") {
        all.push(format!("{plain}."));
        all.push(format!("{plain} "));
    }
    all
}

/// Asserts that a script entry granting everything under `key` grants the collection nothing.
fn assert_no_script_trust(c: &Case, key: &str) {
    let hash = script_hash("one");
    let entry = json!({
        "scripts": "allowed", "approved": [hash],
        "files": "anywhere", "packages": "allowed", "fs": "read"
    });
    c.write(&[(key, &entry)]);
    let (trust, coll) = (c.scripts(), c.coll.path());
    assert_eq!(
        (
            trust.decision(coll),
            trust.is_approved(coll, &hash),
            trust.file_access(coll),
            trust.packages(coll),
            trust.script_fs(coll),
        ),
        (None, false, FileAccess::Collection, false, ScriptFs::Off),
        "{key:?}"
    );
}

#[test]
fn trust_kept_for_another_folder_grants_nothing_here() {
    let c = Case::new();
    let trusted = json!({"trusted": ["a.example"]});
    for key in strangers(&c.root()) {
        c.write(&[(key.as_str(), &trusted)]);
        assert!(!c.hosts().is_trusted(c.coll.path(), "a.example"), "{key:?}");
        assert_no_script_trust(&c, &key);
    }
}

#[cfg(unix)]
#[test]
fn trust_kept_under_a_symlink_grants_nothing_to_its_target() {
    let c = Case::new();
    let link = c.state.path().join("link");
    std::os::unix::fs::symlink(c.coll.path(), &link).unwrap();
    c.write(&[(link.to_str().unwrap(), &json!({"trusted": ["a.example"]}))]);
    assert!(!c.hosts().is_trusted(c.coll.path(), "a.example"));
    assert_no_script_trust(&c, link.to_str().unwrap());
}

// macOS refuses such a name, so only Linux can run it.
#[cfg(target_os = "linux")]
#[test]
fn a_folder_whose_name_is_not_utf_8_finds_its_own_key() {
    use std::os::unix::ffi::OsStrExt as _;
    let c = Case::new();
    let odd = c.coll.path().join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
    fs::create_dir(&odd).unwrap();
    TrustStore::update(c.file(), |s| s.trust(&odd, "a.example")).unwrap();
    assert!(c.hosts().is_trusted(&odd, "a.example"));
    assert!(!c.hosts().is_trusted(c.coll.path(), "a.example"));
}

/// A trust file as the app writes it.
fn app_text(file: &Value) -> String {
    format!("{}\n", serde_json::to_string_pretty(file).unwrap())
}

#[test]
fn a_hosts_file_without_equal_keys_is_saved_byte_for_byte() {
    let c = Case::new();
    let text = app_text(&json!({"version": 1, "collections": {
        "/": {"trusted": ["root.example"], "denied": []},
        "/odd//x/": {"trusted": ["a.example"], "denied": []},
        "/work/API": {"trusted": [], "denied": ["b.example", "*.example.com"]},
        "/work/api": {"trusted": ["a.example", "[::1]"], "denied": []},
        "\\\\?\\C:\\": {"trusted": ["a.example"], "denied": []},
        "\\\\?\\C:\\work\\api": {"trusted": ["c.example"], "denied": []},
        "\\\\?\\UNC\\server\\share\\": {"trusted": ["a.example"], "denied": []},
        "\\\\?\\UNC\\server\\share\\api": {"trusted": ["a.example"], "denied": []},
        "c:/x": {"trusted": ["a.example"], "denied": []},
    }}));
    fs::write(c.file(), &text).unwrap();
    c.hosts().save().unwrap();
    assert_eq!(fs::read_to_string(c.file()).unwrap(), text);
}

impl Case {
    fn scripts(&self) -> ScriptTrust {
        ScriptTrust::load(self.file()).unwrap()
    }

    /// Saves a change to the other collection only.
    fn save_other_script(&self) {
        ScriptTrust::update(self.file(), |t| {
            t.set_decision(self.other.path(), Some(ScriptDecision::Allowed))
        })
        .unwrap();
    }
}

// An undecided collection runs approved texts without asking, so the approvals must go with the
// refusal, or choosing "Ask" would run them.
#[test]
fn a_script_refusal_drops_what_was_approved_for_good() {
    let (one, two) = (script_hash("one"), script_hash("two"));
    let allowed = json!({
        "scripts": "allowed", "approved": [one], "granted": [one], "approved_launches": [one]
    });
    for refusal in [json!("blocked"), json!("later"), json!(false)] {
        let refused = json!({"scripts": refusal, "approved": [two]});
        each_pair(&allowed, &refused, |c| {
            let coll = c.coll.path();
            let expected = (refusal == "blocked").then_some(ScriptDecision::Blocked);
            assert_eq!(c.scripts().decision(coll), expected, "{}", c.label);
            c.save_other_script();
            assert_eq!(c.scripts().decision(coll), expected, "{}", c.label);
            let kept = expected.map_or(
                Value::Null,
                |_| json!({"scripts": "blocked", "approved": []}),
            );
            assert_eq!(c.entry_on_disk(), kept, "{}", c.label);

            ScriptTrust::update(c.file(), |t| t.set_decision(coll, None)).unwrap();
            let back = c.scripts();
            assert_eq!(back.decision(coll), None, "{}", c.label);
            assert!(back.approved(coll).is_empty(), "{}", c.label);
            assert!(back.granted(coll).is_empty(), "{}", c.label);
        });
    }
}

#[test]
fn approvals_of_every_spelling_count_when_nothing_is_refused() {
    let (one, two) = (script_hash("one"), script_hash("two"));
    let allowed = json!({
        "scripts": "allowed", "approved": [one], "granted": [one], "approved_launches": [one]
    });
    let silent = json!({
        "scripts": null, "approved": [two], "granted": [two], "approved_launches": [two]
    });
    let mut both = [one.clone(), two.clone()];
    both.sort();
    each_pair(&allowed, &silent, |c| {
        let trust = c.scripts();
        let coll = c.coll.path();
        assert_eq!(
            trust.decision(coll),
            Some(ScriptDecision::Allowed),
            "{}",
            c.label
        );
        c.save_other_script();
        assert_eq!(
            c.entry_on_disk(),
            json!({
                "scripts": "allowed", "approved": both, "granted": both, "approved_launches": both
            }),
            "{}",
            c.label
        );
    });
}

#[test]
fn blocked_wins_over_an_unknown_value() {
    let c = Case::new();
    let root = c.root();
    let keys = spellings(&root);
    let (allowed, blocked, unknown) = (
        json!({"scripts": "allowed"}),
        json!({"scripts": "blocked"}),
        json!({"scripts": "later"}),
    );
    c.write(&[
        (keys[1].as_str(), &blocked),
        (keys[2].as_str(), &unknown),
        (root.as_str(), &allowed),
    ]);
    assert_eq!(
        c.scripts().decision(c.coll.path()),
        Some(ScriptDecision::Blocked)
    );
}

fn lifted(trust: &ScriptTrust, coll: &Path, field: &str) -> bool {
    match field {
        "files" => trust.file_access(coll) == FileAccess::Anywhere,
        "packages" => trust.packages(coll),
        "fs" => trust.script_fs(coll) != ScriptFs::Off,
        other => panic!("{other}"),
    }
}

#[test]
fn file_and_package_access_need_every_entry_that_speaks_to_agree() {
    let write = |folder: &str| json!({"write": folder});
    for (field, grant, against) in [
        (
            "files",
            json!("anywhere"),
            vec![json!("collection"), json!(true)],
        ),
        (
            "packages",
            json!("allowed"),
            vec![json!("no"), json!(false)],
        ),
        (
            "fs",
            json!("read"),
            vec![json!("off"), json!({}), write("out")],
        ),
        ("fs", write("out"), vec![json!("read"), write("other")]),
    ] {
        let granting = json!({field: grant});
        for value in against {
            each_pair(&granting, &json!({field: value}), |c| {
                assert!(!lifted(&c.scripts(), c.coll.path(), field), "{}", c.label);
                c.save_other_script();
                assert_eq!(c.entry_on_disk(), Value::Null, "{}", c.label);
                assert!(!lifted(&c.scripts(), c.coll.path(), field), "{}", c.label);
            });
        }
        for silent in [json!({}), json!({field: null}), granting.clone()] {
            each_pair(&granting, &silent, |c| {
                assert!(lifted(&c.scripts(), c.coll.path(), field), "{}", c.label);
            });
        }
    }
}

#[test]
fn a_description_refusal_drops_its_addresses_for_good() {
    let origin = |link: &str| DescriptionOrigin::of(link).unwrap();
    let (refused, spared) = (
        origin("https://specs.example.com:8443/a"),
        origin("https://docs.example.com/a"),
    );
    let allowed = json!({"contract_origins": [refused.to_string(), spared.to_string()]});
    // Each refusal, the answer it leaves for its host, and whether it can be read as one host.
    for (hosts, answer, readable) in [
        (json!({"specs.example.com": false}), Some(false), true),
        (json!({"specs.example.com": "no"}), None, true),
        (json!({"*.example.com": false}), None, false),
        (json!("none"), None, false),
    ] {
        let refusal = json!({"contract_hosts": hosts});
        each_pair(&allowed, &refusal, |c| {
            let coll = c.coll.path();
            let spared_answer = readable.then_some(true);
            c.save_other_script();
            let trust = c.scripts();
            assert_eq!(
                trust.contract_fetch_origin(coll, &refused),
                answer,
                "{}",
                c.label
            );
            assert_eq!(
                trust.contract_fetch_origin(coll, &spared),
                spared_answer,
                "{}",
                c.label
            );

            ScriptTrust::update(c.file(), |t| {
                t.set_contract_fetch_origin(coll, &refused, None)
            })
            .unwrap();
            let trust = c.scripts();
            assert_eq!(
                trust.contract_fetch_origin(coll, &refused),
                None,
                "{}",
                c.label
            );
            assert_eq!(
                trust.contract_fetch_origin(coll, &spared),
                spared_answer,
                "{}",
                c.label
            );
        });
    }
}

#[test]
fn the_first_module_record_wins_a_conflict() {
    let c = Case::new();
    let root = c.root();
    let (one, two) = (script_hash("one"), script_hash("two"));
    let first = json!({"modules": {"a.js": one}, "resolutions": {"": {"lib": "a.js"}}});
    let second = json!({
        "modules": {"a.js": two, "b.js": two},
        "resolutions": {"": {"lib": "b.js", "more": "b.js"}}
    });
    c.write(&[(root.as_str(), &first), (root.as_str(), &second)]);
    let record = c.scripts().module_record(c.coll.path());
    assert_eq!(record.file("a.js"), Some(Some(one.as_str())));
    assert_eq!(record.file("b.js"), Some(Some(two.as_str())));
    assert_eq!(record.resolution("", "lib"), Some(Some("a.js")));
    assert_eq!(record.resolution("", "more"), Some(Some("b.js")));
}

#[test]
fn a_script_file_without_equal_keys_is_saved_byte_for_byte() {
    let c = Case::new();
    let hash = script_hash("one");
    let text = app_text(&json!({"version": 1, "collections": {
        "/": {"approved": [], "files": "anywhere"},
        "/odd//x/": {"scripts": "allowed", "approved": []},
        "/work/API": {"scripts": "blocked", "approved": [hash]},
        "/work/api": {
            "scripts": "allowed",
            "approved": [hash],
            "files": "anywhere",
            "packages": "allowed",
            "fs": {"write": "out"},
            "granted": [hash],
            "resolutions": {"": {"lib": "lib.js"}},
            "modules": {"lib.js": hash},
            "approved_launches": [hash],
            "contract_hosts": {"never.example.com": false},
            "contract_origins": ["https://specs.example.com"]
        },
        "\\\\?\\C:\\": {"scripts": "allowed", "approved": []},
        "\\\\?\\UNC\\server\\share\\": {"scripts": "allowed", "approved": []}
    }}));
    fs::write(c.file(), &text).unwrap();
    c.scripts().save().unwrap();
    assert_eq!(fs::read_to_string(c.file()).unwrap(), text);
}
