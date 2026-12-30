//! A name that is read as settings is never given to an item, whichever way the item gets there.

use crate::tree_support;

use apinata_core::import::{parse_postman, write_collection};
use apinata_core::{Collection, DropTarget, ItemPath, MemoryStore, TreeError};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use tree_support::{BROKEN, ROOT, folder, ip, item, open, read, request};

const WORKSPACE: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: w\n  type: workspace\n";
const ENV: &str = "name: Dev\nvariables: []\n";

/// Where an item is to go, and under which name.
#[derive(Clone, Copy, Debug)]
struct Goal {
    parent: &'static str,
    name: &'static str,
    /// Whether the settings files are there already.
    settled: bool,
}

/// What a way in did: the collection it used and the path it gave the item. `None` when the
/// disk reads the source itself as settings, so that there is nothing to take there.
type Done = Option<(TempDir, PathBuf, Result<ItemPath, TreeError>)>;

fn reserved(parent: &str, name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(name.as_str(), "folder.yml" | "opencollection.yml")
        || (parent.is_empty() && matches!(name.as_str(), "workspace.yml" | "environments" | ".env"))
}

/// Whether this is the settings file that numbering a folder without one makes.
fn is_own_settings(name: &str, bytes: Option<&[u8]>) -> bool {
    let text = bytes.unwrap_or_default();
    name == "folder.yml" && String::from_utf8_lossy(text).contains("type: folder")
}

/// Everything in the folder `at`, by name: a file's bytes, or `None` when they don't matter.
fn entries(at: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
    let entries = fs::read_dir(at).expect("read_dir");
    entries
        .map(|e| {
            let path = e.expect("entry").path();
            let name = path.file_name().expect("name").to_string_lossy();
            (name.into_owned(), fs::read(&path).ok())
        })
        .collect()
}

/// A collection with the folders `sub` and `src`, and `extra` in it.
fn start(goal: &Goal, extra: &[(&str, &str)]) -> (TempDir, Collection) {
    let folder = folder("sub", 1);
    let mut files = vec![("opencollection.yml", ROOT), ("sub/keep.yml", BROKEN)];
    if goal.settled {
        files.extend([
            ("sub/folder.yml", folder.as_str()),
            ("workspace.yml", WORKSPACE),
            ("environments/Dev.yml", ENV),
            (".env", "A=1\n"),
        ]);
    }
    files.extend(extra);
    open(&files)
}

fn dest(goal: &Goal) -> ItemPath {
    match goal.parent {
        "" => ItemPath::root(),
        parent => ip(parent),
    }
}

/// What went wrong on the way in, from the entries of `goal`'s folder and the reopened tree.
fn judge(
    way: &str,
    goal: Goal,
    before: &BTreeMap<String, Option<Vec<u8>>>,
    done: Done,
) -> Vec<String> {
    let Some((_dir, root, result)) = done else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let mut say = |what: String| {
        let Goal {
            parent,
            name,
            settled,
        } = goal;
        found.push(format!(
            "{way}: `{name}` into `/{parent}`, settled {settled}: {what}"
        ));
    };
    let after = entries(&root.join(goal.parent));
    for (name, bytes) in &after {
        match before.get(name) {
            Some(old) if old.is_some() && old != bytes => say(format!("changed {name}")),
            None if reserved(goal.parent, name) && !is_own_settings(name, bytes.as_deref()) => {
                say(format!("took {name}"));
            }
            _ => {}
        }
    }
    match result {
        Ok(path) => {
            let c = Collection::open(&root).expect("reopens");
            let listed = c.folder(&path).is_some()
                || c.request(&path).is_some()
                || c.opaque_item(&path).is_some()
                || c.is_broken_item(&path);
            if !listed {
                say(format!("lost {path}"));
            }
        }
        // These exact names are refused, with nothing written.
        Err(TreeError::InvalidName { .. })
            if goal.name == "folder"
                || (goal.parent.is_empty() && goal.name.eq_ignore_ascii_case("environments")) => {}
        Err(e) => say(format!("failed: {e}")),
    }
    found
}

