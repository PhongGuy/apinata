use crate::support;

use apinata_app::sidebar::menu::{MenuEntry, entry_dir, menu_entries};
use apinata_app::sidebar::model::{Expanded, Node, NodeKind, build, invalid_id, to_tree_items};
use apinata_app::snapshot::{Content, LoadErrorKind, SnapshotCache};
use apinata_core::{Collection, ItemPath};
use std::collections::HashSet;
use std::path::Path;
use support::{ROOT, ip, request, write_tree};

const BROKEN: &str = "info: [\n";

fn content(dir: &tempfile::TempDir) -> Content {
    SnapshotCache::new().build(&Collection::open(dir.path()).unwrap())
}

fn error_rows(dir: &tempfile::TempDir) -> Vec<Node> {
    let c = content(dir);
    let expanded = Expanded::from([(dir.path().to_path_buf(), HashSet::from([ItemPath::root()]))]);
    let nodes = build(&[(dir.path(), "c", Some(&c))], &[], &expanded, "", None);
    nodes[0]
        .children
        .iter()
        .filter(|n| n.id.contains("::"))
        .cloned()
        .collect()
}

#[test]
fn the_snapshot_tells_a_broken_request_from_other_broken_files() {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("bad.yml", BROKEN),
        ("f/folder.yml", BROKEN),
        ("environments/dev.yml", BROKEN),
    ]);
    let c = content(&dir);
    let kind = |rel: &str| {
        c.load_errors
            .iter()
            .find(|e| e.path == Path::new(rel))
            .map(|e| e.kind)
    };
    assert_eq!(kind("bad.yml"), Some(LoadErrorKind::Item));
    assert_eq!(kind("f/folder.yml"), Some(LoadErrorKind::File));
    assert_eq!(kind("environments/dev.yml"), Some(LoadErrorKind::File));
}

#[test]
fn a_broken_file_row_carries_its_own_path_and_an_id_keyed_by_it() {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("ok.yml", &request("ok", "http://x/ok")),
        ("bad.yml", BROKEN),
        ("f/folder.yml", BROKEN),
    ]);
    let rows = error_rows(&dir);
    let found: Vec<(&str, NodeKind, &str)> = rows
        .iter()
        .map(|n| (n.id.as_ref(), n.kind, n.path.as_str()))
        .collect();
    assert_eq!(
        found,
        [
            ("0::bad.yml", NodeKind::Broken, "bad.yml"),
            ("0::f/folder.yml", NodeKind::BrokenFile, "f/folder.yml"),
        ]
    );
    assert_eq!(rows[0].id, invalid_id(0, Path::new("bad.yml")));
    // Another failure sorting ahead of it leaves its id alone.
    std::fs::write(dir.path().join("a.yml"), BROKEN).unwrap();
    let ids: Vec<String> = error_rows(&dir).iter().map(|n| n.id.to_string()).collect();
    assert!(ids.contains(&"0::bad.yml".to_owned()), "{ids:?}");
}

#[test]
fn broken_file_rows_are_enabled() {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("bad.yml", BROKEN),
        ("f/folder.yml", BROKEN),
    ]);
    let items = to_tree_items(&error_rows(&dir));
    assert!(items.iter().all(|i| !i.is_disabled()));
}

#[cfg(unix)]
#[test]
fn an_unreadable_directory_is_a_disabled_row_on_that_directory() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = write_tree(&[("opencollection.yml", ROOT), ("locked/a.yml", BROKEN)]);
    let locked = dir.path().join("locked");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let rows = error_rows(&dir);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    // A process that reads anything (root) sees no failure at all.
    let Some(row) = rows.first() else {
        return;
    };
    assert_eq!((row.kind, row.path.as_str()), (NodeKind::Invalid, "locked"));
    assert!(to_tree_items(&rows)[0].is_disabled());
}

#[test]
fn each_failure_offers_only_what_is_safe_for_it() {
    use MenuEntry as E;
    assert_eq!(
        menu_entries(NodeKind::Broken),
        [
            E::ShowInFileManager,
            E::OpenWithSystemApp,
            E::CopyPath,
            E::Rename,
            E::Delete
        ]
    );
    assert_eq!(
        menu_entries(NodeKind::BrokenFile),
        [E::ShowInFileManager, E::CopyPath]
    );
    assert_eq!(menu_entries(NodeKind::Invalid), [E::ShowInFileManager]);
    assert_eq!(E::OpenWithSystemApp.label(), "Open with system app");
}

#[test]
fn show_in_file_manager_opens_the_folder_holding_the_failure() {
    let root = Path::new("/c");
    assert_eq!(
        entry_dir(NodeKind::Broken, root, &ip("f/bad.yml")),
        Some(root.join("f"))
    );
    assert_eq!(
        entry_dir(NodeKind::BrokenFile, root, &ip("f/folder.yml")),
        Some(root.join("f"))
    );
    assert_eq!(
        entry_dir(NodeKind::Invalid, root, &ip("locked")),
        Some(root.join("locked"))
    );
}
