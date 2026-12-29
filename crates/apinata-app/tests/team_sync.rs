//! Team mode in the app: watched saves push, a conflict opens under the changed-on-disk
//! banner, copies from an earlier run open at start, and closing the window or a
//! collection pushes first.

use crate::git_support::{Sandbox, write};
use crate::support::*;

use std::path::PathBuf;
use std::time::Duration;

use apinata_app::command::{Command, Target};
use apinata_app::snapshot::DiskState;
use apinata_app::tabs::TabKind;
use apinata_app::watch::set::notify_factory;
use apinata_core::GitOptions;
use apinata_core::team::{Identity, Role, TeamAuth, TeamConfig, TeamState};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext, VisualTestContext};

/// `col` as main of a new bare origin, plus a teammate clone at `<sandbox>/mate`.
fn shared(sb: &Sandbox, col: &tempfile::TempDir) -> PathBuf {
    let bare = sb.path().join("origin.git");
    sb.git(
        sb.path(),
        &["init", "-q", "--bare", "-b", "main", "origin.git"],
    );
    sb.git(col.path(), &["init", "-q", "-b", "main"]);
    sb.commit_all(col.path(), "base");
    sb.git(
        col.path(),
        &["remote", "add", "origin", bare.to_str().unwrap()],
    );
    sb.git(col.path(), &["push", "-q", "-u", "origin", "main"]);
    sb.git(sb.path(), &["clone", "-q", bare.to_str().unwrap(), "mate"]);
    bare
}

fn origin_has(sb: &Sandbox, bare: &std::path::Path, rel: &str, text: &str) -> bool {
    let out = std::process::Command::new("git")
        .arg("--git-dir")
        .arg(bare)
        .args(["show", &format!("main:{rel}")])
        .envs(sb.env())
        .output()
        .unwrap();
    out.status.success() && String::from_utf8_lossy(&out.stdout).contains(text)
}

fn copies_dir(s: &Started) -> PathBuf {
    s.files.path().join("conflicts").join("b1")
}
/// The real app over `col` with git and the watcher on, team mode not yet started.
fn app(cx: &mut TestAppContext, sb: &Sandbox, col: &tempfile::TempDir) -> Started {
    cx.executor().allow_parking();
    let s = started(cx, col);
    s.ws.update(cx, |w, cx| {
        w.set_git(Some(sb.options()), cx);
        w.set_watch_factory(Some(notify_factory()), cx);
    });
    s
}

/// Start team mode on `s` and wait for its start pull to settle.
fn start_team(cx: &mut TestAppContext, sb: &Sandbox, s: &Started, debounce: Duration) {
    start_team_with(cx, sb.options(), s, debounce);
}

/// As `start_team`, with the sync loop's git calls run under `options`.
fn start_team_with(cx: &mut TestAppContext, options: GitOptions, s: &Started, debounce: Duration) {
    let config = TeamConfig::new(
        s.root.clone(),
        copies_dir(s),
        TeamAuth::new("http://127.0.0.1:9", "plk_test"),
        Identity::new("Ada", "ada@example.com"),
        Role::Write,
    )
    .base_options(options)
    .debounce_unclamped(debounce);
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| w.start_team(&root, config, None, cx));
    wait_for(cx, "the start pull", |cx| {
        s.ws.read_with(cx, |w, _| {
            w.team_status(&root)
                .is_some_and(|t| t.state == TeamState::Idle)
        })
    });
}

fn team_app(
    cx: &mut TestAppContext,
    sb: &Sandbox,
    col: &tempfile::TempDir,
    debounce: Duration,
) -> Started {
    let s = app(cx, sb, col);
    start_team(cx, sb, &s, debounce);
    s
}

fn collection() -> tempfile::TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/0")),
    ])
}

#[gpui_kit::test]
fn a_watched_save_is_committed_and_pushed_as_the_user(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = collection();
    let bare = shared(&sb, &col);
    let _s = team_app(cx, &sb, &col, Duration::from_millis(50));
    std::fs::write(col.path().join("a.yml"), request("a", "http://x/mine")).unwrap();
    wait_for(cx, "the push", |_| {
        origin_has(&sb, &bare, "a.yml", "x/mine")
    });
}

