//! The Changes dialog's stage controls: checkbox rows, the summary, stage all, the busy guard
//! and keyboard.

use crate::git_support;
use crate::h;
use crate::support;

use std::path::PathBuf;

use apinata_app::changes_dialog::{Notice, left_out_text};
use apinata_app::git_status::GitStage::{Both, Staged, Unstaged};
use git_support::{Sandbox, write};
use gpui_kit::{AppContext as _, TestAppContext, VisualTestContext, px, size};
use h::*;
use support::*;

fn cached(sb: &Sandbox, col: &tempfile::TempDir) -> String {
    sb.git(col.path(), &["diff", "--cached", "--name-only"])
        .trim()
        .replace('\n', ",")
}

#[gpui_kit::test]
fn rows_show_their_stage_state_and_the_summary_counts(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = changed(&sb);
    sb.git(col.path(), &["add", "a.yml"]);
    let s = git_started(cx, &sb, &col);
    open_on(cx, &s, col.path());
    assert_eq!(stages(cx), [Staged, Unstaged]);
    assert_eq!(
        label(cx, &s, "changes-summary").as_deref(),
        Some("1 staged of 2")
    );
    assert!(!present(cx, s.win, ("changes-partly", 0usize)));
}

#[gpui_kit::test]
fn a_checkbox_click_stages_and_unstages_that_file(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = changed(&sb);
    let s = git_started(cx, &sb, &col);
    open_on(cx, &s, col.path());
    click(cx, &s, ("changes-stage", 1usize));
    idle(cx, &s);
    wait_for(cx, "staged", |cx| stages(cx) == [Unstaged, Staged]);
    assert_eq!(cached(&sb, &col), "new.yml");
    assert_eq!(
        label(cx, &s, "changes-summary").as_deref(),
        Some("1 staged of 2")
    );
    click(cx, &s, ("changes-stage", 1usize));
    idle(cx, &s);
    wait_for(cx, "unstaged", |cx| stages(cx) == [Unstaged, Unstaged]);
    assert_eq!(cached(&sb, &col), "");
}

#[gpui_kit::test]
fn a_partly_staged_file_is_unchecked_says_so_and_a_click_stages_the_rest(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = changed(&sb);
    sb.git(col.path(), &["add", "a.yml"]);
    write(col.path(), "a.yml", &request("a", "http://x/again"));
    let s = git_started(cx, &sb, &col);
    open_on(cx, &s, col.path());
    assert_eq!(stages(cx), [Both, Unstaged]);
    assert!(present(cx, s.win, ("changes-partly", 0usize)));
    click(cx, &s, ("changes-stage", 0usize));
    idle(cx, &s);
    wait_for(cx, "fully staged", |cx| stages(cx)[0] == Staged);
    assert_eq!(sb.git(col.path(), &["diff", "--name-only"]).trim(), "");
}

#[gpui_kit::test]
fn stage_all_and_unstage_all_flip_on_one_button(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = changed(&sb);
    let s = git_started(cx, &sb, &col);
    open_on(cx, &s, col.path());
    click(cx, &s, "changes-toggle-all");
    idle(cx, &s);
    wait_for(cx, "all staged", |cx| stages(cx) == [Staged, Staged]);
    assert_eq!(cached(&sb, &col), "a.yml,new.yml");
    click(cx, &s, "changes-toggle-all");
    idle(cx, &s);
    wait_for(cx, "none staged", |cx| stages(cx) == [Unstaged, Unstaged]);
}

#[gpui_kit::test]
fn stage_all_leaves_a_repository_out_and_ticking_it_stages_it(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = changed(&sb);
    write(col.path(), "own/n.txt", "n\n");
    let own = col.path().join("own");
    sb.git(&own, &["init", "-q", "-b", "main"]);
    sb.commit_all(&own, "own");
    let s = git_started(cx, &sb, &col);
    open_on(cx, &s, col.path());
    assert!(present(cx, s.win, ("changes-repository", 2usize)));
    assert!(!present(cx, s.win, ("changes-repository", 1usize)));
    assert_eq!(
        label(cx, &s, ("changes-repository", 2usize)).as_deref(),
        Some("A git repository of its own; Stage all leaves it out")
    );
    click(cx, &s, "changes-toggle-all");
    idle(cx, &s);
    wait_for(cx, "the rest staged", |cx| {
        stages(cx) == [Staged, Staged, Unstaged]
    });
    assert_eq!(cached(&sb, &col), "a.yml,new.yml");
    // All that Stage all takes is staged, so it now unstages.
    click(cx, &s, "changes-toggle-all");
    idle(cx, &s);
    wait_for(cx, "nothing staged", |cx| {
        stages(cx) == [Unstaged, Unstaged, Unstaged]
    });
    click(cx, &s, ("changes-stage", 2usize));
    idle(cx, &s);
    wait_for(cx, "the folder staged", |_| cached(&sb, &col) == "own");
}

