//! The Preferences section filter: a row is found when every word of the query is in its texts
//! or in the section's title.

use crate::support;

use apinata_app::prefs_section::{Cover, PrefsSection, RowText};
use gpui_kit::prelude::*;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Context, Render, SharedString, TestAppContext, Window, WindowOptions, div};
use support::*;

fn names(names: &[&'static str]) -> Vec<SharedString> {
    names.iter().copied().map(SharedString::from).collect()
}

fn network() -> PrefsSection {
    let bypass = Cover {
        id: "pref-bypass",
        name: "Bypass",
        text: RowText::new("Bypass (comma separated hosts)").help("Skipped hosts"),
        when: "Proxy is Manual",
    };
    let protocol = Cover {
        id: "pref-protocol",
        name: "Protocol",
        text: RowText::new("Protocol").options(names(&["http", "socks5"])),
        when: "Proxy is Manual",
    };
    let proxy = RowText::new("Proxy")
        .options(names(&["System", "Manual"]))
        .covers([bypass, protocol]);
    PrefsSection::new("prefs-network", "Network")
        .row("pref-verify-tls", "Verify TLS certificates", div())
        .row(
            "pref-body-cap",
            RowText::new("Largest response to keep").keywords(["body cap", "MB"]),
            div(),
        )
        .row("pref-proxy", proxy, div())
        .row_note("pref-proxy-note", "System reads the environment")
        .note("prefs-network-note", "These apply from the next send.")
}

fn ids(section: &PrefsSection, query: &str) -> Vec<String> {
    section
        .matching_rows(query)
        .iter()
        .map(|id| id.to_string())
        .collect()
}

const ALL: [&str; 3] = ["pref-verify-tls", "pref-body-cap", "pref-proxy"];

#[test]
fn a_blank_query_and_the_section_title_match_every_row() {
    for query in ["", "   ", "netw", "NETWORK"] {
        assert_eq!(ids(&network(), query), ALL, "{query:?}");
    }
}

#[test]
fn a_row_is_found_by_each_of_its_texts_ignoring_case() {
    for (query, row) in [
        ("  Tls ", "pref-verify-tls"),
        ("BODY CAP", "pref-body-cap"),
        ("mb", "pref-body-cap"),
        ("manual", "pref-proxy"),
        ("environment", "pref-proxy"),
    ] {
        assert_eq!(ids(&network(), query), [row], "{query:?}");
    }
}

#[test]
fn every_word_must_match_in_any_order_and_any_text() {
    for query in ["tls verify", "certificates  network", "ver cert"] {
        assert_eq!(ids(&network(), query), ["pref-verify-tls"], "{query:?}");
    }
    assert_eq!(ids(&network(), "cap largest"), ["pref-body-cap"]);
    assert!(ids(&network(), "tls largest").is_empty(), "two rows' words");
}

#[test]
fn a_word_never_spans_two_texts() {
    // "Proxy" is followed by the choice "System", and "body cap" by "MB".
    for query in ["proxysystem", "capmb"] {
        assert!(ids(&network(), query).is_empty(), "{query:?}");
    }
}

#[test]
fn a_hidden_setting_is_found_through_the_row_that_covers_it() {
    for query in ["bypass", "bypass proxy", "proxy bypass", "socks5"] {
        assert_eq!(ids(&network(), query), ["pref-proxy"], "{query:?}");
    }
    assert!(ids(&network(), "skipped").is_empty(), "hidden help");
}

#[test]
fn a_query_matching_nothing_hides_the_section() {
    assert!(network().filtered("theme").is_none());
    assert!(network().filtered("tls").is_some());
}

struct Filtered(&'static str);

impl Render for Filtered {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().children(network().filtered(self.0))
    }
}

/// The hint line of each hidden setting and whether the proxy row and the notes are drawn.
fn drawn(cx: &mut TestAppContext, query: &'static str) -> ([Option<String>; 2], [bool; 3]) {
    let (win, _) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, move |_, cx| {
                cx.new(|_| Filtered(query))
            })
        })
        .opened(cx)
        .unwrap();
    frame(cx, win);
    let lines = ["pref-bypass-hidden", "pref-protocol-hidden"].map(|id| {
        cx.update_window(win, |_, w, _| {
            w.try_find(id).and_then(|e| e.label().map(str::to_owned))
        })
        .unwrap()
    });
    let parts =
        ["pref-proxy", "pref-proxy-note", "prefs-network-note"].map(|id| present(cx, win, id));
    (lines, parts)
}

#[gpui_kit::test]
fn a_covering_row_says_when_the_hidden_setting_shows(cx: &mut TestAppContext) {
    support::init(cx);
    let bypass = Some("Bypass: shown when Proxy is Manual".to_owned());
    let protocol = Some("Protocol: shown when Proxy is Manual".to_owned());
    let all = [true; 3];
    assert_eq!(drawn(cx, "bypass"), ([bypass.clone(), None], all));
    assert_eq!(drawn(cx, "proxy http"), ([None, protocol.clone()], all));
    assert_eq!(drawn(cx, "bypass socks5"), ([bypass, protocol], all));
    // Found by its own words, or not searched at all, the row names nothing.
    for query in ["proxy", "manual", ""] {
        assert_eq!(drawn(cx, query), ([None, None], all), "{query:?}");
    }
}

#[gpui_kit::test]
fn words_only_the_section_note_has_show_the_note_without_rows(cx: &mut TestAppContext) {
    support::init(cx);
    assert!(ids(&network(), "next send").is_empty());
    assert_eq!(drawn(cx, "next send"), ([None, None], [false, false, true]));
}

#[test]
fn a_link_lands_on_the_row_or_on_the_one_that_covers_it() {
    let section = network();
    assert_eq!(
        section.lands("pref-body-cap").as_deref(),
        Some("pref-body-cap")
    );
    assert_eq!(section.lands("pref-bypass").as_deref(), Some("pref-proxy"));
    assert_eq!(section.lands("pref-nothing"), None);
}