#[gpui_kit::test]
fn a_conflict_opens_the_local_copy_under_the_changed_on_disk_banner(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = collection();
    let bare = shared(&sb, &col);
    let s = team_app(cx, &sb, &col, Duration::from_millis(50));
    let root = s.root.clone();
    let mate = sb.path().join("mate");
    write(&mate, "a.yml", &request("a", "http://x/theirs"));
    sb.commit_all(&mate, "theirs");
    sb.git(&mate, &["push", "-q"]);
    std::fs::write(col.path().join("a.yml"), request("a", "http://x/mine")).unwrap();
    wait_for(cx, "the copy", |_| copies_dir(&s).join("a.yml").is_file());
    // The copy is kept before the pull resets the tree, so the request can still be missing or
    // cut off on disk; open it once the adopted copy is in the snapshot.
    wait_for(cx, "the copy adopted", |cx| {
        s.ws.read_with(cx, |w, cx| {
            w.request(&root, &ip("a.yml"), cx)
                .is_some_and(|r| r.disk == DiskState::Changed)
        })
    });
    let opened =
        s.ws.update(cx, |w, cx| w.open_item(&root, ip("a.yml"), false, cx));
    assert!(opened.is_some(), "a.yml did not open");
    wait_for(cx, "the banner", |cx| {
        frame(cx, s.win);
        shown(cx, s.win, "banner-changed")
    });
    assert!(
        std::fs::read_to_string(col.path().join("a.yml"))
            .unwrap()
            .contains("x/theirs")
    );
    cx.update_window(s.win, |_, w, cx| w.click("banner-overwrite", cx))
        .unwrap();
    wait_for(cx, "mine pushed", |_| {
        origin_has(&sb, &bare, "a.yml", "x/mine")
    });
    wait_for(cx, "the copy settled", |_| {
        !copies_dir(&s).join("a.yml").exists()
    });
}

/// A `git` first on the PATH that holds the reset of a conflicted pull in `col` until
/// `<gate>/go` exists. It first leaves `a.yml` cut off, as git does halfway, and touches
/// `<gate>/waiting`. A conflict marker in `a.yml` at any git call leaves `<gate>/marker`.
#[cfg(unix)]
fn held_reset(gate: &std::path::Path, col: &std::path::Path, theirs: &str) -> std::ffi::OsString {
    use std::os::unix::fs::PermissionsExt as _;
    let path = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|d| d.join("git"))
        .find(|g| g.is_file())
        .unwrap();
    let bin = gate.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    // Cut inside the quoted URL, so the half that is there does not parse.
    let cut = theirs.find("theirs").unwrap() + 2;
    std::fs::write(gate.join("cut"), &theirs[..cut]).unwrap();
    // The folder is compared too: the replay of my commits runs in a worktree of its own.
    const BODY: &str = r#"#!/bin/sh
case " $* " in *" reset -q --keep "*)
  if [ . -ef '@COL@' ] && [ ! -e '@GATE@/waiting' ]; then
    cp '@COL@/a.yml' '@GATE@/whole'
    rm -f '@COL@/a.yml'
    cat '@GATE@/cut' > '@COL@/a.yml'
    touch '@GATE@/waiting'
    i=0
    while [ ! -e '@GATE@/go' ] && [ $i -lt 1200 ]; do sleep 0.05; i=$((i+1)); done
    cp '@GATE@/whole' '@COL@/a.yml'
    '@REAL@' update-index -q --refresh
  fi;;
esac
if grep -qE '^(<<<<<<<|=======|>>>>>>>)' '@COL@/a.yml' 2>/dev/null; then touch '@GATE@/marker'; fi
exec '@REAL@' "$@"
"#;
    let script = BODY
        .replace("@COL@", col.to_str().unwrap())
        .replace("@GATE@", gate.to_str().unwrap())
        .replace("@REAL@", real.to_str().unwrap());
    let wrapper = bin.join("git");
    std::fs::write(&wrapper, script).unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path))).unwrap()
}

/// No git call of the pull found a conflict marker in `a.yml`, and none is there now.
#[cfg(unix)]
fn assert_no_marker(gate: &std::path::Path, col: &std::path::Path) {
    assert!(!gate.join("marker").exists(), "a.yml held a marker");
    let text = std::fs::read_to_string(col.join("a.yml")).unwrap();
    assert!(!text.contains("<<<<<<<"), "{text}");
}

fn tab_open(cx: &mut TestAppContext, s: &Started, item: &str) -> bool {
    s.ws.read_with(cx, |w, _| {
        (w.tabs().entries().iter())
            .any(|e| e.root == s.root && e.kind == TabKind::Request(ip(item)))
    })
}

