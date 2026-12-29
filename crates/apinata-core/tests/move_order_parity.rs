//! The seqs a move leaves show the same order in the reference, for folders whose seqs are shared,
//! missing, zero or gapped.

use crate::tree_support;

use apinata_core::{Collection, DropTarget, ItemPath};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use tree_support::{ROOT, disk_seq, folder, ip, item, open, read, request};

fn cases() -> Vec<Value> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/reference/2026-12-28-move-order/cases.json");
    let text = std::fs::read_to_string(path).expect("cases.json");
    serde_json::from_str(&text).expect("valid cases.json")
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().expect(key)
}

fn file(kind: &str, name: &str, seq: Option<u64>) -> String {
    let text = match kind {
        "folder" => folder(name, 1),
        "http" => request(name, 1),
        other => item(other, name, 1),
    };
    let line = seq.map_or_else(String::new, |n| format!("  seq: {n}\n"));
    text.replace("  seq: 1\n", &line)
}

fn on_disk(path: &str, kind: &str) -> String {
    match kind {
        "folder" => format!("{path}/folder.yml"),
        _ => path.to_owned(),
    }
}

/// `""` is the root.
fn dir(path: &str) -> ItemPath {
    if path.is_empty() {
        ItemPath::root()
    } else {
        ip(path)
    }
}

fn shown(c: &Collection, at: &str) -> Vec<String> {
    let rows = c.folder(&dir(at)).expect("a folder").siblings();
    (rows.iter())
        .map(|s| c.item_path(s.path()).expect("inside").to_string())
        .collect()
}

#[test]
fn a_move_shows_the_same_order_in_the_reference() {
    let cases = cases();
    assert_eq!(cases.len(), 14);
    for case in cases {
        let name = text(&case, "name");
        let moved = text(&case, "item");
        // What each file is, by where it ends up.
        let mut known: BTreeMap<String, (String, String)> = BTreeMap::new();
        let mut files = vec![("opencollection.yml".to_owned(), ROOT.to_owned())];
        for f in case["files"].as_array().expect("files") {
            let (path, kind, label) = (text(f, "path"), text(f, "kind"), text(f, "name"));
            files.push((on_disk(path, kind), file(kind, label, f["seq"].as_u64())));
            known.insert(path.to_owned(), (kind.to_owned(), label.to_owned()));
        }
        let files: Vec<(&str, &str)> = (files.iter())
            .map(|(p, t)| (p.as_str(), t.as_str()))
            .collect();
        let (tmp, mut c) = open(&files);
        let target = dir(text(&case, "target"));
        let to = match text(&case, "to") {
            "before" => DropTarget::Before(target),
            "after" => DropTarget::After(target),
            "end" => DropTarget::End(target),
            other => panic!("{name}: {other}"),
        };
        let now = c.move_item(&ip(moved), to).expect(name);
        let what = known.remove(moved).expect("the moved file");
        known.insert(now.to_string(), what);

        let seqs = case["seqs"].as_object().expect("seqs");
        assert_eq!(seqs.len(), known.len(), "{name}: every file is listed");
        for (path, seq) in seqs {
            let (kind, label) = known.get(path).expect(path);
            assert_eq!(disk_seq(&tmp, path), seq.as_u64(), "{name}: {path}");
            let want = file(kind, label, seq.as_u64());
            assert_eq!(read(&tmp, &on_disk(path, kind)), want, "{name}: {path}");
        }
        for (at, rows) in case["shown"].as_object().expect("shown") {
            let rows: Vec<&str> = (rows.as_array().expect("rows").iter())
                .map(|r| r.as_str().expect("a path"))
                .collect();
            assert_eq!(shown(&c, at), rows, "{name}: in {at:?}");
        }
    }
}
