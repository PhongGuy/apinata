//! The per-user script trust file: decisions and approved hashes per canonical collection root.

use apinata_core::{
    FileAccess, ScriptDecision, ScriptFs, ScriptOptions, ScriptTrust, TrustError, script_hash,
};
use std::fs;
use tempfile::TempDir;

#[test]
fn hashes_are_lowercase_sha256_hex_of_the_exact_text() {
    assert_eq!(
        script_hash(""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        script_hash("abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_ne!(script_hash("a"), script_hash("a\n"));
}

#[test]
fn decisions_and_approvals_round_trip_by_canonical_root() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    fs::create_dir(coll.path().join("sub")).unwrap();
    let file = state.path().join("script-trust.json");
    let mut trust = ScriptTrust::empty(&file);
    assert_eq!(trust.decision(coll.path()), None);
    let hash = script_hash("bru.setVar('a', 1)");
    trust.set_decision(&coll.path().join("sub/.."), Some(ScriptDecision::Allowed));
    trust.approve(coll.path(), [hash.clone()]);
    trust.save().unwrap();

    let back = ScriptTrust::load(&file).unwrap();
    assert_eq!(back.decision(coll.path()), Some(ScriptDecision::Allowed));
    assert!(back.is_approved(coll.path(), &hash));
    assert!(!back.is_approved(coll.path(), &script_hash("other")));
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    let key = fs::canonicalize(coll.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert_eq!(json["version"], 1);
    assert_eq!(json["collections"][&key]["scripts"], "allowed");
    assert_eq!(json["collections"][&key]["approved"][0], hash.as_str());
}

#[test]
fn a_missing_file_is_undecided_and_a_bad_one_is_an_error() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let file = state.path().join("script-trust.json");
    assert_eq!(
        ScriptTrust::load(&file).unwrap().decision(coll.path()),
        None
    );
    fs::write(&file, "{\"version\": 2, \"collections\": {}}").unwrap();
    assert!(matches!(
        ScriptTrust::load(&file),
        Err(TrustError::Malformed { .. })
    ));
    fs::write(&file, "not json").unwrap();
    assert!(matches!(
        ScriptTrust::load(&file),
        Err(TrustError::Malformed { .. })
    ));
}

#[test]
fn unknown_decisions_read_as_undecided_and_bad_hashes_are_dropped() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let key = fs::canonicalize(coll.path())
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let good = script_hash("x");
    let mut entry = serde_json::Map::new();
    entry.insert("scripts".into(), "sometimes".into());
    entry.insert(
        "approved".into(),
        serde_json::json!([good, "ZZ", good.to_uppercase()]),
    );
    let mut collections = serde_json::Map::new();
    collections.insert(key, serde_json::Value::Object(entry));
    let text = serde_json::json!({ "version": 1, "collections": collections });
    let file = state.path().join("t.json");
    fs::write(&file, text.to_string()).unwrap();
    let trust = ScriptTrust::load(&file).unwrap();
    assert_eq!(trust.decision(coll.path()), None);
    assert_eq!(
        trust.approved(coll.path()).into_iter().collect::<Vec<_>>(),
        [good]
    );
}

#[test]
fn blocking_keeps_approvals() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let file = state.path().join("t.json");
    let mut trust = ScriptTrust::empty(&file);
    trust.approve(coll.path(), [script_hash("a")]);
    trust.set_decision(coll.path(), Some(ScriptDecision::Blocked));
    trust.save().unwrap();
    let back = ScriptTrust::load(&file).unwrap();
    assert_eq!(back.decision(coll.path()), Some(ScriptDecision::Blocked));
    assert!(back.is_approved(coll.path(), &script_hash("a")));
}

