//! History rows: unsaved drafts by method and URL, runner sends tagged.

use crate::support;

use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use apinata_app::history_palette::{RUN_TAG, RUN_TIP, UNSAVED_TAG, history_entries, open_history};
use apinata_app::last_response::{Limits, ResponseStore, SendExtra};
use apinata_core::{Outcome, RequestResult, Response};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Focusable as _, TestAppContext};
use support::*;

const KEY: &str = "untitled-17600000000000000001.draft";
const BARE: &str = "untitled-17600000000000000002.draft";
const SNAP: &str = r#"{"info":{"name":"Kept draft","type":"http","seq":1},"http":{"method":"POST","url":"http://127.0.0.1:9/kept"}}"#;

fn seeded(cx: &mut TestAppContext, col: &tempfile::TempDir) -> Started {
    let root = col.path().to_path_buf();
    started_with(cx, col, move |paths| {
        let store = ResponseStore::new(paths.responses.clone());
        let save = |root: &Path, item: &str, url: &str, ms: u64, extra: SendExtra| {
            let response = Response::new(200).with_text_body("k").with_url(url);
            let result = RequestResult::from_parts(
                ip(item),
                "x",
                Outcome::Passed,
                Some(response),
                Vec::new(),
            );
            let at = UNIX_EPOCH + Duration::from_millis(ms);
            store
                .save_send(root, &ip(item), &result, &[], at, Limits::default(), &extra)
                .unwrap()
        };
        let draft = || SendExtra {
            request: Some(SNAP.into()),
            origin: None,
        };
        let run = SendExtra {
            request: None,
            origin: Some("run".into()),
        };
        save(
            &root,
            "b.yml",
            "http://127.0.0.1:9/b",
            1_000,
            SendExtra::default(),
        );
        save(&root, "a.yml", "http://127.0.0.1:9/a", 2_000, run);
        save(&root, BARE, "", 2_500, draft());
        save(&root, KEY, "http://127.0.0.1:9/kept", 3_000, draft());
        save(
            Path::new("/elsewhere"),
            KEY,
            "http://127.0.0.1:9/z",
            4_000,
            draft(),
        );
    })
}

#[gpui_kit::test]
fn draft_entries_of_open_collections_list_by_method_and_url(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = seeded(cx, &col);
    let store = cx.update(|cx| cx.global::<ResponseStore>().clone());
    let mut recent = store.recent(&[s.root.clone(), PathBuf::from("/elsewhere")], 100);
    for r in recent.iter_mut().filter(|r| r.item.is_draft()) {
        r.send.method = "POST".into();
    }
    let got: Vec<(String, String, String, Option<&str>)> =
        s.ws.read_with(cx, |w, cx| history_entries(&recent, w, cx))
            .into_iter()
            .map(|e| (e.path.as_str().to_owned(), e.label, e.target, e.tag))
            .collect();
    let row = |p: &str, l: &str, t: &str, tag| (p.to_owned(), l.to_owned(), t.to_owned(), tag);
    let want = vec![
        row(KEY, "POST http://127.0.0.1:9/kept", "", Some(UNSAVED_TAG)),
        row(BARE, "Untitled request", "", Some(UNSAVED_TAG)),
        row("a.yml", "a", "http://127.0.0.1:9/a", Some(RUN_TAG)),
        row("b.yml", "b", "http://127.0.0.1:9/b", None),
    ];
    assert_eq!(got, want);
}

#[gpui_kit::test]
fn the_palette_rows_show_their_tags(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = seeded(cx, &col);
    cx.simulate_keystrokes(s.win, &key("shift-p"));
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.input("History", cx))
        .unwrap();
    frame(cx, s.win);
    cx.simulate_keystrokes(s.win, "enter");
    wait_real(cx, |cx| {
        frame(cx, s.win);
        present(cx, s.win, "history-palette")
    });
    let tag = |cx: &mut TestAppContext, r: usize| {
        cx.update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            w.try_find(("history-tag", r))
                .and_then(|e| e.label().map(str::to_owned))
        })
        .unwrap()
    };
    let tags: Vec<Option<String>> = (0..4).map(|r| tag(cx, r)).collect();
    let s = |t: &str| Some(t.to_owned());
    assert_eq!(tags, [s(UNSAVED_TAG), s(UNSAVED_TAG), s(RUN_TAG), None]);
}

