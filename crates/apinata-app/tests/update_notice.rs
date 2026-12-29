//! The update notice, the manual check and the preferences controls.

use crate::support;

use apinata_app::app::AppState;
use apinata_app::style::{SPACE_1, SPACE_2, at_zoom};
use apinata_app::updates::{
    CheckForUpdates, CheckResult, Checker, NotesLine, Offer, Report, Stager, Updates,
};
use apinata_core::update::{
    GroupKind, NotesGroup, NotesIssue, NotesItem, NotesRelease, UpdateNotes,
};
use gpui_kit::component::WindowExt;
use gpui_kit::{AppContext as _, Entity, Role, Task, TestAppContext, VisualTestContext, px, size};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use support::*;

const PAGE: &str = "https://example.com/download";

fn updates(cx: &mut TestAppContext) -> Entity<Updates> {
    cx.update(|cx| cx.global::<AppState>().updates.clone())
}

fn use_fake(cx: &mut TestAppContext, result: Result<CheckResult, String>) -> Arc<AtomicUsize> {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let checker: Checker = Arc::new(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
        Task::ready(result.clone())
    });
    updates(cx).update(cx, |u, cx| u.set_checker(Some(checker), cx));
    calls
}

fn available(notes: Option<&str>) -> Result<CheckResult, String> {
    Ok(CheckResult::Available(Offer {
        version: "9.0.0".into(),
        notes: notes.map(Into::into),
        release_notes: None,
        notes_error: None,
        download_page: PAGE.into(),
    }))
}

// Scrolls the control into view first: the Network rows push later sections below the fold.
fn click(cx: &mut TestAppContext, s: &Started, id: &'static str) {
    prefs_click(cx, s, id);
    cx.run_until_parked();
}

fn notification_count(cx: &mut TestAppContext, s: &Started) -> usize {
    cx.update_window(s.win, |_, w, cx| w.notifications(cx).len())
        .unwrap()
}

// The collection directory is returned so it outlives the window.
fn offered(cx: &mut TestAppContext, notes: Option<&str>) -> (tempfile::TempDir, Started) {
    let col = two_requests();
    let s = started(cx, &col);
    use_fake(cx, available(notes));
    assert!(!present(cx, s.win, "update-notice"));
    updates(cx).update(cx, |u, cx| u.check_now(cx));
    cx.run_until_parked();
    (col, s)
}

#[gpui_kit::test]
fn an_available_update_shows_a_non_modal_notice(cx: &mut TestAppContext) {
    let (_col, s) = offered(cx, Some("Fixed things."));
    assert!(present(cx, s.win, "update-notice"));
    assert!(
        !cx.update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
            .unwrap()
    );
    assert!(!present(cx, s.win, "update-notes-text"));
    click(cx, &s, "update-notes");
    assert!(present(cx, s.win, "update-notes-text"));
    click(cx, &s, "update-download");
    assert_eq!(cx.opened_url().as_deref(), Some(PAGE));
}

#[gpui_kit::test]
fn notes_are_offered_only_when_present(cx: &mut TestAppContext) {
    let (_col, s) = offered(cx, None);
    assert!(present(cx, s.win, "update-notice"));
    assert!(!present(cx, s.win, "update-notes"));
}

#[gpui_kit::test]
fn later_hides_the_notice_without_skipping(cx: &mut TestAppContext) {
    let (_col, s) = offered(cx, Some("n"));
    click(cx, &s, "update-later");
    assert!(!present(cx, s.win, "update-notice"));
    let skipped =
        updates(cx).read_with(cx, |u, cx| u.state().read(cx).get().skipped_version.clone());
    assert_eq!(skipped, None);
}

#[gpui_kit::test]
fn skip_hides_the_notice_and_records_the_version(cx: &mut TestAppContext) {
    let (_col, s) = offered(cx, Some("n"));
    click(cx, &s, "update-skip");
    assert!(!present(cx, s.win, "update-notice"));
    let skipped =
        updates(cx).read_with(cx, |u, cx| u.state().read(cx).get().skipped_version.clone());
    assert_eq!(skipped.as_deref(), Some("9.0.0"));
}