// Writers that load, change and save at the same moment must not drop one another's changes.
// The sleep inside each change holds every writer between its load and its save, so without
// the lock all of them read the same empty file and only the last save survives.
#[test]
fn concurrent_updates_keep_every_change() {
    use std::sync::{Arc, Barrier};
    use std::time::Duration;
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let file = state.path().join("script-trust.json");
    let writers = 8;
    let barrier = Arc::new(Barrier::new(writers));
    let handles: Vec<_> = (0..writers)
        .map(|n| {
            let (file, root, barrier) = (file.clone(), coll.path().to_path_buf(), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                ScriptTrust::update(&file, |t| {
                    std::thread::sleep(Duration::from_millis(20));
                    t.approve(&root, [script_hash(&format!("script {n}"))]);
                })
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap().unwrap();
    }
    let back = ScriptTrust::load(&file).unwrap();
    assert_eq!(back.approved(coll.path()).len(), writers);
}

#[test]
fn an_update_saves_its_change_and_never_overwrites_a_bad_file() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let file = state.path().join("script-trust.json");
    let hash = script_hash("let a = 1");
    let got = ScriptTrust::update(&file, |t| {
        t.set_decision(coll.path(), Some(ScriptDecision::Allowed));
        t.approve(coll.path(), [hash.clone()]);
        7
    })
    .unwrap();
    assert_eq!(got, 7);
    let back = ScriptTrust::load(&file).unwrap();
    assert_eq!(back.decision(coll.path()), Some(ScriptDecision::Allowed));
    assert!(back.is_approved(coll.path(), &hash));
    fs::write(&file, "not json").unwrap();
    let mut ran = false;
    let failed = ScriptTrust::update(&file, |_| ran = true);
    assert!(
        matches!(failed, Err(TrustError::Malformed { .. })),
        "{failed:?}"
    );
    assert!(!ran, "a file that failed to load is never changed");
    assert_eq!(fs::read_to_string(&file).unwrap(), "not json");
}

// A first run has no config directory yet: the update creates it and leaves the lock file
// beside the trust file.
#[test]
fn an_update_creates_a_missing_directory_and_locks_beside_the_file() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let file = state.path().join("fresh").join("script-trust.json");
    ScriptTrust::update(&file, |t| {
        t.set_decision(coll.path(), Some(ScriptDecision::Blocked))
    })
    .unwrap();
    assert!(file.is_file());
    assert!(state.path().join("fresh/script-trust.json.lock").is_file());
}

// A parent directory that cannot be created, or a directory the user cannot write, is an
// error naming the lock file, never a panic.
#[test]
fn an_update_reports_an_unusable_directory_as_an_error() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    fs::write(state.path().join("blocker"), "a file, not a directory").unwrap();
    let file = state.path().join("blocker/sub/script-trust.json");
    let failed = ScriptTrust::update(&file, |t| t.approve(coll.path(), [script_hash("x")]));
    assert!(matches!(failed, Err(TrustError::Io { .. })), "{failed:?}");

    // Root writes through any permission bit, so the read-only case only means something
    // for an ordinary user.
    #[cfg(unix)]
    {
        let readonly = state.path().join("readonly");
        fs::create_dir(&readonly).unwrap();
        let _g = crate::common::ModeGuard::set(&readonly, 0o555);
        let probe = readonly.join(".probe");
        if fs::write(&probe, "").is_ok() {
            let _ = fs::remove_file(&probe);
            eprintln!("skipping the read-only case: this user writes through permissions");
        } else {
            let file = readonly.join("script-trust.json");
            let failed = ScriptTrust::update(&file, |t| t.approve(coll.path(), [script_hash("x")]));
            assert!(
                matches!(&failed, Err(TrustError::Io { path, .. }) if path == &readonly.join("script-trust.json.lock")),
                "{failed:?}"
            );
            assert!(!file.exists());
        }
    }
}

#[test]
fn reading_files_outside_a_collection_is_off_until_set_and_round_trips() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let file = state.path().join("script-trust.json");
    let mut trust = ScriptTrust::empty(&file);
    assert_eq!(trust.file_access(coll.path()), FileAccess::Collection);
    trust.set_file_access(coll.path(), FileAccess::Anywhere);
    trust.save().unwrap();
    let mut back = ScriptTrust::load(&file).unwrap();
    assert_eq!(back.file_access(coll.path()), FileAccess::Anywhere);
    assert_eq!(back.decision(coll.path()), None);
    // Turning it off again leaves nothing to keep, so the entry is dropped.
    back.set_file_access(coll.path(), FileAccess::Collection);
    back.save().unwrap();
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(json["collections"], serde_json::json!({}));
}

// The key is written by hand, which matches `key` only for a plain Unix path.
#[cfg(unix)]
#[test]
fn an_unknown_files_value_reads_as_collection_only() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let file = state.path().join("script-trust.json");
    let key = fs::canonicalize(coll.path()).unwrap();
    let text = serde_json::json!({
        "version": 1,
        "collections": { key.to_str().unwrap(): { "files": "everywhere" } }
    });
    fs::write(&file, text.to_string()).unwrap();
    let trust = ScriptTrust::load(&file).unwrap();
    assert_eq!(trust.file_access(coll.path()), FileAccess::Collection);
}

