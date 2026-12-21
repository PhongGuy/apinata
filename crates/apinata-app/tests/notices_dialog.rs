//! The Recent notices dialog: what its rows say, the actions they still offer, its keys, and
//! where focus goes when it closes.

use crate::git_support::{Sandbox, write};
use crate::h;
use crate::sidebar_trash::{ctrl_z, expire_toasts, select_and_delete, shell_with_trash};
use crate::support::fake_trash::FakeTrash;
use crate::support::*;
use crate::toast_announce::tree;

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use apinata_app::app::AppState;
use apinata_app::commands::registry;
use apinata_app::notice_log::{self, ACTION_CAP, NoticeAction, RECORD_CAP, TEXT_CAP};
use apinata_app::palette::PaletteGroup;
use apinata_app::settings::Settings;
use apinata_app::ui::{self, Notice, PushToast as _};
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, ElementId, InputEvent as _, KeyDownEvent,
    KeyUpEvent, Keystroke, Modifiers, MouseDownEvent, MouseUpEvent, Pixels, Point, TestAppContext,
    VisualTestContext, Window, px, size,
};

const LIST: &str = "notices-list";

fn app(cx: &mut TestAppContext) -> (Started, tempfile::TempDir) {
    let col = two_requests();
    let s = started(cx, &col);
    VisualTestContext::from_window(s.win, cx).simulate_accessibility_activation();
    (s, col)
}

fn in_window(cx: &mut TestAppContext, win: AnyWindowHandle, f: impl FnOnce(&mut Window, &mut App)) {
    cx.update_window(win, |_, w, cx| f(w, cx)).unwrap();
    frame(cx, win);
}

fn push(cx: &mut TestAppContext, win: AnyWindowHandle, notice: Notice) {
    in_window(cx, win, |w, cx| w.push_toast(notice, cx));
}

// Opens the dialog by its command, from wherever focus is.
fn open(cx: &mut TestAppContext, win: AnyWindowHandle) {
    let found = registry().into_iter().find(|c| c.id == "view.notices");
    let action = found.expect("the command is registered").targets.remove(0);
    in_window(cx, win, |w, cx| w.dispatch_action(action.action, cx));
    frame(cx, win);
    assert!(is_open(cx, win), "the dialog is open");
}

fn is_open(cx: &mut TestAppContext, win: AnyWindowHandle) -> bool {
    cx.update_window(win, |_, w, cx| w.has_active_dialog(cx))
        .unwrap()
        && present(cx, win, "notices-dialog")
}

fn click(cx: &mut TestAppContext, win: AnyWindowHandle, id: impl Into<ElementId>) {
    let id = id.into();
    in_window(cx, win, |w, cx| w.click(id, cx));
}

// A click at `at` as the platform sends it, which draws no frame of its own first.
fn mouse_click(cx: &mut TestAppContext, win: AnyWindowHandle, at: Point<Pixels>) {
    let mut v = VisualTestContext::from_window(win, cx);
    v.simulate_click(at, Modifiers::default());
}

// The number of the notice whose text starts with `text`.
fn id_of(cx: &mut TestAppContext, text: &str) -> u64 {
    cx.update(|cx| {
        let log = notice_log::log(cx);
        let found = (log.read(cx).records()).find(|r| r.text.starts_with(text));
        found.map(|r| r.id).expect("the notice is kept")
    })
}

// A drawn row's spoken label without its time, which no test can know: "Error: text."
fn spoken(cx: &mut TestAppContext, win: AnyWindowHandle, text: &str) -> String {
    let id = id_of(cx, text);
    let label = cx
        .update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.find(("notice", id)).label().map(str::to_owned)
        })
        .unwrap()
        .expect("a row is labelled");
    let (kind, rest) = label.split_once(", ").expect("the kind comes first");
    let (time, rest) = rest.split_at(5);
    assert!(
        time.as_bytes()[2] == b':' && time.replace(':', "").parse::<u32>().is_ok(),
        "{label}"
    );
    format!("{kind}{rest}")
}

fn selected(cx: &mut TestAppContext, win: AnyWindowHandle, text: &str) -> bool {
    let id = id_of(cx, text);
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.find(("notice", id)).selected()
    })
    .unwrap()
        == Some(true)
}

fn bounds(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: impl Into<ElementId>,
) -> Bounds<Pixels> {
    let id = id.into();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.find(id).bounds()
    })
    .unwrap()
}

pub(crate) fn toasts_go(cx: &mut TestAppContext, win: AnyWindowHandle) {
    in_window(cx, win, |w, cx| w.clear_notifications(cx));
    cx.executor().advance_clock(Duration::from_secs(1));
    frame(cx, win);
}

// A run-once action counting its runs.
pub(crate) fn counted(id: &'static str, label: &'static str) -> (NoticeAction, Rc<Cell<u32>>) {
    let runs = Rc::new(Cell::new(0));
    let count = Rc::clone(&runs);
    let action = NoticeAction::new(id, label, move |_, _, _| count.set(count.get() + 1));
    (action, runs)
}

// Opening it.

