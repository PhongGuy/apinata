//! The log behind the recent notices list: every toast is recorded once, its actions are shared
//! with the toast, and what an undo holds is dropped as soon as it can no longer run.

use crate::git_support::{Sandbox, write};
use crate::h;
use crate::support::fake_trash::FakeTrash;
use crate::support::*;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use apinata_app::notice_log::{
    self, ACTION_CAP, ActionState, CUT_MARK, NoticeAction, NoticeRecord, RECORD_CAP, Rearm,
    TEXT_CAP, TOTAL_TEXT_CAP,
};
use apinata_app::sidebar::menu::MenuEntry;
use apinata_app::sidebar::model::NodeKind;
use apinata_app::ui::{self, Notice, PushToast as _, ToastKind};
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, App, AppContext as _, TestAppContext, Window};

use ActionState::{Gone, Ready, Used};

const HTTP: &str = "info:\n  name: a\n  type: http\n  seq: 1\n\nhttp:\n  method: POST\n  url: http://x.test/graphql\n  body:\n    type: json\n    data: '{\"query\": \"{ me }\"}'\n";

fn app(cx: &mut TestAppContext) -> (Started, tempfile::TempDir) {
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", HTTP)]);
    (started(cx, &col), col)
}

fn in_window(cx: &mut TestAppContext, win: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App)) {
    cx.update_window(win, |_, w, cx| f(w, cx)).unwrap();
    frame(cx, win);
}

fn push(cx: &mut TestAppContext, s: &Started, notice: Notice) {
    in_window(cx, s.win, |w, cx| w.push_toast(notice, cx));
}

// Reads every record, newest first, as the list will.
fn read<T>(cx: &mut TestAppContext, f: impl Fn(&NoticeRecord, &App) -> T) -> Vec<T> {
    cx.update(|cx| {
        let log = notice_log::log(cx);
        log.read(cx).records().map(|r| f(r, cx)).collect()
    })
}

fn texts(cx: &mut TestAppContext) -> Vec<String> {
    read(cx, |r, _| r.text.to_string())
}

// The newest record offering the action `id`, and what that action can do.
fn offered(cx: &mut TestAppContext, id: &str) -> (u64, ActionState) {
    let all = read(cx, |r, cx| {
        (r.actions.iter().find(|a| a.id() == id)).map(|a| (r.id, a.state(cx)))
    });
    all.into_iter()
        .flatten()
        .next()
        .expect("a record offers it")
}

fn state(cx: &mut TestAppContext, id: &str) -> ActionState {
    offered(cx, id).1
}

fn run(cx: &mut TestAppContext, win: AnyWindowHandle, record: u64, id: &str) {
    in_window(cx, win, |w, cx| notice_log::run(record, id, w, cx));
}

fn run_newest(cx: &mut TestAppContext, win: AnyWindowHandle, id: &str) {
    let record = offered(cx, id).0;
    run(cx, win, record, id);
}

fn click(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) {
    in_window(cx, win, |w, cx| w.click(id, cx));
}

// Two clicks on one drawn button, before the toast they close is gone.
fn double_click(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) {
    in_window(cx, win, |w, cx| {
        w.click(id, cx);
        w.click(id, cx);
    });
}

fn settle(cx: &mut TestAppContext, win: AnyWindowHandle) {
    cx.executor().advance_clock(Duration::from_secs(1));
    frame(cx, win);
}

fn toasts(cx: &mut TestAppContext, win: AnyWindowHandle) -> usize {
    cx.update_window(win, |_, w, cx| w.notifications(cx).len())
        .unwrap()
}

fn clear(cx: &mut TestAppContext) {
    cx.update(|cx| notice_log::log(cx).update(cx, |log, cx| log.clear(cx)));
}

// An action counting its runs, and the only strong hold outside it on what it carries.
fn counted() -> (NoticeAction, Rc<Cell<u32>>, Weak<()>) {
    let runs = Rc::new(Cell::new(0));
    let payload = Rc::new(());
    let (count, held) = (Rc::clone(&runs), Rc::downgrade(&payload));
    let action = NoticeAction::new("test-undo", "Undo", move |_, _, _| {
        let _ = &payload;
        count.set(count.get() + 1);
    });
    (action, runs, held)
}

fn close(cx: &mut TestAppContext, s: &Started) {
    s.ws.update(cx, |w, cx| w.close(&s.root, cx));
    frame(cx, s.win);
}

fn reopen(cx: &mut TestAppContext, s: &Started) {
    close(cx, s);
    s.ws.update(cx, |w, cx| w.open(s.root.clone(), cx));
    frame(cx, s.win);
}

fn owned(cx: &mut TestAppContext, s: &Started, action: NoticeAction) -> NoticeAction {
    let generation = s.ws.read_with(cx, |w, _| w.generation(&s.root));
    owned_by(cx, s, action, generation)
}