#[test]
fn capability_grants_round_trip_in_their_exact_shapes() {
    let state = TempDir::new().unwrap();
    let (a, b, c) = (
        TempDir::new().unwrap(),
        TempDir::new().unwrap(),
        TempDir::new().unwrap(),
    );
    let file = state.path().join("script-trust.json");
    let mut trust = ScriptTrust::empty(&file);
    assert!(!trust.packages(a.path()));
    assert_eq!(trust.script_fs(a.path()), ScriptFs::Off);
    trust.set_packages(a.path(), true);
    trust.set_script_fs(b.path(), ScriptFs::Read).unwrap();
    trust
        .set_script_fs(c.path(), ScriptFs::ReadWrite("out/data".into()))
        .unwrap();
    trust.save().unwrap();

    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    let key = |d: &TempDir| {
        fs::canonicalize(d.path())
            .unwrap()
            .to_string_lossy()
            .into_owned()
    };
    assert_eq!(
        json["collections"][&key(&a)],
        serde_json::json!({"approved": [], "packages": "allowed"})
    );
    assert_eq!(json["collections"][&key(&b)]["fs"], "read");
    assert_eq!(
        json["collections"][&key(&c)]["fs"],
        serde_json::json!({"write": "out/data"})
    );

    let back = ScriptTrust::load(&file).unwrap();
    assert!(back.packages(a.path()));
    assert_eq!(back.script_fs(a.path()), ScriptFs::Off);
    assert_eq!(back.script_fs(b.path()), ScriptFs::Read);
    assert_eq!(
        back.script_fs(c.path()),
        ScriptFs::ReadWrite("out/data".into())
    );
}

#[test]
fn only_the_exact_grant_shapes_lift_the_default() {
    use serde_json::{Map, Value, json};
    let state = TempDir::new().unwrap();
    let cols = TempDir::new().unwrap();
    let file = state.path().join("script-trust.json");
    let shapes = [
        ("packages", json!("yes")),
        ("packages", json!(true)),
        ("packages", json!({"allowed": true})),
        ("fs", json!("write")),
        ("fs", json!("READ")),
        ("fs", json!({"write": 3})),
        ("fs", json!({"write": "out", "extra": 1})),
        ("fs", json!(["read"])),
    ];
    let mut entries = Map::new();
    let mut dirs = Vec::new();
    for (i, (field, value)) in shapes.iter().enumerate() {
        let dir = cols.path().join(i.to_string());
        fs::create_dir(&dir).unwrap();
        let mut entry = Map::new();
        entry.insert((*field).to_owned(), value.clone());
        entries.insert(
            fs::canonicalize(&dir)
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            Value::Object(entry),
        );
        dirs.push(dir);
    }
    fs::write(
        &file,
        json!({"version": 1, "collections": entries}).to_string(),
    )
    .unwrap();
    let trust = ScriptTrust::load(&file).unwrap();
    for dir in &dirs {
        assert!(!trust.packages(dir), "{}", dir.display());
        assert_eq!(trust.script_fs(dir), ScriptFs::Off, "{}", dir.display());
    }
}

#[test]
fn an_entry_holding_only_grants_is_kept_until_they_are_cleared() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let file = state.path().join("script-trust.json");
    let mut trust = ScriptTrust::empty(&file);
    trust.set_script_fs(coll.path(), ScriptFs::Read).unwrap();
    trust.save().unwrap();
    let mut back = ScriptTrust::load(&file).unwrap();
    assert_eq!(back.script_fs(coll.path()), ScriptFs::Read);
    back.set_script_fs(coll.path(), ScriptFs::Off).unwrap();
    back.save().unwrap();
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(json["collections"], serde_json::json!({}));
}

#[test]
fn a_write_folder_that_is_not_a_plain_relative_name_is_never_stored() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let mut trust = ScriptTrust::empty(state.path().join("script-trust.json"));
    trust.set_script_fs(coll.path(), ScriptFs::Read).unwrap();
    let refused = ["/x", "C:\\x", "..", "../x", "out/../x", ".", "./out"]
        .into_iter()
        .map(std::path::PathBuf::from)
        .chain(unix_only_unstorable_folders());
    for folder in refused {
        let given = ScriptFs::ReadWrite(folder.clone());
        assert!(
            trust.set_script_fs(coll.path(), given).is_err(),
            "{}",
            folder.display()
        );
        assert_eq!(
            trust.script_fs(coll.path()),
            ScriptFs::Read,
            "{}",
            folder.display()
        );
    }
}

/// Folders only Unix can name: off Windows a backslash is part of a name, which the `/`-joined
/// file would misread, and a name need not be UTF-8.
#[cfg(unix)]
fn unix_only_unstorable_folders() -> Vec<std::path::PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    vec![
        "a\\b".into(),
        std::ffi::OsStr::from_bytes(b"out/\xff").into(),
    ]
}