/// The item a move, a paste or a rename starts from, loaded, or `None` where the disk reads it
/// as settings.
fn source(goal: &Goal, name: &str, text: &str) -> Option<(TempDir, Collection, ItemPath)> {
    // `Folder.yml` is an item in the root, and any other name in a folder.
    let at = match name.to_ascii_lowercase().as_str() {
        "folder.yml" if goal.parent == "sub" => name.to_owned(),
        _ => format!("src/{name}"),
    };
    let (dir, c) = start(goal, &[(&at, text)]);
    let at = ip(&at);
    let there = c.request(&at).is_some() || c.opaque_item(&at).is_some();
    there.then_some((dir, c, at))
}

fn folder_source(goal: &Goal) -> (TempDir, Collection, ItemPath) {
    let at = format!("src/{}", goal.name);
    let (folder, file) = (format!("{at}/folder.yml"), format!("{at}/r.yml"));
    let text = tree_support::folder("shown", 1);
    let (dir, c) = start(goal, &[(&folder, &text), (&file, &request("r", 1))]);
    (dir, c, ip(&at))
}

fn finish(dir: TempDir, result: Result<ItemPath, TreeError>) -> Done {
    let root = dir.path().to_path_buf();
    Some((dir, root, result))
}

type Way = (&'static str, fn(&Goal) -> Done);

const REQUEST_WAYS: &[Way] = &[
    ("create", |goal| {
        let (dir, mut c) = start(goal, &[]);
        let made = c.create_request(&dest(goal), goal.name);
        finish(dir, made)
    }),
    ("save draft", |goal| {
        let (dir, mut c) = start(goal, &[]);
        let draft = c.create_draft(&dest(goal)).expect("draft");
        let made = c.save_draft(&draft, &dest(goal), goal.name);
        finish(dir, made)
    }),
    ("duplicate", |goal| {
        let at = format!("{}/x.yml", goal.parent);
        let at = at.trim_start_matches('/');
        let (dir, mut c) = start(goal, &[(at, &request("x", 1))]);
        let made = c.clone_request(&ip(at), goal.name);
        finish(dir, made)
    }),
    ("duplicate unknown type", |goal| {
        let at = format!("{}/x.yml", goal.parent);
        let at = at.trim_start_matches('/');
        let (dir, mut c) = start(goal, &[(at, &item("soap", "x", 1))]);
        let made = c.clone_opaque(&ip(at), goal.name);
        finish(dir, made)
    }),
    ("rename", |goal| {
        let at = format!("{}/x.yml", goal.parent);
        let at = at.trim_start_matches('/');
        let (dir, mut c) = start(goal, &[(at, &request("x", 1))]);
        let made = c.rename(&ip(at), goal.name, true);
        finish(dir, made)
    }),
    ("rename broken", |goal| {
        let at = format!("{}/x.yml", goal.parent);
        let at = at.trim_start_matches('/');
        let (dir, mut c) = start(goal, &[(at, BROKEN)]);
        let made = c.rename_broken_item(&ip(at), goal.name);
        finish(dir, made)
    }),
    ("move", |goal| {
        let name = format!("{}.yml", goal.name);
        let (dir, mut c, at) = source(goal, &name, &request("x", 1))?;
        let made = c.move_item(&at, DropTarget::Inside(dest(goal)));
        finish(dir, made)
    }),
    ("paste", |goal| {
        let name = format!("{}.yml", goal.name);
        let (dir, mut c, at) = source(goal, &name, &request("x", 1))?;
        let copied = c.paste_source(&at).expect("source");
        let made = c.paste(&dest(goal), &copied);
        finish(dir, made)
    }),
    ("import", |goal| {
        let dir = TempDir::new().expect("tempdir");
        let one = format!(
            r#"{{"name": "{}", "request": {{"method": "GET", "url": "https://x.test"}}}}"#,
            goal.name
        );
        let items = match goal.parent {
            "" => one,
            parent => format!(r#"{{"name": "{parent}", "item": [{one}]}}"#),
        };
        let json = format!(
            r#"{{"info": {{"name": "c", "schema": "https://schema.getpostman.com/json/collection/v2.1.0/collection.json"}}, "item": [{items}]}}"#
        );
        let imported = parse_postman(json.as_bytes()).expect("parses");
        let (c, report) =
            write_collection(dir.path(), &imported, &[], &MemoryStore::new()).expect("writes");
        let made = report.items.last().expect("written").clone();
        let root = c.root().to_path_buf();
        Some((dir, root, Ok(made)))
    }),
];

const FOLDER_WAYS: &[Way] = &[
    ("create folder", |goal| {
        let (dir, mut c) = start(goal, &[]);
        let made = c.create_folder(&dest(goal), goal.name);
        finish(dir, made)
    }),
    ("duplicate folder", |goal| {
        let at = format!("{}/x", goal.parent);
        let at = at.trim_start_matches('/');
        let (dir, mut c) = start(goal, &[(&format!("{at}/folder.yml"), &folder("x", 1))]);
        let made = c.clone_folder(&ip(at), goal.name);
        finish(dir, made)
    }),
    ("rename folder", |goal| {
        let at = format!("{}/x", goal.parent);
        let at = at.trim_start_matches('/');
        let (dir, mut c) = start(goal, &[(&format!("{at}/folder.yml"), &folder("x", 1))]);
        let made = c.rename(&ip(at), goal.name, true);
        finish(dir, made)
    }),
    ("move folder", |goal| {
        let (dir, mut c, at) = folder_source(goal);
        let made = c.move_item(&at, DropTarget::Inside(dest(goal)));
        finish(dir, made)
    }),
    ("paste folder", |goal| {
        let (dir, mut c, at) = folder_source(goal);
        let copied = c.paste_source(&at).expect("source");
        let made = c.paste(&dest(goal), &copied);
        finish(dir, made)
    }),
];

const REQUEST_NAMES: &[&str] = &[
    "folder",
    "Folder",
    "FOLDER",
    "opencollection",
    "OpenCollection",
    "workspace",
    "Workspace",
];
const FOLDER_NAMES: &[&str] = &[
    "environments",
    "Environments",
    ".env",
    ".ENV",
    "folder.yml",
    "Folder.yml",
    "opencollection.yml",
    "workspace.yml",
];

#[test]
fn no_way_in_gives_an_item_the_name_of_a_settings_file() {
    let mut found = Vec::new();
    for (ways, names) in [(REQUEST_WAYS, REQUEST_NAMES), (FOLDER_WAYS, FOLDER_NAMES)] {
        for (way, act) in ways {
            for parent in ["", "sub"] {
                for (name, settled) in names.iter().flat_map(|n| [(*n, false), (*n, true)]) {
                    let goal = Goal {
                        parent,
                        name,
                        settled,
                    };
                    // What is in the folder before the item comes; an import starts from none.
                    let (dir, _c) = start(&goal, &[]);
                    let mut before = entries(&dir.path().join(parent));
                    if *way == "import" {
                        before = ["opencollection.yml", "environments", "folder.yml"]
                            .map(|n| (n.to_owned(), None))
                            .into();
                    }
                    found.extend(judge(way, goal, &before, act(&goal)));
                }
            }
        }
    }
    assert!(
        found.is_empty(),
        "{} lost:\n{}",
        found.len(),
        found.join("\n")
    );
}

#[test]
fn a_request_called_folder_gets_a_numbered_file_and_keeps_its_name() {
    for parent in ["", "sub"] {
        let goal = Goal {
            parent,
            name: "Folder",
            settled: false,
        };
        let (dir, mut c) = start(&goal, &[]);
        let made = c.create_request(&dest(&goal), "Folder").expect("creates");
        assert_eq!(made.file_name(), "Folder 1.yml");
        let opened = Collection::open(dir.path()).expect("reopens");
        for c in [&c, &opened] {
            assert_eq!(c.request(&made).expect("listed").name(), "Folder");
        }
        assert_eq!(opened.folder(&ip("sub")).expect("sub").name(), "sub");
    }
}

#[test]
fn a_folder_called_environments_moves_to_the_root_and_back_exactly() {
    for name in ["environments", "Environments"] {
        let at = format!("a/{name}");
        let (dir, mut c) = open(&[
            ("opencollection.yml", ROOT),
            ("a/folder.yml", &folder("a", 1)),
            (&format!("{at}/folder.yml"), &folder("mine", 1)),
            (&format!("{at}/r.yml"), &request("r", 1)),
        ]);
        let before = read(&dir, &format!("{at}/folder.yml"));
        let record = c.seq_record(&[ip("a"), ItemPath::root()]);
        let moved = c.move_item(&ip(&at), DropTarget::Inside(ItemPath::root()));
        let moved = moved.expect("moves");
        assert_eq!(moved, ip(&format!("{name} 1")));
        let opened = Collection::open(dir.path()).expect("reopens");
        assert_eq!(opened.folder(&moved).expect("listed").name(), "mine");
        assert!(opened.environments().is_empty());
        // Undo and redo, as the app does them.
        let after = c.seq_record(&[ip("a"), ItemPath::root()]);
        let back = c.place(&moved, &ip(&at), &record).expect("goes back");
        assert_eq!(back, ip(&at));
        assert_eq!(read(&dir, &format!("{at}/folder.yml")), before);
        assert_eq!(c.place(&back, &moved, &after).expect("again"), moved);
    }
}

#[test]
fn a_file_that_has_such_a_name_already_keeps_it() {
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("f/Folder.yml", &request("mine", 1)),
        ("f/b.yml", &request("b", 2)),
    ]);
    // Where names ignore case the file is the folder's settings, and no item.
    if dir.path().join("f/folder.yml").exists() {
        return;
    }
    let item = ip("f/Folder.yml");
    c.move_item(&item, DropTarget::After(ip("f/b.yml")))
        .expect("reorders");
    assert_eq!(c.rename(&item, "Folder", true).expect("renames"), item);
    let opened = Collection::open(dir.path()).expect("reopens");
    let request = opened.request(&item).expect("still there");
    assert_eq!((request.name(), request.seq()), ("Folder", Some(2)));
}

