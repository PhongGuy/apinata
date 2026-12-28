//! The Preferences search finds every setting, by everything its row says and in every state,
//! and never by what was typed into a field.

use crate::support;

use std::sync::Arc;

use apinata_app::app::AppState;
use apinata_app::preferences::PreferencesView;
use apinata_app::settings::{ProxyMode, ProxyPrefs, Settings};
use apinata_app::updates::{CheckResult, Checker};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, Task, TestAppContext};
use support::*;

const MODES: [ProxyMode; 4] = [
    ProxyMode::Off,
    ProxyMode::System,
    ProxyMode::Manual,
    ProxyMode::Pac,
];

fn set(cx: &mut TestAppContext, f: impl FnOnce(&mut Settings)) {
    cx.update(|cx| {
        let s = cx.global::<AppState>().settings.clone();
        s.update(cx, |p, cx| p.update(cx, f));
    });
    cx.run_until_parked();
}

/// Gives the build an update source, so the Updates section has its two rows.
fn with_updates(cx: &mut TestAppContext) {
    let checker: Checker = Arc::new(|_| Task::ready(Ok(CheckResult::UpToDate)));
    let updates = cx.update(|cx| cx.global::<AppState>().updates.clone());
    updates.update(cx, |u, cx| u.set_checker(Some(checker), cx));
}

/// Puts `query` in the search box without moving the focus, and draws the result.
fn look_up(cx: &mut TestAppContext, s: &Started, view: &Entity<PreferencesView>, query: &str) {
    let search = view.read_with(cx, |v, _| v.search().clone());
    let query = query.to_owned();
    cx.update_window(s.win, |_, w, cx| {
        search.update(cx, |i, cx| i.set_value(query, w, cx))
    })
    .unwrap();
    frame(cx, s.win);
}

/// True when row `id` is drawn, or the line saying when it shows.
fn found(cx: &mut TestAppContext, s: &Started, id: &str) -> bool {
    present(cx, s.win, id.to_owned()) || present(cx, s.win, format!("{id}-hidden"))
}

