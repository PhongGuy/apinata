//! Items that show the same name get the shortest part of their place that tells them apart.

use crate::support::Opened as _;
use crate::support::{self, *};

use std::path::Path;

use apinata_app::name_hints::{Shown, collection_hints, collection_tags, hints};
use apinata_app::session::Session;
use apinata_app::shell::Shell;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext, WindowOptions};

fn shown(name: &str, place: &[&str], file: Option<String>) -> Shown {
    Shown {
        name: name.to_owned(),
        place: place.iter().map(|s| s.to_string()).collect(),
        file,
    }
}

fn some(s: &str) -> Option<String> {
    Some(s.to_owned())
}

#[test]
fn unique_names_get_no_hint() {
    let items = [
        shown("Get user", &["Demo", "Users"], some("get.yml")),
        shown("List users", &["Demo", "Users"], some("list.yml")),
    ];
    assert_eq!(hints(&items), [None::<String>, None]);
}

#[test]
fn shared_names_get_the_shortest_folder_path_that_differs() {
    let items = [
        shown("Get user", &["Demo", "Users"], some("Get user.yml")),
        shown(
            "Get user",
            &["Demo", "Admin", "Users"],
            some("Get user.yml"),
        ),
        shown("Get user", &["Demo", "GraphQL"], some("Get user.yml")),
    ];
    assert_eq!(
        hints(&items),
        [some("Users"), some("Admin/Users"), some("GraphQL")]
    );
}

#[test]
fn an_item_at_the_top_of_its_collection_shows_the_collection() {
    let items = [
        shown("Get user", &["Demo"], some("a.yml")),
        shown("Get user", &["Demo", "Users"], some("b.yml")),
    ];
    assert_eq!(hints(&items), [some("Demo"), some("Users")]);
}

#[test]
fn items_in_two_collections_show_the_collection_where_the_folders_match() {
    let items = [
        shown("Get user", &["Demo", "Users"], some("a.yml")),
        shown("Get user", &["Shop", "Users"], some("a.yml")),
    ];
    assert_eq!(hints(&items), [some("Demo/Users"), some("Shop/Users")]);
}

#[test]
fn a_deeper_folder_path_and_its_last_folder_stay_apart() {
    let items = [
        shown("Get user", &["Demo", "a", "b"], some("x.yml")),
        shown("Get user", &["Demo", "b"], some("x.yml")),
    ];
    assert_eq!(hints(&items), [some("a/b"), some("b")]);
}

#[test]
fn a_folder_named_like_its_collection_stays_apart_from_the_top_level() {
    let items = [
        shown("Get user", &["Demo"], some("x.yml")),
        shown("Get user", &["Demo", "Demo"], some("x.yml")),
    ];
    let got = hints(&items);
    assert_ne!(got[0], got[1], "{got:?}");
    assert_eq!(got, [some("Demo"), some("Demo/Demo")]);
}

#[test]
fn siblings_sharing_a_name_show_their_file_names() {
    let items = [
        shown("echo", &["Demo"], some("one.yml")),
        shown("echo", &["Demo"], some("two.yml")),
    ];
    assert_eq!(hints(&items), [some("one.yml"), some("two.yml")]);
}

#[test]
fn same_named_collections_show_the_part_of_their_folder_that_differs() {
    let a = Path::new("/home/dan/work/shop");
    let b = Path::new("/home/dan/play/shop");
    let c = Path::new("/home/dan/demo");
    let got = collection_hints(&[(a, "Shop"), (b, "Shop"), (c, "Demo")]);
    assert_eq!(
        got,
        [
            Some("work/shop".to_owned()),
            Some("play/shop".to_owned()),
            None
        ]
    );
    let tags = collection_tags(&[(a, "Shop"), (b, "Shop"), (c, "Demo")]);
    assert_eq!(
        tags[a], "work/shop",
        "a shared name is replaced by its hint"
    );
    assert_eq!(tags[c], "Demo");
}

#[test]
fn a_folder_named_after_its_collection_is_not_repeated_in_the_hint() {
    let a = Path::new("/home/dan/qa/Apinata Demo");
    let b = Path::new("/home/dan/examples/Apinata Demo");
    let got = collection_hints(&[(a, "Apinata Demo"), (b, "Apinata Demo")]);
    assert_eq!(got, [some("qa"), some("examples")]);
    // Beside a twin in another folder, the one named after itself names its parent instead.
    let c = Path::new("/home/dan/Apinata/Apinata Demo");
    let d = Path::new("/home/dan/Apinata/demo");
    let got = collection_hints(&[(c, "Apinata Demo"), (d, "Apinata Demo")]);
    assert_eq!(got, [some("Apinata"), some("demo")]);
}

#[test]
fn a_collection_nested_in_a_same_named_one_keeps_its_folder_to_stay_apart() {
    let a = Path::new("/home/dan/a");
    let b = Path::new("/home/dan/a/Demo");
    let got = collection_hints(&[(a, "Demo"), (b, "Demo")]);
    assert!(got.iter().all(Option::is_some), "{got:?}");
    assert_ne!(got[0], got[1]);
}

#[test]
fn a_lone_collection_named_after_its_folder_gets_no_hint() {
    let a = Path::new("/home/dan/qa/Apinata Demo");
    assert_eq!(collection_hints(&[(a, "Apinata Demo")]), [None]);
}

#[cfg(windows)]
#[test]
fn collections_on_two_drives_name_their_drives() {
    let a = Path::new(r"C:\x\api");
    let b = Path::new(r"D:\x\api");
    let got = collection_hints(&[(a, "Api"), (b, "Api")]);
    assert_ne!(got[0], got[1], "{got:?}");
    assert!(got.iter().all(Option::is_some), "{got:?}");
}

#[gpui_kit::test]
fn the_title_bar_and_switcher_tell_two_shop_collections_apart(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let roots = [tmp.path().join("work/shop"), tmp.path().join("play/shop")];
    for dir in &roots {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("opencollection.yml"),
            "opencollection: 1.0.0\ninfo:\n  name: Shop\n",
        )
        .unwrap();
    }
    support::init(cx);
    let state = tempfile::tempdir().unwrap();
    let session = session_at(cx, &state, Session::default());
    let ws = workspace(cx, &session);
    for root in &roots {
        ws.update(cx, |w, cx| w.open(root.clone(), cx));
    }
    cx.run_until_parked();
    let (win, _view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| Shell::new(ws, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    frame(cx, win);
    assert!(
        present(cx, win, "collection-switcher-hint"),
        "the title bar names where the current Shop lives"
    );
    cx.update_window(win, |_, w, cx| {
        w.within("title-bar").click("collection-switcher", cx)
    })
    .unwrap();
    frame(cx, win);
    for ix in [0usize, 1] {
        assert!(present(cx, win, ("switch-open-hint", ix)), "row {ix}");
    }
}