fn owned_by(
    cx: &mut TestAppContext,
    s: &Started,
    action: NoticeAction,
    generation: Option<u64>,
) -> NoticeAction {
    cx.update(|cx| action.for_collection(&s.ws, &s.root, generation, cx))
}

#[gpui_kit::test]
fn every_kind_is_recorded_once_newest_first_as_shown(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    in_window(cx, s.win, |w, cx| {
        w.push_toast(ui::info_toast("Copied"), cx);
        w.push_toast(ui::warning_toast("Two skipped"), cx);
        w.push_toast(ui::error_toast("Renamed a\u{202E}b"), cx);
        w.push_toast(ui::kind_toast(ToastKind::Warning, "Part moved"), cx);
        w.push_toast(ui::kind_toast(ToastKind::Error, "None moved"), cx);
    });
    settle(cx, s.win);
    let found = read(cx, |r, _| (r.kind, r.text.to_string(), r.repeats));
    let marked = ui::display_safe("Renamed a\u{202E}b".to_owned());
    let expected: Vec<(Option<ToastKind>, String, u32)> = vec![
        (Some(ToastKind::Error), "None moved".into(), 1),
        (Some(ToastKind::Warning), "Part moved".into(), 1),
        (Some(ToastKind::Error), marked, 1),
        (Some(ToastKind::Warning), "Two skipped".into(), 1),
        (None, "Copied".into(), 1),
    ];
    assert_eq!(found, expected);
    let ids = read(cx, |r, _| r.id);
    assert!(ids.windows(2).all(|w| w[0] > w[1]), "{ids:?}");
}

#[gpui_kit::test]
fn the_oldest_notices_go_past_the_count_cap(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    in_window(cx, s.win, |w, cx| {
        for n in 0..RECORD_CAP + 3 {
            w.push_toast(ui::info_toast(format!("n{n}")), cx);
        }
    });
    let found = texts(cx);
    assert_eq!(found.len(), RECORD_CAP);
    assert_eq!(found[0], format!("n{}", RECORD_CAP + 2));
    assert_eq!(found[RECORD_CAP - 1], "n3");
}

#[gpui_kit::test]
fn a_long_text_is_cut_visibly_and_the_total_is_capped(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    in_window(cx, s.win, |w, cx| {
        w.push_toast(ui::info_toast("x".repeat(TEXT_CAP)), cx);
        // Two bytes a character, so the cut must look for a character's edge.
        w.push_toast(ui::info_toast("\u{e9}".repeat(TEXT_CAP)), cx);
    });
    let found = texts(cx);
    assert_eq!(found[1], "x".repeat(TEXT_CAP), "a text that fits is whole");
    assert!(found[0].ends_with(CUT_MARK) && found[0].len() <= TEXT_CAP);
    assert!(found[0].len() > TEXT_CAP - CUT_MARK.len() - 2);
    in_window(cx, s.win, |w, cx| {
        for n in 0..60 {
            let text = format!("{n}{}", "y".repeat(TEXT_CAP));
            w.push_toast(ui::info_toast(text), cx);
        }
    });
    let found = texts(cx);
    assert!(found.iter().map(String::len).sum::<usize>() <= TOTAL_TEXT_CAP);
    assert!(found.len() >= TOTAL_TEXT_CAP / TEXT_CAP, "{}", found.len());
    assert!(found[0].starts_with("59"), "the newest stays");
}

#[gpui_kit::test]
fn an_adjacent_repeat_is_counted_and_takes_the_new_time(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    push(cx, &s, ui::info_toast("Copied"));
    let first = read(cx, |r, _| (r.id, r.at))[0];
    std::thread::sleep(Duration::from_millis(5));
    push(cx, &s, ui::info_toast("Copied"));
    let again = read(cx, |r, _| (r.id, r.at, r.repeats));
    assert_eq!(again.len(), 1);
    assert_eq!((again[0].0, again[0].2), (first.0, 2));
    assert!(again[0].1 > first.1);
    push(cx, &s, ui::warning_toast("Copied"));
    push(cx, &s, ui::info_toast("Copied"));
    let counts = read(cx, |r, _| r.repeats);
    assert_eq!(counts, [1, 1, 2], "another kind, and one not adjacent");
}

#[gpui_kit::test]
fn a_repeat_with_an_action_or_a_cut_text_keeps_its_own_row(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    for _ in 0..2 {
        push(cx, &s, ui::info_toast("Deleted a").action(counted().0));
    }
    push(cx, &s, ui::info_toast("Deleted a"));
    assert_eq!(read(cx, |r, _| r.repeats), [1, 1, 1]);
    // Two texts that differ only past the cut are two notices.
    for end in ["1", "2"] {
        push(cx, &s, ui::info_toast("z".repeat(TEXT_CAP) + end));
    }
    assert_eq!(read(cx, |r, _| r.repeats), [1; 5]);
}

