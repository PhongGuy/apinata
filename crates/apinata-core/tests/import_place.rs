//! `ensure_folder` and `place_items`: an import placed into a folder of an existing collection.

use crate::import_update_support::{bundle, ip, spec};
use apinata_core::import::{
    CollectionOptions, ImportBundle, ImportError, NoteKind, Placed, UpdateOptions, apply_update,
    ensure_folder, parse_collections, place_bundles, place_items,
};
use apinata_core::{Collection, EnvironmentChoice, MemoryStore};
use tempfile::TempDir;

fn names(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| (*s).to_owned()).collect()
}

fn fresh() -> (TempDir, Collection) {
    let dir = TempDir::new().unwrap();
    let c = Collection::create(&dir.path().join("c"), "c").unwrap();
    (dir, c)
}

#[test]
fn ensure_folder_creates_nested_folders() {
    let (_dir, mut c) = fresh();
    let folder = ensure_folder(&mut c, &names(&["a", "b"])).unwrap();
    assert_eq!(folder.as_str(), "a/b");
    assert!(c.root().join("a/b/folder.yml").is_file());
    // A second call reuses what exists.
    assert_eq!(ensure_folder(&mut c, &names(&["a", "b"])).unwrap(), folder);
}

#[cfg(unix)]
#[test]
fn ensure_folder_refuses_a_symlink_and_a_file() {
    let (dir, mut c) = fresh();
    let outside = dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, c.root().join("link")).unwrap();
    std::fs::write(c.root().join("file"), "x").unwrap();
    for bad in ["link", "file"] {
        let err = ensure_folder(&mut c, &names(&[bad])).unwrap_err();
        assert!(matches!(err, ImportError::Folder { .. }), "{err}");
    }
    assert!(std::fs::read_dir(&outside).unwrap().next().is_none());
}

#[test]
fn place_items_puts_requests_directly_in_the_folder_and_records_the_baseline() {
    let (_dir, mut c) = fresh();
    let folder = ensure_folder(&mut c, &names(&["Shop"])).unwrap();
    let b = bundle(&spec("update-v1.json"));
    let placed = place_items(&mut c, &folder, &b, &MemoryStore::new()).unwrap();
    assert_eq!(placed.requests, 3);
    assert_eq!(
        placed.report.requests, 3,
        "the report counts the same requests"
    );
    assert!(c.root().join("Shop/people/getUser.yml").is_file());
    assert!(!c.root().join("Shop/Shop").exists());
    assert!(c.request(&ip("Shop/people/getUser.yml")).is_some());
    assert!(c.file().spec_baseline_in(&folder).is_some());
    assert!(c.file().spec_baseline().is_none());
    // The placed folder is the one an update finds.
    let mut options = UpdateOptions::default();
    options.folder = Some(folder);
    let summary = apply_update(&mut c, &bundle(&spec("update-v2.json")), &options, None).unwrap();
    assert!(!summary.added.is_empty());
}

#[test]
fn place_items_leaves_the_target_root_file_and_folder_settings_alone() {
    let (_dir, mut c) = fresh();
    let folder = ensure_folder(&mut c, &names(&["Shop"])).unwrap();
    let before = std::fs::read_to_string(c.root().join("Shop/folder.yml")).unwrap();
    let b = bundle(&spec("update-v1.json"));
    place_items(&mut c, &folder, &b, &MemoryStore::new()).unwrap();
    assert_eq!(
        std::fs::read_to_string(c.root().join("Shop/folder.yml")).unwrap(),
        before
    );
    assert!(!c.root().join("Shop/environments").exists());
    assert!(!c.root().join("Shop/opencollection.yml").exists());
}

#[test]
fn a_name_already_in_the_folder_is_refused_and_nothing_is_touched() {
    let (_dir, mut c) = fresh();
    let folder = ensure_folder(&mut c, &names(&["Shop"])).unwrap();
    // `people` exists with a file of its own; `legacy` does not.
    let people = c.root().join("Shop/people");
    std::fs::create_dir(&people).unwrap();
    std::fs::write(people.join("mine.txt"), "keep").unwrap();
    let b = bundle(&spec("update-v1.json"));
    let err = place_items(&mut c, &folder, &b, &MemoryStore::new()).unwrap_err();
    assert!(matches!(err, ImportError::Exists { .. }), "{err}");
    assert_eq!(
        std::fs::read_to_string(people.join("mine.txt")).unwrap(),
        "keep"
    );
    assert!(!people.join("getUser.yml").exists());
    assert!(!c.root().join("Shop/legacy").exists());
    assert!(c.file().spec_baseline_in(&folder).is_none());
}

/// A Postman bundle whose one request writes `url`.
fn postman_bundle(url: &str) -> apinata_core::import::ImportBundle {
    let input = serde_json::json!({
        "info": {
            "name": "P",
            "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"
        },
        "item": [{"name": "R", "request": {"method": "GET", "url": url}}]
    })
    .to_string();
    parse_collections(None, input.as_bytes(), &CollectionOptions::default())
        .expect("parses")
        .remove(0)
}