#[gpui_kit::test]
fn the_tags_share_one_column(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = seeded(cx, &col);
    cx.simulate_keystrokes(s.win, &key("shift-p"));
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.input("History", cx))
        .unwrap();
    frame(cx, s.win);
    cx.simulate_keystrokes(s.win, "enter");
    wait_real(cx, |cx| {
        frame(cx, s.win);
        present(cx, s.win, "history-palette")
    });
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        // Rows 0 and 1 are drafts with no target, row 2 a runner send with one.
        let tags: Vec<_> = (0..3usize)
            .map(|r| w.find(("history-tag", r)).bounds())
            .collect();
        assert!(
            tags.iter().all(|t| t.left() == tags[0].left()),
            "the tags start in one column: {tags:?}"
        );
        // Every row keeps the fixed slot, tagged or not, and each tag fits inside it.
        let slots: Vec<_> = (0..4usize)
            .map(|r| w.find(("history-tag-slot", r)).bounds())
            .collect();
        assert!(
            slots.iter().all(|s| s.left() == slots[0].left()),
            "{slots:?}"
        );
        for (tag, slot) in tags.iter().zip(&slots) {
            assert!(
                tag.right() <= slot.right(),
                "tag {tag:?} overflows {slot:?}"
            );
        }
    })
    .unwrap();
}

// Opens the History dialog over every listed send: the drafts sent as POST, a.yml as DELETE
// and b.yml as PATCH, each with a detail of its own length.
fn with_methods(cx: &mut TestAppContext, s: &Started) {
    with_methods_and(cx, s, |_| {});
}

// As `with_methods`, with `edit` applied to the entries before the dialog opens.
fn with_methods_and(
    cx: &mut TestAppContext,
    s: &Started,
    edit: impl FnOnce(&mut Vec<apinata_app::history_palette::HistoryEntry>),
) {
    let store = cx.update(|cx| cx.global::<ResponseStore>().clone());
    let mut recent = store.recent(std::slice::from_ref(&s.root), 100);
    for r in recent.iter_mut() {
        r.send.method = match r.item.as_str() {
            "a.yml" => "DELETE",
            "b.yml" => "PATCH",
            _ => "POST",
        }
        .into();
    }
    let mut entries = s.ws.read_with(cx, |w, cx| history_entries(&recent, w, cx));
    // Details of differing lengths, as real statuses and ages give.
    let details = [
        "200 · just now",
        "404 · 3 minutes ago",
        "201 · 11 months ago",
        "0 · 1 day ago",
    ];
    for (e, d) in entries.iter_mut().zip(details) {
        e.detail = d.to_owned();
    }
    edit(&mut entries);
    let shell = s.shell.clone();
    cx.update_window(s.win, |_, w, cx| {
        let fallback = shell.read(cx).focus_handle(cx);
        open_history(fallback, entries, w, cx)
    })
    .unwrap();
    wait_real(cx, |cx| {
        frame(cx, s.win);
        present(cx, s.win, "history-palette")
    });
}