// The reset is held halfway until the workspace has seen the file it cut off, so the broken
// tree has every chance to reach the open tab.
#[cfg(unix)]
#[gpui_kit::test]
fn an_open_request_keeps_its_tab_through_a_conflicted_pull(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = collection();
    shared(&sb, &col);
    let s = app(cx, &sb, &col);
    let root = s.root.clone();
    let gate = sb.path().join("gate");
    let theirs = request("a", "http://x/theirs");
    let options = (sb.options()).env("PATH", held_reset(&gate, col.path(), &theirs));
    start_team_with(cx, options, &s, Duration::from_millis(50));
    let opened =
        s.ws.update(cx, |w, cx| w.open_item(&root, ip("a.yml"), false, cx));
    assert!(opened.is_some(), "a.yml did not open");
    let mate = sb.path().join("mate");
    write(&mate, "a.yml", &theirs);
    sb.commit_all(&mate, "theirs");
    sb.git(&mate, &["push", "-q"]);
    std::fs::write(col.path().join("a.yml"), request("a", "http://x/mine")).unwrap();
    wait_for(cx, "the reset to stop halfway", |_| {
        gate.join("waiting").exists()
    });
    // An earlier event of the pull may hold reloads already, so the watcher gets its time.
    settle(cx);
    wait_for(cx, "the broken file to reach the workspace", |cx| {
        s.ws.read_with(cx, |w, cx| {
            w.reloads_held(&root) || w.request(&root, &ip("a.yml"), cx).is_none()
        })
    });
    // A cut-off file would turn the tab into one for a broken file, so look while git is held.
    assert!(tab_open(cx, &s, "a.yml"), "the cut-off file took the tab");
    std::fs::write(gate.join("go"), "").unwrap();
    wait_for(cx, "the copy adopted", |cx| {
        s.ws.read_with(cx, |w, cx| {
            w.request(&root, &ip("a.yml"), cx)
                .is_some_and(|r| r.disk == DiskState::Changed)
        })
    });
    assert_no_marker(&gate, col.path());
    assert!(tab_open(cx, &s, "a.yml"), "the tab on a.yml closed");
    wait_for(cx, "the banner", |cx| {
        frame(cx, s.win);
        shown(cx, s.win, "banner-changed")
    });
}

// Unsaved edits on top of the conflicted save must outlive the broken tree too.
#[cfg(unix)]
#[gpui_kit::test]
fn unsaved_edits_survive_a_conflicted_pull(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = collection();
    shared(&sb, &col);
    let s = app(cx, &sb, &col);
    let root = s.root.clone();
    let gate = sb.path().join("gate");
    let theirs = request("a", "http://x/theirs");
    let options = (sb.options()).env("PATH", held_reset(&gate, col.path(), &theirs));
    start_team_with(cx, options, &s, Duration::from_millis(50));
    let opened =
        s.ws.update(cx, |w, cx| w.open_item(&root, ip("a.yml"), false, cx));
    assert!(opened.is_some(), "a.yml did not open");
    let mate = sb.path().join("mate");
    write(&mate, "a.yml", &theirs);
    sb.commit_all(&mate, "theirs");
    sb.git(&mate, &["push", "-q"]);
    s.ws.update(cx, |w, cx| {
        w.send(&root, edit_url("a.yml", "http://x/mine"), cx);
        w.send(&root, Command::Save(Target::Request(ip("a.yml"))), cx);
        w.send(&root, edit_url("a.yml", "http://x/draft"), cx);
    });
    wait_for(cx, "the reset to stop halfway", |_| {
        gate.join("waiting").exists()
    });
    // An earlier event of the pull may hold reloads already, so the watcher gets its time.
    settle(cx);
    wait_for(cx, "the broken file to reach the workspace", |cx| {
        s.ws.read_with(cx, |w, cx| {
            w.reloads_held(&root)
                || (w.request(&root, &ip("a.yml"), cx)).is_none_or(|r| r.disk == DiskState::Broken)
        })
    });
    // A cut-off file would turn the tab into one for a broken file, so look while git is held.
    assert!(tab_open(cx, &s, "a.yml"), "the cut-off file took the tab");
    let held =
        s.ws.read_with(cx, |w, cx| w.request(&root, &ip("a.yml"), cx).unwrap());
    assert_eq!(held.url, "http://x/draft", "the draft during the reset");
    assert!(held.disk != DiskState::Broken, "the cut-off file was read");
    std::fs::write(gate.join("go"), "").unwrap();
    wait_for(cx, "the pull to settle", |cx| {
        s.ws.read_with(cx, |w, cx| {
            w.request(&root, &ip("a.yml"), cx)
                .is_some_and(|r| r.disk == DiskState::Changed)
        })
    });
    assert_no_marker(&gate, col.path());
    assert!(tab_open(cx, &s, "a.yml"), "the tab on a.yml closed");
    let view =
        s.ws.read_with(cx, |w, cx| w.request(&root, &ip("a.yml"), cx).unwrap());
    assert!(view.dirty, "the unsaved edit was lost");
    assert_eq!(view.url, "http://x/draft");
}