#[test]
fn the_command_is_always_in_the_palette_and_has_no_default_key() {
    let cmds = registry();
    let notices = (cmds.iter().find(|c| c.id == "view.notices")).expect("listed");
    assert_eq!(notices.label, "Recent notices\u{2026}");
    assert_eq!(notices.group, PaletteGroup::View);
    assert!(notices.in_palette && notices.default_chords.is_empty());
}

#[gpui_kit::test]
fn a_chosen_key_opens_it(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    edit_keys(cx, |o| *o = overrides(&[("view.notices", &["ctrl-alt-j"])]));
    press_in_shell(cx, &s, "ctrl-alt-j");
    frame(cx, s.win);
    assert!(is_open(cx, s.win));
}

#[gpui_kit::test]
fn the_bell_is_always_in_the_status_bar_and_opens_it(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let name = |cx: &mut TestAppContext| {
        cx.update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            let bell = w.within("status-bar").find("open-notices");
            bell.label().map(str::to_owned)
        })
        .unwrap()
    };
    let before = name(cx);
    assert_eq!(before.as_deref(), Some("Recent notices\u{2026}"));
    push(cx, s.win, ui::error_toast("Could not save"));
    assert_eq!(name(cx), before, "nothing marks a new notice");
    in_window(cx, s.win, |w, cx| {
        w.within("status-bar").click("open-notices", cx)
    });
    assert!(is_open(cx, s.win));
    assert_eq!(
        spoken(cx, s.win, "Could not save"),
        "Error: Could not save."
    );
    assert!(holds_focus(cx, s.win, LIST));
}

// What a row says.

#[gpui_kit::test]
fn rows_come_newest_first_with_kind_time_text_and_count(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    push(cx, s.win, ui::info_toast("Copied as curl"));
    push(cx, s.win, ui::info_toast("Copied as curl"));
    push(cx, s.win, ui::warning_toast("Two files were skipped."));
    push(cx, s.win, ui::error_toast("Could not save"));
    toasts_go(cx, s.win);
    open(cx, s.win);
    for (text, label) in [
        ("Copied", "Notice, 2 times: Copied as curl."),
        ("Two files", "Warning: Two files were skipped."),
        ("Could not", "Error: Could not save."),
    ] {
        assert_eq!(spoken(cx, s.win, text), label);
    }
    let tops = ["Could not", "Two files", "Copied"].map(|text| {
        let id = id_of(cx, text);
        bounds(cx, s.win, ("notice", id)).top()
    });
    assert!(tops.is_sorted(), "{tops:?}");
    let shown = id_of(cx, "Copied");
    assert!(present(cx, s.win, ("notice-repeats", shown)));
    let once = id_of(cx, "Could not");
    assert!(!present(cx, s.win, ("notice-repeats", once)));
}

#[test]
fn a_time_names_the_date_only_when_it_is_not_today() {
    use apinata_app::notices_dialog::time_label;
    use jiff::civil::date;
    let at = |y, m, d, h, min| {
        (date(y, m, d)
            .at(h, min, 0, 0)
            .to_zoned_datetime(jiff::tz::TimeZone::UTC))
        .unwrap()
    };
    let now = at(2026, 12, 20, 0, 5);
    assert_eq!(time_label(&at(2026, 12, 20, 0, 1), &now), "00:01");
    assert_eq!(time_label(&at(2026, 12, 19, 23, 59), &now), "19 Dec, 23:59");
    assert_eq!(
        time_label(&at(2025, 12, 20, 0, 1), &now),
        "20 Dec 2025, 00:01"
    );
}

#[gpui_kit::test]
fn an_empty_list_says_so_and_clear_empties_it(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    cx.update(|cx| notice_log::log(cx).update(cx, |log, cx| log.clear(cx)));
    open(cx, s.win);
    assert!(present(cx, s.win, "notices-empty"));
    assert!(holds_focus(cx, s.win, LIST), "Escape and Tab work at once");
    push(cx, s.win, ui::info_toast("Copied"));
    assert!(!present(cx, s.win, "notices-empty"));
    assert!(selected(cx, s.win, "Copied"));
    platform_enter_on(cx, s.win, "notices-clear");
    assert!(present(cx, s.win, "notices-empty"));
    assert!(holds_focus(cx, s.win, LIST), "Clear is off now");
    press_key(cx, s.win, "enter");
    assert!(is_open(cx, s.win));
    press_key(cx, s.win, "escape");
    assert!(!is_open(cx, s.win));
}

#[gpui_kit::test]
fn the_list_holds_no_live_node_and_only_what_the_notice_showed(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    push(cx, s.win, ui::error_toast("Renamed a\u{202E}b"));
    toasts_go(cx, s.win);
    open(cx, s.win);
    let shown = ui::display_safe("Renamed a\u{202E}b".to_owned());
    assert_eq!(spoken(cx, s.win, "Renamed"), format!("Error: {shown}."));
    let found = tree(cx, s.win);
    let text = found.to_string();
    assert!(text.contains(shown.as_str()) && !text.contains('\u{202E}'));
    for node in found["nodes"].as_object().unwrap().values() {
        let role = node["aria"]["role"].as_str().unwrap_or_default();
        assert!(!["Status", "Alert"].contains(&role), "{node}");
    }
}