#[gpui_kit::test]
fn the_action_checks_and_reports_in_a_notification(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let calls = use_fake(cx, Ok(CheckResult::UpToDate));
    let before = notification_count(cx, &s);
    cx.dispatch_action(s.win, CheckForUpdates);
    cx.run_until_parked();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(notification_count(cx, &s), before + 1);
    assert_eq!(
        updates(cx).read_with(cx, |u, _| u.last_report().cloned()),
        Some(Report::UpToDate)
    );
}

#[gpui_kit::test]
fn an_unconfigured_build_says_so(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    updates(cx).update(cx, |u, cx| u.set_checker(None, cx));
    let before = notification_count(cx, &s);
    cx.dispatch_action(s.win, CheckForUpdates);
    cx.run_until_parked();
    assert_eq!(notification_count(cx, &s), before + 1);
    assert_eq!(
        updates(cx).read_with(cx, |u, _| u.last_report().cloned()),
        Some(Report::Disabled)
    );
    cx.update_window(s.win, |_, w, cx| apinata_app::preferences::open(w, cx))
        .unwrap();
    frame(cx, s.win);
    prefs_show(cx, &s, "updates-disabled");
    assert!(present(cx, s.win, "updates-disabled"));
}

#[gpui_kit::test]
fn preferences_toggle_the_setting_and_check_now(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let calls = use_fake(cx, Ok(CheckResult::UpToDate));
    cx.update_window(s.win, |_, w, cx| apinata_app::preferences::open(w, cx))
        .unwrap();
    frame(cx, s.win);
    prefs_show(cx, &s, "check-updates");
    assert!(!present(cx, s.win, "updates-disabled"));
    click(cx, &s, "check-updates");
    let on = cx.update(|cx| {
        cx.global::<AppState>()
            .settings
            .read(cx)
            .get()
            .check_for_updates
    });
    assert!(!on);
    click(cx, &s, "check-updates-now");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[gpui_kit::test]
fn check_now_is_absent_when_checks_are_not_configured(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    updates(cx).update(cx, |u, cx| u.set_checker(None, cx));
    cx.run_until_parked();
    cx.update_window(s.win, |_, w, cx| apinata_app::preferences::open(w, cx))
        .unwrap();
    frame(cx, s.win);
    prefs_show(cx, &s, "updates-disabled");
    assert!(present(cx, s.win, "updates-disabled"));
    assert!(!present(cx, s.win, "check-updates-now"), "nothing to press");
}

#[gpui_kit::test]
fn check_now_reports_inside_preferences(cx: &mut TestAppContext) {
    use apinata_app::updates::report_text;
    let col = two_requests();
    let s = started(cx, &col);
    use_fake(cx, Ok(CheckResult::UpToDate));
    let prefs = cx
        .update_window(s.win, |_, w, cx| apinata_app::preferences::open(w, cx))
        .unwrap()
        .expect("Preferences");
    frame(cx, s.win);
    click(cx, &s, "check-updates-now");
    let status = prefs
        .read_with(cx, |p, _| p.status())
        .map(|t| t.to_string());
    assert_eq!(status, Some(report_text(&Report::UpToDate)));
    assert!(report_text(&Report::UpToDate).ends_with("is up to date."));
    assert!(present(cx, s.win, "prefs-status"));
}

fn label(cx: &mut TestAppContext, s: &Started, id: &'static str) -> Option<String> {
    use gpui_kit::test::TestWindowExt as _;
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

fn offer_notes(release_notes: Option<UpdateNotes>, notes_error: Option<&str>) -> Offer {
    Offer {
        version: "9.0.0".into(),
        notes: Some("One line.".into()),
        release_notes,
        notes_error: notes_error.map(Into::into),
        download_page: PAGE.into(),
    }
}

fn shown_notes(cx: &mut TestAppContext, offer: Offer) -> (tempfile::TempDir, Started) {
    let col = two_requests();
    let s = started(cx, &col);
    use_fake(cx, Ok(CheckResult::Available(offer)));
    updates(cx).update(cx, |u, cx| u.check_now(cx));
    cx.run_until_parked();
    click(cx, &s, "update-notes");
    (col, s)
}

fn two_releases(older_not_listed: bool) -> UpdateNotes {
    let fixes = |text: &str| NotesGroup::new(GroupKind::Fixes, "Fixes", vec![NotesItem::new(text)]);
    UpdateNotes::new(
        vec![
            NotesRelease::new(
                "9.0.0",
                Some("8.0.0".into()),
                Some("2026-12-01".into()),
                vec![NotesGroup::new(
                    GroupKind::Features,
                    "New features",
                    vec![NotesItem::new("Search history").with_pr(12)],
                )],
            )
            .with_intro("A bigger release."),
            NotesRelease::new(
                "8.0.0",
                Some("7.0.0".into()),
                None,
                vec![fixes("Fixed a crash")],
            ),
        ],
        older_not_listed,
    )
}

#[gpui_kit::test]
fn view_notes_lists_every_newer_release_newest_first(cx: &mut TestAppContext) {
    let (_col, s) = shown_notes(cx, offer_notes(Some(two_releases(false)), None));
    assert_eq!(
        label(cx, &s, "update-notes-text").as_deref(),
        Some(
            "9.0.0 (2026-12-01)\nA bigger release.\nNew features\n- Search history (#12)\n\
             8.0.0\nFixes\n- Fixed a crash"
        )
    );
    assert!(!present(cx, s.win, "update-older-notes"));
    assert!(
        present(cx, s.win, "update-download"),
        "the notice keeps its buttons"
    );
}

#[gpui_kit::test]
fn notes_that_stop_short_point_at_the_download_page(cx: &mut TestAppContext) {
    let (_col, s) = shown_notes(cx, offer_notes(Some(two_releases(true)), None));
    assert!(present(cx, s.win, "update-older-notes"));
    click(cx, &s, "update-older-notes");
    assert_eq!(cx.opened_url().as_deref(), Some(PAGE));
}

#[gpui_kit::test]
fn notes_that_failed_to_load_say_so(cx: &mut TestAppContext) {
    let (_col, s) = shown_notes(cx, offer_notes(None, Some("the notes answered HTTP 404")));
    assert_eq!(
        label(cx, &s, "update-notes-text").as_deref(),
        Some("Release notes couldn't be loaded.\nOne line.")
    );
    assert!(!present(cx, s.win, "update-older-notes"));
}

fn fixes_release(items: Vec<NotesItem>, older_not_listed: bool) -> UpdateNotes {
    let fixes = NotesGroup::new(GroupKind::Fixes, "Fixes", items);
    let release = NotesRelease::new("9.0.0", Some("8.0.0".into()), None, vec![fixes]);
    UpdateNotes::new(vec![release], older_not_listed)
}

fn two_fixes() -> NotesItem {
    NotesItem::new("Two fixes").with_pr(12).with_issues(vec![
        NotesIssue::new("Search hangs", 7),
        NotesIssue::new("Search <b>misses</b> a row", 9),
    ])
}

#[test]
fn the_issues_a_change_closed_follow_it() {
    let offer = offer_notes(Some(fixes_release(vec![two_fixes()], false)), None);
    assert_eq!(
        offer.notes_lines(),
        [
            NotesLine::Heading("9.0.0".into()),
            NotesLine::Group("Fixes".into()),
            NotesLine::Item("- Two fixes (#12)".into()),
            NotesLine::Issue("Search hangs (#7)".into()),
            NotesLine::Issue("Search <b>misses</b> a row (#9)".into()),
        ]
    );
}

#[gpui_kit::test]
fn a_screen_reader_hears_which_lines_are_issues(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    let offer = offer_notes(Some(fixes_release(vec![two_fixes()], false)), None);
    let (_col, s) = shown_notes(cx, offer);
    let want = "9.0.0\nFixes\n- Two fixes (#12)\nIssue: Search hangs (#7)\nIssue: Search <b>misses</b> a row (#9)";
    assert_eq!(label(cx, &s, "update-notes-text").as_deref(), Some(want));
    let (role, value) = cx
        .update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            let text = w.find("update-notes-text");
            (text.role(), text.value().map(str::to_owned))
        })
        .unwrap();
    assert_eq!(role, Some(Role::Label), "without a role nothing is read");
    assert_eq!(value.as_deref(), Some(want));
    assert!(!present(cx, s.win, "update-notes-bar"), "a short list fits");
}