#[gpui_kit::test]
fn copies_left_from_an_earlier_run_open_when_team_mode_starts(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = collection();
    shared(&sb, &col);
    let s = app(cx, &sb, &col);
    let root = s.root.clone();
    std::fs::create_dir_all(copies_dir(&s)).unwrap();
    std::fs::write(copies_dir(&s).join("a.yml"), request("a", "http://x/mine")).unwrap();
    start_team(cx, &sb, &s, Duration::from_millis(50));
    s.ws.update(cx, |w, cx| {
        w.open_item(&root, ip("a.yml"), false, cx);
    });
    wait_for(cx, "the banner", |cx| {
        frame(cx, s.win);
        shown(cx, s.win, "banner-changed")
    });
}

#[gpui_kit::test]
fn a_settled_copy_in_a_folder_leaves_no_empty_folder_behind(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("f/a.yml", &request("a", "http://x/0")),
    ]);
    shared(&sb, &col);
    let s = app(cx, &sb, &col);
    let root = s.root.clone();
    std::fs::create_dir_all(copies_dir(&s).join("f")).unwrap();
    std::fs::write(
        copies_dir(&s).join("f").join("a.yml"),
        request("a", "http://x/mine"),
    )
    .unwrap();
    start_team(cx, &sb, &s, Duration::from_millis(50));
    s.ws.update(cx, |w, cx| {
        w.open_item(&root, ip("f/a.yml"), false, cx);
    });
    wait_for(cx, "the banner", |cx| {
        frame(cx, s.win);
        shown(cx, s.win, "banner-changed")
    });
    cx.update_window(s.win, |_, w, cx| w.click("banner-overwrite", cx))
        .unwrap();
    wait_for(cx, "the copy settled", |_| {
        !copies_dir(&s).join("f").join("a.yml").exists()
    });
    assert!(!copies_dir(&s).join("f").exists());
}

#[gpui_kit::test]
fn closing_the_window_pushes_before_it_closes(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = collection();
    let bare = shared(&sb, &col);
    let s = team_app(cx, &sb, &col, Duration::from_secs(60));
    std::fs::write(col.path().join("b.yml"), request("b", "http://x/b")).unwrap();
    let closed_at_once = VisualTestContext::from_window(s.win, cx).simulate_close();
    assert!(!closed_at_once, "the close waits for the flush");
    wait_for(cx, "the window to close", |cx| {
        cx.update(|cx| cx.windows().is_empty())
    });
    assert!(
        origin_has(&sb, &bare, "b.yml", "x/b"),
        "pushed before the window went"
    );
}

#[gpui_kit::test]
fn closing_a_team_window_cancels_an_unsent_send_before_it_pushes(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    http_ready(cx);
    let server = mock_server(cx, wiremock::ResponseTemplate::new(200));
    let col = collection_for(&server.uri(), "");
    let _bare = shared(&sb, &col);
    let s = team_app(cx, &sb, &col, Duration::from_secs(60));
    let tab = open_tab(cx, &s.ws, &s.root, "a.yml");
    frame(cx, s.win);
    let model = editor_of(cx, &s, tab).read_with(cx, |e, _| e.send_model().clone());
    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    let closed_at_once = VisualTestContext::from_window(s.win, cx).simulate_close();
    assert!(!closed_at_once, "the close waits for the flush");
    assert!(!model.read_with(cx, |m, _| m.is_planning()));
    wait_for(cx, "the window to close", |cx| {
        cx.update(|cx| cx.windows().is_empty())
    });
    assert_eq!(served(cx, &server), Vec::<String>::new());
}

#[gpui_kit::test]
fn a_close_that_saves_unsaved_edits_pushes_them_before_it_closes(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = collection();
    let bare = shared(&sb, &col);
    let s = team_app(cx, &sb, &col, Duration::from_secs(60));
    s.ws.update(cx, |w, cx| {
        w.send(&s.root, edit_url("a.yml", "http://x/saved"), cx)
    });
    cx.run_until_parked();
    assert!(!VisualTestContext::from_window(s.win, cx).simulate_close());
    cx.run_until_parked();
    assert!(confirm_open(cx), "the unsaved edit prompts");
    answer_confirm(cx, "confirm-save");
    wait_for(cx, "the window to close", |cx| {
        cx.update(|cx| cx.windows().is_empty())
    });
    assert!(
        origin_has(&sb, &bare, "a.yml", "x/saved"),
        "the saved edit was pushed first"
    );
}

