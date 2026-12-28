//! Opening Preferences at one setting, and the notes elsewhere that link there.

use crate::support;

use apinata_app::app::AppState;
use apinata_app::config_editor::ConfigSection;
use apinata_app::executor::proxy_password_key;
use apinata_app::preferences::{PreferencesView, open_at};
use apinata_app::request_editor::Section;
use apinata_app::settings::ProxyMode;
use apinata_app::tabs::TabKind;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext, px, size};
use support::*;

fn at(cx: &mut TestAppContext, s: &Started, row: &'static str) -> Entity<PreferencesView> {
    let view = cx
        .update_window(s.win, |_, w, cx| open_at(row, w, cx))
        .unwrap()
        .expect("AppState is set");
    prefs_settle(cx, s);
    view
}

fn reveal(cx: &mut TestAppContext, s: &Started, view: &Entity<PreferencesView>, row: &str) -> bool {
    let found = cx
        .update_window(s.win, |_, w, cx| {
            view.update(cx, |v, cx| v.reveal(row, w, cx))
        })
        .unwrap();
    prefs_settle(cx, s);
    found
}

fn type_over(cx: &mut TestAppContext, s: &Started, id: &'static str, text: &str) {
    prefs_reveal(cx, s, id);
    replace_input(cx, s.win, None, id, text);
    frame(cx, s.win);
}

fn resize(cx: &mut TestAppContext, s: &Started, width: f32, height: f32) {
    gpui_kit::VisualTestContext::from_window(s.win, cx)
        .simulate_resize(size(px(width), px(height)));
    prefs_settle(cx, s);
}

/// Asserts that `row` is tinted and whole inside the scrolled rows.
fn assert_shown(cx: &mut TestAppContext, s: &Started, row: &str) {
    assert!(present(cx, s.win, format!("{row}-tint")), "{row} is tinted");
    let rows = bounds_of(cx, s.win, "preferences-rows");
    let at = bounds_of(cx, s.win, row.to_owned());
    assert!(
        at.top() >= rows.top() && at.bottom() <= rows.bottom(),
        "{row} {at:?} in {rows:?}"
    );
}

#[gpui_kit::test]
fn a_setting_opens_on_its_page_and_tab_enters_it(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    at(cx, &s, "pref-request-timeout");
    assert!(present(cx, s.win, "prefs-network"));
    assert!(!present(cx, s.win, "prefs-general"));
    assert_shown(cx, &s, "pref-request-timeout");
    press_key(cx, s.win, "tab");
    assert!(holds_focus(cx, s.win, "request-timeout"));
    assert!(
        !present(cx, s.win, "pref-request-timeout-tint"),
        "a key ends the tint"
    );
}

#[gpui_kit::test]
fn a_press_ends_the_tint_and_still_works(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    at(cx, &s, "pref-verify-tls");
    assert_shown(cx, &s, "pref-verify-tls");
    let insecure = |cx: &mut TestAppContext| {
        cx.update(|cx| cx.global::<AppState>().settings.read(cx).get().insecure)
    };
    let before = insecure(cx);
    prefs_click(cx, &s, "verify-tls");
    assert_ne!(insecure(cx), before);
    assert!(!present(cx, s.win, "pref-verify-tls-tint"));
}

#[gpui_kit::test]
fn a_hidden_setting_lands_on_the_row_that_covers_it(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    set_prefs(cx, |p| p.proxy.mode = ProxyMode::System);
    let view = at(cx, &s, "pref-proxy-bypass");
    assert_shown(cx, &s, "pref-proxy-mode");
    set_prefs(cx, |p| p.proxy.mode = ProxyMode::Manual);
    assert!(reveal(cx, &s, &view, "pref-proxy-bypass"));
    assert_shown(cx, &s, "pref-proxy-bypass");
}

#[gpui_kit::test]
fn a_reveal_saves_what_was_typed_and_ends_the_search(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let view = open_prefs(cx, &s);
    replace_input(cx, s.win, None, "prefs-search", "responses kept");
    frame(cx, s.win);
    replace_input(cx, s.win, None, "history-limit", "7");
    assert!(reveal(cx, &s, &view, "key-view.toggle_sidebar"));
    let kept = cx.update(|cx| {
        cx.global::<AppState>()
            .settings
            .read(cx)
            .get()
            .history_limit
    });
    assert_eq!(kept, 7);
    let query = view.read_with(cx, |v, cx| v.search().read(cx).value().to_string());
    assert_eq!(query, "");
    assert_shown(cx, &s, "key-view.toggle_sidebar");
}

#[gpui_kit::test]
fn an_unknown_setting_opens_general(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let view = open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-history");
    assert!(!reveal(cx, &s, &view, "pref-nothing"));
    assert!(present(cx, s.win, "prefs-general"));
}