#[gpui_kit::test]
fn a_long_list_scrolls_and_leaves_the_window_usable(cx: &mut TestAppContext) {
    let offer = offer_notes(Some(fixes_release(vec![two_fixes(); 100], true)), None);
    let (_col, s) = shown_notes(cx, offer);
    VisualTestContext::from_window(s.win, cx).simulate_resize(size(px(1000.), px(700.)));
    frame(cx, s.win);
    frame(cx, s.win);
    let text = bounds_of(cx, s.win, "update-notes-text");
    assert!(text.size.height <= px(350.), "{text:?}");
    assert!(text.size.height >= px(100.), "{text:?}");
    assert!(present(cx, s.win, "update-notes-bar"));
    // The link to older notes sits under the list, not at the end of the scroll.
    let older = bounds_of(cx, s.win, "update-older-notes");
    assert!(
        older.top() >= text.bottom() && older.bottom() <= px(700.),
        "{older:?}"
    );
    let tabs = bounds_of(cx, s.win, "tab-area");
    assert!(tabs.size.height >= px(100.), "{tabs:?}");
}

// A window that draws its own frame counts the shadow around it in its size; Linux only.
#[cfg(target_os = "linux")]
#[gpui_kit::test]
fn long_notes_take_half_of_the_window_inside_its_shadow(cx: &mut TestAppContext) {
    use gpui_kit::component::window_paddings;
    let offer = offer_notes(Some(fixes_release(vec![two_fixes(); 100], false)), None);
    let (_col, s) = shown_notes(cx, offer);
    let tiling = gpui_kit::Tiling::default();
    cx.simulate_window_decorations_change(s.win, gpui_kit::Decorations::Client { tiling });
    VisualTestContext::from_window(s.win, cx).simulate_resize(size(px(1000.), px(700.)));
    frame(cx, s.win);
    frame(cx, s.win);
    let shadow = cx
        .update_window(s.win, |_, w, _| window_paddings(w))
        .unwrap();
    assert!(shadow.top > px(0.) && shadow.bottom > px(0.), "{shadow:?}");
    let visible = px(700.) - shadow.top - shadow.bottom;
    let text = bounds_of(cx, s.win, "update-notes-text");
    assert!(text.size.height <= visible / 2., "{text:?} in {visible:?}");
}

