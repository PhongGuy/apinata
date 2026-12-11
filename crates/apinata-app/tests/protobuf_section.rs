//! The collection's Protobuf tab: proto files and import paths picked inside the collection.

use crate::support;
use crate::support::Opened as _;

use apinata_app::command::{Command, Edit, Target};
use apinata_app::config_editor::{ConfigEditor, ConfigSection, ConfigTarget};
use apinata_app::protobuf_section::{ProtobufSection, proto_relative};
use apinata_core::{ImportPath, ProtobufConfig};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};
use std::path::{Path, PathBuf};
use support::*;

type Host = Entity<SectionHost<ProtobufSection>>;

fn start() -> ProtobufConfig {
    ProtobufConfig::new(
        vec!["protos/a.proto".to_owned()],
        vec![ImportPath::new("vendor", true)],
    )
}

fn section(
    cx: &mut TestAppContext,
    root: &Path,
    config: ProtobufConfig,
) -> (AnyWindowHandle, Host) {
    let root = root.to_path_buf();
    let (win, host) = host_section(cx, move |w, cx| ProtobufSection::new(root, w, cx));
    let s = host.read_with(cx, |h, _| h.view.clone());
    cx.update_window(win, |_, w, cx| s.update(cx, |s, cx| s.load(&config, w, cx)))
        .unwrap();
    frame(cx, win);
    (win, host)
}

fn last(cx: &mut TestAppContext, host: &Host) -> Option<ProtobufConfig> {
    host.read_with(cx, |h, _| {
        h.edits.iter().rev().find_map(|e| match e {
            Edit::Protobuf(p) => Some(p.clone()),
            _ => None,
        })
    })
}

fn click(cx: &mut TestAppContext, win: AnyWindowHandle, id: impl Into<gpui_kit::ElementId>) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click(id, cx)).unwrap();
    cx.run_until_parked();
}

#[test]
fn proto_relative_keeps_inside_paths_and_refuses_the_rest() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("protos/deep")).unwrap();
    assert_eq!(
        proto_relative(root, &root.join("protos/deep/a.proto")).as_deref(),
        Some("protos/deep/a.proto")
    );
    assert_eq!(proto_relative(root, root), None);
    assert_eq!(proto_relative(root, Path::new("/elsewhere/a.proto")), None);
    let link = tempfile::tempdir().unwrap();
    let linked = link.path().join("col");
    std::os::unix::fs::symlink(root, &linked).unwrap();
    assert_eq!(
        proto_relative(&linked, &root.join("protos/deep")).as_deref(),
        Some("protos/deep")
    );
    assert_eq!(proto_relative(&linked, root), None);
}

#[gpui_kit::test]
fn loading_shows_the_rows_without_sending(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, host) = section(cx, dir.path(), start());
    assert!(present(cx, win, ("protobuf-file", 0usize)));
    assert!(present(cx, win, ("protobuf-import", 0usize)));
    assert_eq!(host.read_with(cx, |h, _| h.edits.len()), 0);
}

#[gpui_kit::test]
fn browse_adds_a_file_inside_and_refuses_one_outside(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, host) = section(cx, dir.path(), start());
    let inside = dir.path().join("protos/b.proto");
    click(cx, win, "protobuf-add-file");
    cx.simulate_path_prompt_response(move |o| {
        assert!(o.files && !o.directories && !o.multiple);
        Some(vec![inside])
    });
    cx.run_until_parked();
    let mut want = start();
    want.proto_files.push("protos/b.proto".to_owned());
    assert_eq!(last(cx, &host), Some(want));

    let edits = host.read_with(cx, |h, _| h.edits.len());
    click(cx, win, "protobuf-add-file");
    cx.simulate_path_prompt_response(|_| Some(vec![PathBuf::from("/elsewhere/c.proto")]));
    cx.run_until_parked();
    frame(cx, win);
    assert_eq!(host.read_with(cx, |h, _| h.edits.len()), edits);
    assert!(present(cx, win, "protobuf-refused"));
}

#[gpui_kit::test]
fn browse_adds_an_import_folder_and_rows_toggle_and_remove(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, host) = section(cx, dir.path(), start());
    let folder = dir.path().join("third_party");
    click(cx, win, "protobuf-add-import");
    cx.simulate_path_prompt_response(move |o| {
        assert!(o.directories && !o.files);
        Some(vec![folder])
    });
    cx.run_until_parked();
    assert_eq!(
        last(cx, &host).unwrap().import_paths,
        vec![
            ImportPath::new("vendor", true),
            ImportPath::new("third_party", true)
        ]
    );
    click(cx, win, ("protobuf-import-enabled", 0usize));
    assert!(!last(cx, &host).unwrap().import_paths[0].enabled);
    click(cx, win, ("protobuf-file-remove", 0usize));
    assert!(last(cx, &host).unwrap().proto_files.is_empty());
}