#[gpui_kit::test]
fn a_masked_secret_is_in_neither_the_list_nor_the_tree(cx: &mut TestAppContext) {
    use apinata_app::body_view::BodyView;
    use apinata_app::download_model::DownloadModel;
    const SECRET: &str = "Zq9kWx7Mv3";
    crate::support::init(cx);
    http_ready(cx);
    let port = dead_port();
    let url = format!("http://127.0.0.1:{port}/{{{{process.env.APINATA_LIST_TOK}}}}/x");
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        (".env", &format!("APINATA_LIST_TOK={SECRET}\n")),
        ("a.yml", &request("a", &url)),
    ]);
    let s = started(cx, &col);
    VisualTestContext::from_window(s.win, cx).simulate_accessibility_activation();
    let dl = cx.new(|_| DownloadModel::new(s.ws.clone()));
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| BodyView::new(w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    let hook = (dl.clone(), s.root.clone());
    in_window(cx, win, |w, cx| {
        view.update(cx, |v, cx| v.set_download(Some(hook), w, cx))
    });
    dl.update(cx, |m, cx| {
        m.start(&s.root, ip("a.yml"), col.path().join("f.bin"), cx)
    });
    wait_real(cx, |cx| {
        cx.update(|cx| notice_log::log(cx).read(cx).records().next().is_some())
    });
    open(cx, s.win);
    assert!(spoken(cx, s.win, "Could not download").starts_with("Error: Could not download"));
    assert!(!tree(cx, s.win).to_string().contains(SECRET));
}

// Its actions.

#[gpui_kit::test]
fn undo_from_the_list_restores_once_after_the_toast_closed(cx: &mut TestAppContext) {
    let (h, bin) = shell_with_trash(cx);
    select_and_delete(cx, &h, "a.yml");
    expire_toasts(cx, &h);
    open(cx, h.win);
    let id = id_of(cx, "Deleted");
    assert!(spoken(cx, h.win, "Deleted").ends_with(" Undo available."));
    let at = bounds(cx, h.win, ("undo-delete", id)).center();
    for _ in 0..2 {
        mouse_click(cx, h.win, at);
    }
    frame(cx, h.win);
    assert!(h.root.join("a.yml").exists() && bin.len() == 0);
    assert!(!is_open(cx, h.win), "it closes as it runs");
    let restored = cx.update(|cx| {
        let log = notice_log::log(cx);
        (log.read(cx).records())
            .filter(|r| r.text.starts_with("Restored"))
            .count()
    });
    assert_eq!(restored, 1);
    open(cx, h.win);
    assert!(!present(cx, h.win, ("undo-delete", id)));
    assert!(spoken(cx, h.win, "Deleted").ends_with(" Undo used."));
    assert!(present(cx, h.win, ("undo-delete-over", id)));
}

#[gpui_kit::test]
fn undo_is_gone_after_the_toast_the_key_or_a_reopen_spent_it(cx: &mut TestAppContext) {
    const GONE: &str = " Undo no longer available.";
    let (h, _bin) = shell_with_trash(cx);
    select_and_delete(cx, &h, "a.yml");
    click(cx, h.win, "undo-delete");
    cx.executor().advance_clock(Duration::from_secs(1));
    open(cx, h.win);
    assert!(spoken(cx, h.win, "Deleted").ends_with(" Undo used."));
    press_key(cx, h.win, "escape");

    select_and_delete(cx, &h, "b.yml");
    focus_tree(cx, &h);
    ctrl_z(cx, &h);
    open(cx, h.win);
    let by_key = id_of(cx, "Deleted");
    assert!(spoken(cx, h.win, "Deleted").ends_with(GONE));
    assert!(!present(cx, h.win, ("undo-delete", by_key)));
    press_key(cx, h.win, "escape");

    select_and_delete(cx, &h, "c.yml");
    h.ws.update(cx, |w, cx| w.close(&h.root, cx));
    cx.run_until_parked();
    h.ws.update(cx, |w, cx| w.open(h.root.clone(), cx));
    frame(cx, h.win);
    open(cx, h.win);
    let reopened = id_of(cx, "Deleted");
    assert_ne!(reopened, by_key);
    assert!(spoken(cx, h.win, "Deleted").ends_with(GONE));
    assert!(!present(cx, h.win, ("undo-delete", reopened)));
}

#[gpui_kit::test]
fn only_the_newest_notices_offer_their_actions(cx: &mut TestAppContext) {
    struct Same;
    let (s, _col) = app(cx);
    for n in 0..=ACTION_CAP {
        let notice = ui::info_toast(format!("Deleted {n:02}")).id::<Same>();
        push(cx, s.win, notice.action(counted("test-undo", "Undo").0));
    }
    toasts_go(cx, s.win);
    open(cx, s.win);
    let (old, next) = (id_of(cx, "Deleted 00"), id_of(cx, "Deleted 01"));
    assert!(!present(cx, s.win, ("test-undo", old)));
    assert!(spoken(cx, s.win, "Deleted 00").ends_with(" Undo no longer available."));
    assert!(present(cx, s.win, ("test-undo", next)));
}