// Whether 60 steps of Tab ever land on the notes, which stops at them.
fn tab_finds_notes(cx: &mut TestAppContext, s: &Started) -> bool {
    use gpui_kit::test::TestWindowExt as _;
    (0..60).any(|_| {
        cx.update_window(s.win, |_, w, cx| w.press("tab", cx))
            .unwrap();
        cx.run_until_parked();
        holds_focus(cx, s.win, "update-notes-text")
    })
}

#[gpui_kit::test]
fn long_notes_scroll_by_keyboard(cx: &mut TestAppContext) {
    let offer = offer_notes(Some(fixes_release(vec![two_fixes(); 100], false)), None);
    let (_col, s) = shown_notes(cx, offer);
    frame(cx, s.win);
    assert!(tab_finds_notes(cx, &s));
    let height = bounds_of(cx, s.win, "update-notes-text").size.height;
    let first = ("update-notes-line", 0usize);
    // The heading, the group and three lines for each of the 100 changes.
    let last = ("update-notes-line", 301usize);
    let top = bounds_of(cx, s.win, first).top();
    press_key(cx, s.win, "down");
    let line = top - bounds_of(cx, s.win, first).top();
    assert!(line > px(0.) && line < height / 2., "{line:?}");
    press_key(cx, s.win, "up");
    assert_eq!(bounds_of(cx, s.win, first).top(), top);
    press_key(cx, s.win, "pagedown");
    let page = top - bounds_of(cx, s.win, first).top();
    assert!(page > line && page < height, "{page:?} of {height:?}");
    press_key(cx, s.win, "pageup");
    assert_eq!(bounds_of(cx, s.win, first).top(), top);
    press_key(cx, s.win, "end");
    let text = bounds_of(cx, s.win, "update-notes-text");
    let end = bounds_of(cx, s.win, last);
    assert!(
        end.bottom() <= text.bottom() + px(1.),
        "{end:?} in {text:?}"
    );
    press_key(cx, s.win, "home");
    assert_eq!(bounds_of(cx, s.win, first).top(), top);
}

