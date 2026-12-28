//! Clashes in the sync dialog: Compare shows the saved side against the file, and each answer settles it.

use crate::git_support::{Sandbox, write};
use crate::support::team::*;
use crate::support::*;
use apinata_app::compare_dialog;
use apinata_core::team::Role;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext};
use std::time::Duration;

const FAST: Duration = Duration::from_millis(50);

fn with_notes() -> tempfile::TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/0")),
        ("notes.txt", "theirs\n"),
    ])
}

fn app_with_copy(cx: &mut TestAppContext, sb: &Sandbox, col: &tempfile::TempDir) -> Started {
    app_with_copy_as(cx, sb, col, Role::Write)
}

fn app_with_copy_as(
    cx: &mut TestAppContext,
    sb: &Sandbox,
    col: &tempfile::TempDir,
    role: Role,
) -> Started {
    http_ready(cx);
    let s = team_started(cx, sb, col, |_, _| {}).0;
    std::fs::create_dir_all(copies_of(&s)).unwrap();
    std::fs::write(copies_of(&s).join("notes.txt"), "mine\n").unwrap();
    start_team_as(cx, sb, &s, role, FAST);
    wait_for(cx, "the clash", |cx| {
        s.ws.read_with(cx, |w, _| w.team_clashes(&s.root).len() == 1)
    });
    s
}

fn open_sync(cx: &mut TestAppContext, s: &Started) {
    let (ws, root) = (s.ws.clone(), s.root.clone());
    cx.update_window(s.win, |_, w, cx| {
        apinata_app::team_sync_dialog::open(&ws, root, w, cx)
    })
    .unwrap();
    frame(cx, s.win);
}

fn click(cx: &mut TestAppContext, s: &Started, id: impl Into<gpui_kit::ElementId>) {
    let id = id.into();
    cx.update_window(s.win, |_, w, cx| w.click(id, cx)).unwrap();
    frame(cx, s.win);
}

#[gpui_kit::test]
fn compare_shows_the_file_against_the_saved_side_and_use_mine_pushes_it(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), with_notes());
    let bare = shared_origin(&sb, col.path());
    let s = app_with_copy(cx, &sb, &col);
    open_sync(cx, &s);
    assert!(shown(cx, s.win, ("team-clash", 0usize)));
    click(cx, &s, ("team-compare", 0usize));
    assert!(shown(cx, s.win, "compare-diff"));
    click(cx, &s, "compare-use-mine");
    assert_eq!(
        std::fs::read_to_string(col.path().join("notes.txt")).unwrap(),
        "mine\n"
    );
    assert!(!copies_of(&s).join("notes.txt").exists());
    wait_for(cx, "mine pushed", |_| {
        origin_has(&sb, &bare, "notes.txt", "mine")
    });
}

#[gpui_kit::test]
fn open_copy_holds_the_disk_text_and_the_saved_side(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), with_notes());
    shared_origin(&sb, col.path());
    let s = app_with_copy(cx, &sb, &col);
    let (ws, root) = (s.ws.clone(), s.root.clone());
    let dialog = cx
        .update_window(s.win, |_, w, cx| {
            compare_dialog::open_copy(
                ws,
                root,
                "notes.txt".into(),
                "theirs\n".into(),
                "mine\n".into(),
                w,
                cx,
            )
        })
        .unwrap();
    frame(cx, s.win);
    let (disk, mine, rows) = dialog.read_with(cx, |d, _| {
        (d.disk().to_owned(), d.draft().to_owned(), d.rows().len())
    });
    assert_eq!((disk.as_str(), mine.as_str()), ("theirs\n", "mine\n"));
    assert!(rows >= 2);
    click(cx, &s, "compare-keep-theirs");
    assert_eq!(
        std::fs::read_to_string(col.path().join("notes.txt")).unwrap(),
        "theirs\n"
    );
    assert!(!copies_of(&s).join("notes.txt").exists());
}

#[gpui_kit::test]
fn keep_theirs_in_the_row_drops_the_copy(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), with_notes());
    shared_origin(&sb, col.path());
    let s = app_with_copy(cx, &sb, &col);
    open_sync(cx, &s);
    click(cx, &s, ("team-keep-theirs", 0usize));
    assert!(!copies_of(&s).join("notes.txt").exists());
    assert!(!shown(cx, s.win, ("team-clash", 0usize)));
}