// No frame is forced here: the list must ask for its own redraw.
#[gpui_kit::test]
fn a_button_goes_while_the_list_is_open_when_its_action_ends(cx: &mut TestAppContext) {
    let (h, _bin) = shell_with_trash(cx);
    select_and_delete(cx, &h, "a.yml");
    expire_toasts(cx, &h);
    open(cx, h.win);
    let button = ("undo-delete", id_of(cx, "Deleted"));
    let drawn = |cx: &mut TestAppContext| {
        cx.run_until_parked();
        next_frame(cx, h.win);
        cx.update_window(h.win, |_, w, _| w.try_find(button).is_some())
            .unwrap()
    };
    assert!(drawn(cx));
    h.ws.update(cx, |w, cx| w.close(&h.root, cx));
    assert!(!drawn(cx));
}

#[gpui_kit::test]
fn use_it_goes_while_the_list_is_open_when_its_environment_does(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let file = s.files.path().join("dev.json");
    let text = r#"{"name":"dev","values":[{"key":"host","value":"x.test","enabled":true}]}"#;
    std::fs::write(&file, text).unwrap();
    let picker = s.shell.read_with(cx, |v, _| v.env_picker().clone());
    in_window(cx, s.win, |w, cx| {
        picker.update(cx, |p, cx| {
            p.choose(apinata_app::env_picker::IMPORT_ENVIRONMENT, w, cx)
        })
    });
    cx.simulate_path_prompt_response(move |_| Some(vec![file]));
    frame(cx, s.win);
    toasts_go(cx, s.win);
    open(cx, s.win);
    let id = id_of(cx, "Imported");
    let drawn = |cx: &mut TestAppContext, button: &'static str| {
        cx.run_until_parked();
        next_frame(cx, s.win);
        cx.update_window(s.win, |_, w, _| w.try_find((button, id)).is_some())
            .unwrap()
    };
    assert!(drawn(cx, "env-import-use") && drawn(cx, "env-import-open"));
    std::fs::remove_file(s.root.join("environments/dev.yml")).unwrap();
    s.ws.update(cx, |w, cx| {
        w.send(&s.root, apinata_app::command::Command::ReloadAll, cx)
    });
    wait_for(cx, "the button goes", |cx| !drawn(cx, "env-import-use"));
    assert!(drawn(cx, "env-import-open"));
    // Enter runs the first action that is still offered.
    press_key(cx, s.win, "enter");
    assert!(!is_open(cx, s.win) && present(cx, s.win, "env-list"));
}

// Nothing tells the list that `holds` changed, so it still draws the button.
#[gpui_kit::test]
fn a_click_on_an_action_that_just_ended_keeps_the_list_open(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let holds = Rc::new(Cell::new(true));
    let still = Rc::clone(&holds);
    let (action, runs) = counted("test-undo", "Undo");
    let action = action.applies_while(move |_| still.get());
    push(cx, s.win, ui::info_toast("Deleted a").action(action));
    toasts_go(cx, s.win);
    open(cx, s.win);
    let id = id_of(cx, "Deleted a");
    let at = bounds(cx, s.win, ("test-undo", id)).center();
    holds.set(false);
    mouse_click(cx, s.win, at);
    next_frame(cx, s.win);
    let drawn = cx
        .update_window(s.win, |_, w, _| w.try_find(("test-undo", id)).is_some())
        .unwrap();
    assert!(!drawn && is_open(cx, s.win) && runs.get() == 0);
    assert!(spoken(cx, s.win, "Deleted a").ends_with(" Undo no longer available."));
}

#[gpui_kit::test]
fn an_action_runs_after_the_dialog_closed_and_focus_is_back(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    in_window(cx, s.win, |w, cx| {
        s.shell.read(cx).sidebar().clone().update(cx, |v, cx| {
            let tree = v.tree().clone();
            gpui_kit::Focusable::focus_handle(tree.read(cx), cx).focus(w, cx)
        })
    });
    let from = cx.update_window(s.win, |_, w, cx| w.focused(cx)).unwrap();
    assert!(from.is_some());
    for by_key in [true, false] {
        let seen = Rc::new(Cell::new(None));
        let (slot, home) = (Rc::clone(&seen), from.clone());
        let action = NoticeAction::new("test-undo", "Undo", move |w, cx, _| {
            slot.set(Some((w.has_active_dialog(cx), w.focused(cx) == home)));
        });
        push(cx, s.win, ui::info_toast("Deleted a").action(action));
        open(cx, s.win);
        let id = id_of(cx, "Deleted a");
        match by_key {
            true => press_key(cx, s.win, "enter"),
            false => click(cx, s.win, ("test-undo", id)),
        }
        assert_eq!(seen.get(), Some((false, true)), "by key: {by_key}");
        let now = cx.update_window(s.win, |_, w, cx| w.focused(cx)).unwrap();
        assert_eq!(now, from, "by key: {by_key}");
        cx.executor().advance_clock(Duration::from_secs(1));
        frame(cx, s.win);
        let left = cx
            .update_window(s.win, |_, w, cx| w.notifications(cx).len())
            .unwrap();
        assert_eq!(left, 0, "its toast closes with it");
    }
}