#[gpui_kit::test]
fn short_notes_are_no_tab_stop(cx: &mut TestAppContext) {
    let offer = offer_notes(Some(fixes_release(vec![two_fixes()], false)), None);
    let (_col, s) = shown_notes(cx, offer);
    assert!(!tab_finds_notes(cx, &s));
}

// Any press moves focus to an element that tracks it, Tab stop or not.
#[gpui_kit::test]
fn a_click_on_short_notes_leaves_the_keyboard_where_it_was(cx: &mut TestAppContext) {
    let offer = offer_notes(Some(fixes_release(vec![two_fixes()], false)), None);
    let (_col, s) = shown_notes(cx, offer);
    // The shell hands focus back only in an active window, as the app's is.
    cx.update_window(s.win, |_, w, _| w.activate_window())
        .unwrap();
    open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    platform_click(cx, s.win, "url");
    assert!(holds_focus(cx, s.win, "url"));
    platform_click(cx, s.win, "update-notes-text");
    // The shell hands focus on after the frame that gave it the focus.
    frame(cx, s.win);
    frame(cx, s.win);
    assert!(holds_focus(cx, s.win, "url"));
}

#[gpui_kit::test]
fn a_click_on_long_notes_gives_them_the_keys(cx: &mut TestAppContext) {
    let offer = offer_notes(Some(fixes_release(vec![two_fixes(); 100], false)), None);
    let (_col, s) = shown_notes(cx, offer);
    frame(cx, s.win);
    platform_click(cx, s.win, "update-notes-text");
    assert!(holds_focus(cx, s.win, "update-notes-text"));
    let first = ("update-notes-line", 0usize);
    let top = bounds_of(cx, s.win, first).top();
    press_key(cx, s.win, "down");
    assert!(bounds_of(cx, s.win, first).top() < top);
}

#[gpui_kit::test]
fn a_modified_key_does_not_scroll_the_notes(cx: &mut TestAppContext) {
    let offer = offer_notes(Some(fixes_release(vec![two_fixes(); 100], false)), None);
    let (_col, s) = shown_notes(cx, offer);
    frame(cx, s.win);
    assert!(tab_finds_notes(cx, &s));
    press_key(cx, s.win, "pagedown");
    let first = ("update-notes-line", 0usize);
    let top = bounds_of(cx, s.win, first).top();
    for key in [
        "ctrl-down",
        "shift-down",
        "ctrl-home",
        "shift-home",
        "ctrl-end",
        "shift-end",
    ] {
        press_key(cx, s.win, key);
        assert_eq!(bounds_of(cx, s.win, first).top(), top, "{key}");
    }
}

#[gpui_kit::test]
fn the_notes_of_another_version_start_at_the_top(cx: &mut TestAppContext) {
    let mut offer = offer_notes(Some(fixes_release(vec![two_fixes(); 100], false)), None);
    let (_col, s) = shown_notes(cx, offer.clone());
    frame(cx, s.win);
    let first = ("update-notes-line", 0usize);
    let top = bounds_of(cx, s.win, first).top();
    assert!(tab_finds_notes(cx, &s));
    press_key(cx, s.win, "end");
    assert!(bounds_of(cx, s.win, first).top() < top);
    offer.version = "9.1.0".into();
    use_fake(cx, Ok(CheckResult::Available(offer)));
    updates(cx).update(cx, |u, cx| u.check_now(cx));
    cx.run_until_parked();
    click(cx, &s, "update-notes");
    assert_eq!(bounds_of(cx, s.win, first).top(), top);
}

const BUTTONS: [&str; 5] = [
    "update-notes",
    "update-download",
    "update-later",
    "update-skip",
    "update-install",
];

// The sizes the notice has to fit in: the last is the smallest window at the largest zoom.
const SIZES: [(f32, f32, f32); 4] = [
    (1000., 700., 1.),
    (730., 700., 1.),
    (640., 700., 1.),
    (640., 480., 2.),
];

