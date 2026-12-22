//! The Contract section's status line describes the source now in the box, never an earlier one.

use crate::contract_cache::{GOOD, ON, PETS, SPEC};
use crate::contract_send::sent;
use crate::support;

use apinata_app::command::{Command, Target};
use apinata_app::config_editor::{ConfigEditor, ConfigSection, ConfigTarget};
use apinata_app::contract_section::ContractSection;
use apinata_core::contract::ContractSetting;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};
use support::Opened as _;
use support::*;

const FOUND: &str = "Description loaded";

fn status(cx: &mut TestAppContext, section: &Entity<ContractSection>) -> Option<String> {
    section.read_with(cx, |s, _| s.status().map(str::to_owned))
}

/// A bare section showing `source`, with a status line from an earlier fetch.
fn section_with_status(
    cx: &mut TestAppContext,
    source: &str,
) -> (
    AnyWindowHandle,
    Entity<SectionHost<ContractSection>>,
    Entity<ContractSection>,
) {
    let (win, host) = host_section(cx, ContractSection::new);
    let s = host.read_with(cx, |h, _| h.view.clone());
    let setting = ContractSetting::new(true, Some(source.into()));
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| s.load(&setting, w, cx))
    })
    .unwrap();
    s.update(cx, |s, cx| {
        s.set_status(Some("the server answered HTTP 404".into()), cx)
    });
    frame(cx, win);
    assert!(present(cx, win, "contract-status"));
    (win, host, s)
}

/// The collection's settings open on the Contract section, with the section itself.
fn contract_editor(
    cx: &mut TestAppContext,
    ws: &Entity<apinata_app::workspace::Workspace>,
    root: &std::path::Path,
) -> (AnyWindowHandle, Entity<ContractSection>) {
    let (ws, root) = (ws.clone(), root.to_path_buf());
    let (win, ed) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| ConfigEditor::new(ws, root, ConfigTarget::Collection, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    ed.update(cx, |e, cx| e.set_section(ConfigSection::Contract, cx));
    cx.run_until_parked();
    frame(cx, win);
    let section = ed
        .read_with(cx, |e, _| e.contract().cloned())
        .expect("the section");
    (win, section)
}

fn press_fetch_again(cx: &mut TestAppContext, win: AnyWindowHandle) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| {
        w.within("config-contract").click("contract-refetch", cx)
    })
    .unwrap();
}

#[gpui_kit::test]
fn typing_another_source_clears_the_status_and_commits_nothing(cx: &mut TestAppContext) {
    let (win, host, s) = section_with_status(cx, "openapi.json");
    replace_input(cx, win, None, "contract-source", "missing.json");
    frame(cx, win);
    assert_eq!(status(cx, &s), None);
    assert!(!present(cx, win, "contract-status"));
    assert_eq!(
        host.read_with(cx, |h, _| h.edits.len()),
        0,
        "no edit, so no fetch"
    );
}

#[gpui_kit::test]
fn a_new_source_from_the_file_clears_the_status_and_an_echo_keeps_it(cx: &mut TestAppContext) {
    let (win, _host, s) = section_with_status(cx, "openapi.json");
    // The snapshot that repeats the source shown leaves the line alone.
    let same = ContractSetting::new(true, Some("openapi.json".into()));
    cx.update_window(win, |_, w, cx| s.update(cx, |s, cx| s.load(&same, w, cx)))
        .unwrap();
    frame(cx, win);
    assert!(status(cx, &s).is_some());
    // A reload that brings another source does not.
    let other = ContractSetting::new(true, Some("other.json".into()));
    cx.update_window(win, |_, w, cx| s.update(cx, |s, cx| s.load(&other, w, cx)))
        .unwrap();
    frame(cx, win);
    assert_eq!(status(cx, &s), None);
}

#[gpui_kit::test]
fn discarding_back_to_the_saved_source_clears_the_line_until_fetched_again(
    cx: &mut TestAppContext,
) {
    let s = sent(cx, GOOD, ON, SPEC, PETS);
    support::init(cx);
    cx.update(apinata_app::keymap::init);
    let (win, section) = contract_editor(cx, &s.ws, &s.root);
    cx.update_window(win, |_, w, _| w.activate_window())
        .unwrap();
    press_fetch_again(cx, win);
    wait_real(cx, |cx| status(cx, &section).is_some());
    assert_eq!(status(cx, &section).as_deref(), Some(FOUND));
    // A missing file, committed and fetched, says it could not be read.
    replace_input(
        cx,
        win,
        Some("config-contract"),
        "contract-source",
        "missing.json",
    );
    cx.run_until_parked();
    assert_eq!(status(cx, &section), None, "typing clears the line");
    cx.update_window(win, |_, w, cx| w.press("enter", cx))
        .unwrap();
    frame(cx, win);
    press_fetch_again(cx, win);
    wait_real(cx, |cx| status(cx, &section).is_some());
    let missing = status(cx, &section).expect("a status");
    assert_ne!(missing, FOUND);
    // Discarding the edit puts the saved file back, and the line about the missing one goes.
    s.ws.update(cx, |w, cx| {
        w.send(&s.root, Command::Revert(Target::Collection), cx)
    });
    frame(cx, win);
    assert_eq!(
        section
            .read_with(cx, |s, cx| s.setting(cx).source)
            .as_deref(),
        Some("openapi.json")
    );
    assert_eq!(status(cx, &section), None, "the line said {missing:?}");
    press_fetch_again(cx, win);
    wait_real(cx, |cx| status(cx, &section).is_some());
    assert_eq!(status(cx, &section).as_deref(), Some(FOUND));
}