#[gpui_kit::test]
fn stage_all_keeps_what_was_staged_under_a_repository(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = changed(&sb);
    write(col.path(), "own/n.txt", "n\n");
    sb.git(col.path(), &["add", "own"]);
    sb.git(col.path(), &["commit", "-q", "-m", "own", "--", "own"]);
    sb.git(&col.path().join("own"), &["init", "-q", "-b", "main"]);
    // The team is to lose the folder; the person keeps it as a repository.
    sb.git(col.path(), &["rm", "-q", "-r", "--cached", "own"]);
    let s = git_started(cx, &sb, &col);
    open_on(cx, &s, col.path());
    assert_eq!(stages(cx), [Unstaged, Unstaged, Unstaged, Staged]);
    click(cx, &s, "changes-toggle-all");
    idle(cx, &s);
    wait_for(cx, "the rest staged", |_| {
        cached(&sb, &col).contains("a.yml")
    });
    assert_eq!(cached(&sb, &col), "a.yml,new.yml,own/n.txt");
    wait_for(cx, "the rows", |cx| {
        stages(cx) == [Staged, Staged, Unstaged, Staged]
    });
}

#[gpui_kit::test]
fn stage_all_says_why_it_stops_at_a_moved_folder(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = changed(&sb);
    write(col.path(), "api/r.yml", &request("r", "http://x/r"));
    sb.git(col.path(), &["add", "api"]);
    sb.git(col.path(), &["commit", "-q", "-m", "api", "--", "api"]);
    std::fs::rename(col.path().join("api"), col.path().join("renamed")).unwrap();
    let renamed = col.path().join("renamed");
    sb.git(&renamed, &["init", "-q", "-b", "main"]);
    let index = sb.git(col.path(), &["ls-files", "-s"]);
    let s = git_started(cx, &sb, &col);
    open_on(cx, &s, col.path());
    click(cx, &s, "changes-toggle-all");
    idle(cx, &s);
    assert_eq!(
        label(cx, &s, "changes-notice").as_deref(),
        Some(
            "Nothing was staged: api/r.yml is missing from its place, and the same file is in \
             renamed, which is a git repository of its own and is left out. Going on would stage \
             only that it is gone. If you renamed the folder, rename it back, or move \
             renamed/.git to a folder outside your collection's git repository. Either way, \
             everything in the folder is part of the next commit, so first move out what should \
             stay yours. If the file should go, stage it by its own name."
        )
    );
    assert_eq!(sb.git(col.path(), &["ls-files", "-s"]), index);
}

#[gpui_kit::test]
fn a_second_toggle_while_one_runs_is_ignored(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = changed(&sb);
    let s = git_started(cx, &sb, &col);
    open_on(cx, &s, col.path());
    view(cx).update(cx, |v, cx| {
        v.toggle(0, cx);
        assert!(v.busy());
        v.toggle(1, cx);
    });
    idle(cx, &s);
    wait_for(cx, "the first file staged", |cx| {
        stages(cx) == [Staged, Unstaged]
    });
    assert_eq!(cached(&sb, &col), "a.yml");
}

#[gpui_kit::test]
fn space_toggles_the_selected_row(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = changed(&sb);
    let s = git_started(cx, &sb, &col);
    open_on(cx, &s, col.path());
    cx.update_window(s.win, |_, w, cx| {
        use gpui_kit::test::TestWindowExt as _;
        w.click(("changes-file", 1usize), cx)
    })
    .unwrap();
    cx.simulate_keystrokes(s.win, "space");
    idle(cx, &s);
    wait_for(cx, "the second file staged", |cx| {
        stages(cx) == [Unstaged, Staged]
    });
}

#[gpui_kit::test]
fn an_unborn_repository_stages_from_the_dialog(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/a")),
    ]);
    sb.git(col.path(), &["init", "-q", "-b", "main"]);
    let s = git_started(cx, &sb, &col);
    open_on(cx, &s, col.path());
    click(cx, &s, "changes-toggle-all");
    idle(cx, &s);
    wait_for(cx, "staged", |cx| stages(cx).iter().all(|s| *s == Staged));
}