#[test]
fn such_a_name_inside_a_copied_folder_gets_a_number_free_of_its_siblings() {
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("f/OpenCollection.yml", &request("mine", 1)),
        ("f/opencollection 1.yml", &request("other", 2)),
        ("f/g/OPENCOLLECTION.yml", &request("deep", 1)),
        ("f/h/opencollection.yml/r.yml", &request("r", 1)),
    ]);
    let source = c.paste_source(&ip("f")).expect("source");
    let copies = [
        c.paste(&ItemPath::root(), &source).expect("pastes"),
        c.clone_folder(&ip("f"), "twin").expect("duplicates"),
    ];
    let opened = Collection::open(dir.path()).expect("reopens");
    for copy in copies {
        for (rel, name) in [
            ("OpenCollection 2.yml", "mine"),
            ("opencollection 1.yml", "other"),
            ("g/OPENCOLLECTION 1.yml", "deep"),
            ("h/opencollection.yml 1/r.yml", "r"),
        ] {
            let item = ip(&format!("{copy}/{rel}"));
            for c in [&c, &opened] {
                assert_eq!(c.request(&item).map(|r| r.name()), Some(name), "{item}");
            }
        }
    }
}

#[test]
fn a_refused_name_says_what_it_is_kept_for() {
    let (_dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("a/folder.yml", &folder("a", 1)),
    ]);
    let root = ItemPath::root();
    for name in ["folder", "collection"] {
        let refused = c.create_request(&root, name).expect_err("refused");
        assert_eq!(
            refused.to_string(),
            format!(
                "a request cannot be called `{name}`, because that file name is kept for settings. \
                 Choose another name, such as `{name} 1`"
            )
        );
        c.create_folder(&root, name).expect("a folder may be");
    }
    let refused = c
        .create_folder(&root, "My Environments")
        .expect_err("refused");
    assert_eq!(
        refused.to_string(),
        "a folder here cannot have `environments` in its name, because that is kept for the \
         collection's environments. Choose another name, or create it inside another folder"
    );
    c.create_folder(&ip("a"), "environments")
        .expect("inside another folder");
    let refused = c.create_request(&root, "nul").expect_err("refused");
    assert_eq!(refused.to_string(), "`nul` is not a valid name");
}