#[gpui_kit::test]
fn a_busy_discards_undo_can_be_tried_again_from_the_list(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = h::changed(&sb);
    let at = col.path().join("a.yml");
    let mine = std::fs::read(&at).unwrap();
    let s = h::git_started(cx, &sb, &col);
    s.ws.update(cx, |w, _| w.set_trash(Arc::new(FakeTrash::new())));
    h::open_on(cx, &s, col.path());
    let v = h::view(cx);
    let ix = v.read_with(cx, |v, _| {
        v.files().iter().position(|(p, _)| p == Path::new("a.yml"))
    });
    in_window(cx, s.win, |w, cx| {
        v.update(cx, |v, cx| v.discard(ix.unwrap(), w, cx))
    });
    answer_confirm(cx, "confirm-discard-file");
    h::idle(cx, &s);
    wait_for(cx, "the Undo", |cx| present(cx, s.win, "undo-delete"));
    in_window(cx, s.win, |w, cx| w.close_all_dialogs(cx));
    let id = cx.update(|cx| {
        let log = notice_log::log(cx);
        log.read(cx)
            .records()
            .find(|r| !r.actions.is_empty())
            .unwrap()
            .id
    });
    let theirs = std::fs::read_to_string(&at).unwrap();
    write(col.path(), "a.yml", "busy: true\n");
    open(cx, s.win);
    click(cx, s.win, ("undo-delete", id));
    wait_for(cx, "the failure", |cx| {
        cx.update(|cx| {
            let log = notice_log::log(cx);
            let newest = log.read(cx).records().next().unwrap();
            newest.text.starts_with("Undo failed")
        })
    });
    write(col.path(), "a.yml", &theirs);
    open(cx, s.win);
    click(cx, s.win, ("undo-delete", id));
    wait_for(cx, "the version back", |_| {
        std::fs::read(&at).ok().as_ref() == Some(&mine)
    });
    open(cx, s.win);
    assert!(!present(cx, s.win, ("undo-delete", id)));
}

// Its keys.

fn three(cx: &mut TestAppContext, win: AnyWindowHandle) -> Rc<Cell<u32>> {
    let (action, runs) = counted("test-undo", "Undo");
    let (other, _) = counted("test-other", "Show details");
    let first = ui::info_toast("First").actions_below(gpui_kit::rems(0.5), true, [action, other]);
    push(cx, win, first);
    push(cx, win, ui::info_toast("Second"));
    push(cx, win, ui::info_toast("Third"));
    toasts_go(cx, win);
    runs
}

#[gpui_kit::test]
fn arrows_move_and_tab_reaches_only_the_selected_rows_buttons(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let runs = three(cx, s.win);
    let first = id_of(cx, "First");
    open(cx, s.win);
    assert!(holds_focus(cx, s.win, LIST) && selected(cx, s.win, "Third"));
    press_key(cx, s.win, "tab");
    assert!(
        holds_focus(cx, s.win, "notices-clear"),
        "no other row's buttons"
    );
    press_key(cx, s.win, "shift-tab");
    press_key(cx, s.win, "up");
    assert!(selected(cx, s.win, "Third"), "held at the top");
    press_key(cx, s.win, "enter");
    assert!(is_open(cx, s.win), "a row without actions does nothing");
    press_key(cx, s.win, "down");
    assert!(selected(cx, s.win, "Second") && !selected(cx, s.win, "Third"));
    press_key(cx, s.win, "end");
    assert!(selected(cx, s.win, "First"));
    press_key(cx, s.win, "home");
    assert!(selected(cx, s.win, "Third"));
    press_key(cx, s.win, "end");
    for id in [("test-undo", first), ("test-other", first)] {
        press_key(cx, s.win, "tab");
        assert!(holds_focus(cx, s.win, id), "{id:?}");
    }
    for id in ["notices-clear", "notices-close", LIST] {
        press_key(cx, s.win, "tab");
        assert!(holds_focus(cx, s.win, id), "{id}");
    }
    press_key(cx, s.win, "enter");
    assert_eq!(runs.get(), 1, "Enter runs the first action");
    assert!(!is_open(cx, s.win));
}

#[gpui_kit::test]
fn enter_on_a_rows_button_runs_that_one(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let (first, not) = counted("test-undo", "Undo");
    let (second, ran) = counted("test-other", "Show details");
    let row = [first, second];
    push(
        cx,
        s.win,
        ui::info_toast("Two").actions_below(gpui_kit::rems(0.5), true, row),
    );
    let id = id_of(cx, "Two");
    open(cx, s.win);
    press_key(cx, s.win, "tab");
    press_key(cx, s.win, "tab");
    assert!(holds_focus(cx, s.win, ("test-other", id)));
    platform_press(cx, s.win, "enter");
    frame(cx, s.win);
    assert_eq!((not.get(), ran.get()), (0, 1));
}