#[gpui_kit::test]
fn a_read_only_folder_offers_only_keep_theirs(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), with_notes());
    shared_origin(&sb, col.path());
    let s = app_with_copy_as(cx, &sb, &col, Role::Read);
    open_sync(cx, &s);
    assert!(shown(cx, s.win, ("team-clash", 0usize)));
    assert!(shown(cx, s.win, ("team-compare", 0usize)));
    assert!(!shown(cx, s.win, ("team-use-mine", 0usize)));
    click(cx, &s, ("team-compare", 0usize));
    assert!(shown(cx, s.win, "compare-diff"));
    assert!(!shown(cx, s.win, "compare-use-mine"));
    assert!(shown(cx, s.win, "compare-keep-theirs"));
}

#[gpui_kit::test]
fn delete_again_removes_the_file_teammates_changed(cx: &mut TestAppContext) {
    http_ready(cx);
    let (sb, col) = (Sandbox::new(), collection());
    let bare = shared_origin(&sb, col.path());
    let s = team_started(cx, &sb, &col, |_, _| {}).0;
    let bin = std::sync::Arc::new(crate::support::fake_trash::FakeTrash::new());
    s.ws.update(cx, |w, _| w.set_trash(bin.clone()));
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    let mate = sb.path().join("mate");
    write(&mate, "a.yml", &request("a", "http://x/theirs"));
    sb.commit_all(&mate, "theirs");
    sb.git(&mate, &["push", "-q"]);
    std::fs::remove_file(col.path().join("a.yml")).unwrap();
    wait_for(cx, "the clash", |cx| {
        s.ws.read_with(cx, |w, _| w.team_clashes(&s.root).len() == 1)
    });
    open_sync(cx, &s);
    assert!(!shown(cx, s.win, ("team-compare", 0usize)));
    click(cx, &s, ("team-delete-again", 0usize));
    assert_eq!(bin.len(), 1);
    assert!(!col.path().join("a.yml").exists());
    assert!(!shown(cx, s.win, ("team-clash", 0usize)));
    wait_for(cx, "the delete pushed", |_| {
        !origin_has(&sb, &bare, "a.yml", "http")
    });
}

#[gpui_kit::test]
fn many_clashes_scroll_and_keep_close_in_the_window(cx: &mut TestAppContext) {
    http_ready(cx);
    let (sb, col) = (Sandbox::new(), with_notes());
    shared_origin(&sb, col.path());
    let s = team_started(cx, &sb, &col, |_, _| {}).0;
    std::fs::create_dir_all(copies_of(&s)).unwrap();
    for i in 0..80 {
        std::fs::write(copies_of(&s).join(format!("n{i}.txt")), "mine\n").unwrap();
    }
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    wait_for(cx, "the clashes", |cx| {
        s.ws.read_with(cx, |w, _| w.team_clashes(&s.root).len() == 80)
    });
    open_sync(cx, &s);
    let (close, window) = cx
        .update_window(s.win, |_, w, _| {
            (
                w.try_find("team-sync-close").map(|e| e.bounds()),
                w.viewport_size(),
            )
        })
        .unwrap();
    let close = close.expect("Close is shown");
    assert!(
        close.bottom() <= window.height,
        "{close:?} outside {window:?}"
    );
}

// A symlink at the clash path, to a file holding the saved side's text: reading through it
// would show the two sides as the same.
#[cfg(unix)]
#[gpui_kit::test]
fn compare_never_reads_through_a_symlink(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), with_notes());
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("target.txt"), "mine\n").unwrap();
    std::fs::remove_file(col.path().join("notes.txt")).unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("target.txt"),
        col.path().join("notes.txt"),
    )
    .unwrap();
    shared_origin(&sb, col.path());
    let s = app_with_copy(cx, &sb, &col);
    open_sync(cx, &s);
    click(cx, &s, ("team-compare", 0usize));
    assert!(shown(cx, s.win, "compare-diff"));
    assert!(!shown(cx, s.win, "compare-same"));
}

#[gpui_kit::test]
fn the_dialog_counts_the_clashes_instead_of_saying_in_sync(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), with_notes());
    shared_origin(&sb, col.path());
    let s = app_with_copy(cx, &sb, &col);
    open_sync(cx, &s);
    let view = cx
        .update(|cx| apinata_app::team_sync_dialog::current(cx))
        .expect("the dialog");
    assert_eq!(
        view.read_with(cx, |v, cx| v.lines(cx)),
        ["1 clash to settle."]
    );
}

// Where Compare's diff starts, after a frame.
fn diff_top(cx: &mut TestAppContext, s: &Started) -> gpui_kit::Pixels {
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, _| w.find("compare-diff").bounds().top())
        .unwrap()
}