#[gpui_kit::test]
fn the_quiet_and_empty_states_have_no_controls(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = changed(&sb);
    let s = git_started(cx, &sb, &col);
    open_on(cx, &s, col.path());
    assert!(present(cx, s.win, "changes-toggle-all"));
    s.ws.update(cx, |w, cx| w.set_git(None, cx));
    frame(cx, s.win);
    assert!(present(cx, s.win, "changes-quiet"));
    assert!(!present(cx, s.win, "changes-toggle-all"));
    assert!(!present(cx, s.win, "changes-summary"));
}

/// In the middle of a merge: `a.yml` is unmerged and `b.yml` edited; rows in that order.
fn merging(sb: &Sandbox) -> tempfile::TempDir {
    merging_beside(sb, |_| {})
}

/// [`merging`] in a collection that `prepare` changed before the branches part.
fn merging_beside(sb: &Sandbox, prepare: impl FnOnce(&std::path::Path)) -> tempfile::TempDir {
    let col = committed(
        sb,
        &[
            ("opencollection.yml", ROOT),
            ("a.yml", &request("a", "http://x/a")),
            ("b.yml", &request("b", "http://x/b")),
        ],
    );
    prepare(col.path());
    sb.git(col.path(), &["checkout", "-q", "-b", "side"]);
    write(col.path(), "a.yml", &request("a", "http://x/side"));
    sb.commit_all(col.path(), "side");
    sb.git(col.path(), &["checkout", "-q", "main"]);
    write(col.path(), "a.yml", &request("a", "http://x/main"));
    sb.commit_all(col.path(), "main");
    sb.git_fails(col.path(), &["merge", "side"]);
    write(col.path(), "b.yml", &request("b", "http://x/changed"));
    col
}

fn is_unmerged(sb: &Sandbox, col: &tempfile::TempDir, file: &str) -> bool {
    !sb.git(col.path(), &["ls-files", "-u", "--", file])
        .is_empty()
}

#[gpui_kit::test]
fn stage_all_names_the_conflict_it_left_out(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = merging(&sb);
    let s = git_started(cx, &sb, &col);
    open_on(cx, &s, col.path());
    click(cx, &s, "changes-toggle-all");
    idle(cx, &s);
    wait_for(cx, "b.yml staged", |cx| stages(cx) == [Unstaged, Staged]);
    assert!(is_unmerged(&sb, &col, "a.yml"));
    let notice = view(cx).read_with(cx, |v, _| v.notice().cloned());
    let want = Notice::LeftOut {
        conflicts: vec!["a.yml".into()],
        submodules: None,
    };
    assert_eq!(notice, Some(want));
    assert_eq!(
        label(cx, &s, "changes-notice").as_deref(),
        Some(
            "a.yml still has a conflict, so Stage all left it out. Resolve it, then tick its box."
        )
    );
    // Ticking its box is how a person says it is resolved.
    click(cx, &s, ("changes-stage", 0usize));
    idle(cx, &s);
    wait_for(cx, "both staged", |cx| stages(cx) == [Staged, Staged]);
    assert!(!is_unmerged(&sb, &col, "a.yml"));
    assert_eq!(view(cx).read_with(cx, |v, _| v.notice().cloned()), None);
}

#[gpui_kit::test]
fn stage_all_names_the_submodule_it_left_out(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = changed(&sb);
    sb.left_behind_submodule(col.path(), "sub");
    let s = git_started(cx, &sb, &col);
    open_on(cx, &s, col.path());
    click(cx, &s, "changes-toggle-all");
    idle(cx, &s);
    wait_for(cx, "the files staged", |cx| stages(cx) == [Staged, Staged]);
    assert_eq!(cached(&sb, &col), "a.yml,new.yml");
    let text = label(cx, &s, "changes-notice").unwrap();
    assert!(
        text.starts_with("Left out: sub. This submodule is at another commit"),
        "{text}"
    );
}

/// A commit from here on finds nothing that I moved, so this is the last chance to say it.
#[gpui_kit::test]
fn stage_all_says_when_a_submodule_may_lack_the_teams_update(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = changed(&sb);
    let ids = sb.left_behind_submodule(col.path(), "sub");
    for (ago, to) in [(5000, &ids[2]), (4000, &ids[0])] {
        sb.git_ago(ago, &col.path().join("sub"), &["checkout", "-q", to]);
    }
    let s = git_started(cx, &sb, &col);
    open_on(cx, &s, col.path());
    click(cx, &s, "changes-toggle-all");
    idle(cx, &s);
    wait_for(cx, "the files staged", |cx| stages(cx) == [Staged, Staged]);
    assert_eq!(cached(&sb, &col), "a.yml,new.yml,sub");
    assert_eq!(
        label(cx, &s, "changes-notice").as_deref(),
        Some("Staged sub at your version, which may not include your team's last update of it.")
    );
}