#[gpui_kit::test]
fn the_selection_follows_its_notice(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    three(cx, s.win);
    open(cx, s.win);
    press_key(cx, s.win, "down");
    push(cx, s.win, ui::error_toast("Fourth"));
    assert!(selected(cx, s.win, "Second") && !selected(cx, s.win, "Fourth"));
    in_window(cx, s.win, |w, cx| {
        for n in 0..RECORD_CAP - 1 {
            w.push_toast(ui::info_toast(format!("n{n}")), cx);
        }
    });
    // The selected notice was dropped, so the oldest left takes over.
    assert!(selected(cx, s.win, "Fourth"));
    let row = ("notice", id_of(cx, "Fourth"));
    let (row, list) = (bounds(cx, s.win, row), bounds(cx, s.win, "notices-rows"));
    assert!(
        row.top() >= list.top() - px(1.) && row.bottom() <= list.bottom() + px(1.),
        "{row:?} is in view in {list:?}"
    );
}

#[gpui_kit::test]
fn focus_stays_in_the_dialog_when_the_focused_button_goes(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let (action, _) = counted("test-undo", "Undo");
    let generation = s.ws.read_with(cx, |w, _| w.generation(&s.root));
    let action = cx.update(|cx| action.for_collection(&s.ws, &s.root, generation, cx));
    push(cx, s.win, ui::info_toast("Deleted a").action(action));
    toasts_go(cx, s.win);
    let id = id_of(cx, "Deleted a");
    open(cx, s.win);
    press_key(cx, s.win, "tab");
    assert!(holds_focus(cx, s.win, ("test-undo", id)));
    s.ws.update(cx, |w, cx| w.close(&s.root, cx));
    frame(cx, s.win);
    frame(cx, s.win);
    assert!(!present(cx, s.win, ("test-undo", id)));
    assert!(holds_focus(cx, s.win, LIST));
    press_key(cx, s.win, "escape");
    assert!(!is_open(cx, s.win));
}

#[gpui_kit::test]
fn escape_and_close_give_focus_back(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    push(cx, s.win, ui::info_toast("Copied"));
    for by in ["escape", "close"] {
        tab_to(cx, s.win, "open-notices");
        platform_press(cx, s.win, "enter");
        frame(cx, s.win);
        assert!(is_open(cx, s.win), "{by}");
        match by {
            "escape" => press_key(cx, s.win, "escape"),
            _ => platform_enter_on(cx, s.win, "notices-close"),
        }
        assert!(!is_open(cx, s.win), "{by}");
        assert!(holds_focus(cx, s.win, "open-notices"), "{by}");
    }
}

// Its size.

#[gpui_kit::test]
fn a_narrow_window_at_high_zoom_keeps_text_and_footer_in_reach(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let (action, _) = counted("test-undo", "Undo");
    let (other, _) = counted("test-other", "Show in file manager");
    let text = format!("Could not save {}", "averylongname".repeat(12));
    let notice = ui::error_toast(text).actions_below(gpui_kit::rems(0.5), true, [action, other]);
    push(cx, s.win, notice);
    for n in 0..6 {
        push(cx, s.win, ui::warning_toast(format!("Skipped {n}")));
    }
    toasts_go(cx, s.win);
    open(cx, s.win);
    VisualTestContext::from_window(s.win, cx).simulate_resize(size(px(480.), px(480.)));
    cx.update(|cx| {
        let p = cx.global::<AppState>().settings.clone();
        p.update(cx, |p, cx| p.update(cx, |s: &mut Settings| s.zoom = 2.0));
    });
    for _ in 0..3 {
        frame(cx, s.win);
    }
    press_key(cx, s.win, "end");
    let id = id_of(cx, "Could not save");
    let list = bounds(cx, s.win, "notices-rows");
    let status = bounds(cx, s.win, "status-bar");
    assert!(list.size.height >= px(56.), "a row fits in {list:?}");
    for button in ["notices-clear", "notices-close"] {
        let b = bounds(cx, s.win, button);
        assert!(
            b.top() >= list.bottom() && b.bottom() <= status.top(),
            "{b:?}"
        );
        assert!(b.left() >= px(0.) && b.right() <= px(480.), "{b:?}");
    }
    for part in [("notice-text", id), ("test-undo", id), ("test-other", id)] {
        let b = bounds(cx, s.win, part);
        assert!(
            b.left() >= list.left() && b.right() <= list.right(),
            "{part:?} {b:?} in {list:?}"
        );
    }
}

// Arrows jump from notice to notice, so one taller than the list needs a way to be read.
#[gpui_kit::test]
fn page_keys_scroll_a_notice_taller_than_the_list(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    push(cx, s.win, ui::error_toast("line\n".repeat(TEXT_CAP / 8)));
    toasts_go(cx, s.win);
    open(cx, s.win);
    let row = ("notice", id_of(cx, "line"));
    let (list, before) = (bounds(cx, s.win, "notices-rows"), bounds(cx, s.win, row));
    assert!(before.size.height > list.size.height * 2.);
    press_key(cx, s.win, "pagedown");
    let after = bounds(cx, s.win, row);
    assert!(after.top() < before.top() && after.top() > before.top() - list.size.height);
    press_key(cx, s.win, "pageup");
    assert_eq!(bounds(cx, s.win, row).top(), before.top());
}