#[gpui_kit::test]
fn only_the_newest_notices_with_actions_keep_them(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let mut held = Vec::new();
    for n in 0..=ACTION_CAP {
        // One id, so each toast replaces the one before and only the log keeps its action.
        struct Same;
        let (action, _, payload) = counted();
        held.push(payload);
        push(
            cx,
            &s,
            ui::info_toast(format!("d{n}")).id::<Same>().action(action),
        );
        push(cx, &s, ui::info_toast(format!("plain{n}")));
    }
    settle(cx, s.win);
    let states = read(cx, |r, cx| r.actions.first().map(|a| a.state(cx)));
    let states: Vec<_> = states.into_iter().flatten().collect();
    assert_eq!(states[..ACTION_CAP], [Ready; ACTION_CAP]);
    assert_eq!(states[ACTION_CAP], Gone);
    assert!(held[0].upgrade().is_none(), "its payload is dropped");
    assert!(held[1..].iter().all(|p| p.upgrade().is_some()));
}

// `applies` reads the very entity that pushes, as the sidebar's does, so asking it during the
// push would panic.
#[gpui_kit::test]
fn a_push_from_inside_a_views_update_never_asks_whether_an_action_applies(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let asked = Rc::new(Cell::new(0));
    let sidebar = s.shell.read_with(cx, |v, _| v.sidebar().clone());
    let (count, seen) = (Rc::clone(&asked), sidebar.downgrade());
    let action = counted().0.applies_while(move |cx| {
        count.set(count.get() + 1);
        seen.upgrade().is_some_and(|s| {
            s.read(cx);
            true
        })
    });
    let (count, seen) = (Rc::clone(&asked), s.shell.downgrade());
    let other = counted().0.applies_while(move |cx| {
        count.set(count.get() + 1);
        seen.upgrade().is_some_and(|s| {
            s.read(cx);
            true
        })
    });
    in_window(cx, s.win, |w, cx| {
        sidebar.update(cx, |_, cx| {
            w.push_toast(ui::info_toast("From the sidebar").action(action), cx)
        });
        s.shell.update(cx, |_, cx| {
            w.push_toast(ui::info_toast("From the shell").action(other), cx)
        });
    });
    assert_eq!(asked.get(), 0);
    assert_eq!(state(cx, "test-undo"), Ready);
    assert_eq!(asked.get(), 2, "each is asked as its state is read");
}

#[gpui_kit::test]
fn an_action_runs_once_from_the_toast_or_the_log(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let (action, runs, payload) = counted();
    push(cx, &s, ui::info_toast("Deleted a").action(action));
    let (record, before) = offered(cx, "test-undo");
    assert_eq!(before, Ready);
    double_click(cx, s.win, "test-undo");
    run(cx, s.win, record, "test-undo");
    assert_eq!(runs.get(), 1);
    assert_eq!(state(cx, "test-undo"), Used);
    assert!(
        payload.upgrade().is_none(),
        "a used action drops its payload"
    );

    settle(cx, s.win);
    let (action, runs, _) = counted();
    push(cx, &s, ui::info_toast("Deleted b").action(action));
    let before = toasts(cx, s.win);
    in_window(cx, s.win, |w, cx| {
        let record = notice_log::log(cx).read(cx).records().next().unwrap().id;
        notice_log::run(record, "test-undo", w, cx);
        notice_log::run(record, "test-undo", w, cx);
        w.click("test-undo", cx);
    });
    assert_eq!(runs.get(), 1);
    settle(cx, s.win);
    assert_eq!(toasts(cx, s.win), before - 1, "running it closes its toast");
}

// The run is deferred, so it finds its action already used and no view being updated.
#[gpui_kit::test]
fn an_action_is_marked_used_before_it_runs(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let seen = Rc::new(Cell::new(None));
    let slot = Rc::clone(&seen);
    let shell = s.shell.clone();
    let action = NoticeAction::new("test-undo", "Undo", move |_, cx, _| {
        shell.update(cx, |_, _| ());
        let log = notice_log::log(cx);
        let now = (log.read(cx).records()).find_map(|r| r.actions.first().map(|a| a.state(cx)));
        slot.set(now);
    });
    push(cx, &s, ui::info_toast("Deleted a").action(action));
    let record = offered(cx, "test-undo").0;
    in_window(cx, s.win, |w, cx| {
        s.shell.update(cx, |_, cx| {
            notice_log::run(record, "test-undo", w, cx);
        })
    });
    assert_eq!(seen.get(), Some(Used));
}

#[gpui_kit::test]
fn a_reusable_action_stays_ready_and_an_unknown_one_does_nothing(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let (action, runs, _) = counted();
    push(cx, &s, ui::info_toast("Exported").action(action.reusable()));
    let record = offered(cx, "test-undo").0;
    click(cx, s.win, "test-undo");
    run(cx, s.win, record, "test-undo");
    run(cx, s.win, record, "other");
    run(cx, s.win, record + 100, "test-undo");
    assert_eq!(runs.get(), 2);
    assert_eq!(state(cx, "test-undo"), Ready);
}