fn fit(cx: &mut TestAppContext, s: &Started, (width, height, zoom): (f32, f32, f32)) {
    set_prefs(cx, |p| p.zoom = zoom);
    VisualTestContext::from_window(s.win, cx).simulate_resize(size(px(width), px(height)));
    // The scrolled boxes learn their size in one frame and show it in the next.
    for _ in 0..3 {
        frame(cx, s.win);
    }
}

// An offer whose download has just failed with `message`.
fn failed(
    cx: &mut TestAppContext,
    message: &str,
    release_notes: Option<UpdateNotes>,
) -> (tempfile::TempDir, Started) {
    let col = two_requests();
    let s = started(cx, &col);
    let offer = offer_notes(release_notes, None);
    use_fake(cx, Ok(CheckResult::Available(offer)));
    let message = message.to_owned();
    let stager: Stager = Arc::new(move |_, _| Task::ready(Err(message.clone())));
    updates(cx).update(cx, |u, cx| {
        u.set_stager(Some(stager), cx);
        u.check_now(cx);
    });
    cx.run_until_parked();
    click(cx, &s, "update-install");
    (col, s)
}

const REFUSED: &str = "the download server answered HTTP 503 and asked to try again later";

#[gpui_kit::test]
fn every_button_and_the_reason_fit_in_a_narrow_window(cx: &mut TestAppContext) {
    let (_col, s) = failed(cx, REFUSED, None);
    for at in SIZES {
        fit(cx, &s, at);
        for id in BUTTONS.into_iter().chain(["update-install-error"]) {
            let b = bounds_of(cx, s.win, id);
            assert!(
                b.left() >= px(0.) && b.right() <= px(at.0) && b.bottom() <= px(at.1),
                "{at:?}: {id} {b:?}"
            );
        }
        let error = bounds_of(cx, s.win, "update-install-error");
        for id in BUTTONS {
            let b = bounds_of(cx, s.win, id);
            assert!(b.bottom() <= error.top(), "{at:?}: {id} {b:?} {error:?}");
        }
        let notice = bounds_of(cx, s.win, "update-notice");
        assert!(error.bottom() <= notice.bottom(), "{at:?}: {error:?}");
        let tabs = bounds_of(cx, s.win, "tab-area");
        assert!(notice.bottom() <= tabs.top() + px(0.5), "{at:?}: {tabs:?}");
    }
}

#[gpui_kit::test]
fn the_notice_has_room_around_it_and_one_middle_line(cx: &mut TestAppContext) {
    let (_col, s) = failed(cx, REFUSED, None);
    for at in SIZES {
        fit(cx, &s, at);
        let notice = bounds_of(cx, s.win, "update-notice");
        let text = bounds_of(cx, s.win, "update-notice-text");
        let inset = text.left() - notice.left();
        assert!(inset >= at_zoom(SPACE_2, at.2), "{at:?}: {inset:?}");
        for id in BUTTONS {
            let b = bounds_of(cx, s.win, id);
            let room = b.top() - notice.top();
            assert!(room >= at_zoom(SPACE_1, at.2), "{at:?}: {id} {room:?}");
        }
        // In the widest window the text and all the buttons share one row.
        if at.0 == 1000. {
            for id in BUTTONS {
                let off = bounds_of(cx, s.win, id).center().y - text.center().y;
                assert!(off.abs() <= px(1.), "{at:?}: {id} is {off:?} off");
            }
        }
    }
}

// The names of the nodes a screen reader is given for the reason, with their roles.
fn spoken_reasons(cx: &mut TestAppContext, s: &Started) -> Vec<(String, String)> {
    VisualTestContext::from_window(s.win, cx).simulate_accessibility_activation();
    frame(cx, s.win);
    let tree = crate::toast_announce::tree(cx, s.win);
    let nodes = tree["nodes"].as_object().expect("nodes by key").values();
    nodes
        .filter_map(|n| {
            let aria = &n["aria"];
            let label = aria["label"].as_str()?;
            let role = aria["role"].as_str().unwrap_or_default();
            (label.starts_with("Update failed")).then(|| (role.to_lowercase(), label.to_owned()))
        })
        .collect()
}