#[gpui_kit::test]
fn closing_a_collection_pushes_its_pending_save(cx: &mut TestAppContext) {
    let sb = Sandbox::new();
    let col = collection();
    let bare = shared(&sb, &col);
    let s = team_app(cx, &sb, &col, Duration::from_secs(60));
    std::fs::write(col.path().join("b.yml"), request("b", "http://x/b")).unwrap();
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| w.close(&root, cx));
    wait_for(cx, "the closed collection's push", |_| {
        origin_has(&sb, &bare, "b.yml", "x/b")
    });
}

const DEV_HOST: &str =
    "name: dev\nvariables:\n  - name: host\n    value: base\n  - name: token\n    secret: true\n";

fn renames_of(
    cx: &mut TestAppContext,
    s: &Started,
) -> Option<apinata_app::team_renames::RenameRows> {
    s.ws.read_with(cx, |w, _| w.team_renames(&s.root))
}

fn pending(cx: &mut TestAppContext, s: &Started) -> Option<apinata_core::PullRange> {
    s.ws.read_with(cx, |w, _| w.team_sync(&s.root))
        .and_then(|t| t.pending_renames())
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_pull_with_nothing_to_move_clears_its_range(cx: &mut TestAppContext) {
    let (sb, col) = (Sandbox::new(), collection());
    shared(&sb, &col);
    let s = app(cx, &sb, &col);
    start_team(cx, &sb, &s, Duration::from_millis(50));
    let mate = sb.path().join("mate");
    write(&mate, "b.yml", &request("b", "http://x/b"));
    sb.commit_all(&mate, "theirs");
    sb.git(&mate, &["push", "-q"]);
    s.ws.read_with(cx, |w, _| w.team_sync(&s.root))
        .unwrap()
        .remote_moved(None);
    wait_for(cx, "the pull", |_| col.path().join("b.yml").is_file());
    wait_for(cx, "the range to clear", |cx| pending(cx, &s).is_none());
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_rename_held_back_by_a_clash_keeps_the_range_and_is_offered_after_keep_theirs(
    cx: &mut TestAppContext,
) {
    let (sb, col) = (Sandbox::new(), collection());
    std::fs::create_dir_all(col.path().join("environments")).unwrap();
    std::fs::write(col.path().join("environments/dev.yml"), DEV_HOST).unwrap();
    shared(&sb, &col);
    http_ready(cx);
    let (s, store) = crate::support::team::team_started(cx, &sb, &col, |_, _| {});
    let c = apinata_core::Collection::open(col.path()).unwrap();
    apinata_core::SecretStore::set(&*store, &c.secret_key("dev", "token"), "t1").unwrap();
    start_team(cx, &sb, &s, Duration::from_millis(50));
    let mate = sb.path().join("mate");
    std::fs::remove_file(mate.join("environments/dev.yml")).unwrap();
    write(
        &mate,
        "environments/staging.yml",
        &DEV_HOST.replace("dev", "staging").replace("base", "theirs"),
    );
    sb.commit_all(&mate, "rename");
    sb.git(&mate, &["push", "-q"]);
    std::fs::write(
        col.path().join("environments/dev.yml"),
        DEV_HOST.replace("base", "mine"),
    )
    .unwrap();
    wait_for(cx, "the copy", |_| {
        copies_dir(&s).join("environments/dev.yml").is_file()
    });
    wait_for(cx, "the held ask", |cx| {
        renames_of(cx, &s).is_some_and(|r| r.held_back() == 1)
    });
    assert!(renames_of(cx, &s).unwrap().open_rows().is_empty());
    assert!(
        pending(cx, &s).is_some(),
        "a held-back rename keeps its range"
    );
    let task = s.ws.update(cx, |w, cx| {
        w.settle_clash(
            &s.root,
            "environments/dev.yml",
            apinata_app::workspace::ClashAnswer::KeepTheirs,
            cx,
        )
    });
    cx.foreground_executor().block_test(task).unwrap();
    wait_for(cx, "the offer", |cx| {
        renames_of(cx, &s).is_some_and(|r| r.open_rows().len() == 1)
    });
    assert!(pending(cx, &s).is_some());
}