#[gpui_kit::test]
fn an_action_that_no_longer_applies_does_not_run(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let (action, runs, payload) = counted();
    let holds = Rc::new(Cell::new(true));
    let still = Rc::clone(&holds);
    let action = action.applies_while(move |_| still.get());
    push(cx, &s, ui::info_toast("Deleted a").action(action));
    holds.set(false);
    assert_eq!(state(cx, "test-undo"), Gone);
    click(cx, s.win, "test-undo");
    assert_eq!((runs.get(), state(cx, "test-undo")), (0, Gone));
    assert!(payload.upgrade().is_none());
    settle(cx, s.win);
    assert!(
        !present(cx, s.win, "test-undo"),
        "the click still closes the toast"
    );
}

#[gpui_kit::test]
fn clear_empties_the_log_and_a_toast_still_showing_keeps_working(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let (action, runs, payload) = counted();
    push(cx, &s, ui::info_toast("Deleted a").action(action));
    let record = offered(cx, "test-undo").0;
    clear(cx);
    assert!(texts(cx).is_empty());
    run(cx, s.win, record, "test-undo");
    assert_eq!(runs.get(), 0, "the row is gone");
    click(cx, s.win, "test-undo");
    assert_eq!(runs.get(), 1);
    assert!(payload.upgrade().is_none());
}

#[gpui_kit::test]
fn clear_drops_what_an_action_whose_toast_is_gone_held(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let (action, _, payload) = counted();
    push(
        cx,
        &s,
        ui::info_toast("Converted").action(action).autohide(true),
    );
    for _ in 0..3 {
        cx.executor().advance_clock(Duration::from_secs(10));
        frame(cx, s.win);
    }
    assert!(!present(cx, s.win, "test-undo"));
    assert!(payload.upgrade().is_some(), "the log still offers it");
    clear(cx);
    assert!(payload.upgrade().is_none());
}

#[gpui_kit::test]
fn an_evicted_notice_drops_what_its_action_held(cx: &mut TestAppContext) {
    struct Same;
    let (s, _col) = app(cx);
    let (action, _, payload) = counted();
    push(
        cx,
        &s,
        ui::info_toast("Converted").id::<Same>().action(action),
    );
    push(cx, &s, ui::info_toast("Next").id::<Same>());
    settle(cx, s.win);
    assert!(payload.upgrade().is_some());
    in_window(cx, s.win, |w, cx| {
        for n in 0..RECORD_CAP {
            w.push_toast(ui::info_toast(format!("n{n}")), cx);
        }
    });
    assert!(payload.upgrade().is_none());
}

// Closes every toast, as its timer does.
fn toasts_go(cx: &mut TestAppContext, win: AnyWindowHandle) {
    in_window(cx, win, |w, cx| w.clear_notifications(cx));
    settle(cx, win);
    assert_eq!(toasts(cx, win), 0);
}

#[gpui_kit::test]
fn closing_a_collection_ends_its_actions_and_keeps_the_text(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let (first, _, cleared) = counted();
    let first = owned(cx, &s, first);
    push(cx, &s, ui::info_toast("Converted 1").action(first));
    clear(cx);
    let (second, runs, payload) = counted();
    let second = owned(cx, &s, second);
    push(cx, &s, ui::info_toast("Converted 2").action(second));
    let (other, _, kept) = counted();
    push(cx, &s, ui::info_toast("Elsewhere").action(other));
    close(cx, &s);
    let states = read(cx, |r, cx| (r.text.to_string(), r.actions[0].state(cx)));
    assert_eq!(
        states,
        [
            ("Elsewhere".to_owned(), Ready),
            ("Converted 2".to_owned(), Gone)
        ]
    );
    let record = read(cx, |r, _| r.id)[1];
    run(cx, s.win, record, "test-undo");
    assert!(payload.upgrade().is_some(), "its toast still offers it");
    toasts_go(cx, s.win);
    assert!(cleared.upgrade().is_none() && payload.upgrade().is_none());
    assert!(kept.upgrade().is_some(), "an action of no collection stays");
    s.ws.update(cx, |w, cx| w.open(s.root.clone(), cx));
    frame(cx, s.win);
    run(cx, s.win, record, "test-undo");
    assert_eq!(runs.get(), 0, "the reopened collection is another instance");
    assert_eq!(read(cx, |r, cx| r.actions[0].state(cx))[1], Gone);
}

#[gpui_kit::test]
fn a_toast_still_showing_works_after_its_collection_closed(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let (action, runs, payload) = counted();
    let action = owned(cx, &s, action);
    push(cx, &s, ui::info_toast("Discarded").action(action));
    close(cx, &s);
    run_newest(cx, s.win, "test-undo");
    assert_eq!(
        (runs.get(), toasts(cx, s.win)),
        (0, 1),
        "the record is done"
    );
    double_click(cx, s.win, "test-undo");
    assert_eq!((runs.get(), state(cx, "test-undo")), (1, Gone));
    settle(cx, s.win);
    assert_eq!(toasts(cx, s.win), 0);
    assert!(payload.upgrade().is_none());
}