#[gpui_kit::test]
fn a_reveal_scrolls_the_single_column(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    gpui_kit::VisualTestContext::from_window(s.win, cx).simulate_resize(size(px(640.), px(480.)));
    at(cx, &s, "pref-history-limit");
    assert_shown(cx, &s, "pref-history-limit");
}

fn follow(cx: &mut TestAppContext, s: &Started, link: &'static str, row: &str) {
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click(link, cx))
        .unwrap();
    prefs_settle(cx, s);
    assert_shown(cx, s, row);
}

#[gpui_kit::test]
fn the_timeout_note_links_to_its_setting(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| {
        w.click(("section", Section::Settings as usize), cx)
    })
    .unwrap();
    follow(cx, &s, "set-timeout-open-prefs", "pref-request-timeout");
}

fn collection_section(cx: &mut TestAppContext, s: &Started, section: ConfigSection) {
    let tab =
        s.ws.update(cx, |w, cx| {
            w.open_settings(&s.root, TabKind::Collection, cx)
        })
        .expect("the collection settings");
    frame(cx, s.win);
    let ed = s.shell.read_with(cx, |sh, cx| {
        let area = sh.tab_area().read(cx);
        area.config_editor(tab).expect("a config editor").clone()
    });
    ed.update(cx, |e, cx| e.set_section(section, cx));
}

#[gpui_kit::test]
fn the_proxy_note_links_to_its_setting(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    collection_section(cx, &s, ConfigSection::Network);
    follow(cx, &s, "proxy-mode-open-prefs", "pref-proxy-mode");
}

#[gpui_kit::test]
fn the_script_note_links_to_its_setting(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    collection_section(cx, &s, ConfigSection::Scripts);
    follow(cx, &s, "script-decision-open-prefs", "pref-run-scripts");
}

#[gpui_kit::test]
fn after_a_reveal_a_page_change_still_frees_the_keys(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let view = open_prefs(cx, &s);
    assert!(reveal(cx, &s, &view, "pref-request-timeout"));
    let field = view.read_with(cx, |v, _| v.search().clone());
    cx.update_window(s.win, |_, w, cx| {
        field.update(cx, |i, cx| i.set_value("single preview", w, cx))
    })
    .unwrap();
    prefs_settle(cx, &s);
    assert!(!present(cx, s.win, "pref-request-timeout"));
    assert!(holds_focus(cx, s.win, "prefs-search"));
}

/// Asserts that the list entry of `page` is whole inside the scrolled list.
fn assert_listed(cx: &mut TestAppContext, s: &Started, page: &str) {
    let list = bounds_of(cx, s.win, "prefs-nav");
    let entry = bounds_of(cx, s.win, prefs_entry(page));
    assert!(
        entry.top() >= list.top() - px(1.) && entry.bottom() <= list.bottom() + px(1.),
        "{page} {entry:?} in {list:?}"
    );
}

#[gpui_kit::test]
fn a_reveal_brings_the_open_pages_entry_into_view(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 1280., 300.);
    let view = open_prefs(cx, &s);
    assert!(reveal(cx, &s, &view, "pref-updates-unavailable"));
    assert_listed(cx, &s, "prefs-updates");
    assert!(reveal(cx, &s, &view, "pref-autosave"));
    assert_listed(cx, &s, "prefs-general");
}

#[gpui_kit::test]
fn widening_brings_the_open_pages_entry_into_view(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 1280., 300.);
    let view = open_prefs(cx, &s);
    resize(cx, &s, 700., 300.);
    assert!(reveal(cx, &s, &view, "pref-updates-unavailable"));
    resize(cx, &s, 1280., 300.);
    assert!(present(cx, s.win, "prefs-updates"));
    assert_listed(cx, &s, "prefs-updates");
}

#[gpui_kit::test]
fn a_reveal_from_another_page_ends_on_its_row(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let view = open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-keyboard");
    tab_to(cx, s.win, "prefs-keyboard-list");
    assert!(reveal(cx, &s, &view, "pref-ca-file"));
    assert_shown(cx, &s, "pref-ca-file");
    assert!(holds_focus(cx, s.win, "pref-ca-file-landing"));
    // A key that does nothing there ends the tint and leaves the focus on the row.
    press_key(cx, s.win, "f9");
    assert!(!present(cx, s.win, "pref-ca-file-tint"));
    assert!(holds_focus(cx, s.win, "pref-ca-file-landing"));
}