#[cfg(not(unix))]
fn unix_only_unstorable_folders() -> Vec<std::path::PathBuf> {
    Vec::new()
}

#[test]
fn an_absolute_write_folder_inside_the_collection_is_stored_relative() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    fs::create_dir_all(coll.path().join("data/out")).unwrap();
    let file = state.path().join("script-trust.json");
    let mut trust = ScriptTrust::empty(file.clone());
    let given = ScriptFs::ReadWrite(coll.path().join("data").join("out"));
    trust.set_script_fs(coll.path(), given).unwrap();
    assert_eq!(
        trust.script_fs(coll.path()),
        ScriptFs::ReadWrite(std::path::Path::new("data").join("out"))
    );
    trust.save().unwrap();
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    let entry = json["collections"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap();
    assert_eq!(entry["fs"], serde_json::json!({ "write": "data/out" }));
}

#[test]
fn script_options_carry_the_grants_and_default_them_off() {
    let o = ScriptOptions::new();
    assert!(!o.allows_packages());
    assert_eq!(o.script_fs(), &ScriptFs::Off);
    let o = o.packages(true).files(ScriptFs::ReadWrite("out".into()));
    assert!(o.allows_packages());
    assert_eq!(o.script_fs(), &ScriptFs::ReadWrite("out".into()));
}

fn sample_record() -> apinata_core::ModuleRecord {
    let mut r = apinata_core::ModuleRecord::new();
    r.set_resolution(
        String::new(),
        "lodash".into(),
        Some("node_modules/lodash/lodash.js".into()),
    );
    r.set_resolution("node_modules/lodash".into(), "./util".into(), None);
    r.set_file(
        "node_modules/lodash/lodash.js".into(),
        Some(script_hash("x")),
    );
    r.set_file("node_modules/left-pad/package.json".into(), None);
    r
}

fn canonical_key(dir: &std::path::Path) -> String {
    fs::canonicalize(dir)
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

#[test]
fn grant_also_approves_and_both_round_trip() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let file = state.path().join("script-trust.json");
    let mut trust = ScriptTrust::empty(&file);
    let (a, b) = (script_hash("a"), script_hash("b"));
    trust.approve(coll.path(), [b.clone()]);
    trust.grant(coll.path(), [a.clone(), "not a hash".to_owned()]);
    assert_eq!(
        trust.granted(coll.path()).into_iter().collect::<Vec<_>>(),
        std::slice::from_ref(&a)
    );
    assert!(trust.is_approved(coll.path(), &a));
    trust.save().unwrap();
    let back = ScriptTrust::load(&file).unwrap();
    assert_eq!(
        back.granted(coll.path()).into_iter().collect::<Vec<_>>(),
        std::slice::from_ref(&a)
    );
    let mut approved = vec![a, b];
    approved.sort();
    assert_eq!(
        back.approved(coll.path()).into_iter().collect::<Vec<_>>(),
        approved
    );
}

#[test]
fn module_records_round_trip_with_absent_entries() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let file = state.path().join("script-trust.json");
    let mut trust = ScriptTrust::empty(&file);
    trust.record_modules(coll.path(), &sample_record());
    trust.save().unwrap();
    let back = ScriptTrust::load(&file).unwrap().module_record(coll.path());
    assert_eq!(back, sample_record());
    assert_eq!(
        back.resolution("", "lodash"),
        Some(Some("node_modules/lodash/lodash.js"))
    );
    assert_eq!(back.resolution("node_modules/lodash", "./util"), Some(None));
    assert_eq!(back.resolution("", "other"), None);
    assert_eq!(back.file("node_modules/left-pad/package.json"), Some(None));
    assert_eq!(back.file("missing.js"), None);
    assert!(!back.is_empty());
    assert!(apinata_core::ModuleRecord::new().is_empty());
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    let entry = &json["collections"][&canonical_key(coll.path())];
    assert_eq!(
        entry["resolutions"][""]["lodash"],
        "node_modules/lodash/lodash.js"
    );
    let util = entry["resolutions"]["node_modules/lodash"]
        .as_object()
        .unwrap();
    assert!(util.contains_key("./util") && util["./util"].is_null());
    let modules = entry["modules"].as_object().unwrap();
    assert!(modules["node_modules/left-pad/package.json"].is_null());
}