fn label_of(cx: &mut TestAppContext, s: &Started, id: (&'static str, usize)) -> Option<String> {
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        w.within("history-palette")
            .try_find(id)
            .and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

// Rows 0 and 1 are POST drafts, row 2 the DELETE runner send, row 3 the PATCH send: each shows
// the sidebar's short tag, and the name or target keeps the URL alone.
#[gpui_kit::test]
fn history_rows_show_the_short_method_tag(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = seeded(cx, &col);
    with_methods(cx, &s);
    let methods: Vec<_> = (0..4)
        .map(|r| label_of(cx, &s, ("history-method", r)))
        .collect();
    let some = |t: &str| Some(t.to_owned());
    assert_eq!(
        methods,
        [some("POST"), some("POST"), some("DEL"), some("PTCH")]
    );
    assert_eq!(
        label_of(cx, &s, ("history-target", 2)),
        some("http://127.0.0.1:9/a")
    );
    assert_eq!(
        label_of(cx, &s, ("history-name", 0)),
        some("http://127.0.0.1:9/kept")
    );
}

// The status and age start in one column, whatever the target's or the age's length.
#[gpui_kit::test]
fn history_details_share_one_column(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = seeded(cx, &col);
    with_methods(cx, &s);
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        let lefts: Vec<_> = (0..4usize)
            .map(|r| w.find(("history-detail", r)).bounds().left())
            .collect();
        assert!(lefts.iter().all(|l| *l == lefts[0]), "{lefts:?}");
    })
    .unwrap();
}

// The Run tag says what it means on hover.
#[gpui_kit::test]
fn the_run_tag_explains_itself(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = seeded(cx, &col);
    with_methods(cx, &s);
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        w.hover(("history-tag", 2usize), cx)
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_millis(800));
    frame(cx, s.win);
    let tip = cx
        .update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            w.try_find("history-tag-tooltip")
                .and_then(|e| e.label().map(str::to_owned))
        })
        .unwrap();
    assert_eq!(tip.as_deref(), Some(RUN_TIP));
}

// A long URL and a long name leave the status column where a short one has it.
#[gpui_kit::test]
fn a_long_url_keeps_the_details_in_their_column(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = seeded(cx, &col);
    with_methods_and(cx, &s, |entries| {
        entries[2].target = format!("http://127.0.0.1:9/{}", "segment/".repeat(40));
        entries[3].label = "A request with a rather long name".repeat(3);
    });
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        let lefts: Vec<_> = (0..4usize)
            .map(|r| w.find(("history-detail", r)).bounds().left())
            .collect();
        assert!(lefts.iter().all(|l| *l == lefts[0]), "{lefts:?}");
    })
    .unwrap();
}

// A runner send is marked with a word that names who sent it, not one that reads as a button.
#[gpui_kit::test]
fn the_runner_tag_names_the_runner(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = seeded(cx, &col);
    with_methods(cx, &s);
    assert_eq!(
        label_of(cx, &s, ("history-tag", 2)).as_deref(),
        Some("Runner")
    );
}

// A runner send made without a certificate check keeps its Runner tag and gains the mark,
// which only that row shows.
#[gpui_kit::test]
fn an_unverified_send_is_marked_beside_its_tag(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = seeded(cx, &col);
    let store = cx.update(|cx| cx.global::<ResponseStore>().clone());
    let mut recent = store.recent(std::slice::from_ref(&s.root), 100);
    for r in recent.iter_mut().filter(|r| r.item.as_str() == "a.yml") {
        r.send.tls_unverified = true;
    }
    let entries = s.ws.read_with(cx, |w, cx| history_entries(&recent, w, cx));
    let marks: Vec<_> = (entries.iter())
        .map(|e| (e.path.as_str().to_owned(), e.tag, e.unverified))
        .collect();
    assert!(
        marks.contains(&("a.yml".into(), Some(RUN_TAG), true)),
        "{marks:?}"
    );
    assert_eq!(marks.iter().filter(|m| m.2).count(), 1, "{marks:?}");
    with_methods_and(cx, &s, |entries| {
        for e in entries.iter_mut() {
            e.unverified = e.path.as_str() == "a.yml";
        }
    });
    assert_eq!(
        label_of(cx, &s, ("history-unverified", 2)),
        Some("Certificate not verified".to_owned())
    );
    assert_eq!(label_of(cx, &s, ("history-unverified", 3)), None);
}
