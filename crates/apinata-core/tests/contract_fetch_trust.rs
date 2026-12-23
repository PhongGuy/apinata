//! The answers to "fetch this collection's OpenAPI description?", kept in the script trust
//! file: addresses allowed, and hosts refused as a whole.

use apinata_core::{ContractAnswer, DescriptionOrigin, ScriptDecision, ScriptTrust};
use serde_json::{Map, Value, json};
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

fn origin(link: &str) -> DescriptionOrigin {
    DescriptionOrigin::of(link).unwrap_or_else(|| panic!("no origin for {link}"))
}

/// A trust file in its own folder and a collection folder to key it by.
struct Kept {
    _state: TempDir,
    coll: TempDir,
    file: PathBuf,
}

fn kept() -> Kept {
    let state = TempDir::new().unwrap();
    let file = state.path().join("script-trust.json");
    Kept {
        _state: state,
        coll: TempDir::new().unwrap(),
        file,
    }
}

impl Kept {
    fn answer(&self, link: &str) -> Option<bool> {
        let trust = ScriptTrust::load(&self.file).unwrap();
        trust.contract_fetch_origin(self.coll.path(), &origin(link))
    }

    fn set(&self, link: &str, answer: Option<bool>) {
        let o = origin(link);
        let path = self.coll.path();
        ScriptTrust::update(&self.file, |t| {
            t.set_contract_fetch_origin(path, &o, answer)
        })
        .unwrap();
    }

    fn key(&self) -> String {
        let root = fs::canonicalize(self.coll.path()).unwrap();
        root.to_string_lossy().into_owned()
    }

    /// Writes the file by hand, holding `entry` for the collection.
    fn write_entry(&self, entry: Value) {
        let mut collections = Map::new();
        collections.insert(self.key(), entry);
        let file = json!({"version": 1, "collections": collections});
        fs::write(&self.file, serde_json::to_string_pretty(&file).unwrap()).unwrap();
    }

    fn on_disk(&self) -> Value {
        serde_json::from_str(&fs::read_to_string(&self.file).unwrap()).unwrap()
    }

    fn entry_on_disk(&self) -> Value {
        self.on_disk()["collections"][self.key().as_str()].clone()
    }
}

#[test]
fn answers_round_trip_per_collection_and_origin() {
    let k = kept();
    let two = TempDir::new().unwrap();
    assert_eq!(k.answer("https://specs.example.com/openapi.json"), None);
    k.set("https://Specs.Example.com:443/openapi.json", Some(true));
    k.set("https://other.example.com/openapi.json", Some(false));
    assert_eq!(k.answer("https://SPECS.example.com./b"), Some(true));
    assert_eq!(k.answer("https://other.example.com:8443/a"), Some(false));
    assert_eq!(k.answer("https://third.example.com/a"), None);
    let back = ScriptTrust::load(&k.file).unwrap();
    let elsewhere = origin("https://specs.example.com");
    assert_eq!(back.contract_fetch_origin(two.path(), &elsewhere), None);
    // The answer is its own permission: it decides nothing about scripts.
    assert_eq!(back.decision(k.coll.path()), None);
}

#[test]
fn forgetting_an_answer_removes_it_and_leaves_the_rest() {
    let k = kept();
    let refused = origin("https://specs.example.com/a");
    ScriptTrust::update(&k.file, |t| {
        t.set_decision(k.coll.path(), Some(ScriptDecision::Allowed));
        t.set_contract_fetch_origin(k.coll.path(), &refused, Some(false));
    })
    .unwrap();
    // Forgetting through any address on the host forgets the host's Never.
    k.set("https://specs.example.com:8443/b", None);
    assert_eq!(k.answer("https://specs.example.com/a"), None);
    let back = ScriptTrust::load(&k.file).unwrap();
    assert_eq!(back.decision(k.coll.path()), Some(ScriptDecision::Allowed));
    assert!(
        !fs::read_to_string(&k.file)
            .unwrap()
            .contains("contract_hosts")
    );
    k.set("https://specs.example.com/a", Some(true));
    k.set("https://specs.example.com/a", None);
    assert_eq!(k.answer("https://specs.example.com/a"), None);
    assert!(
        !fs::read_to_string(&k.file)
            .unwrap()
            .contains("contract_origins")
    );
}

