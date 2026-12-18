//! Copy diagnostic info and Open logs folder: reached from the palette and the app menu,
//! one fills the clipboard, the other hands the log folder to the opener.

use crate::support;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use apinata_app::app_menu::{app_menu_index, app_menu_rows, app_menu_submenu_index};
use apinata_app::diagnostics::{CopyDiagnosticInfo, OpenLogsFolder};
use apinata_app::open_external::{self, FileOpener};
use apinata_app::palette::palette_items;
use gpui_kit::{Action as _, TestAppContext};
use support::*;

#[test]
fn both_commands_are_in_the_palette_and_the_menus_help_submenu() {
    let labels: Vec<&str> = palette_items().iter().map(|e| e.label).collect();
    assert!(labels.contains(&"Copy diagnostic info"), "{labels:?}");
    assert!(labels.contains(&"Open logs folder"), "{labels:?}");
    let rows = app_menu_rows();
    assert_eq!(
        rows.last().unwrap(),
        &vec!["Preferences…", "Command palette…", "Help"]
    );
    let help = rows.iter().flatten().count() + rows.len() - 2;
    assert_eq!(app_menu_index(&OpenLogsFolder), Some(help));
    assert_eq!(app_menu_index(&CopyDiagnosticInfo), Some(help));
    assert_eq!(app_menu_submenu_index(&OpenLogsFolder), Some(1));
    assert_eq!(app_menu_submenu_index(&CopyDiagnosticInfo), Some(2));
    assert_eq!(CopyDiagnosticInfo.name(), "apinata::CopyDiagnosticInfo");
}

#[gpui_kit::test]
fn copy_diagnostic_info_fills_the_clipboard(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    cx.dispatch_action(s.win, CopyDiagnosticInfo);
    cx.run_until_parked();
    let text = cx
        .read_from_clipboard()
        .and_then(|c| c.text())
        .expect("copied text");
    assert!(
        text.starts_with(&format!("Apinata {}\n", env!("CARGO_PKG_VERSION"))),
        "{text}"
    );
    assert!(text.contains("\nLog: not started\n"), "{text}");
    assert!(!text.contains(&s.root.display().to_string()), "{text}");
}

#[gpui_kit::test]
fn open_logs_folder_hands_the_profiles_log_folder_to_the_opener(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let seen = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
    let log = seen.clone();
    let opener: FileOpener = Arc::new(move |path, _| log.lock().unwrap().push(path.to_path_buf()));
    let base = tempfile::tempdir().unwrap();
    cx.update(|cx| open_external::install(opener, base.path().to_path_buf(), cx));
    cx.run_until_parked();
    cx.dispatch_action(s.win, OpenLogsFolder);
    cx.run_until_parked();
    let folder = s.files.path().join("logs");
    assert_eq!(*seen.lock().unwrap(), vec![folder.clone()]);
    assert!(folder.is_dir(), "the folder is created before it is shown");
}