// Work that outlasts its collection shows its notice late, whether that is open again or not.
#[gpui_kit::test]
fn a_notice_that_lands_after_its_collection_closed_is_not_kept(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let generation = s.ws.read_with(cx, |w, _| w.generation(&s.root));
    close(cx, &s);
    // The instance it was made for, or none when that was closed already.
    for of in [generation, None] {
        let (action, runs, payload) = counted();
        let action = owned_by(cx, &s, action, of);
        push(cx, &s, ui::info_toast("Discarded").action(action));
        assert_eq!(state(cx, "test-undo"), Gone);
        run_newest(cx, s.win, "test-undo");
        assert_eq!(runs.get(), 0);
        click(cx, s.win, "test-undo");
        assert_eq!(runs.get(), 1, "its toast works");
        settle(cx, s.win);
        assert!(payload.upgrade().is_none());
    }
    s.ws.update(cx, |w, cx| w.open(s.root.clone(), cx));
    frame(cx, s.win);
    for of in [generation, None] {
        let (action, runs, payload) = counted();
        let action = owned_by(cx, &s, action, of);
        push(cx, &s, ui::info_toast("Discarded").action(action));
        assert_eq!(state(cx, "test-undo"), Gone);
        click(cx, s.win, "test-undo");
        settle(cx, s.win);
        assert_eq!(runs.get(), 0, "the reopened collection is another instance");
        assert!(payload.upgrade().is_none());
    }
}

#[gpui_kit::test]
fn running_from_the_log_closes_a_toast_not_drawn_yet(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let (action, runs, _) = counted();
    in_window(cx, s.win, |w, cx| {
        w.push_toast(ui::info_toast("Discarded").action(action), cx);
        let record = notice_log::log(cx).read(cx).records().next().unwrap().id;
        notice_log::run(record, "test-undo", w, cx);
    });
    settle(cx, s.win);
    assert_eq!((runs.get(), toasts(cx, s.win)), (1, 0));
}

type KeptRearm = Rc<RefCell<Option<Rearm>>>;

// An action that keeps its way back in `rearm` until the test uses it.
fn failing() -> (NoticeAction, KeptRearm, Rc<Cell<u32>>) {
    let (rearm, runs) = (Rc::new(RefCell::new(None)), Rc::new(Cell::new(0)));
    let (slot, count) = (Rc::clone(&rearm), Rc::clone(&runs));
    let action = NoticeAction::new("test-undo", "Undo", move |_, _, rearm| {
        count.set(count.get() + 1);
        *slot.borrow_mut() = Some(rearm);
    });
    (action, rearm, runs)
}

fn again(cx: &mut TestAppContext, rearm: &RefCell<Option<Rearm>>) {
    let rearm = rearm.borrow_mut().take().expect("it ran");
    cx.update(|cx| rearm.again(cx));
}

#[gpui_kit::test]
fn a_failed_run_can_be_tried_again_unless_its_collection_closed(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let (action, rearm, runs) = failing();
    let action = owned(cx, &s, action);
    push(cx, &s, ui::info_toast("Discarded").action(action));
    click(cx, s.win, "test-undo");
    settle(cx, s.win);
    assert_eq!(state(cx, "test-undo"), Used, "while it runs");
    again(cx, &rearm);
    assert_eq!(state(cx, "test-undo"), Ready);
    run_newest(cx, s.win, "test-undo");
    assert_eq!((runs.get(), state(cx, "test-undo")), (2, Used));
    close(cx, &s);
    again(cx, &rearm);
    assert_eq!(state(cx, "test-undo"), Gone);
    run_newest(cx, s.win, "test-undo");
    assert_eq!(runs.get(), 2);
}

#[gpui_kit::test]
fn a_failed_run_whose_row_was_cleared_lets_go(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let (action, rearm, _) = failing();
    let payload = Rc::new(());
    let (inner, held) = (Rc::clone(&payload), Rc::downgrade(&payload));
    drop(payload);
    let action = action.applies_while(move |_| Rc::strong_count(&inner) > 0);
    push(cx, &s, ui::info_toast("Discarded").action(action));
    click(cx, s.win, "test-undo");
    settle(cx, s.win);
    clear(cx);
    again(cx, &rearm);
    assert!(held.upgrade().is_none());
}

// The sidebar's delete.

