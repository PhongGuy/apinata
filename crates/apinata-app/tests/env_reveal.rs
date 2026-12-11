//! "Show in file manager" in the collection and global environment editors' menus. The opener
//! is an injected seam, so nothing real is launched.

use crate::support;
use crate::support::Opened as _;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use apinata_app::env_editor::{ENV_MENU_SHOW_IN_FILE_MANAGER, environment_dir};
use apinata_app::global_env_editor::{
    GLOBAL_ENV_MENU_SHOW_IN_FILE_MANAGER, open_global_env_editor,
};
use apinata_app::open_external::{self, FileOpener};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, TestAppContext, WindowOptions};
use support::*;

struct Blank;
impl gpui_kit::Render for Blank {
    fn render(
        &mut self,
        _: &mut gpui_kit::Window,
        _: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        gpui_kit::div()
    }
}

type Opened = Arc<Mutex<Vec<PathBuf>>>;

fn install_opener(cx: &mut TestAppContext) -> (Opened, tempfile::TempDir) {
    let seen = Opened::default();
    let log = seen.clone();
    let opener: FileOpener = Arc::new(move |p, _| log.lock().unwrap().push(p.to_path_buf()));
    let base = tempfile::tempdir().unwrap();
    let b = base.path().to_path_buf();
    cx.update(|cx| open_external::install(opener, b, cx));
    (seen, base)
}

// Opens the "…" menu under `more` and clicks its Show in file manager entry at `ix`.
fn show_from_menu(cx: &mut TestAppContext, win: AnyWindowHandle, more: &'static str, ix: usize) {
    cx.update_window(win, |_, w, cx| w.click(more, cx)).unwrap();
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        let label = w.within("popup-menu").find(ix).label().map(str::to_owned);
        assert_eq!(label.as_deref(), Some("Show in file manager"));
        w.within("popup-menu").click(ix, cx)
    })
    .unwrap();
    cx.run_until_parked();
}

#[test]
fn the_directory_is_known_only_with_an_environment_selected() {
    let root = Path::new("/w/c");
    assert_eq!(environment_dir(root, None), None);
    assert_eq!(
        environment_dir(root, Some("dev")),
        Some(PathBuf::from("/w/c/environments"))
    );
}

#[gpui_kit::test]
fn the_collection_editor_shows_the_environments_folder(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", "name: dev\n"),
    ]);
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _ed) = env_editor(cx, &ws, &root);
    let (seen, _base) = install_opener(cx);
    show_from_menu(cx, win, "env-more", ENV_MENU_SHOW_IN_FILE_MANAGER);
    assert_eq!(*seen.lock().unwrap(), [root.join("environments")]);
}

#[gpui_kit::test]
fn the_global_editor_shows_the_global_environments_folder(cx: &mut TestAppContext) {
    support::init(cx);
    let col = collection();
    let globals = write_tree(&[("g.yml", "name: g\n")]);
    let (_state, ws, _root) = open_dir(cx, &col);
    let dir = globals.path().to_path_buf();
    ws.update(cx, |w, cx| w.set_global_dir(dir.clone(), cx));
    cx.run_until_parked();
    let (win, _) = cx
        .update(|cx| gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| cx.new(|_| Blank)))
        .opened(cx)
        .unwrap();
    let shared = ws.clone();
    let editor = cx
        .update_window(win, |_, w, cx| open_global_env_editor(shared, w, cx))
        .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| {
        editor.update(cx, |e, cx| e.select("g", w, cx))
    })
    .unwrap();
    frame(cx, win);
    let (seen, _base) = install_opener(cx);
    show_from_menu(
        cx,
        win,
        "global-env-more",
        GLOBAL_ENV_MENU_SHOW_IN_FILE_MANAGER,
    );
    assert_eq!(*seen.lock().unwrap(), [dir]);
}