#[test]
fn malformed_grant_and_record_values_are_dropped() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let good = script_hash("x");
    let entry = serde_json::json!({
        "granted": [good, "ZZ", good.to_uppercase(), 7],
        "resolutions": {
            "": {
                "ok": "lib/ok.js", "none": null, "dotted": "lib/./x.js", "climb": "../x.js",
                "abs": "/etc/x.js", "back": "lib\\x.js", "num": 3, "": "lib/ok.js"
            },
            "/abs": { "a": "lib/a.js" },
            "node_modules/../x": { "a": "lib/a.js" },
            "bad": 5
        },
        "modules": {
            "lib/ok.js": good, "lib/gone.js": null, "lib/up.js": good.to_uppercase(),
            "lib/short.js": "abc", "../out.js": good, "": good, "lib//x.js": good,
            "C:/x.js": good, "lib/n.js": 1
        }
    });
    let mut collections = serde_json::Map::new();
    collections.insert(canonical_key(coll.path()), entry);
    let file = state.path().join("t.json");
    let text = serde_json::json!({ "version": 1, "collections": collections });
    fs::write(&file, text.to_string()).unwrap();
    let trust = ScriptTrust::load(&file).unwrap();
    assert_eq!(
        trust.granted(coll.path()).into_iter().collect::<Vec<_>>(),
        std::slice::from_ref(&good)
    );
    let mut expected = apinata_core::ModuleRecord::new();
    expected.set_resolution(String::new(), "ok".into(), Some("lib/ok.js".into()));
    expected.set_resolution(String::new(), "none".into(), None);
    expected.set_file("lib/ok.js".into(), Some(good));
    expected.set_file("lib/gone.js".into(), None);
    assert_eq!(trust.module_record(coll.path()), expected);
}

#[test]
fn recording_adds_new_entries_and_keeps_recorded_ones() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let mut trust = ScriptTrust::empty(state.path().join("t.json"));
    trust.record_modules(coll.path(), &sample_record());
    let mut more = apinata_core::ModuleRecord::new();
    more.set_file(
        "node_modules/lodash/lodash.js".into(),
        Some(script_hash("y")),
    );
    more.set_resolution(
        String::new(),
        "dayjs".into(),
        Some("node_modules/dayjs/index.js".into()),
    );
    more.set_file("/abs/x.js".into(), Some(script_hash("z")));
    trust.record_modules(coll.path(), &more);
    let rec = trust.module_record(coll.path());
    // A recorded value wins: a later run's first sight never overwrites it.
    let x = script_hash("x");
    assert_eq!(
        rec.file("node_modules/lodash/lodash.js"),
        Some(Some(x.as_str()))
    );
    assert_eq!(rec.file("node_modules/left-pad/package.json"), Some(None));
    assert_eq!(
        rec.resolution("", "lodash"),
        Some(Some("node_modules/lodash/lodash.js"))
    );
    assert_eq!(
        rec.resolution("", "dayjs"),
        Some(Some("node_modules/dayjs/index.js"))
    );
    assert_eq!(rec.file("/abs/x.js"), None);
}

#[test]
fn recording_keeps_a_recorded_resolution_and_absent_file() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let mut trust = ScriptTrust::empty(state.path().join("t.json"));
    trust.record_modules(coll.path(), &sample_record());
    let mut later = apinata_core::ModuleRecord::new();
    later.set_resolution(String::new(), "lodash".into(), None);
    later.set_file(
        "node_modules/left-pad/package.json".into(),
        Some(script_hash("p")),
    );
    trust.record_modules(coll.path(), &later);
    let rec = trust.module_record(coll.path());
    assert_eq!(
        rec.resolution("", "lodash"),
        Some(Some("node_modules/lodash/lodash.js"))
    );
    assert_eq!(rec.file("node_modules/left-pad/package.json"), Some(None));
}

#[test]
fn accepting_replaces_recorded_values() {
    let state = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let mut trust = ScriptTrust::empty(state.path().join("t.json"));
    trust.record_modules(coll.path(), &sample_record());
    let mut accepted = apinata_core::ModuleRecord::new();
    accepted.set_resolution(String::new(), "lodash".into(), None);
    accepted.set_file(
        "node_modules/lodash/lodash.js".into(),
        Some(script_hash("y")),
    );
    accepted.set_file("/abs/x.js".into(), Some(script_hash("z")));
    trust.accept_modules(coll.path(), &accepted);
    let rec = trust.module_record(coll.path());
    let y = script_hash("y");
    assert_eq!(rec.resolution("", "lodash"), Some(None));
    assert_eq!(
        rec.file("node_modules/lodash/lodash.js"),
        Some(Some(y.as_str()))
    );
    assert_eq!(rec.file("node_modules/left-pad/package.json"), Some(None));
    assert_eq!(rec.file("/abs/x.js"), None);
}
