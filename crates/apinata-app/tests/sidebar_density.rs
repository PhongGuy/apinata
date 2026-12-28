//! The Density setting: the height of a sidebar row and of what sits in it.

use crate::support;

use apinata_app::app::AppState;
use apinata_app::settings::{Density, Settings};
use apinata_app::style::{ROW_HEIGHT, at_zoom, sidebar_row};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Pixels, TestAppContext, px};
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
