//! Imports nested to each format's limit, parsed, written and reopened on a small stack.

use apinata_core::import::{
    CollectionFormat, CollectionOptions, FormatError, GroupBy, ImportBundle, ImportedItem,
    parse_collections, write_collection,
};
use apinata_core::{Collection, ItemPath, MemoryStore};
use serde_json::json;
use tempfile::TempDir;

/// Half a default thread's stack, and a Windows main thread's: a walk that recurses once per
/// folder with a large frame overflows here before it can on a real thread.
const SMALL_STACK: usize = 1024 * 1024;

fn parse(format: CollectionFormat, input: &[u8]) -> Result<Vec<ImportBundle>, FormatError> {
    let mut options = CollectionOptions::default();
    options.group_by = GroupBy::Path;
    parse_collections(Some(format), input, &options)
}

fn hoppscotch(depth: usize) -> Vec<u8> {
    let mut node = json!({"v": 12, "name": format!("f{depth}"), "folders": [], "requests": [
        {"v": "17", "name": "r", "method": "GET", "endpoint": "https://x.test"}]});
    for d in (0..depth).rev() {
        node = json!({"v": 12, "name": format!("f{d}"), "folders": [node], "requests": []});
    }
    serde_json::to_vec(&node).expect("serialise")
}

fn postman(depth: usize) -> Vec<u8> {
    let mut node = json!({"name": "r", "request": {"method": "GET", "url": "https://x.test"}});
    for d in (0..depth).rev() {
        node = json!({"name": format!("f{d}"), "item": [node]});
    }
    serde_json::to_vec(&json!({
        "info": {"name": "c", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "item": [node]
    }))
    .expect("serialise")
}

fn insomnia_v4(depth: usize) -> Vec<u8> {
    let mut resources =
        vec![json!({"_id": "wrk_1", "_type": "workspace", "parentId": null, "name": "c"})];
    let mut parent = "wrk_1".to_owned();
    for i in 0..depth {
        let id = format!("fld_{i}");
        resources.push(json!({"_id": id, "_type": "request_group", "parentId": parent, "name": "g", "metaSortKey": 0.0,
            "headers": [{"name": "x", "value": "{{ _.v }}"}], "authentication": {"type": "bearer", "token": "t"}}));
        parent = id;
    }
    resources.push(json!({"_id": "req_deep", "_type": "request", "parentId": parent, "name": "deep", "method": "GET",
        "url": "https://x.test/", "metaSortKey": 0.0}));
    json!({"_type": "export", "__export_format": 4, "resources": resources})
        .to_string()
        .into_bytes()
}

fn insomnia_v5(depth: usize) -> Vec<u8> {
    let mut yaml = String::from("type: collection.insomnia.rest/5.0\nname: c\ncollection:\n");
    for d in 0..depth {
        let pad = "    ".repeat(d);
        yaml.push_str(&format!(
            "{pad}  - name: f{d}\n{pad}    headers: [{{name: x, value: v}}]\n{pad}    children:\n"
        ));
    }
    yaml.push_str(&format!(
        "{}  - {{name: r, method: GET, url: https://x.test}}\n",
        "    ".repeat(depth)
    ));
    yaml.into_bytes()
}

fn thunder(depth: usize) -> Vec<u8> {
    let mut folders = Vec::new();
    let mut parent = String::new();
    for i in 0..depth {
        let id = format!("f{i}");
        folders
            .push(json!({"_id": id, "name": format!("F{i}"), "containerId": parent, "sortNum": 1}));
        parent = id;
    }
    let requests = json!([{
        "_id": "r", "colId": "c", "containerId": parent, "name": "r",
        "url": "https://api.test/x", "method": "GET", "sortNum": 1,
        "created": "2025-03-01T09:05:00.000Z", "modified": "2025-03-01T09:05:00.000Z",
        "headers": []
    }]);
    serde_json::to_vec(&json!({
        "clientName": "Thunder Client", "collectionName": "Shop", "collectionId": "c",
        "dateExported": "2025-03-02T10:15:30.000Z", "version": "1.2",
        "folders": folders, "requests": requests, "settings": {}, "ref": "x"
    }))
    .expect("serialise")
}

fn openapi_path(segments: usize) -> Vec<u8> {
    let deep: String = (0..segments).map(|i| format!("/s{i}")).collect();
    let mut paths = serde_json::Map::new();
    paths.insert(deep, json!({"get": {"summary": "Deep"}}));
    serde_json::to_vec(
        &json!({"openapi": "3.0.0", "info": {"title": "t", "version": "1"}, "paths": paths}),
    )
    .expect("serialise")
}

/// The folder depth down the first item of each level.
fn chain(items: &[ImportedItem]) -> usize {
    let (mut depth, mut items) = (0, items);
    while let Some(ImportedItem::Folder(f)) = items.first() {
        depth += 1;
        items = &f.items;
    }
    depth
}

/// Folders nested on disk for the open, far past what any import writes.
const DISK_DEPTH: usize = 300;

/// A format with a maker of a folder chain and the deepest chain it imports.
type Case = (&'static str, CollectionFormat, fn(usize) -> Vec<u8>, usize);

const CASES: [Case; 6] = [
    ("hoppscotch", CollectionFormat::Hoppscotch, hoppscotch, 62),
    ("postman", CollectionFormat::Postman, postman, 61),
    ("insomnia v4", CollectionFormat::Insomnia, insomnia_v4, 128),
    ("insomnia v5", CollectionFormat::Insomnia, insomnia_v5, 62),
    ("thunder", CollectionFormat::Thunder, thunder, 64),
    ("openapi", CollectionFormat::OpenApi, openapi_path, 32),
];

/// Runs `f` on a thread with [`SMALL_STACK`].
fn on_small_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(f)
        .expect("spawns")
        .join()
        .expect("joins");
}

/// Imports each format's deepest chain and one level more on a small stack: the first is
/// parsed, written and reopened whole, the second is refused or cut. Then opens a collection
/// nested far deeper than any import writes.
#[test]
#[ignore = "run by the parent test, so an overflow ends only the child process"]
fn child_imports_the_deepest_chains_on_a_small_stack() {
    for (name, format, make, limit) in CASES {
        // Named first, so an overflow's output says which format it was in.
        eprintln!("{name}");
        let (input, past) = (make(limit), make(limit + 1));
        on_small_stack(move || {
            let bundles = parse(format, &input).expect("parses");
            assert_eq!(chain(&bundles[0].collection.items), limit, "{name}");
            let dir = TempDir::new().expect("tempdir");
            let (written, _) = write_collection(
                dir.path(),
                &bundles[0].collection,
                &bundles[0].environments,
                &MemoryStore::new(),
            )
            .expect("writes");
            let reopened = Collection::open(written.root()).expect("reopens");
            assert!(reopened.load_errors().is_empty(), "{name}");
            if let Ok(cut) = parse(format, &past) {
                assert_eq!(chain(&cut[0].collection.items), limit, "{name}");
            }
        });
    }
    eprintln!("folders on disk");
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().join("c");
    let mut at = root.clone();
    for _ in 0..DISK_DEPTH {
        at.push("f");
    }
    std::fs::create_dir_all(&at).expect("folders");
    let request =
        "info:\n  name: r\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: https://x.test\n";
    std::fs::write(at.join("r.yml"), request).expect("request");
    let info = "opencollection: \"1.0.0\"\ninfo:\n  name: c\n";
    std::fs::write(root.join("opencollection.yml"), info).expect("root");
    on_small_stack(move || {
        let c = Collection::open(&root).expect("opens");
        assert!(c.load_errors().is_empty());
        let deepest = format!("{}r.yml", "f/".repeat(DISK_DEPTH));
        let path = ItemPath::new(&deepest).expect("path");
        assert!(c.request(&path).is_some());
    });
}

#[test]
fn the_deepest_imports_fit_a_small_stack() {
    let out = std::process::Command::new(std::env::current_exe().expect("exe"))
        .args([
            "small_stack_walks::child_imports_the_deepest_chains_on_a_small_stack",
            "--exact",
            "--ignored",
            "--nocapture",
        ])
        .output()
        .expect("child");
    // The count is checked too, so a renamed child cannot pass by matching no test.
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