#[gpui_kit::test]
fn a_screen_reader_hears_the_whole_reason_once(cx: &mut TestAppContext) {
    let (_col, s) = failed(cx, REFUSED, None);
    let whole = format!("Update failed: {REFUSED}");
    assert_eq!(spoken_reasons(cx, &s), [("status".to_owned(), whole)]);
}

#[gpui_kit::test]
fn a_hidden_character_in_the_reason_is_marked(cx: &mut TestAppContext) {
    let (_col, s) = failed(cx, "no\u{202e}pe", None);
    let spoken = spoken_reasons(cx, &s);
    assert_eq!(spoken.len(), 1, "{spoken:?}");
    assert!(!spoken[0].1.contains('\u{202e}'), "{spoken:?}");
}

#[gpui_kit::test]
fn a_long_reason_scrolls_to_its_end_by_keyboard(cx: &mut TestAppContext) {
    let (_col, s) = failed(cx, &"no answer from it ".repeat(34), None);
    fit(cx, &s, (640., 480., 2.));
    let reached = (0..60).any(|_| {
        press_key(cx, s.win, "tab");
        holds_focus(cx, s.win, "update-install-error")
    });
    assert!(reached, "Tab stops at a reason that doesn't fit");
    let viewport = bounds_of(cx, s.win, "update-install-error");
    assert!(viewport.size.height <= px(480. / 6. + 1.), "{viewport:?}");
    let text = bounds_of(cx, s.win, "update-install-error-text");
    assert!(text.bottom() > viewport.bottom(), "{text:?} {viewport:?}");
    press_key(cx, s.win, "end");
    let text = bounds_of(cx, s.win, "update-install-error-text");
    assert!(
        text.bottom() <= viewport.bottom() + px(1.),
        "{text:?} {viewport:?}"
    );
}

#[gpui_kit::test]
fn a_short_reason_is_no_tab_stop(cx: &mut TestAppContext) {
    let (_col, s) = failed(cx, REFUSED, None);
    fit(cx, &s, SIZES[0]);
    let reached = (0..60).any(|_| {
        press_key(cx, s.win, "tab");
        holds_focus(cx, s.win, "update-install-error")
    });
    assert!(!reached);
}

// The longest reason in the smallest window at the largest zoom still leaves the app usable.
#[gpui_kit::test]
fn the_notice_leaves_room_for_the_app(cx: &mut TestAppContext) {
    let (_col, s) = failed(cx, &"no answer from it ".repeat(34), None);
    fit(cx, &s, (640., 480., 2.));
    // The tab area has a least height of its own, so it can reach below what the window shows.
    let tabs = bounds_of(cx, s.win, "tab-area");
    let status = bounds_of(cx, s.win, "status-bar");
    let shown = tabs.bottom().min(status.top()).min(px(480.)) - tabs.top();
    println!("shown at 640x480 and 200 %: {shown:?} of {tabs:?} above {status:?}");
    assert!(shown >= px(100.), "{tabs:?} above {status:?}");
}

#[gpui_kit::test]
fn long_notes_share_the_notice_with_a_reason(cx: &mut TestAppContext) {
    let notes = fixes_release(vec![two_fixes(); 100], true);
    let (_col, s) = failed(cx, REFUSED, Some(notes));
    click(cx, &s, "update-notes");
    for at in SIZES {
        fit(cx, &s, at);
        let notice = bounds_of(cx, s.win, "update-notice");
        let text = bounds_of(cx, s.win, "update-notes-text");
        let line = bounds_of(cx, s.win, ("update-notes-line", 1usize));
        println!("{at:?}: notice {notice:?} notes {text:?} line {line:?}");
        assert!(
            text.size.height >= line.size.height * 2. - px(1.),
            "{at:?}: {text:?}"
        );
        let error = bounds_of(cx, s.win, "update-install-error");
        assert!(error.bottom() <= text.top(), "{at:?}: {error:?} {text:?}");
        let older = bounds_of(cx, s.win, "update-older-notes");
        assert!(
            older.top() >= text.bottom() && older.bottom() <= notice.bottom(),
            "{at:?}: {older:?} {notice:?}"
        );
        let tabs = bounds_of(cx, s.win, "tab-area");
        assert!(notice.bottom() <= tabs.top() + px(0.5), "{at:?}: {tabs:?}");
    }
}
