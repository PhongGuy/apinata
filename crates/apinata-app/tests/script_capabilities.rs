//! The collection's script grants reach an app send, and a refusal is kept on its result.

use crate::support;
use crate::support::Opened as _;

use apinata_app::config_editor::ConfigSection;
use apinata_app::keymap::OpenScriptSettings;
use apinata_app::persist::Paths;
use apinata_app::response_pane::ResponsePane;
use apinata_app::tabs::TabKind;
use apinata_core::{Outcome, RefusalReason, ScriptCapability, ScriptFs, ScriptTrust};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, TestAppContext, WindowOptions};
use std::path::Path;
use support::*;
use wiremock::ResponseTemplate;

pub(crate) fn scripted_collection(url: &str, code: &str) -> tempfile::TempDir {
    let a = format!(
        "{}runtime:\n  scripts:\n    - type: before-request\n      code: \"{code}\"\n",
        request("a", &format!("{url}/ok"))
    );
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &a),
        ("data.txt", "d"),
        ("out/keep", ""),
        (
            "node_modules/left-pad/index.js",
            "module.exports = (s) => '-' + s;",
        ),
    ])
}

pub(crate) fn grant(paths: &Paths, root: &Path, packages: bool, fs: ScriptFs) {
    allow_scripts(paths, root);
    ScriptTrust::update(paths.script_trust.clone(), |t| {
        t.set_packages(root, packages);
        t.set_script_fs(root, fs)
    })
    .unwrap()
    .unwrap();
}

/// Grants `code`'s hash, as an earlier accepted grant dialog would have.
pub(crate) fn grant_code(paths: &Paths, root: &Path, code: &str) {
    ScriptTrust::update(paths.script_trust.clone(), |t| {
        t.grant(root, [apinata_core::script_hash(code)])
    })
    .unwrap();
}

fn send(
    cx: &mut TestAppContext,
    code: &str,
    packages: bool,
    fs: ScriptFs,
) -> (
    tempfile::TempDir,
    std::sync::Arc<apinata_core::RequestResult>,
) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = scripted_collection(&server.uri(), code);
    let root = col.path().to_path_buf();
    let s = started_with(cx, &col, |p| {
        grant(p, &root, packages, fs);
        grant_code(p, &root, code);
    });
    let model = sender(cx, &s.ws);
    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    let result = finished(cx, &model);
    (col, result)
}

#[gpui_kit::test]
fn a_read_grant_lets_the_script_read_collection_files(cx: &mut TestAppContext) {
    let code = "if (require('fs').readFileSync('data.txt', 'utf8') !== 'd') throw new Error('bad')";
    let (_col, result) = send(cx, code, false, ScriptFs::Read);
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert!(result.capability_refusals().is_empty());
}

#[gpui_kit::test]
fn a_write_folder_grant_lets_the_script_write_there(cx: &mut TestAppContext) {
    let code = "require('fs').writeFileSync('out/a.txt', 'x')";
    let (col, result) = send(cx, code, false, ScriptFs::ReadWrite("out".into()));
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
    assert_eq!(
        std::fs::read_to_string(col.path().join("out/a.txt")).unwrap(),
        "x"
    );
}

#[gpui_kit::test]
fn a_packages_grant_lets_the_script_load_a_package(cx: &mut TestAppContext) {
    let code = "if (require('left-pad')('a') !== '-a') throw new Error('bad')";
    let (_col, result) = send(cx, code, true, ScriptFs::Off);
    assert_eq!(result.outcome, Outcome::Passed, "{:?}", result.error);
}

#[gpui_kit::test]
fn without_a_grant_a_caught_refusal_is_still_recorded(cx: &mut TestAppContext) {
    let code = "try { require('fs').readFileSync('data.txt') } catch (e) {}";
    let (_col, result) = send(cx, code, false, ScriptFs::Off);
    let refusals = result.capability_refusals();
    assert_eq!(refusals.len(), 1, "{refusals:?}");
    assert_eq!(refusals[0].capability(), ScriptCapability::Files);
    assert_eq!(refusals[0].reason(), RefusalReason::NotGranted);
}