/// The target `c` with an environment `dev` defining `host`, made the default, and a request of
/// its own outside the import that writes the undefined `theirs`.
fn target_with_environment() -> (TempDir, Collection) {
    let (dir, mut c) = fresh();
    let store = MemoryStore::new();
    c.create_environment("dev", &store).unwrap();
    c.set_variable_text("dev", "host", "http://127.0.0.1:1")
        .unwrap();
    c.create_environment("prod", &store).unwrap();
    c.file_mut().set_default_environment("prod");
    c.file_mut().save().unwrap();
    std::fs::write(
        c.root().join("Mine.yml"),
        "info:\n  name: Mine\n  type: http\nhttp:\n  method: GET\n  url: \"{{theirs}}/x\"\n",
    )
    .unwrap();
    c.reload();
    (dir, c)
}

#[test]
fn a_placed_reference_nothing_in_the_target_defines_needs_a_value() {
    let (_dir, mut c) = target_with_environment();
    let folder = ensure_folder(&mut c, &names(&["Shop"])).unwrap();
    let b = postman_bundle("{{host}}/{{base}}");
    let placed = place_items(&mut c, &folder, &b, &MemoryStore::new()).unwrap();
    let listed: Vec<_> = placed
        .report
        .notes
        .iter()
        .filter(|n| n.kind == NoteKind::NeedsInput && n.detail.starts_with("needs a value"))
        .map(|n| n.detail.as_str())
        .collect();
    // `host` is declared by `dev`, and `theirs` belongs to a request the import did not write.
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert!(
        listed[0].starts_with("needs a value: `base`;"),
        "{}",
        listed[0]
    );
}

#[test]
fn a_placed_import_leaves_the_target_default_environment_alone() {
    let (_dir, mut c) = target_with_environment();
    let folder = ensure_folder(&mut c, &names(&["Shop"])).unwrap();
    place_items(
        &mut c,
        &folder,
        &postman_bundle("{{host}}/x"),
        &MemoryStore::new(),
    )
    .unwrap();
    assert_eq!(
        c.choose_environment(None),
        EnvironmentChoice::Preset("prod".into())
    );
}

/// A folder and a request whose names start with a dot, beside a plain folder, from each format.
fn dotted() -> [ImportBundle; 2] {
    let request = |name: &str| serde_json::json!({"name": name, "request": {"method": "GET", "url": "http://127.0.0.1:1/x"}});
    let postman = serde_json::json!({
        "info": {
            "name": "Dots",
            "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"
        },
        "item": [
            {"name": ".hidden", "item": [request("in")]},
            {"name": "plain", "item": [request("p")]},
            request(".dotreq")
        ]
    });
    let get = |tags: &[&str], id: &str| {
        serde_json::json!({"get": {"tags": tags, "operationId": id,
            "responses": {"200": {"description": "ok"}}}})
    };
    let openapi = serde_json::json!({
        "openapi": "3.0.3",
        "info": {"title": "Dots", "version": "1"},
        "paths": {
            "/in": get(&[".hidden"], "in"),
            "/p": get(&["plain"], "p"),
            "/dot": get(&[], ".dotreq")
        }
    });
    [postman, openapi].map(|doc| {
        parse_collections(
            None,
            doc.to_string().as_bytes(),
            &CollectionOptions::default(),
        )
        .expect("parses")
        .remove(0)
    })
}

/// Every listed item is on the disk and in the tree, the dotted ones included.
#[track_caller]
fn all_there(c: &Collection, placed: &Placed) {
    let mut listed: Vec<&str> = placed.report.items.iter().map(|i| i.as_str()).collect();
    listed.sort_unstable();
    assert_eq!(
        listed,
        [
            ".dotreq.yml",
            ".hidden",
            ".hidden/in.yml",
            "plain",
            "plain/p.yml"
        ]
    );
    let missing: Vec<&str> = (listed.into_iter())
        .filter(|item| {
            let item = ip(&format!("{}/{item}", placed.folder));
            let known = c.request(&item).is_some() || c.folder(&item).is_some();
            !(c.root().join(item.as_str()).exists() && known)
        })
        .collect();
    assert_eq!(missing, [""; 0]);
}

#[test]
fn an_item_whose_name_starts_with_a_dot_is_put_into_the_folder() {
    for b in dotted() {
        let (_dir, mut c) = fresh();
        let folder = ensure_folder(&mut c, &names(&["sub"])).unwrap();
        let placed = place_items(&mut c, &folder, &b, &MemoryStore::new()).unwrap();
        all_there(&c, &placed);
        let mut inside: Vec<_> = std::fs::read_dir(c.root().join("sub"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        inside.sort();
        let own = [".dotreq.yml", ".hidden", "folder.yml", "plain"];
        assert_eq!(inside, own, "and nothing the import did not list");

        let placed = place_bundles(&mut c, &names(&["sub"]), &[b], &MemoryStore::new()).unwrap();
        all_there(&c, &placed[0]);
    }
}

#[test]
fn a_dotted_name_already_in_the_folder_is_refused_and_kept() {
    for b in dotted() {
        let (_dir, mut c) = fresh();
        let folder = ensure_folder(&mut c, &names(&["sub"])).unwrap();
        let mine = c.root().join("sub/.hidden");
        std::fs::write(&mine, "mine").unwrap();
        let err = place_items(&mut c, &folder, &b, &MemoryStore::new()).unwrap_err();
        assert!(matches!(err, ImportError::Exists { .. }), "{err}");
        assert_eq!(std::fs::read_to_string(&mine).unwrap(), "mine");
        for gone in ["plain", ".dotreq.yml"] {
            assert!(!c.root().join("sub").join(gone).exists(), "{gone}");
        }
    }
}
