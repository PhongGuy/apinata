//! Trust file entries whose keys spell one folder in several ways count as one entry, and a
//! refusal in any of them wins for good.

use apinata_core::TrustStore;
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

// Fails today: the last of two equal keys wins, and any other spelling is ignored.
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

// Fails today, as above.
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

// Fails today: the pause is ignored. That the hosts resume is the one thing lifting brings back.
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

// Fails today: only the root's own spelling counts.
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

// Holds today.
#[test]
fn trust_kept_for_another_folder_grants_nothing_here() {
    let c = Case::new();
    let trusted = json!({"trusted": ["a.example"]});
    for key in strangers(&c.root()) {
        c.write(&[(key.as_str(), &trusted)]);
        assert!(!c.hosts().is_trusted(c.coll.path(), "a.example"), "{key:?}");
    }
}

// Holds today.
#[cfg(unix)]
#[test]
fn trust_kept_under_a_symlink_grants_nothing_to_its_target() {
    let c = Case::new();
    let link = c.state.path().join("link");
    std::os::unix::fs::symlink(c.coll.path(), &link).unwrap();
    c.write(&[(link.to_str().unwrap(), &json!({"trusted": ["a.example"]}))]);
    assert!(!c.hosts().is_trusted(c.coll.path(), "a.example"));
}

// Holds today. macOS refuses such a name, so only Linux can run it.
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

// Holds today.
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
