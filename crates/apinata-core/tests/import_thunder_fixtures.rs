//! Every Thunder Client fixture imported, written and snapshotted, and imported tests sent
//! against a local server.

use crate::script_support;

use apinata_core::import::{
    CollectionFormat, CollectionOptions, DocumentError, EnvironmentFormat, FormatError,
    ImportBundle, ImportReport, add_environment, parse_collection, parse_collections,
    parse_environments, write_collection,
};
use apinata_core::{Collection, ContextOptions, ExecOptions, MemoryStore, RunOptions, Verdict};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

/// The old workspace database files, which are refused with a hint.
const REFUSED: &[&str] = &[
    "thunderclient.json",
    "thunderCollection.json",
    "thunderEnvironment.json",
];

/// Every fixture file under `kind`, sorted, licences and notices left out.
fn fixtures(kind: &str) -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/thunder")
        .join(kind);
    let mut out: Vec<PathBuf> = files(&root)
        .into_keys()
        .filter(|rel| rel.ends_with(".json"))
        .map(|rel| root.join(rel))
        .collect();
    out.sort();
    out
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .expect("name")
        .to_string_lossy()
        .into_owned()
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .expect("stem")
        .to_string_lossy()
        .into_owned()
}

fn collections(input: &[u8]) -> Result<Vec<ImportBundle>, FormatError> {
    parse_collections(
        Some(CollectionFormat::Thunder),
        input,
        &CollectionOptions::default(),
    )
}

/// Every file under `root` by its `/`-separated relative path.
fn files(root: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("read dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let rel = path
                .strip_prefix(root)
                .expect("under root")
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            out.insert(rel, fs::read_to_string(&path).expect("utf-8"));
        }
    }
    out
}

fn render(root: &Path, report: &ImportReport) -> String {
    let mut out = String::new();
    for (path, text) in files(root) {
        out.push_str(&format!("== {path}\n{text}"));
        if !text.ends_with('\n') {
            out.push('\n');
        }
    }
    out.push_str("== report\n");
    for n in &report.notes {
        out.push_str(&format!(
            "{:?} {}: {} ({})\n",
            n.kind,
            n.source,
            n.detail,
            n.file.as_deref().unwrap_or("-")
        ));
    }
    for (env, var) in &report.secrets_to_enter {
        out.push_str(&format!("secret to enter: {env} / {var}\n"));
    }
    out
}

fn is_refused(e: &FormatError) -> bool {
    matches!(e, FormatError::Thunder(DocumentError::Unsupported { found })
        if found.contains("from Thunder Client instead"))
}

#[test]
fn every_collection_fixture_imports_and_matches_its_snapshot() {
    let mut imported = 0;
    for path in fixtures("collections") {
        let name = file_name(&path);
        let result = collections(&fs::read(&path).expect("read"));
        if REFUSED.contains(&name.as_str()) {
            let e = result.expect_err(&name);
            assert!(is_refused(&e), "{name}: {e}");
            continue;
        }
        let bundles = result.unwrap_or_else(|e| panic!("{name}: {e}"));
        let mut text = String::new();
        for bundle in &bundles {
            let dir = TempDir::new().expect("tempdir");
            let (written, report) = write_collection(
                dir.path(),
                &bundle.collection,
                &bundle.environments,
                &MemoryStore::new(),
            )
            .unwrap_or_else(|e| panic!("{name}: {e}"));
            text.push_str(&format!("### collection: {}\n", bundle.collection.name));
            text.push_str(&render(written.root(), &report));
        }
        // The written files follow the storage format, whose keys may name it; notes may not.
        let notes = text.split("== report\n").skip(1).collect::<String>();
        let named: Vec<&str> = notes
            .lines()
            .filter(|l| l.to_lowercase().contains("bruno"))
            .collect();
        assert!(named.is_empty(), "{name}: {named:#?}");
        insta::assert_snapshot!(format!("thunder_{}", stem(&path)), text);
        imported += 1;
    }
    assert_eq!(imported, 4, "6 collection fixtures, 2 refused");
}