#[test]
fn a_hand_edited_answer_that_is_no_boolean_reads_as_unanswered() {
    let k = kept();
    k.set("https://specs.example.com/a", Some(false));
    let text = fs::read_to_string(&k.file).unwrap();
    assert!(text.contains("\"contract_hosts\""), "{text}");
    fs::write(&k.file, text.replace("false", "\"no\"")).unwrap();
    assert_eq!(k.answer("https://specs.example.com/a"), None);
}

#[test]
fn a_legacy_allowance_for_a_host_is_dropped_on_read_and_on_save() {
    let k = kept();
    k.write_entry(json!({
        "scripts": "allowed",
        "contract_hosts": {"specs.example.com": true, "other.example.com": false}
    }));
    assert_eq!(k.answer("https://specs.example.com/a"), None);
    // A legacy Never is already host scope and reads as it is.
    assert_eq!(k.answer("https://other.example.com:8443/a"), Some(false));
    ScriptTrust::update(&k.file, |_| ()).unwrap();
    let entry = k.entry_on_disk();
    assert_eq!(entry["contract_hosts"], json!({"other.example.com": false}));
    assert_eq!(entry["scripts"], "allowed");
    assert_eq!(k.on_disk()["version"], 1);
}

#[test]
fn an_allowed_address_answers_for_itself_only() {
    let k = kept();
    k.set("https://Specs.Example.com:443/openapi.json", Some(true));
    assert_eq!(
        k.answer("https://specs.example.com/v2/x.yaml?ref=main"),
        Some(true)
    );
    for link in [
        "https://specs.example.com:8443/openapi.json",
        "http://specs.example.com/openapi.json",
        "https://other.example.com/openapi.json",
    ] {
        assert_eq!(k.answer(link), None, "{link}");
    }
    assert_eq!(
        k.entry_on_disk()["contract_origins"],
        json!(["https://specs.example.com"])
    );
    assert_eq!(k.entry_on_disk().get("contract_hosts"), None);
    assert_eq!(k.on_disk()["version"], 1);
}

#[test]
fn never_covers_every_address_on_the_host() {
    let k = kept();
    k.set("http://specs.example.com:8080/openapi.json", Some(false));
    for link in [
        "http://specs.example.com:8080/a",
        "https://specs.example.com/a",
        "http://specs.example.com/a",
        "https://specs.example.com:8443/a",
        "https://specs.example.com./a",
        "https://SPECS.Example.com./a",
    ] {
        assert_eq!(k.answer(link), Some(false), "{link}");
    }
    assert_eq!(k.answer("https://other.example.com/a"), None);
    assert_eq!(
        k.entry_on_disk()["contract_hosts"],
        json!({"specs.example.com": false})
    );
    assert_eq!(k.entry_on_disk().get("contract_origins"), None);
}

#[test]
fn allowing_an_address_lifts_the_never_on_its_host() {
    let k = kept();
    k.set("https://specs.example.com/a", Some(false));
    k.set("https://specs.example.com:8443/a", Some(true));
    assert_eq!(k.answer("https://specs.example.com:8443/b"), Some(true));
    // The rest of the host is asked about again, not allowed.
    assert_eq!(k.answer("https://specs.example.com/a"), None);
    assert_eq!(k.entry_on_disk().get("contract_hosts"), None);
}

#[test]
fn never_on_a_host_drops_every_address_allowed_on_it() {
    let k = kept();
    for link in [
        "https://specs.example.com/a",
        "https://specs.example.com:8443/a",
        "https://other.example.com/a",
    ] {
        k.set(link, Some(true));
    }
    k.set("http://specs.example.com/a", Some(false));
    assert_eq!(
        k.entry_on_disk()["contract_origins"],
        json!(["https://other.example.com"])
    );
    // Allowing one address again brings back that address only.
    k.set("https://specs.example.com/a", Some(true));
    assert_eq!(k.answer("https://specs.example.com/b"), Some(true));
    assert_eq!(k.answer("https://specs.example.com:8443/b"), None);
    assert_eq!(k.answer("https://other.example.com/b"), Some(true));
}