#[gpui_kit::test]
fn compare_over_the_sync_dialog_sits_lower_so_its_title_stays_in_view(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), with_notes());
    shared_origin(&sb, col.path());
    let s = app_with_copy(cx, &sb, &col);
    let (ws, root) = (s.ws.clone(), s.root.clone());
    cx.update_window(s.win, |_, w, cx| {
        compare_dialog::open_copy(
            ws,
            root,
            "notes.txt".into(),
            "a\n".into(),
            "b\n".into(),
            w,
            cx,
        )
    })
    .unwrap();
    let alone = diff_top(cx, &s);
    click(cx, &s, "compare-close");
    open_sync(cx, &s);
    click(cx, &s, ("team-compare", 0usize));
    let over = diff_top(cx, &s);
    // The sync dialog's title row and a gap on each side of it.
    let rem = cx.update_window(s.win, |_, w, _| w.rem_size()).unwrap();
    let title =
        gpui_kit::rems(1.75).to_pixels(rem) + apinata_app::style::SPACE_4.to_pixels(rem) * 2.;
    assert!(over - alone >= title, "{over:?} over, {alone:?} alone");
}

#[gpui_kit::test]
fn a_refused_answer_says_why_and_keeps_the_row(cx: &mut TestAppContext) {
    use crate::support::fake_trash::FakeTrash;
    http_ready(cx);
    let (sb, col) = (Sandbox::new(), with_notes());
    shared_origin(&sb, col.path());
    let s = team_started(cx, &sb, &col, |_, _| {}).0;
    let bin = std::sync::Arc::new(FakeTrash::refusing("the bin is full"));
    s.ws.update(cx, |w, _| w.set_trash(bin));
    let marks = apinata_core::team::ConflictCopies::new(copies_of(&s)).marks_dir();
    std::fs::create_dir_all(&marks).unwrap();
    std::fs::write(marks.join("notes.txt"), "").unwrap();
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    open_sync(cx, &s);
    click(cx, &s, ("team-delete-again", 0usize));
    assert!(crate::sidebar_delete_for_good::logged(
        cx,
        "Could not settle notes.txt: the bin is full, so nothing was deleted."
    ));
    assert!(shown(cx, s.win, ("team-clash", 0usize)));
    assert!(col.path().join("notes.txt").exists());
}

#[gpui_kit::test]
fn without_a_trash_delete_again_asks_first(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    http_ready(cx);
    let (sb, col) = (Sandbox::new(), with_notes());
    let bare = shared_origin(&sb, col.path());
    // The app starts without a trash here.
    let s = team_started(cx, &sb, &col, |_, _| {}).0;
    let marks = apinata_core::team::ConflictCopies::new(copies_of(&s)).marks_dir();
    std::fs::create_dir_all(&marks).unwrap();
    std::fs::write(marks.join("notes.txt"), "").unwrap();
    start_team_as(cx, &sb, &s, Role::Write, FAST);
    open_sync(cx, &s);
    let toasts = |cx: &mut TestAppContext| {
        cx.update_window(s.win, |_, w, cx| w.notifications(cx).len())
            .unwrap()
    };
    let before = toasts(cx);
    let file = col.path().join("notes.txt");
    // Enter answers Cancel, as in the sidebar.
    for enter in [true, false] {
        click(cx, &s, ("team-delete-again", 0usize));
        let (title, detail) = crate::sidebar_delete_for_good::prompt(cx);
        assert_eq!(title, "Delete \"notes.txt\"?");
        assert_eq!(detail, "This is permanent.");
        if enter {
            cx.update_window(s.win, |_, w, cx| w.press("enter", cx))
                .unwrap();
            cx.run_until_parked();
        } else {
            answer_confirm(cx, "confirm-cancel");
        }
        assert!(!confirm_open(cx));
        assert!(file.exists());
        assert!(shown(cx, s.win, ("team-clash", 0usize)));
    }
    assert_eq!(toasts(cx), before, "a cancelled delete is no failure");
    click(cx, &s, ("team-delete-again", 0usize));
    answer_confirm(cx, "confirm-delete");
    assert!(!file.exists());
    assert!(!shown(cx, s.win, ("team-clash", 0usize)));
    wait_for(cx, "the delete pushed", |_| {
        !origin_has(&sb, &bare, "notes.txt", "theirs")
    });
}