// The click lands on the row as drawn, though the newer notice has moved it in the log.
#[gpui_kit::test]
fn a_click_selects_the_row_it_was_made_on(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    three(cx, s.win);
    open(cx, s.win);
    let row = ("notice", id_of(cx, "Second"));
    let at = bounds(cx, s.win, row).center();
    cx.update_window(s.win, |_, w, cx| {
        w.push_toast(ui::info_toast("Fourth"), cx);
        // In one update, so no frame is drawn between the notice and the click.
        let down = MouseDownEvent {
            position: at,
            click_count: 1,
            ..Default::default()
        };
        let up = MouseUpEvent {
            position: at,
            click_count: 1,
            ..Default::default()
        };
        w.dispatch_event(down.to_platform_input(), cx);
        w.dispatch_event(up.to_platform_input(), cx);
    })
    .unwrap();
    frame(cx, s.win);
    assert!(selected(cx, s.win, "Second"));
}

#[gpui_kit::test]
fn a_new_notice_keeps_the_place_in_a_tall_one(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    push(cx, s.win, ui::error_toast("line\n".repeat(TEXT_CAP / 8)));
    toasts_go(cx, s.win);
    open(cx, s.win);
    let row = ("notice", id_of(cx, "line"));
    for _ in 0..3 {
        press_key(cx, s.win, "pagedown");
    }
    let before = bounds(cx, s.win, row).top();
    push(cx, s.win, ui::info_toast("Copied"));
    let new = ("notice", id_of(cx, "Copied"));
    let new = bounds(cx, s.win, new);
    let after = bounds(cx, s.win, row).top();
    assert!(
        (after - before - new.size.height).abs() < px(1.),
        "{before:?} to {after:?}"
    );
}

#[gpui_kit::test]
fn the_palette_opens_it_and_focus_returns_where_it_was(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    press_in_shell(cx, &s, &key("shift-p"));
    frame(cx, s.win);
    in_window(cx, s.win, |w, cx| w.input("recent notices", cx));
    press_key(cx, s.win, "enter");
    frame(cx, s.win);
    assert!(is_open(cx, s.win) && holds_focus(cx, s.win, LIST));
    press_key(cx, s.win, "escape");
    let home = s.shell.read_with(cx, gpui_kit::Focusable::focus_handle);
    let now = cx.update_window(s.win, |_, w, cx| w.focused(cx)).unwrap();
    assert_eq!(now, Some(home));
}

#[gpui_kit::test]
fn an_action_that_opens_a_dialog_leaves_focus_in_it_then_gives_it_back(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let action = NoticeAction::new("test-details", "Show details", |w, cx, _| {
        ui::open_dialog(w, cx, |d, _, _| d.title("Details"));
    });
    push(cx, s.win, ui::info_toast("Exported").action(action));
    toasts_go(cx, s.win);
    tab_to(cx, s.win, "open-notices");
    platform_press(cx, s.win, "enter");
    frame(cx, s.win);
    press_key(cx, s.win, "enter");
    frame(cx, s.win);
    assert!(!present(cx, s.win, "notices-dialog"));
    let open_now = |cx: &mut TestAppContext| {
        cx.update_window(s.win, |_, w, cx| w.has_active_dialog(cx))
            .unwrap()
    };
    assert!(open_now(cx));
    press_key(cx, s.win, "escape");
    assert!(!open_now(cx), "Escape reaches the new dialog");
    assert!(holds_focus(cx, s.win, "open-notices"));
}

#[gpui_kit::test]
fn focus_moves_to_the_rows_other_button_when_the_focused_one_goes(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    let generation = s.ws.read_with(cx, |w, _| w.generation(&s.root));
    let gone = counted("test-undo", "Undo").0;
    let gone = cx.update(|cx| gone.for_collection(&s.ws, &s.root, generation, cx));
    let stays = counted("test-other", "Show details").0;
    let row = [gone, stays];
    push(
        cx,
        s.win,
        ui::info_toast("Two").actions_below(gpui_kit::rems(0.5), true, row),
    );
    toasts_go(cx, s.win);
    let id = id_of(cx, "Two");
    open(cx, s.win);
    press_key(cx, s.win, "tab");
    assert!(holds_focus(cx, s.win, ("test-undo", id)));
    s.ws.update(cx, |w, cx| w.close(&s.root, cx));
    frame(cx, s.win);
    frame(cx, s.win);
    assert!(holds_focus(cx, s.win, ("test-other", id)));
}

// A held key.

// A key going down as the platform reports it. X11 reports a repeat as one more fresh press,
// so `held` is what the platform says, not whether the key was already down.
pub(crate) fn key_down(cx: &mut TestAppContext, win: AnyWindowHandle, key: &str, held: bool) {
    let down = KeyDownEvent {
        keystroke: Keystroke::parse_with_os(key, apinata_app::shortcuts::HOST_OS).unwrap(),
        is_held: held,
        prefer_character_input: false,
    };
    cx.update_window(win, |_, w, cx| {
        w.dispatch_event(down.to_platform_input(), cx)
    })
    .unwrap();
    frame(cx, win);
}