#[gpui_kit::test]
fn undo_works_from_the_log_after_the_delete_toast_closed(cx: &mut TestAppContext) {
    use crate::sidebar_trash::{expire_toasts, has, select_and_delete, shell_with_trash};
    let (h, bin) = shell_with_trash(cx);
    select_and_delete(cx, &h, "a.yml");
    expire_toasts(cx, &h);
    assert!(!has(cx, &h, "undo-delete") && !h.root.join("a.yml").exists());
    let record = offered(cx, "undo-delete");
    assert_eq!(record.1, Ready);
    in_window(cx, h.win, |w, cx| {
        notice_log::run(record.0, "undo-delete", w, cx);
        notice_log::run(record.0, "undo-delete", w, cx);
    });
    assert!(h.root.join("a.yml").exists());
    assert_eq!((bin.len(), state(cx, "undo-delete")), (0, Used));
    let restored = texts(cx);
    let hits = restored
        .iter()
        .filter(|t| t.starts_with("Restored"))
        .count();
    assert_eq!(hits, 1, "{restored:?}");
}

#[gpui_kit::test]
fn ctrl_z_and_a_reopen_end_the_undo_of_a_delete(cx: &mut TestAppContext) {
    use crate::sidebar_trash::{ctrl_z, select_and_delete, shell_with_trash};
    let (h, bin) = shell_with_trash(cx);
    select_and_delete(cx, &h, "a.yml");
    focus_tree(cx, &h);
    ctrl_z(cx, &h);
    assert_eq!((bin.len(), state(cx, "undo-delete")), (0, Gone));
    select_and_delete(cx, &h, "b.yml");
    assert_eq!(state(cx, "undo-delete"), Ready);
    h.ws.update(cx, |w, cx| w.close(&h.root, cx));
    cx.run_until_parked();
    h.ws.update(cx, |w, cx| w.open(h.root.clone(), cx));
    frame(cx, h.win);
    assert_eq!(state(cx, "undo-delete"), Gone);
    run_newest(cx, h.win, "undo-delete");
    assert_eq!(bin.len(), 1, "nothing came back");
}

// Converting a request.

fn convert(cx: &mut TestAppContext, s: &Started) {
    choose_menu(
        cx,
        s.win,
        "a.yml",
        NodeKind::Request,
        MenuEntry::ConvertToGraphql,
    );
    frame(cx, s.win);
}

fn file(s: &Started) -> String {
    std::fs::read_to_string(s.root.join("a.yml")).unwrap()
}

#[gpui_kit::test]
fn a_conversion_undone_from_the_log_can_be_retried_after_a_refusal(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    convert(cx, &s);
    let converted = file(&s);
    assert!(converted.contains("type: graphql"));
    let record = offered(cx, "undo-convert").0;
    // The collection sees another version of the file, so core refuses the undo.
    let edit = |text: &str, cx: &mut TestAppContext| {
        std::fs::write(s.root.join("a.yml"), text).unwrap();
        s.ws.update(cx, |w, cx| {
            w.send(&s.root, apinata_app::command::Command::ReloadAll, cx)
        });
        frame(cx, s.win);
    };
    edit(&converted.replace("x.test", "y.test"), cx);
    run(cx, s.win, record, "undo-convert");
    assert!(file(&s).contains("y.test"));
    assert_eq!(read(cx, |r, _| r.kind)[0], Some(ToastKind::Error));
    assert_eq!(state(cx, "undo-convert"), Ready);
    edit(&converted, cx);
    run(cx, s.win, record, "undo-convert");
    assert_eq!(file(&s), HTTP);
    assert_eq!(state(cx, "undo-convert"), Used);
}

#[gpui_kit::test]
fn a_reopened_collection_is_not_reached_by_an_old_conversions_undo(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    convert(cx, &s);
    let converted = file(&s);
    reopen(cx, &s);
    assert_eq!(state(cx, "undo-convert"), Gone);
    click(cx, s.win, "undo-convert");
    run_newest(cx, s.win, "undo-convert");
    assert_eq!(file(&s), converted);
}

// Presses the toast's `id` after the collection closed and checks that the record is done and
// nothing more was said.
fn press_after_close(cx: &mut TestAppContext, s: &Started, id: &'static str) {
    settle(cx, s.win);
    close(cx, s);
    assert_eq!(state(cx, id), Gone);
    let said = texts(cx);
    click(cx, s.win, id);
    settle(cx, s.win);
    assert_eq!((texts(cx), toasts(cx, s.win)), (said, 0));
    assert_eq!(state(cx, id), Gone);
}

#[gpui_kit::test]
fn a_closed_collections_conversion_stays(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    convert(cx, &s);
    let converted = file(&s);
    press_after_close(cx, &s, "undo-convert");
    assert_eq!(file(&s), converted);
}

