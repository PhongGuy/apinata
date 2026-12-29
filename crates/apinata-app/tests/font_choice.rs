//! The interface and editor font choices: which family applies, how it survives a theme
//! reload, and the Preferences rows that pick and reset it.

use crate::support;

use std::rc::Rc;

use apinata_app::app::AppState;
use apinata_app::font_prefs;
use apinata_app::settings::{Settings, ThemeChoice};
use apinata_app::theme::{FontProbe, HC_DARK, effective_family};
use gpui_kit::component::select::SelectEvent;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext, SharedString, TestAppContext};
use support::*;

fn settings(cx: &mut TestAppContext) -> Settings {
    cx.update(|cx| cx.global::<AppState>().settings.read(cx).get().clone())
}

fn set(cx: &mut TestAppContext, f: impl FnOnce(&mut Settings)) {
    cx.update(|cx| {
        let s = cx.global::<AppState>().settings.clone();
        s.update(cx, |p, cx| p.update(cx, f));
    });
    cx.run_until_parked();
}

fn families(cx: &mut TestAppContext) -> (String, String) {
    cx.update(|cx| {
        let t = Theme::global(cx);
        (t.font_family.to_string(), t.mono_font_family.to_string())
    })
}

// The stub text system resolves every family alike, so tests name the installed ones.
fn installed(cx: &mut TestAppContext, names: &'static [&'static str]) {
    cx.update(|cx| cx.set_global(FontProbe(Rc::new(move |f: &str| names.contains(&f)))));
}

fn label(cx: &mut TestAppContext, s: &Started, id: &'static str) -> Option<String> {
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

#[test]
fn the_effective_family_is_the_saved_one_only_when_installed() {
    let installed = |f: &str| f == "Fira Code";
    let cases: [(Option<&str>, &str); 4] = [
        (None, "JetBrains Mono"),
        (Some("Fira Code"), "Fira Code"),
        (Some("Gone Font"), "JetBrains Mono"),
        (Some(""), "JetBrains Mono"),
    ];
    for (saved, want) in cases {
        assert_eq!(
            effective_family(saved, "JetBrains Mono", installed).as_ref(),
            want,
            "{saved:?}"
        );
    }
    // The theme's own family is used without asking, since the probe can misjudge it.
    assert_eq!(
        effective_family(Some("Inter"), "Inter", |_| false).as_ref(),
        "Inter"
    );
}

#[test]
fn an_older_settings_file_has_no_font_choice() {
    let old: Settings = serde_json::from_str(r#"{"theme":"dark","zoom":1.5}"#).unwrap();
    assert_eq!((old.ui_font, old.editor_font), (None, None));
    let chosen = Settings {
        ui_font: Some("Noto Sans".into()),
        editor_font: Some("Fira Code".into()),
        ..Settings::default()
    };
    let text = serde_json::to_string(&chosen).unwrap();
    assert_eq!(serde_json::from_str::<Settings>(&text).unwrap(), chosen);
}

#[gpui_kit::test]
fn a_chosen_font_applies_live_and_falls_back_when_missing(cx: &mut TestAppContext) {
    let col = two_requests();
    let _s = started(cx, &col);
    assert_eq!(families(cx), ("Inter".into(), "JetBrains Mono".into()));
    installed(cx, &["Noto Sans", "Fira Code"]);
    set(cx, |s| {
        s.ui_font = Some("Noto Sans".into());
        s.editor_font = Some("Fira Code".into());
    });
    assert_eq!(families(cx), ("Noto Sans".into(), "Fira Code".into()));
    set(cx, |s| s.editor_font = Some("Uninstalled Mono".into()));
    assert_eq!(families(cx), ("Noto Sans".into(), "JetBrains Mono".into()));
    assert_eq!(
        settings(cx).editor_font.as_deref(),
        Some("Uninstalled Mono"),
        "the stored name is never rewritten"
    );
}

#[gpui_kit::test]
fn a_chosen_font_survives_a_mode_or_theme_switch(cx: &mut TestAppContext) {
    let col = two_requests();
    let _s = started(cx, &col);
    installed(cx, &["Noto Sans", "Fira Code"]);
    set(cx, |s| {
        s.theme = ThemeChoice::Light;
        s.ui_font = Some("Noto Sans".into());
        s.editor_font = Some("Fira Code".into());
    });
    set(cx, |s| s.theme = ThemeChoice::Dark);
    assert_eq!(cx.update(|cx| Theme::global(cx).mode), ThemeMode::Dark);
    assert_eq!(families(cx), ("Noto Sans".into(), "Fira Code".into()));
    set(cx, |s| s.dark_theme = Some(HC_DARK.into()));
    assert_eq!(
        cx.update(|cx| Theme::global(cx).theme_name().to_string()),
        HC_DARK
    );
    assert_eq!(families(cx), ("Noto Sans".into(), "Fira Code".into()));
}

#[gpui_kit::test]
fn the_preferences_rows_pick_and_reset_the_fonts(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    installed(cx, &["Fira Code"]);
    // Seeded, since the stub text system lists only the bundled families.
    cx.update(|cx| font_prefs::keep(vec!["Fira Code".into(), "Inter".into()], cx));
    let view = open_prefs(cx, &s);
    cx.run_until_parked();
    prefs_reveal(cx, &s, "editor-font-family");
    let select = cx.update(|cx| view.read(cx).font_selects().1.clone());
    let picked = |cx: &mut TestAppContext| {
        cx.update(|cx| select.read(cx).selected_value().map(|v| v.to_string()))
    };
    assert_eq!(picked(cx).as_deref(), Some("Default (JetBrains Mono)"));
    select.update(cx, |_, cx| {
        cx.emit(SelectEvent::Confirm(Some(SharedString::from("Fira Code"))))
    });
    cx.run_until_parked();
    assert_eq!(settings(cx).editor_font.as_deref(), Some("Fira Code"));
    assert_eq!(families(cx).1, "Fira Code");
    assert_eq!(picked(cx).as_deref(), Some("Fira Code"));
    prefs_click(cx, &s, "editor-font-family-reset");
    cx.run_until_parked();
    assert_eq!(settings(cx).editor_font, None);
    assert_eq!(families(cx).1, "JetBrains Mono");
    assert_eq!(picked(cx).as_deref(), Some("Default (JetBrains Mono)"));
    assert_eq!(settings(cx).ui_font, None, "the other choice is untouched");
}

#[gpui_kit::test]
fn preferences_says_when_a_saved_font_is_not_installed(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    set(cx, |s| s.ui_font = Some("Bogus Sans".into()));
    let _view = open_prefs(cx, &s);
    cx.run_until_parked();
    prefs_reveal(cx, &s, "ui-font-family");
    assert_eq!(
        label(cx, &s, "ui-font-family-hint").as_deref(),
        Some("Not installed; using Inter")
    );
    prefs_show(cx, &s, "editor-font-family");
    assert_eq!(label(cx, &s, "editor-font-family-hint"), None);
    prefs_click(cx, &s, "ui-font-family-reset");
    cx.run_until_parked();
    assert_eq!(settings(cx).ui_font, None);
    assert_eq!(label(cx, &s, "ui-font-family-hint"), None);
}