pub(crate) fn key_up(cx: &mut TestAppContext, win: AnyWindowHandle, key: &str) {
    let keystroke = Keystroke::parse_with_os(key, apinata_app::shortcuts::HOST_OS).unwrap();
    let up = KeyUpEvent { keystroke };
    cx.update_window(win, |_, w, cx| w.dispatch_event(up.to_platform_input(), cx))
        .unwrap();
    frame(cx, win);
}

// The palette with the command typed, one Enter away from the list.
fn at_the_command(cx: &mut TestAppContext, s: &Started) {
    press_in_shell(cx, s, &key("shift-p"));
    frame(cx, s.win);
    in_window(cx, s.win, |w, cx| w.input("recent notices", cx));
}

#[gpui_kit::test]
fn the_enter_that_chose_the_command_runs_nothing_while_held(cx: &mut TestAppContext) {
    for reported in [true, false] {
        let (s, _col) = app(cx);
        let (action, runs) = counted("test-undo", "Undo");
        push(cx, s.win, ui::info_toast("Deleted").action(action));
        toasts_go(cx, s.win);
        at_the_command(cx, &s);
        key_down(cx, s.win, "enter", false);
        assert!(is_open(cx, s.win));
        for _ in 0..3 {
            key_down(cx, s.win, "enter", reported);
        }
        key_up(cx, s.win, "enter");
        assert_eq!(runs.get(), 0, "repeats reported as held: {reported}");
        assert!(is_open(cx, s.win));
        platform_press(cx, s.win, "enter");
        frame(cx, s.win);
        assert_eq!(runs.get(), 1, "a fresh press runs it");
    }
}

#[gpui_kit::test]
fn the_first_enter_runs_after_the_bell_was_clicked_or_pressed(cx: &mut TestAppContext) {
    for by in ["mouse", "enter", "space"] {
        let (s, _col) = app(cx);
        let (action, runs) = counted("test-undo", "Undo");
        push(cx, s.win, ui::info_toast("Deleted").action(action));
        toasts_go(cx, s.win);
        match by {
            "mouse" => {
                // An Enter whose release went to a dialog, so the window's own tree never saw it.
                at_the_command(cx, &s);
                key_down(cx, s.win, "enter", false);
                key_up(cx, s.win, "enter");
                click(cx, s.win, "notices-close");
                let bell = bounds(cx, s.win, "open-notices").center();
                mouse_click(cx, s.win, bell);
                frame(cx, s.win);
            }
            key => {
                tab_to(cx, s.win, "open-notices");
                key_down(cx, s.win, key, false);
                key_up(cx, s.win, key);
            }
        }
        assert!(is_open(cx, s.win), "{by}");
        key_down(cx, s.win, "enter", false);
        assert_eq!(runs.get(), 1, "{by}");
    }
}

#[gpui_kit::test]
fn a_held_key_does_not_press_a_button_that_got_focus(cx: &mut TestAppContext) {
    for (key, reported) in [
        ("enter", true),
        ("enter", false),
        ("space", true),
        ("space", false),
    ] {
        let (s, _col) = app(cx);
        let (first, _) = counted("test-undo", "Undo");
        let (second, runs) = counted("test-other", "Show details");
        let notice =
            ui::info_toast("Two").actions_below(gpui_kit::rems(0.5), true, [first, second]);
        push(cx, s.win, notice);
        toasts_go(cx, s.win);
        let id = id_of(cx, "Two");
        open(cx, s.win);
        press_key(cx, s.win, "tab");
        assert!(holds_focus(cx, s.win, ("test-undo", id)));
        key_down(cx, s.win, key, false);
        press_key(cx, s.win, "tab");
        assert!(holds_focus(cx, s.win, ("test-other", id)));
        key_down(cx, s.win, key, reported);
        key_up(cx, s.win, key);
        assert_eq!(runs.get(), 0, "{key} {reported}");
        key_down(cx, s.win, key, false);
        key_up(cx, s.win, key);
        assert_eq!(runs.get(), 1, "{key} {reported}: a fresh press");
    }
}

#[gpui_kit::test]
fn the_kind_icon_is_centred_on_the_first_line(cx: &mut TestAppContext) {
    let (s, _col) = app(cx);
    push(cx, s.win, ui::error_toast("Could not save"));
    push(cx, s.win, ui::info_toast("Copied as curl"));
    toasts_go(cx, s.win);
    open(cx, s.win);
    for zoom in [1.0, 2.0] {
        cx.update(|cx| {
            let p = cx.global::<AppState>().settings.clone();
            p.update(cx, |p, cx| p.update(cx, |s: &mut Settings| s.zoom = zoom));
        });
        for _ in 0..3 {
            frame(cx, s.win);
        }
        for text in ["Could not save", "Copied"] {
            let id = id_of(cx, text);
            let icon = bounds(cx, s.win, ("notice-icon", id)).center().y;
            let line = bounds(cx, s.win, ("notice-kind", id)).center().y;
            assert!(
                (icon - line).abs() <= px(0.5),
                "{text} at {zoom}: {icon} and {line}"
            );
        }
    }
}