#[gpui_kit::test]
fn a_closed_collections_delete_stays(cx: &mut TestAppContext) {
    use crate::sidebar_trash::{select_and_delete, shell_with_trash};
    let (h, bin) = shell_with_trash(cx);
    select_and_delete(cx, &h, "a.yml");
    settle(cx, h.win);
    h.ws.update(cx, |w, cx| w.close(&h.root, cx));
    frame(cx, h.win);
    assert_eq!(state(cx, "undo-delete"), Gone);
    click(cx, h.win, "undo-delete");
    settle(cx, h.win);
    assert_eq!((bin.len(), toasts(cx, h.win)), (1, 0));
    assert!(!h.root.join("a.yml").exists());
    assert_eq!(state(cx, "undo-delete"), Gone);
}

// Discarding a file's changes.

fn discarded(cx: &mut TestAppContext, sb: &Sandbox) -> (Started, tempfile::TempDir, Vec<u8>) {
    let col = h::changed(sb);
    let mine = std::fs::read(col.path().join("a.yml")).unwrap();
    let s = h::git_started(cx, sb, &col);
    s.ws.update(cx, |w, _| w.set_trash(Arc::new(FakeTrash::new())));
    h::open_on(cx, &s, col.path());
    let v = h::view(cx);
    let ix = v.read_with(cx, |v, _| {
        (v.files().iter()).position(|(p, _)| p == std::path::Path::new("a.yml"))
    });
    in_window(cx, s.win, |w, cx| {
        v.update(cx, |v, cx| v.discard(ix.unwrap(), w, cx))
    });
    answer_confirm(cx, "confirm-discard-file");
    h::idle(cx, &s);
    wait_for(cx, "the Undo", |cx| present(cx, s.win, "undo-delete"));
    (s, col, mine)
}

#[gpui_kit::test]
fn a_failed_discard_undo_can_be_tried_again(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (s, col, mine) = discarded(cx, &sb);
    let at = col.path().join("a.yml");
    let theirs = std::fs::read_to_string(&at).unwrap();
    write(col.path(), "a.yml", "busy: true\n");
    click(cx, s.win, "undo-delete");
    wait_for(cx, "the failure", |cx| {
        texts(cx)[0].starts_with("Undo failed")
    });
    assert_eq!(state(cx, "undo-delete"), Ready);
    write(col.path(), "a.yml", &theirs);
    run_newest(cx, s.win, "undo-delete");
    wait_for(cx, "the version back", |_| {
        std::fs::read(&at).ok().as_ref() == Some(&mine)
    });
    assert_eq!(state(cx, "undo-delete"), Used);
}

#[gpui_kit::test]
fn a_discard_is_undone_from_its_toast_after_the_collection_closed(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (s, col, mine) = discarded(cx, &sb);
    let at = col.path().join("a.yml");
    assert_ne!(std::fs::read(&at).unwrap(), mine);
    press_after_close(cx, &s, "undo-delete");
    wait_for(cx, "the version back", |_| {
        std::fs::read(&at).ok().as_ref() == Some(&mine)
    });
    assert_eq!(state(cx, "undo-delete"), Gone);
}

#[gpui_kit::test]
fn a_discards_undo_never_reaches_a_reopened_collection(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (s, col, mine) = discarded(cx, &sb);
    reopen(cx, &s);
    click(cx, s.win, "undo-delete");
    run_newest(cx, s.win, "undo-delete");
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(50));
        cx.run_until_parked();
    }
    assert_ne!(std::fs::read(col.path().join("a.yml")).unwrap(), mine);
    assert_eq!(state(cx, "undo-delete"), Gone);
}

// The reusable ones.

fn import_environments(cx: &mut TestAppContext, s: &Started, names: &[&str]) {
    let picker = s.shell.read_with(cx, |v, _| v.env_picker().clone());
    let files: Vec<PathBuf> = (names.iter())
        .map(|name| {
            let at = s.files.path().join(format!("{name}.json"));
            let text = format!(
                r#"{{"name":"{name}","values":[{{"key":"host","value":"x.test","enabled":true}}]}}"#
            );
            std::fs::write(&at, text).unwrap();
            at
        })
        .collect();
    in_window(cx, s.win, |w, cx| {
        picker.update(cx, |p, cx| {
            p.choose(apinata_app::env_picker::IMPORT_ENVIRONMENT, w, cx)
        })
    });
    cx.simulate_path_prompt_response(move |_| Some(files));
    frame(cx, s.win);
}

#[gpui_kit::test]
fn the_import_actions_apply_while_the_environment_and_the_collection_do(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    import_environments(cx, &s, &["dev"]);
    let ids = read(cx, |r, _| {
        r.actions.iter().map(|a| a.id()).collect::<Vec<_>>()
    });
    assert_eq!(ids[0], ["env-import-use", "env-import-open"]);
    settle(cx, s.win);
    run_newest(cx, s.win, "env-import-use");
    let chosen =
        s.ws.read_with(cx, |w, cx| w.selected_environment(&s.root, cx));
    assert_eq!(chosen.as_deref(), Some("dev"));
    assert_eq!(state(cx, "env-import-use"), Ready, "it can be chosen again");
    std::fs::remove_file(s.root.join("environments/dev.yml")).unwrap();
    s.ws.update(cx, |w, cx| {
        w.send(&s.root, apinata_app::command::Command::ReloadAll, cx)
    });
    frame(cx, s.win);
    assert_eq!(state(cx, "env-import-use"), Gone);
    assert_eq!(state(cx, "env-import-open"), Ready);
    run_newest(cx, s.win, "env-import-open");
    assert!(present(cx, s.win, "env-list"));
    reopen(cx, &s);
    assert_eq!(state(cx, "env-import-open"), Gone);
}

