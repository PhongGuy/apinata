//! The collection's script grants reach an app send, and a refusal is kept on its result.

use crate::support;

use apinata_app::persist::Paths;
use apinata_core::{Outcome, RefusalReason, ScriptCapability, ScriptFs, ScriptTrust};
use gpui_kit::TestAppContext;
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
    let s = started_with(cx, &col, |p| grant(p, &root, packages, fs));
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