// The app with a saved side for each of `rels`, in the open sync dialog.
fn sync_with_copies(
    cx: &mut TestAppContext,
    sb: &Sandbox,
    rels: &[&str],
) -> (Started, tempfile::TempDir) {
    http_ready(cx);
    let col = write_tree(&[("opencollection.yml", ROOT)]);
    for rel in rels {
        std::fs::write(col.path().join(rel), "theirs\n").unwrap();
    }
    shared_origin(sb, col.path());
    let s = team_started(cx, sb, &col, |_, _| {}).0;
    std::fs::create_dir_all(copies_of(&s)).unwrap();
    for rel in rels {
        std::fs::write(copies_of(&s).join(rel), "mine\n").unwrap();
    }
    start_team_as(cx, sb, &s, Role::Write, FAST);
    wait_for(cx, "the clashes", |cx| listed(cx, &s) == rels);
    open_sync(cx, &s);
    (s, col)
}

fn listed(cx: &mut TestAppContext, s: &Started) -> Vec<String> {
    s.ws.read_with(cx, |w, _| {
        (w.team_clashes(&s.root).into_iter())
            .map(|c| c.rel)
            .collect()
    })
}

#[gpui_kit::test]
fn a_double_click_settles_one_clash(cx: &mut TestAppContext) {
    use crate::trusted_hosts::mouse_click;
    let sb = Sandbox::new();
    let (s, col) = sync_with_copies(cx, &sb, &["a.txt", "b.txt", "c.txt", "d.txt"]);
    for (id, left) in [
        ("team-keep-theirs", &["b.txt", "c.txt", "d.txt"][..]),
        ("team-use-mine", &["c.txt", "d.txt"][..]),
    ] {
        mouse_click(cx, s.win, (id, 0), 1);
        mouse_click(cx, s.win, (id, 0), 2);
        assert_eq!(
            listed(cx, &s),
            left,
            "the repeat click settled the next row"
        );
    }
    let text = |rel: &str| std::fs::read_to_string(col.path().join(rel)).unwrap();
    assert_eq!(text("b.txt"), "mine\n");
    assert_eq!(text("c.txt"), "theirs\n");
    assert!(copies_of(&s).join("c.txt").exists());
}

#[gpui_kit::test]
fn a_press_never_settles_the_row_that_moved_under_it(cx: &mut TestAppContext) {
    use gpui_kit::{InputEvent as _, MouseButton, MouseDownEvent, MouseUpEvent};
    let sb = Sandbox::new();
    let (s, _col) = sync_with_copies(cx, &sb, &["a.txt", "b.txt", "c.txt"]);
    let second = ("team-keep-theirs", 1usize);
    // The first answer runs only once the test lets it, after the press on the second row.
    let at = cx
        .update_window(s.win, |_, w, cx| {
            w.click(("team-keep-theirs", 0usize), cx);
            let at = w.find(second).bounds().center();
            let down = MouseDownEvent {
                button: MouseButton::Left,
                position: at,
                modifiers: Default::default(),
                click_count: 1,
                first_mouse: false,
            };
            w.dispatch_event(down.to_platform_input(), cx);
            at
        })
        .unwrap();
    assert_eq!(listed(cx, &s), ["a.txt", "b.txt", "c.txt"]);
    frame(cx, s.win);
    assert_eq!(listed(cx, &s), ["b.txt", "c.txt"]);
    let up = MouseUpEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: Default::default(),
        click_count: 1,
    };
    cx.update_window(s.win, |_, w, cx| {
        let under = w.find(second).bounds();
        assert!(under.contains(&at), "the third row is under the pointer");
        w.dispatch_event(up.to_platform_input(), cx);
    })
    .unwrap();
    frame(cx, s.win);
    assert_eq!(
        listed(cx, &s),
        ["b.txt", "c.txt"],
        "the press was on the row that moved away"
    );
    assert!(copies_of(&s).join("c.txt").exists());
}

#[gpui_kit::test]
fn the_keyboard_goes_on_to_the_next_clash(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let (s, _col) = sync_with_copies(cx, &sb, &["a.txt", "b.txt", "c.txt"]);
    let first = ("team-keep-theirs", 0usize);
    let focused = |cx: &mut TestAppContext| {
        frame(cx, s.win);
        cx.update_window(s.win, |_, w, _| w.find(first).focused() == Some(true))
            .unwrap()
    };
    let press = |cx: &mut TestAppContext, key: &str| {
        cx.update_window(s.win, |_, w, cx| w.press(key, cx))
            .unwrap();
        frame(cx, s.win);
    };
    for _ in 0..12 {
        if focused(cx) {
            break;
        }
        press(cx, "tab");
    }
    assert!(focused(cx), "Tab reaches the first answer");
    for left in [&["b.txt", "c.txt"][..], &["c.txt"][..]] {
        press(cx, "space");
        assert_eq!(listed(cx, &s), left);
        assert!(focused(cx), "the next row has the focus");
    }
}