#[gpui_kit::test]
fn stage_all_names_a_conflict_and_a_submodule(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let mut ids = Vec::new();
    let col = merging_beside(&sb, |root| ids = sb.left_behind_submodule(root, "sub"));
    // The commits above took the folder's version. The merge brings in the team's.
    let entry = format!("160000,{},sub", ids[1]);
    sb.git(col.path(), &["update-index", "--cacheinfo", &entry]);
    let s = git_started(cx, &sb, &col);
    open_on(cx, &s, col.path());
    click(cx, &s, "changes-toggle-all");
    idle(cx, &s);
    wait_for(cx, "b.yml staged", |cx| stages(cx) == [Unstaged, Staged]);
    let text = label(cx, &s, "changes-notice").unwrap();
    let want = "a.yml still has a conflict, so Stage all left it out. Resolve it, then tick its box. \
                Left out: sub. This submodule is at another commit";
    assert!(text.starts_with(want), "{text}");
}

#[gpui_kit::test]
fn the_button_unstages_when_only_conflicts_are_left(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = merging(&sb);
    let s = git_started(cx, &sb, &col);
    open_on(cx, &s, col.path());
    click(cx, &s, "changes-toggle-all");
    idle(cx, &s);
    wait_for(cx, "b.yml staged", |cx| stages(cx) == [Unstaged, Staged]);
    click(cx, &s, "changes-toggle-all");
    idle(cx, &s);
    wait_for(cx, "b.yml unstaged", |cx| {
        stages(cx) == [Unstaged, Unstaged]
    });
    assert!(is_unmerged(&sb, &col, "a.yml"));
}

#[test]
fn the_left_out_text_counts_the_other_files() {
    let text = |names: &[&str]| left_out_text(&names.iter().map(PathBuf::from).collect::<Vec<_>>());
    assert_eq!(
        text(&["a.yml", "b.yml"]),
        "a.yml and 1 more file still have conflicts, so Stage all left them out. Resolve them, \
         then tick their boxes."
    );
    assert_eq!(
        text(&["a.yml", "b.yml", "c.yml"]),
        "a.yml and 2 more files still have conflicts, so Stage all left them out. Resolve them, \
         then tick their boxes."
    );
}

/// The Changes dialog of a merge in a `width` by `height` window at `zoom`, just after Stage
/// all left the conflicted file out.
fn left_out_at(
    cx: &mut TestAppContext,
    width: f32,
    height: f32,
    zoom: f32,
) -> (Sandbox, tempfile::TempDir, Started) {
    let sb = Sandbox::new();
    let col = merging(&sb);
    let s = git_started(cx, &sb, &col);
    open_on(cx, &s, col.path());
    click(cx, &s, "changes-toggle-all");
    idle(cx, &s);
    wait_for(cx, "b.yml staged", |cx| stages(cx) == [Unstaged, Staged]);
    set_prefs(cx, |p| p.zoom = zoom);
    let window = size(px(width), px(height));
    VisualTestContext::from_window(s.win, cx).simulate_resize(window);
    frame(cx, s.win);
    frame(cx, s.win);
    (sb, col, s)
}

#[gpui_kit::test]
fn a_small_window_shows_the_whole_left_out_notice(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    for zoom in [1.0, 2.0] {
        let (_sb, _col, s) = left_out_at(cx, 640., 480., zoom);
        cx.update_window(s.win, |_, w, _| {
            let notice = w.find("changes-notice");
            let (text, notice) = (notice.label().unwrap().to_owned(), notice.bounds());
            // The short note above it is one line of the same small text.
            let line = w.find("changes-push-note").bounds().size.height;
            let small = apinata_app::style::TEXT_SMALL.to_pixels(w.rem_size());
            let rows = wrapped_rows(w, &text, small, notice.size.width).len() as f32;
            assert!(rows > 1., "{zoom}: the text wraps");
            assert!(
                (notice.size.height - line * rows).abs() < px(1.),
                "{zoom}: {notice:?} holds {rows} lines of {line:?}"
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn the_left_out_notice_keeps_the_footer_in_a_small_window(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    for (width, height) in [(1000., 500.), (640., 480.)] {
        let (_sb, _col, s) = left_out_at(cx, width, height, 1.0);
        cx.update_window(s.win, |_, w, _| {
            for id in ["changes-notice", "changes-close", "changes-commit"] {
                let b = w.find(id).bounds();
                assert!(
                    b.bottom() <= px(height),
                    "{id} at {b:?} in {width}x{height}"
                );
            }
        })
        .unwrap();
    }
}