#[test]
fn every_environment_fixture_imports_and_matches_its_snapshot() {
    let mut imported = 0;
    for path in fixtures("environments") {
        let name = file_name(&path);
        let result = parse_environments(
            Some(EnvironmentFormat::Thunder),
            &fs::read(&path).expect("read"),
        );
        if REFUSED.contains(&name.as_str()) {
            let e = result.expect_err(&name);
            assert!(is_refused(&e), "{name}: {e}");
            continue;
        }
        let envs = result.unwrap_or_else(|e| panic!("{name}: {e}"));
        let dir = TempDir::new().expect("tempdir");
        let mut collection = Collection::create(&dir.path().join("c"), "c").expect("create");
        let mut report = ImportReport::default();
        for env in &envs {
            let (_, r) = add_environment(&mut collection, env, &MemoryStore::new())
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            report.notes.extend(r.notes);
            report.secrets_to_enter.extend(r.secrets_to_enter);
        }
        let text = render(&collection.root().join("environments"), &report);
        assert!(!text.to_lowercase().contains("bruno"), "{name}");
        insta::assert_snapshot!(format!("thunder_env_{}", stem(&path)), text);
        imported += 1;
    }
    assert_eq!(imported, 3, "4 environment fixtures, 1 refused");
}

#[test]
fn detection_reaches_this_importer() {
    for path in fixtures("collections") {
        let input = fs::read(&path).expect("read");
        let auto = parse_collections(None, &input, &CollectionOptions::default());
        assert_eq!(
            format!("{auto:?}"),
            format!("{:?}", collections(&input)),
            "{path:?}"
        );
    }
    for path in fixtures("environments") {
        let input = fs::read(&path).expect("read");
        assert_eq!(
            format!("{:?}", parse_environments(None, &input)),
            format!(
                "{:?}",
                parse_environments(Some(EnvironmentFormat::Thunder), &input)
            ),
            "{path:?}"
        );
    }
}

/// The local server's JSON response.
const BODY: &str = r#"{"id":"abc","list":[1,2],"ok":true,"q":"it's \"x\""}"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn imported_tests_pass_against_a_local_server() {
    let server = MockServer::start().await;
    Mock::given(path("/api/items/7"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(BODY, "application/json"))
        .expect(1)
        .mount(&server)
        .await;
    let row = |kind: &str, custom: &str, action: &str, value: &str| json!({"type": kind, "custom": custom, "action": action, "value": value});
    let input = json!({
        "clientName": "Thunder Client", "collectionName": "e2e", "version": "1.2",
        "folders": [],
        "requests": [{
            "_id": "r", "colId": "c", "containerId": "", "name": "item",
            "url": "/items/{id}", "method": "GET", "sortNum": 1, "headers": [],
            "params": [{"name": "id", "value": "7", "isPath": true}],
            "tests": [
                row("res-code", "", "equal", "200"),
                row("json-query", "json.id", "equal", "abc"),
                row("json-query", "json.list", "count", "2"),
                row("json-query", "json.ok", "equal", "true"),
                row("json-query", "json.id", "istype", "string"),
                row("Content-Type", "", "contains", "json"),
                row("res-time", "", "<", "60000"),
                row("Content-Length", "", "equal", &BODY.len().to_string()),
                row("json-query", "json.q", "equal", "it's \"x\"")
            ]
        }],
        "settings": {
            "options": {"baseUrl": format!("{}/api", server.uri())},
            "tests": [row("res-body", "", "isjson", "")]
        }
    });
    let collection = parse_collection(
        Some(CollectionFormat::Thunder),
        &serde_json::to_vec(&input).expect("serialise"),
    )
    .expect("parses");
    let dir = TempDir::new().expect("tempdir");
    let (written, _) =
        write_collection(dir.path(), &collection, &[], &MemoryStore::new()).expect("writes");
    let (result, _) = script_support::send_full(
        written.root(),
        "item.yml",
        RunOptions::new(),
        ContextOptions::new(),
        ExecOptions::new(),
    )
    .await;
    let verdicts: Vec<(String, bool)> = result
        .assertions
        .iter()
        .map(|o| {
            let a = o.assertion();
            let text = format!(
                "{} {} {}",
                a.expression(),
                a.operator(),
                a.value().unwrap_or("")
            );
            let pass = matches!(o.verdict(), Verdict::Pass);
            (format!("{text}: {:?}", o.verdict()), pass)
        })
        .collect();
    assert_eq!(verdicts.len(), 10, "{:?} {verdicts:?}", result.error);
    assert!(verdicts.iter().all(|(_, pass)| *pass), "{verdicts:#?}");
}