/// Where a field of `Settings` is changed.
enum Place {
    Row(&'static str, &'static str),
    NotAPreference(&'static str),
}

// Takes the field itself, so a field left out below is an unused variable.
fn row<T>(_field: T, id: &'static str, label: &'static str) -> Place {
    Place::Row(id, label)
}

fn not_a_preference<T>(_field: T, reason: &'static str) -> Place {
    Place::NotAPreference(reason)
}

/// Every setting with its row and label. The patterns have no `..`, so a new field does not
/// compile until it is given its row here, or a reason why it has none.
fn places() -> Vec<Place> {
    let Settings {
        theme,
        response_orientation,
        max_body_bytes,
        insecure,
        zoom,
        density,
        response_font_offset,
        editor_font_offset,
        light_theme,
        dark_theme,
        ui_font,
        editor_font,
        check_for_updates,
        linux_title_bar,
        remember_responses,
        history_limit,
        autosave,
        preview_tabs,
        wrap_editors,
        line_numbers,
        editor_keymap,
        proxy,
        ca_file,
        keep_default_cas,
        store_cookies,
        send_cookies,
        run_scripts,
        script_timeout_secs,
        request_timeout_secs,
        http_version,
        dismissed_tips,
        clone_parent,
    } = Settings::default();
    let ProxyPrefs {
        mode,
        protocol,
        host,
        port,
        username,
        bypass,
        pac_source,
    } = proxy;
    vec![
        row(theme, "pref-theme", "Theme"),
        row(response_orientation, "pref-orientation", "Response layout"),
        row(max_body_bytes, "pref-body-cap", "Largest response to keep"),
        row(insecure, "pref-verify-tls", "Verify TLS certificates"),
        row(zoom, "pref-zoom", "Zoom (%)"),
        row(density, "pref-density", "Density"),
        row(
            response_font_offset,
            "pref-response-font",
            "Response font size",
        ),
        row(editor_font_offset, "pref-editor-font", "Editor font size"),
        row(light_theme, "pref-light-theme", "Light theme"),
        row(dark_theme, "pref-dark-theme", "Dark theme"),
        row(ui_font, "pref-ui-font-family", "Interface font"),
        row(editor_font, "pref-editor-font-family", "Editor font"),
        row(check_for_updates, "pref-auto-check", "Check automatically"),
        if cfg!(target_os = "linux") {
            row(linux_title_bar, "pref-title-bar", "Title bar")
        } else {
            not_a_preference(linux_title_bar, "only Linux offers it")
        },
        row(
            remember_responses,
            "pref-remember-responses",
            "Remember last responses",
        ),
        row(
            history_limit,
            "pref-history-limit",
            "Responses kept per request",
        ),
        row(autosave, "pref-autosave", "Save changes automatically"),
        row(
            preview_tabs,
            "pref-preview-tabs",
            "Single clicks open preview tabs",
        ),
        row(
            wrap_editors,
            "pref-wrap-editors",
            "Wrap long lines in editors",
        ),
        row(line_numbers, "pref-line-numbers", "Show line numbers"),
        row(editor_keymap, "pref-editor-keymap", "Editor key map"),
        row(mode, "pref-proxy-mode", "Proxy"),
        row(protocol, "pref-proxy-protocol", "Protocol"),
        row(host, "pref-proxy-host", "Host"),
        row(port, "pref-proxy-port", "Port"),
        row(username, "pref-proxy-username", "Username"),
        row(
            bypass,
            "pref-proxy-bypass",
            "Bypass (comma separated hosts)",
        ),
        row(pac_source, "pref-proxy-pac", "PAC file (URL or path)"),
        // The proxy password is kept in the secret store, so no field stands for it.
        row((), "pref-proxy-password", "Password"),
        row(ca_file, "pref-ca-file", "CA certificate file"),
        row(
            keep_default_cas,
            "pref-keep-default-cas",
            "Also trust the default certificate authorities",
        ),
        row(
            store_cookies,
            "pref-store-cookies",
            "Store cookies automatically",
        ),
        row(
            send_cookies,
            "pref-send-cookies",
            "Send cookies automatically",
        ),
        row(run_scripts, "pref-run-scripts", "Run scripts"),
        row(
            script_timeout_secs,
            "pref-script-timeout",
            "Script time limit",
        ),
        row(
            request_timeout_secs,
            "pref-request-timeout",
            "Request timeout",
        ),
        row(http_version, "pref-http-version", "HTTP version"),
        not_a_preference(dismissed_tips, "set by a tip's own button"),
        not_a_preference(clone_parent, "remembered from the last clone"),
    ]
}

#[gpui_kit::test]
fn every_setting_is_found_by_its_label_in_every_proxy_mode(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    with_updates(cx);
    let view = open_prefs(cx, &s);
    for mode in MODES {
        set(cx, |p| p.proxy.mode = mode);
        for place in places() {
            match place {
                Place::Row(id, label) => {
                    look_up(cx, &s, &view, label);
                    assert!(found(cx, &s, id), "{mode:?}: {label:?} finds {id}");
                }
                Place::NotAPreference(reason) => assert!(!reason.is_empty()),
            }
        }
    }
}

#[gpui_kit::test]
fn the_words_of_a_hidden_proxy_setting_find_the_proxy_row(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let view = open_prefs(cx, &s);
    let line = |cx: &mut TestAppContext, id: &'static str| {
        cx.update_window(s.win, |_, w, _| {
            w.try_find(id).and_then(|e| e.label().map(str::to_owned))
        })
        .unwrap()
    };
    let bypass = Some("Bypass: shown when Proxy is Manual".to_owned());
    for mode in MODES {
        set(cx, |p| p.proxy.mode = mode);
        for query in ["bypass", "bypass proxy", "proxy bypass"] {
            look_up(cx, &s, &view, query);
            let manual = mode == ProxyMode::Manual;
            assert_eq!(present(cx, s.win, "pref-proxy-bypass"), manual, "{mode:?}");
            let want = if manual { None } else { bypass.clone() };
            assert_eq!(line(cx, "pref-proxy-bypass-hidden"), want, "{mode:?}");
            assert!(!present(cx, s.win, "pref-zoom"), "{mode:?} {query:?}");
        }
        look_up(cx, &s, &view, "pac file");
        let want = (mode != ProxyMode::Pac).then(|| "PAC file: shown when Proxy is PAC".to_owned());
        assert_eq!(line(cx, "pref-proxy-pac-hidden"), want, "{mode:?}");
        look_up(cx, &s, &view, "socks5");
        assert!(found(cx, &s, "pref-proxy-protocol"), "{mode:?}");
    }
}
