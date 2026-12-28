//! The Density setting: the height of a sidebar row and of what sits in it.

use crate::support;

use apinata_app::app::AppState;
use apinata_app::settings::{Density, Settings};
use apinata_app::sidebar::marker_id;
use apinata_app::style::{ROW_HEIGHT, at_zoom, sidebar_row};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, ElementId, Pixels, TestAppContext, px};
use support::*;

const HEIGHTS: [(Density, f32); 3] = [
    (Density::Compact, 22.),
    (Density::Default, 26.),
    (Density::Comfortable, 28.),
];

fn set_density(cx: &mut TestAppContext, density: Density) {
    cx.update(|cx| {
        let s = cx.global::<AppState>().settings.clone();
        s.update(cx, |p, cx| p.update(cx, |s| s.density = density));
    });
    cx.run_until_parked();
}

fn near(a: Pixels, b: f32) -> bool {
    (f32::from(a) - b).abs() < 0.5
}

#[test]
fn density_defaults_to_default_and_round_trips() {
    assert_eq!(Settings::default().density, Density::Default);
    for (density, name) in [
        (Density::Compact, "compact"),
        (Density::Default, "default"),
        (Density::Comfortable, "comfortable"),
    ] {
        let settings = Settings {
            density,
            ..Settings::default()
        };
        let json = serde_json::to_string(&settings).unwrap();
        assert!(json.contains(&format!(r#""density":"{name}""#)), "{json}");
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.density, density);
    }
}

#[test]
fn a_missing_or_unknown_density_reads_as_default_and_keeps_other_settings() {
    for json in [
        r#"{"autosave":true}"#,
        r#"{"density":"roomy","autosave":true}"#,
    ] {
        let s: Settings = serde_json::from_str(json).unwrap();
        assert_eq!(s.density, Density::Default, "{json}");
        assert!(s.autosave, "{json}");
    }
}

// A settings file that fails to parse is moved aside and replaced by defaults, so this goes
// through the app's own start.
#[gpui_kit::test]
fn the_app_keeps_a_settings_file_with_an_unknown_density(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started_with(cx, &col, |paths| {
        let mut saved = serde_json::to_value(test_settings()).unwrap();
        saved["density"] = "roomy".into();
        saved["autosave"] = true.into();
        std::fs::write(&paths.settings, saved.to_string()).unwrap();
    });
    let got = cx.update(|cx| cx.global::<AppState>().settings.read(cx).get().clone());
    assert_eq!(got.density, Density::Default);
    assert!(got.autosave, "the other settings are read");
    let moved = std::fs::read_dir(s.files.path())
        .unwrap()
        .any(|e| e.unwrap().file_name().to_string_lossy().ends_with(".bad"));
    assert!(!moved, "the file is not set aside as broken");
}

#[gpui_kit::test]
fn each_density_has_its_row_height_and_other_views_keep_theirs(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "a.yml");
    for (density, height) in HEIGHTS {
        set_density(cx, density);
        assert_eq!(
            at_zoom(cx.update(|cx| sidebar_row(cx)), 1.0),
            px(height),
            "{density:?}"
        );
        let a = bounds_of(cx, s.win, row("a.yml"));
        let b = bounds_of(cx, s.win, row("b.yml"));
        assert!(near(a.size.height, height), "{density:?}: {a:?}");
        assert!(near(b.top() - a.top(), height), "{density:?}: {a:?} {b:?}");
        let kv = bounds_of(cx, s.win, ("kv-row", 0usize));
        assert!(
            near(kv.size.height, at_zoom(ROW_HEIGHT, 1.0).into()),
            "{density:?}: a table row keeps its height, {kv:?}"
        );
    }
}

// Only a dirty window is drawn here, so a sidebar that did not follow the settings would keep
// its old rows.
#[gpui_kit::test]
fn a_density_change_redraws_the_sidebar_at_once(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    frame(cx, s.win);
    for (density, height) in HEIGHTS {
        set_density(cx, density);
        next_frame(cx, s.win);
        let b = cx
            .update_window(s.win, |_, w, _| w.find(row("a.yml")).bounds())
            .unwrap();
        assert!(near(b.size.height, height), "{density:?}: {b:?}");
    }
}

#[gpui_kit::test]
fn the_row_buttons_are_square_and_fit_their_row(cx: &mut TestAppContext) {
    let files = sidebar_files();
    let files: Vec<_> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    let col = write_tree(&files);
    let s = started(cx, &col);
    let top = row("");
    let buttons: [(ElementId, _); 4] = [
        (("new-request", 0usize).into(), top.clone()),
        (("new-folder", 0usize).into(), top.clone()),
        (("run-collection", 0usize).into(), top),
        (marker_id("run-folder", &row("users")).into(), row("users")),
    ];
    for (density, height) in HEIGHTS {
        set_density(cx, density);
        for (id, of) in &buttons {
            let b = bounds_of(cx, s.win, id.clone());
            let r = bounds_of(cx, s.win, of.clone());
            assert!(
                near(b.size.height, height - 2.) && near(b.size.width, height - 2.),
                "{density:?} {id:?}: {b:?}"
            );
            assert!(
                b.top() >= r.top() && b.bottom() <= r.bottom(),
                "{density:?} {id:?}: {b:?} in {r:?}"
            );
        }
    }
}

// A locked button is laid out as one with a label, which has its own least width and padding.
#[gpui_kit::test]
fn the_scratch_pads_locked_run_button_is_as_small(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let scratch = s.ws.update(cx, |w, cx| w.open_scratch(cx)).unwrap();
    s.ws.update(cx, |w, cx| {
        w.new_draft(&scratch, apinata_core::ItemPath::root(), cx)
    });
    for (density, height) in HEIGHTS {
        set_density(cx, density);
        let b = bounds_of(cx, s.win, ("run-collection", 1usize));
        assert!(
            near(b.size.height, height - 2.) && near(b.size.width, height - 2.),
            "{density:?}: {b:?}"
        );
    }
}

#[gpui_kit::test]
fn the_rename_field_lies_inside_its_row(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let sidebar = s.shell.read_with(cx, |v, _| v.sidebar().clone());
    cx.update_window(s.win, |_, w, cx| {
        sidebar.update(cx, |v, cx| v.start_rename(&s.root, &ip("a.yml"), w, cx))
    })
    .unwrap();
    for (density, _) in HEIGHTS {
        set_density(cx, density);
        let field = bounds_of(cx, s.win, "sidebar-rename-input");
        let r = bounds_of(cx, s.win, row("a.yml"));
        assert!(near(field.size.height, 19.5), "{density:?}: {field:?}");
        assert!(
            field.top() >= r.top() && field.bottom() <= r.bottom(),
            "{density:?}: {field:?} in {r:?}"
        );
    }
}

#[gpui_kit::test]
fn a_density_change_keeps_the_selected_row_in_view(cx: &mut TestAppContext) {
    // 81 rows overflow the 1095 px default test window at every density.
    let col = long_collection(80);
    let s = started(cx, &col);
    set_density(cx, Density::Compact);
    open_tab(cx, &s.ws, &s.root, "r79.yml");
    frame(cx, s.win);
    frame(cx, s.win);
    assert!(shown(cx, s.win, row("r79.yml")), "opening it scrolls to it");
    set_density(cx, Density::Comfortable);
    frame(cx, s.win);
    frame(cx, s.win);
    assert!(shown(cx, s.win, row("r79.yml")), "still drawn");
    let tree = bounds_of(cx, s.win, "sidebar-tree");
    let r = bounds_of(cx, s.win, row("r79.yml"));
    assert!(
        r.top() >= tree.top() && r.bottom() <= tree.bottom(),
        "{r:?} in {tree:?}"
    );
}

#[gpui_kit::test]
fn a_density_change_keeps_an_open_rename(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let sidebar = s.shell.read_with(cx, |v, _| v.sidebar().clone());
    cx.update_window(s.win, |_, w, cx| {
        sidebar.update(cx, |v, cx| v.start_rename(&s.root, &ip("a.yml"), w, cx))
    })
    .unwrap();
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.input("half typed", cx))
        .unwrap();
    set_density(cx, Density::Compact);
    frame(cx, s.win);
    assert_eq!(
        sidebar.read_with(cx, |v, _| v.renaming()),
        Some((s.root.clone(), ip("a.yml")))
    );
    cx.update_window(s.win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    cx.run_until_parked();
    assert!(s.root.join("half typed.yml").exists(), "the text was kept");
}

// The renamed row need not be the selected one: the rename is what the user is typing in.
#[gpui_kit::test]
fn a_density_change_keeps_the_row_being_renamed_in_view(cx: &mut TestAppContext) {
    let col = long_collection(80);
    let s = started(cx, &col);
    set_density(cx, Density::Compact);
    open_tab(cx, &s.ws, &s.root, "r00.yml");
    frame(cx, s.win);
    let sidebar = s.shell.read_with(cx, |v, _| v.sidebar().clone());
    assert_eq!(
        sidebar.read_with(cx, |v, cx| v.selected(cx)),
        Some((s.root.clone(), ip("r00.yml")))
    );
    cx.update_window(s.win, |_, w, cx| {
        sidebar.update(cx, |v, cx| v.start_rename(&s.root, &ip("r79.yml"), w, cx))
    })
    .unwrap();
    frame(cx, s.win);
    frame(cx, s.win);
    assert!(shown(cx, s.win, "sidebar-rename-input"), "scrolled to");
    set_density(cx, Density::Comfortable);
    frame(cx, s.win);
    frame(cx, s.win);
    assert!(shown(cx, s.win, "sidebar-rename-input"), "still drawn");
    let tree = bounds_of(cx, s.win, "sidebar-tree");
    let r = bounds_of(cx, s.win, row("r79.yml"));
    assert!(
        r.top() >= tree.top() && r.bottom() <= tree.bottom(),
        "{r:?} in {tree:?}"
    );
}
