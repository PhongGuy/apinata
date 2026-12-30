//! Converting an older collection lists every request, also one named like a settings file.

use crate::tree_support::ip;

use apinata_core::Collection;
use apinata_core::legacy::{ConversionPlan, ConvertTarget, convert, plan_conversion};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// Each source with the YAML file it becomes; the requests are named after their sources.
const REQUESTS: [(&str, &str); 6] = [
    ("Workspace.bru", "Workspace 2.yml"),
    ("ok.bru", "ok.yml"),
    ("sub/Folder.bru", "sub/Folder 1.yml"),
    ("sub/opencollection.bru", "sub/opencollection 1.yml"),
    ("sub/workspace.bru", "sub/workspace.yml"),
    ("workspace 1.bru", "workspace 1.yml"),
];

fn legacy() -> (TempDir, ConversionPlan) {
    let dir = TempDir::new().expect("tempdir");
    let json = r#"{"version": "1", "name": "Old", "type": "collection"}"#;
    fs::write(dir.path().join("bruno.json"), json).expect("write");
    fs::create_dir(dir.path().join("sub")).expect("mkdir");
    let settings = "meta {\n  name: shown\n}\n";
    fs::write(dir.path().join("sub/folder.bru"), settings).expect("write");
    for (source, _) in REQUESTS {
        // Where names ignore case this one is the folder's settings, and no request.
        if source == "sub/Folder.bru" && dir.path().join(source).exists() {
            continue;
        }
        let text = format!(
            "meta {{\n  name: {source}\n  type: http\n  seq: 1\n}}\n\nget {{\n  url: https://x.test\n}}\n"
        );
        fs::write(dir.path().join(source), text).expect("write");
    }
    let plan = plan_conversion(dir.path()).expect("plans");
    (dir, plan)
}

/// The requests of `REQUESTS` whose source is at `root`.
fn there(root: &Path) -> Vec<(&'static str, &'static str)> {
    let mut all = REQUESTS.to_vec();
    all.retain(|(source, _)| {
        fs::read_to_string(root.join(source)).is_ok_and(|text| text.contains("url"))
    });
    all
}

fn assert_all_listed(root: &Path, requests: &[(&str, &str)]) {
    let c = Collection::open(root).expect("opens");
    assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());
    for (source, path) in requests {
        assert_eq!(
            c.request(&ip(path)).map(|r| r.name()),
            Some(*source),
            "{path}"
        );
    }
    assert_eq!(c.folder(&ip("sub")).expect("sub").name(), "shown");
}

#[test]
fn a_conversion_in_place_lists_every_request() {
    let (dir, plan) = legacy();
    let requests = there(dir.path());
    for (source, path) in &requests {
        assert!(plan.created().contains(&PathBuf::from(path)), "{source}");
    }
    convert(&plan, ConvertTarget::InPlace).expect("converts");
    assert_all_listed(dir.path(), &requests);
    for (source, _) in requests {
        assert!(!dir.path().join(source).exists(), "{source} is left");
    }
}

#[test]
fn a_conversion_into_a_new_folder_lists_every_request() {
    let (dir, plan) = legacy();
    let parent = TempDir::new().expect("tempdir");
    let target = ConvertTarget::NewFolder(parent.path().join("new"));
    let root = convert(&plan, target).expect("converts");
    assert_all_listed(&root, &there(dir.path()));
}

#[test]
fn a_new_name_is_not_one_that_another_file_has() {
    let (dir, _) = legacy();
    fs::write(dir.path().join("sub/OPENCOLLECTION 1.yml"), "mine").expect("write");
    let plan = plan_conversion(dir.path()).expect("plans");
    let wanted = PathBuf::from("sub/opencollection 2.yml");
    assert!(plan.created().contains(&wanted), "{:?}", plan.created());
}