#[gpui_kit::test]
fn an_import_into_a_closed_collection_selects_and_opens_nothing(cx: &mut TestAppContext) {
    for id in ["env-import-use", "env-import-open"] {
        let (s, _col) = app(cx);
        // Two of them, since a reopened collection selects its only one by itself.
        import_environments(cx, &s, &["base"]);
        import_environments(cx, &s, &["dev"]);
        press_after_close(cx, &s, id);
        assert!(!present(cx, s.win, "env-list"));
        s.ws.update(cx, |w, cx| w.open(s.root.clone(), cx));
        frame(cx, s.win);
        let chosen =
            s.ws.read_with(cx, |w, cx| w.selected_environment(&s.root, cx));
        assert_eq!(chosen, None);
    }
}

#[gpui_kit::test]
fn an_exports_buttons_work_again_and_outlive_the_collection(cx: &mut TestAppContext) {
    use apinata_app::open_external::{self, FileOpener};
    let opened: Arc<std::sync::Mutex<Vec<PathBuf>>> = Arc::default();
    let seen = Arc::clone(&opened);
    let opener: FileOpener = Arc::new(move |p, _| seen.lock().unwrap().push(p.to_path_buf()));
    let out = tempfile::tempdir().unwrap();
    let base = out.path().to_path_buf();
    cx.update(|cx| open_external::install(opener, base, cx));
    let (s, _col) = app(cx);
    choose_menu(
        cx,
        s.win,
        "",
        NodeKind::Collection,
        MenuEntry::ExportPostman,
    );
    let file = out.path().join("c.postman_collection.json");
    cx.simulate_new_path_selection(move |_| Some(file));
    frame(cx, s.win);
    click(cx, s.win, "export-show-folder");
    settle(cx, s.win);
    close(cx, &s);
    run_newest(cx, s.win, "export-show-folder");
    assert_eq!(*opened.lock().unwrap(), vec![out.path().to_path_buf(); 2]);
    assert_eq!(state(cx, "export-show-folder"), Ready);
}

#[gpui_kit::test]
fn review_applies_while_the_collection_is_open(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let root = s.root.clone();
    s.ws.update(cx, |_, cx| {
        cx.emit(apinata_app::workspace::WorkspaceEvent::SecretRenames { root })
    });
    frame(cx, s.win);
    assert_eq!(state(cx, "renamed-secrets-review"), Ready);
    reopen(cx, &s);
    assert_eq!(state(cx, "renamed-secrets-review"), Gone);
}

#[gpui_kit::test]
fn review_of_a_closed_collection_opens_with_nothing_left(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let root = s.root.clone();
    s.ws.update(cx, |_, cx| {
        cx.emit(apinata_app::workspace::WorkspaceEvent::SecretRenames { root })
    });
    frame(cx, s.win);
    press_after_close(cx, &s, "renamed-secrets-review");
    assert!(present(cx, s.win, "rename-done"));
}

// The log keeps what the toast said, so what the toast masks is absent from it too.
#[gpui_kit::test]
fn a_secret_the_toast_masks_is_not_in_the_log(cx: &mut TestAppContext) {
    use crate::support::Opened as _;
    use apinata_app::body_view::BodyView;
    use apinata_app::download_model::DownloadModel;
    const SECRET: &str = "Zq9kWx7Mv3";
    http_ready(cx);
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let url = format!("http://127.0.0.1:{port}/{{{{process.env.APINATA_LOG_TOK}}}}/x");
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        (".env", &format!("APINATA_LOG_TOK={SECRET}\n")),
        ("a.yml", &request("a", &url)),
    ]);
    let (_state, ws, root) = open_dir(cx, &col);
    let dl = cx.new(|_| DownloadModel::new(ws.clone()));
    crate::support::init(cx);
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| BodyView::new(w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    let hook = (dl.clone(), root.clone());
    in_window(cx, win, |w, cx| {
        view.update(cx, |v, cx| v.set_download(Some(hook), w, cx))
    });
    dl.update(cx, |m, cx| {
        m.start(&root, ip("a.yml"), col.path().join("f.bin"), cx)
    });
    wait_real(cx, |cx| !texts(cx).is_empty());
    let found = texts(cx);
    assert!(found[0].starts_with("Could not download"), "{found:?}");
    assert!(!found[0].contains(SECRET), "{found:?}");
}