// A trust file that stops loading after the grants were stored must not leak them: the send
// still runs once the user answers Run, but without packages or file access.
#[gpui_kit::test]
fn a_broken_trust_file_grants_no_packages_or_file_access(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let code = "try { require('left-pad') } catch (e) {} try { require('fs').readFileSync('data.txt') } catch (e) {}";
    let col = scripted_collection(&server.uri(), code);
    let root = col.path().to_path_buf();
    let s = started_with(cx, &col, |p| {
        grant(p, &root, true, ScriptFs::Read);
        std::fs::write(&p.script_trust, "not json").unwrap();
    });
    let model = sender(cx, &s.ws);
    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    wait_real(cx, |cx| {
        cx.run_until_parked();
        frame(cx, s.win);
        present(cx, s.win, "script-trust-run")
    });
    cx.update_window(s.win, |_, w, cx| w.click("script-trust-run", cx))
        .unwrap();
    frame(cx, s.win);
    let result = finished(cx, &model);
    let mut refused: Vec<_> = result
        .capability_refusals()
        .iter()
        .map(|r| (r.capability(), r.reason()))
        .collect();
    refused.sort_by_key(|(c, _)| format!("{c:?}"));
    assert_eq!(
        refused,
        [
            (ScriptCapability::Files, RefusalReason::NotGranted),
            (ScriptCapability::Packages, RefusalReason::NotGranted),
        ]
    );
}

fn pane_after_send(
    cx: &mut TestAppContext,
    code: &str,
    fs: ScriptFs,
) -> (
    Started,
    gpui_kit::AnyWindowHandle,
    gpui_kit::Entity<ResponsePane>,
    tempfile::TempDir,
) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = scripted_collection(&server.uri(), code);
    let root = col.path().to_path_buf();
    let s = started_with(cx, &col, |p| {
        grant(p, &root, false, fs);
        grant_code(p, &root, code);
    });
    let model = sender(cx, &s.ws);
    support::init(cx);
    let m = model.clone();
    let (win, pane) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| ResponsePane::new(m, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx));
    finished(cx, &model);
    frame(cx, win);
    (s, win, pane, col)
}

#[gpui_kit::test]
fn a_refused_read_shows_one_notice_and_the_settings_link(cx: &mut TestAppContext) {
    let code = "try { require('fs').readFileSync('data.txt') } catch (e) {} try { require('fs').existsSync('data.txt') } catch (e) {}";
    let (_s, win, pane, _col) = pane_after_send(cx, code, ScriptFs::Off);
    assert_eq!(
        pane.read_with(cx, |p, cx| p.capability_notices(cx)),
        ["A script tried to use files, but file access is off for this collection."]
    );
    assert!(present(cx, win, ("response-capability", 0usize)));
    assert!(!present(cx, win, ("response-capability", 1usize)));
    assert!(present(cx, win, "response-capability-settings"));
}

#[gpui_kit::test]
fn an_uncaught_refusal_shows_the_notice_beside_the_error(cx: &mut TestAppContext) {
    let code = "require('fs').readFileSync('data.txt')";
    let (_s, win, pane, _col) = pane_after_send(cx, code, ScriptFs::Off);
    assert_eq!(
        pane.read_with(cx, |p, cx| p.capability_notices(cx)),
        ["A script tried to use files, but file access is off for this collection."]
    );
    assert!(present(cx, win, ("response-capability", 0usize)));
    assert!(present(cx, win, "response-capability-settings"));
}

#[gpui_kit::test]
fn a_write_under_a_read_grant_says_writing_is_not_allowed(cx: &mut TestAppContext) {
    let code = "try { require('fs').writeFileSync('out/a.txt', 'x') } catch (e) {}";
    let (_s, _win, pane, _col) = pane_after_send(cx, code, ScriptFs::Read);
    assert_eq!(
        pane.read_with(cx, |p, cx| p.capability_notices(cx)),
        ["A script tried to write a file, but writing files is not allowed in this run."]
    );
}

#[gpui_kit::test]
fn a_send_without_refusals_shows_no_notice(cx: &mut TestAppContext) {
    let (_s, win, pane, _col) = pane_after_send(cx, "bru.setVar('a', 1)", ScriptFs::Off);
    assert!(
        pane.read_with(cx, |p, cx| p.capability_notices(cx))
            .is_empty()
    );
    assert!(!present(cx, win, "response-capability-settings"));
}

#[gpui_kit::test]
fn open_script_settings_lands_on_the_script_trust_section(cx: &mut TestAppContext) {
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://127.0.0.1:9/ok")),
    ]);
    let s = started(cx, &col);
    cx.dispatch_action(s.win, OpenScriptSettings);
    cx.run_until_parked();
    frame(cx, s.win);
    let (kind, tab) = s.ws.read_with(cx, |w, _| {
        let t = w.tabs().active().unwrap();
        (t.kind.clone(), t.id)
    });
    assert_eq!(kind, TabKind::Collection);
    let ed = s
        .shell
        .read_with(cx, |v, cx| {
            v.tab_area().read(cx).config_editor(tab).cloned()
        })
        .unwrap();
    assert_eq!(ed.read_with(cx, |e, _| e.section()), ConfigSection::Scripts);
    assert!(present(cx, s.win, "script-packages"));
}