#[gpui_kit::test]
fn the_collection_settings_offer_protobuf_and_save_it(cx: &mut TestAppContext) {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("users/folder.yml", &folder("Users")),
    ]);
    let (_state, ws, root) = open_dir(cx, &dir);
    support::init(cx);
    cx.update(apinata_app::keymap::init);
    let open = |cx: &mut TestAppContext, target: ConfigTarget| {
        let (ws, root) = (ws.clone(), root.clone());
        cx.update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| ConfigEditor::new(ws, root, target, w, cx))
            })
        })
        .opened(cx)
        .unwrap()
    };
    let (_fw, folder) = open(cx, ConfigTarget::Folder(ip("users")));
    assert!(!folder.read_with(cx, |e, _| e.sections().contains(&ConfigSection::Protobuf)));
    let (win, ed) = open(cx, ConfigTarget::Collection);
    assert!(ed.read_with(cx, |e, _| e.sections().contains(&ConfigSection::Protobuf)));
    ed.update(cx, |e, cx| e.set_section(ConfigSection::Protobuf, cx));
    frame(cx, win);
    let picked = dir.path().join("protos/a.proto");
    cx.update_window(win, |_, w, cx| {
        w.within("config-protobuf").click("protobuf-add-file", cx)
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_path_prompt_response(move |_| Some(vec![picked]));
    cx.run_until_parked();
    ws.update(cx, |w, cx| {
        w.send(&root, Command::Save(Target::Collection), cx)
    });
    cx.run_until_parked();
    let text = std::fs::read_to_string(dir.path().join("opencollection.yml")).unwrap();
    assert!(
        text.contains("    protoFiles:\n      - type: file\n        path: protos/a.proto\n"),
        "{text}"
    );
}

#[test]
fn proto_relative_refuses_a_path_that_climbs_out_through_dot_dot() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("col");
    std::fs::create_dir_all(&root).unwrap();
    assert_eq!(proto_relative(&root, &root.join("../other/x.proto")), None);
    assert_eq!(
        proto_relative(&root, &root.join("protos/../../x.proto")),
        None
    );
    assert_eq!(proto_relative(&root, &root.join("..")), None);
}

// Picks `<root>/../other/...` for `id` and checks the pick is refused and nothing is sent.
fn refuses_dot_dot(cx: &mut TestAppContext, id: &'static str, leaf: &'static str) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("col");
    std::fs::create_dir_all(&root).unwrap();
    let (win, host) = section(cx, &root, start());
    let picked = root.join("..").join("other").join(leaf);
    click(cx, win, id);
    cx.simulate_path_prompt_response(move |_| Some(vec![picked]));
    cx.run_until_parked();
    frame(cx, win);
    assert_eq!(host.read_with(cx, |h, _| h.edits.len()), 0);
    assert_eq!(last(cx, &host), None);
    assert!(present(cx, win, "protobuf-refused"));
}

#[gpui_kit::test]
fn browse_refuses_a_proto_file_reached_through_dot_dot(cx: &mut TestAppContext) {
    refuses_dot_dot(cx, "protobuf-add-file", "x.proto");
}

#[gpui_kit::test]
fn browse_refuses_an_import_folder_reached_through_dot_dot(cx: &mut TestAppContext) {
    refuses_dot_dot(cx, "protobuf-add-import", "includes");
}

// Opens the collection's settings on the Protobuf tab and refuses a pick from outside.
fn refused_in_settings(
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    Entity<apinata_app::workspace::Workspace>,
    PathBuf,
    AnyWindowHandle,
) {
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("users/folder.yml", &folder("Users")),
    ]);
    let (_state, ws, root) = open_dir(cx, &dir);
    support::init(cx);
    cx.update(apinata_app::keymap::init);
    let (ws2, root2) = (ws.clone(), root.clone());
    let (win, ed) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| ConfigEditor::new(ws2, root2, ConfigTarget::Collection, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    ed.update(cx, |e, cx| e.set_section(ConfigSection::Protobuf, cx));
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.within("config-protobuf").click("protobuf-add-file", cx)
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_path_prompt_response(|_| Some(vec![PathBuf::from("/elsewhere/c.proto")]));
    cx.run_until_parked();
    frame(cx, win);
    assert!(present(cx, win, "protobuf-refused"));
    (dir, ws, root, win)
}

#[gpui_kit::test]
fn the_refused_note_outlives_an_unrelated_save(cx: &mut TestAppContext) {
    let (_dir, ws, root, win) = refused_in_settings(cx);
    ws.update(cx, |w, cx| {
        w.send(
            &root,
            Command::Edit {
                target: Target::Folder(ip("users")),
                edit: Edit::Docs("other tab".into()),
            },
            cx,
        );
        w.send(&root, Command::Save(Target::Folder(ip("users"))), cx);
    });
    cx.run_until_parked();
    frame(cx, win);
    assert!(present(cx, win, "protobuf-refused"));
}

#[gpui_kit::test]
fn a_good_pick_clears_the_refused_note(cx: &mut TestAppContext) {
    let (dir, _ws, _root, win) = refused_in_settings(cx);
    let inside = dir.path().join("protos/b.proto");
    cx.update_window(win, |_, w, cx| {
        w.within("config-protobuf").click("protobuf-add-file", cx)
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_path_prompt_response(move |_| Some(vec![inside]));
    cx.run_until_parked();
    frame(cx, win);
    assert!(!present(cx, win, "protobuf-refused"));
}

#[gpui_kit::test]
fn loading_changed_protobuf_settings_clears_the_refused_note(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (win, host) = section(cx, dir.path(), start());
    click(cx, win, "protobuf-add-file");
    cx.simulate_path_prompt_response(|_| Some(vec![PathBuf::from("/elsewhere/c.proto")]));
    cx.run_until_parked();
    frame(cx, win);
    assert!(present(cx, win, "protobuf-refused"));
    let s = host.read_with(cx, |h, _| h.view.clone());
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| s.load(&start(), w, cx))
    })
    .unwrap();
    frame(cx, win);
    assert!(present(cx, win, "protobuf-refused"));
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| s.load(&ProtobufConfig::default(), w, cx))
    })
    .unwrap();
    frame(cx, win);
    assert!(!present(cx, win, "protobuf-refused"));
}
