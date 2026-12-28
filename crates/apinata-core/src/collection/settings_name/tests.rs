use super::*;

fn item(path: &str) -> ItemPath {
    ItemPath::new(path).expect("valid")
}

#[test]
fn a_fixed_name_in_another_case_leads_to_the_fixed_one() {
    for (path, fixed) in [
        ("OpenCollection.yml", &["opencollection.yml"][..]),
        ("Workspace.yml", &["workspace.yml"]),
        ("f/Folder.yml", &["f/folder.yml"]),
        ("f/g/FOLDER.YML", &["f/g/folder.yml"]),
        ("Environments", &["environments"]),
        ("Environments/Dev.yml", &["environments/Dev.yml"]),
        (
            "Environments/Folder.yml",
            &["environments/Folder.yml", "Environments/folder.yml"],
        ),
    ] {
        let fixed: Vec<_> = fixed.iter().map(|path| item(path)).collect();
        assert_eq!(fixed_paths(&item(path)), fixed, "{path}");
    }
    for path in [
        "",
        "Folder.yml",
        "f/folder.yml",
        "f/OpenCollection.yml",
        "f/Workspace.yml",
        "f/Environments",
        "f/Folder.yml/x.yml",
        "environments/dev.yml",
        "environments/Folder.yml",
        ".Env",
    ] {
        assert_eq!(fixed_paths(&item(path)), [], "{path}");
    }
}

#[test]
fn the_kind_of_an_entry_decides_whether_it_can_be_settings() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let file = dir.path().join("file");
    fs::write(&file, "").expect("write");
    let of = |path: &Path| fs::symlink_metadata(path).expect("meta");
    let (file, folder) = (of(&file), of(dir.path()));
    for fixed in [ROOT_FILE, WORKSPACE_FILE, FOLDER_FILE] {
        assert!(has_kind(fixed, &file), "{fixed}");
        assert!(!has_kind(fixed, &folder), "{fixed}");
    }
    assert!(has_kind(ENVIRONMENTS_DIR, &folder));
    assert!(!has_kind(ENVIRONMENTS_DIR, &file));
}
