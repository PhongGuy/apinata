//! `place_bundles`: every imported collection placed as a new folder inside `into`.

use apinata_core::import::{
    CollectionFormat, CollectionOptions, ImportBundle, ImportError, PlaceError, parse_collections,
    place_bundles,
};
use apinata_core::{ChangeKind, Collection, ItemPath, MemoryStore};
use tempfile::TempDir;

const POSTMAN: &str = r#"{"info":{"name":"Col","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
"item":[{"name":"Get","request":{"method":"GET","url":"http://127.0.0.1:1/x"}}]}"#;

const HAR: &str = r#"{"log":{"version":"1.2","creator":{"name":"t","version":"1"},"pages":[],"entries":[{"startedDateTime":"2026-10-10T00:00:00Z","time":1,"request":{"method":"GET","url":"http://127.0.0.1:1/users","httpVersion":"HTTP/1.1","headersSize":-1,"bodySize":0},"response":{"status":200},"cache":{},"timings":{"wait":1}}]}}"#;

fn fresh() -> (TempDir, Collection) {
    let dir = TempDir::new().unwrap();
    let c = Collection::create(&dir.path().join("c"), "c").unwrap();
    (dir, c)
}

fn names(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| (*s).to_owned()).collect()
}

fn bundles(format: CollectionFormat, input: &str, name: Option<&str>) -> Vec<ImportBundle> {
    let mut options = CollectionOptions::default();
    options.name = name.map(str::to_owned);
    parse_collections(Some(format), input.as_bytes(), &options).unwrap()
}

#[test]
fn each_bundle_becomes_a_new_folder_inside_into() {
    let (_dir, mut c) = fresh();
    let b = bundles(CollectionFormat::Postman, POSTMAN, None);
    let placed = place_bundles(&mut c, &names(&["imports"]), &b, &MemoryStore::new()).unwrap();
    assert_eq!(placed.len(), 1);
    assert_eq!(placed[0].folder.as_str(), "imports/Col");
    assert_eq!(placed[0].requests, 1);
    assert!(c.root().join("imports/Col/Get.yml").is_file());
    // Reloaded, so the new request is part of the open tree.
    assert!(
        c.request(&ItemPath::new("imports/Col/Get.yml").unwrap())
            .is_some()
    );
}

#[test]
fn a_second_placement_gets_a_unique_folder() {
    let (_dir, mut c) = fresh();
    let b = bundles(CollectionFormat::Postman, POSTMAN, None);
    let store = MemoryStore::new();
    place_bundles(&mut c, &names(&["imports"]), &b, &store).unwrap();
    let again = place_bundles(&mut c, &names(&["imports"]), &b, &store).unwrap();
    assert_eq!(again[0].folder.as_str(), "imports/Col 1");
}

#[test]
fn an_unusable_into_is_refused_as_an_into_error() {
    let (_dir, mut c) = fresh();
    std::fs::write(c.root().join("plain"), "x").unwrap();
    let b = bundles(CollectionFormat::Postman, POSTMAN, None);
    let store = MemoryStore::new();
    for bad in [&["plain"][..], &[".."][..], &["a", ""][..]] {
        let err = place_bundles(&mut c, &names(bad), &b, &store).unwrap_err();
        assert!(
            matches!(err, PlaceError::Into(ImportError::Folder { .. })),
            "{bad:?}: {err:?}"
        );
        assert!(err.to_string().starts_with("folder path "), "{err}");
    }
    assert!(!c.root().join("Col").exists());
}

#[test]
fn an_empty_into_places_at_the_root() {
    let (_dir, mut c) = fresh();
    let b = bundles(CollectionFormat::Postman, POSTMAN, None);
    let placed = place_bundles(&mut c, &[], &b, &MemoryStore::new()).unwrap();
    assert_eq!(placed[0].folder.as_str(), "Col");
}

#[test]
fn a_har_capture_lands_as_one_folder_with_the_given_name() {
    let (_dir, mut c) = fresh();
    let b = bundles(CollectionFormat::Har, HAR, Some("Capture"));
    let placed = place_bundles(&mut c, &names(&["captures"]), &b, &MemoryStore::new()).unwrap();
    assert_eq!(placed.len(), 1);
    assert_eq!(placed[0].folder.as_str(), "captures/Capture");
    assert_eq!(placed[0].requests, 1);
}

#[test]
fn a_placement_keeps_what_its_reloads_found_elsewhere() {
    let (_dir, mut c) = fresh();
    let mine = c.root().join("Mine.yml");
    let text = |url: &str| {
        format!("info:\n  name: Mine\n  type: http\nhttp:\n  method: GET\n  url: {url}\n")
    };
    std::fs::write(&mine, text("http://127.0.0.1:1/a")).unwrap();
    c.reload();
    std::fs::write(&mine, text("http://127.0.0.1:1/b")).unwrap();
    let b = bundles(CollectionFormat::Postman, POSTMAN, None);
    place_bundles(&mut c, &names(&["imports"]), &b, &MemoryStore::new()).unwrap();
    let found = c.take_changes();
    // Beside it only what the placement added, which no edit can be waiting for.
    let (outside, own): (Vec<_>, Vec<_>) = found.iter().partition(|f| f.path == mine);
    assert_eq!(outside.len(), 1, "{found:?}");
    assert_eq!(outside[0].kind, ChangeKind::Modified);
    assert!(own.iter().all(|f| f.kind == ChangeKind::Added), "{own:?}");
    assert!(c.reload().is_empty());
}