#[gpui_kit::test]
fn a_reveal_whose_row_is_gone_ends_on_the_search(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    set_prefs(cx, |p| p.proxy.mode = ProxyMode::Manual);
    let view = open_prefs(cx, &s);
    prefs_page(cx, &s, "prefs-keyboard");
    tab_to(cx, s.win, "prefs-keyboard-list");
    // The setting that shows the row changes before the frame that would draw it.
    cx.update_window(s.win, |_, w, cx| {
        assert!(view.update(cx, |v, cx| v.reveal("pref-proxy-bypass", w, cx)));
        let settings = cx.global::<AppState>().settings.clone();
        settings.update(cx, |p, cx| p.update(cx, |s| s.proxy.mode = ProxyMode::Off));
    })
    .unwrap();
    prefs_settle(cx, &s);
    assert!(!present(cx, s.win, "pref-proxy-bypass"));
    assert!(holds_focus(cx, s.win, "prefs-search"));
}

#[gpui_kit::test]
fn a_reveal_keeps_a_refused_value_and_a_typed_password(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    set_prefs(cx, |p| p.proxy.mode = ProxyMode::Manual);
    let view = open_prefs(cx, &s);
    type_over(cx, &s, "request-timeout", "x");
    type_over(cx, &s, "global-proxy-password", "pw-typed");
    assert!(reveal(cx, &s, &view, "pref-autosave"));
    let store = cx.update(|cx| cx.global::<AppState>().secrets.clone());
    let stored = store.get(&proxy_password_key()).unwrap();
    assert!(
        stored.as_deref() == Some("pw-typed"),
        "the typed password is in the store"
    );
    assert_eq!(view.read_with(cx, |v, _| v.unsaved()).len(), 1);
    assert!(reveal(cx, &s, &view, "pref-request-timeout"));
    let text = view.read_with(cx, |v, cx| v.input_text("request-timeout", cx));
    assert_eq!(text.as_deref(), Some("x"));
    assert!(present(cx, s.win, "request-timeout-error"));
}

#[gpui_kit::test]
fn a_reveal_works_again_and_during_a_search_in_the_single_column(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    resize(cx, &s, 640., 480.);
    let view = open_prefs(cx, &s);
    assert!(reveal(cx, &s, &view, "pref-run-scripts"));
    assert_shown(cx, &s, "pref-run-scripts");
    replace_input(cx, s.win, None, "prefs-search", "theme");
    frame(cx, s.win);
    for row in ["key-view.toggle_sidebar", "pref-store-cookies"] {
        assert!(reveal(cx, &s, &view, row));
        assert_shown(cx, &s, row);
        assert!(holds_focus(cx, s.win, format!("{row}-landing")));
    }
    assert!(!present(cx, s.win, "key-view.toggle_sidebar-tint"));
}

/// Follows `link` with Enter and closes Preferences with Escape, which must end on the link.
fn there_and_back(cx: &mut TestAppContext, s: &Started, link: &'static str) {
    tab_to(cx, s.win, link);
    press_key(cx, s.win, "enter");
    prefs_settle(cx, s);
    assert!(present(cx, s.win, "preferences"), "{link}");
    press_key(cx, s.win, "escape");
    prefs_settle(cx, s);
    assert!(!present(cx, s.win, "preferences"), "{link}");
    assert!(holds_focus(cx, s.win, link), "{link}");
}

#[gpui_kit::test]
fn closing_preferences_gives_the_focus_back_to_the_link(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| {
        w.click(("section", Section::Settings as usize), cx)
    })
    .unwrap();
    there_and_back(cx, &s, "set-timeout-open-prefs");
    collection_section(cx, &s, ConfigSection::Network);
    there_and_back(cx, &s, "proxy-mode-open-prefs");
    collection_section(cx, &s, ConfigSection::Scripts);
    there_and_back(cx, &s, "script-decision-open-prefs");
}

#[gpui_kit::test]
fn a_row_that_lands_during_a_search_leaves_the_keys_there(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let view = cx
        .update_window(s.win, |_, w, cx| open_at("pref-editor-keymap", w, cx))
        .unwrap()
        .expect("AppState is set");
    frame(cx, s.win);
    // The text is set by code, so no key ends the tint.
    let field = view.read_with(cx, |v, _| v.search().clone());
    cx.update_window(s.win, |_, w, cx| {
        field.update(cx, |i, cx| i.set_value("e", w, cx))
    })
    .unwrap();
    prefs_settle(cx, &s);
    assert_shown(cx, &s, "pref-editor-keymap");
    assert!(holds_focus(cx, s.win, "prefs-search"));
    cx.simulate_keystrokes(s.win, "d");
    let query = view.read_with(cx, |v, cx| v.search().read(cx).value().to_string());
    assert!(query.contains('d'), "{query}");
}

#[gpui_kit::test]
fn a_row_that_lands_while_nothing_has_the_focus_takes_none(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    cx.update_window(s.win, |_, w, cx| {
        open_at("pref-theme", w, cx);
        w.render_frame(cx);
        w.blur(cx);
        w.simulate_next_frame(cx);
        assert!(w.focused(cx).is_none());
    })
    .unwrap();
}