#[test]
fn never_wins_over_an_address_allowed_by_hand() {
    let k = kept();
    k.write_entry(json!({
        "contract_hosts": {"specs.example.com": false},
        "contract_origins": ["https://specs.example.com"]
    }));
    assert_eq!(k.answer("https://specs.example.com/a"), Some(false));
}

#[test]
fn hand_edited_addresses_load_only_in_canonical_form_and_save_without_paths_or_credentials() {
    let k = kept();
    k.write_entry(json!({"contract_origins": "https://specs.example.com"}));
    assert_eq!(k.answer("https://specs.example.com/a"), None);
    k.write_entry(json!({"contract_origins": [
        "https://query.example.com/openapi.json?token=secret",
        "https://specs.example.com",
        "https://user:pass@other.example.com",
        "ftp://files.example.com",
        7
    ]}));
    assert_eq!(k.answer("https://specs.example.com/a"), Some(true));
    assert_eq!(k.answer("https://other.example.com/a"), None);
    assert_eq!(k.answer("https://query.example.com/a"), None);
    k.set("https://third.example.com/a", Some(true));
    assert_eq!(
        k.entry_on_disk()["contract_origins"],
        json!(["https://specs.example.com", "https://third.example.com"])
    );
    assert!(!k.entry_on_disk().to_string().contains("query.example.com"));
}

#[test]
fn an_address_stored_under_a_refused_host_stays_refused_after_another_port_is_allowed() {
    let k = kept();
    k.write_entry(json!({
        "contract_hosts": {"specs.example.com": false},
        "contract_origins": ["http://specs.example.com:8080"]
    }));
    k.set("http://specs.example.com:9090/a", Some(true));
    assert_ne!(k.answer("http://specs.example.com:8080/a"), Some(true));
}

#[test]
fn an_answer_not_in_its_own_written_form_reads_as_unanswered() {
    let k = kept();
    k.write_entry(json!({
        "contract_hosts": {
            "Other.example.com": false,
            "a..b": false,
            "third.example.com.": false,
            "kept.example.com": false
        },
        "contract_origins": [
            "https://Specs.example.com",
            "https://specs.example.com:443",
            "https://specs.example.com/",
            "ftp://specs.example.com",
            "https://u@specs.example.com",
            7,
            "http://kept.example.org:8080"
        ]
    }));
    assert_eq!(k.answer("https://other.example.com/a"), None);
    assert_eq!(k.answer("https://third.example.com/a"), None);
    assert_eq!(k.answer("https://specs.example.com/a"), None);
    assert_eq!(k.answer("https://kept.example.com/a"), Some(false));
    assert_eq!(k.answer("http://kept.example.org:8080/a"), Some(true));
    ScriptTrust::update(&k.file, |_| ()).unwrap();
    let entry = k.entry_on_disk();
    assert_eq!(entry["contract_hosts"], json!({"kept.example.com": false}));
    assert_eq!(
        entry["contract_origins"],
        json!(["http://kept.example.org:8080"])
    );
}

impl Kept {
    fn listed(&self) -> Vec<ContractAnswer> {
        let trust = ScriptTrust::load(&self.file).unwrap();
        trust.contract_answers(self.coll.path())
    }

    fn forget(&self, answer: &ContractAnswer) {
        let path = self.coll.path();
        ScriptTrust::update(&self.file, |t| t.forget_contract_answer(path, answer)).unwrap();
    }
}

fn allowed(link: &str) -> ContractAnswer {
    ContractAnswer::Allowed(origin(link))
}

fn never(host: &str) -> ContractAnswer {
    ContractAnswer::Never(host.to_owned())
}

#[test]
fn answers_list_allowed_addresses_then_refused_hosts_each_by_text() {
    let k = kept();
    assert_eq!(k.listed(), []);
    for link in [
        "https://a.example:8443/x",
        "https://a.example.org/x",
        "https://a.example/x",
        "http://b.example:8080/x",
    ] {
        k.set(link, Some(true));
    }
    k.set("https://z.example/x", Some(false));
    k.set("https://m.example/x", Some(false));
    assert_eq!(
        k.listed(),
        [
            allowed("http://b.example:8080"),
            allowed("https://a.example"),
            allowed("https://a.example.org"),
            allowed("https://a.example:8443"),
            never("m.example"),
            never("z.example"),
        ]
    );
    let elsewhere = TempDir::new().unwrap();
    let trust = ScriptTrust::load(&k.file).unwrap();
    assert_eq!(trust.contract_answers(elsewhere.path()), []);
}

#[test]
fn an_address_and_a_host_are_shown_in_one_spelling() {
    assert_eq!(
        allowed("https://Specs.Example.com.:443/a?t=1").shown(),
        "https://specs.example.com"
    );
    assert_eq!(
        allowed("https://bücher.example/a").shown(),
        "https://xn--bcher-kva.example"
    );
    assert_eq!(
        allowed("http://[::ffff:10.0.0.1]:8080/a").shown(),
        "http://[::ffff:10.0.0.1]:8080"
    );
    // A refused host is listed as it was stored, and shown the way an address shows it.
    let k = kept();
    k.set("http://[::ffff:10.0.0.1]:8080/a", Some(false));
    let shown: Vec<String> = k.listed().iter().map(ContractAnswer::shown).collect();
    assert_eq!(shown, ["[::ffff:10.0.0.1]"]);
}

#[test]
fn an_answer_covers_its_address_or_its_whole_host() {
    for (link, by_address, by_host) in [
        ("https://specs.example.com/v2?t=1", true, true),
        ("https://SPECS.example.com.:443/", true, true),
        ("https://specs.example.com:8443/", false, true),
        ("http://specs.example.com/", false, true),
        ("https://other.example.com/", false, false),
        ("https://u:p@specs.example.com/", false, false),
        ("not a link", false, false),
    ] {
        assert_eq!(
            allowed("https://specs.example.com").covers(link),
            by_address,
            "{link}"
        );
        assert_eq!(never("specs.example.com").covers(link), by_host, "{link}");
    }
}

#[test]
fn forgetting_a_listed_answer_removes_that_entry_only() {
    let k = kept();
    k.set("https://specs.example.com/a", Some(true));
    k.set("https://specs.example.com:8443/a", Some(true));
    k.set("https://other.example.com/a", Some(false));
    k.forget(&allowed("https://specs.example.com"));
    assert_eq!(k.answer("https://specs.example.com/a"), None);
    assert_eq!(k.answer("https://specs.example.com:8443/a"), Some(true));
    assert_eq!(k.answer("https://other.example.com/a"), Some(false));
    k.forget(&never("other.example.com"));
    assert_eq!(k.answer("https://other.example.com/a"), None);
    assert_eq!(k.listed(), [allowed("https://specs.example.com:8443")]);
}

#[test]
fn forgetting_an_answer_that_is_gone_changes_nothing() {
    let k = kept();
    k.set("https://specs.example.com/a", Some(true));
    // Refused since: the allowance is gone, and forgetting it must not lift the Never.
    k.set("https://specs.example.com/a", Some(false));
    k.forget(&allowed("https://specs.example.com"));
    assert_eq!(k.listed(), [never("specs.example.com")]);
    // Nor does forgetting a Never that is gone drop an address allowed since.
    k.set("https://specs.example.com/a", Some(true));
    k.forget(&never("specs.example.com"));
    assert_eq!(k.listed(), [allowed("https://specs.example.com")]);
}

#[test]
fn a_hand_edited_address_with_a_path_or_token_is_not_listed() {
    let k = kept();
    k.write_entry(json!({"contract_origins": [
        "https://query.example.com/openapi.json?token=s3cr3t",
        "https://specs.example.com"
    ]}));
    assert_eq!(k.listed(), [allowed("https://specs.example.com")]);
}
