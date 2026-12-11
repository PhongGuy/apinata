//! What a granted run loads for the first time is recorded once it ends, from every kind of
//! run, and a recorded module changed under a granted run is refused with a notice.

use crate::script_capabilities::{grant, grant_code};
use crate::support;
use crate::support::Opened as _;

use apinata_app::download_model::DownloadModel;
use apinata_app::load_model::{LoadBound, LoadModel};
use apinata_app::response_pane::ResponsePane;
use apinata_app::runner_model::RunnerModel;
use apinata_core::{ItemPath, RefusalReason, ScriptFs, ScriptTrust, TagFilter};
use gpui_kit::{AppContext as _, TestAppContext, WindowOptions};
use support::*;
use wiremock::ResponseTemplate;

const LOADS: &str = "require('./lib/m.js')";
const REWRITES: &str = "const fs = require('fs'); if (fs.existsSync('flag')) fs.writeFileSync('lib/m.js', 'module.exports = 2;'); try { require('./lib/m.js') } catch (e) {}";

// Allowed, `fs` read plus write in `lib`, and `code` granted, so every phase is granted.
fn granted_module_collection(
    cx: &mut TestAppContext,
    code: &str,
) -> (wiremock::MockServer, tempfile::TempDir, Started) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let a = format!(
        "{}runtime:\n  scripts:\n    - type: before-request\n      code: \"{code}\"\n",
        request("a", &format!("{}/ok", server.uri()))
    );
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &a),
        ("lib/m.js", "module.exports = 1;"),
    ]);
    let root = col.path().to_path_buf();
    let s = started_with(cx, &col, |p| {
        grant(p, &root, false, ScriptFs::ReadWrite("lib".into()));
        grant_code(p, &root, code);
    });
    (server, col, s)
}

fn recorded(s: &Started) -> bool {
    ScriptTrust::load(s.files.path().join("script-trust.json"))
        .map(|t| {
            t.module_record(&s.root)
                .file("lib/m.js")
                .is_some_and(|d| d.is_some())
        })
        .unwrap_or(false)
}

#[gpui_kit::test]
fn a_send_records_the_module_it_first_loaded(cx: &mut TestAppContext) {
    let (_server, _col, s) = granted_module_collection(cx, LOADS);
    assert!(!recorded(&s));
    let model = sender(cx, &s.ws);
    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    finished(cx, &model);
    wait_real(cx, |_| recorded(&s));
}

#[gpui_kit::test]
fn a_collection_run_records_the_module_it_first_loaded(cx: &mut TestAppContext) {
    let (_server, _col, s) = granted_module_collection(cx, LOADS);
    let (ws, root) = (s.ws.clone(), s.root.clone());
    let runner = cx.new(|_| RunnerModel::new(ws, root, ItemPath::root()));
    assert!(runner.update(cx, |m, cx| m.start(cx)));
    wait_real(cx, |cx| runner.read_with(cx, |m, _| !m.is_running()));
    wait_real(cx, |_| recorded(&s));
}

#[gpui_kit::test]
fn a_load_run_records_the_module_it_first_loaded(cx: &mut TestAppContext) {
    let (_server, _col, s) = granted_module_collection(cx, LOADS);
    let (ws, root) = (s.ws.clone(), s.root.clone());
    let load = cx.new(|_| LoadModel::new(ws, root, ip("")));
    load.update(cx, |m, cx| {
        m.set_users(1, cx);
        m.set_bound(LoadBound::Iterations(2), cx);
    });
    assert!(load.update(cx, |m, cx| m.start(TagFilter::default(), false, cx)));
    wait_real(cx, |cx| load.read_with(cx, |m, _| !m.is_running()));
    wait_real(cx, |_| recorded(&s));
}

#[gpui_kit::test]
fn a_download_records_the_module_it_first_loaded(cx: &mut TestAppContext) {
    let (_server, _col, s) = granted_module_collection(cx, LOADS);
    let ws = s.ws.clone();
    let dl = cx.new(|_| DownloadModel::new(ws));
    let out = tempfile::tempdir().unwrap();
    let file = out.path().join("body.bin");
    assert!(dl.update(cx, |m, cx| m.start(&s.root, ip("a.yml"), file, cx)));
    wait_real(cx, |cx| dl.read_with(cx, |m, _| !m.is_running()));
    wait_real(cx, |_| recorded(&s));
}

#[gpui_kit::test]
fn a_module_rewritten_mid_run_is_refused_and_noticed(cx: &mut TestAppContext) {
    let (_server, col, s) = granted_module_collection(cx, REWRITES);
    let model = sender(cx, &s.ws);
    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    finished(cx, &model);
    wait_real(cx, |_| recorded(&s));
    // The second send rewrites the recorded module through its write grant before loading it.
    std::fs::write(col.path().join("flag"), "").unwrap();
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
    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    let result = finished(cx, &model);
    assert!(
        result
            .capability_refusals()
            .iter()
            .any(|r| r.reason() == RefusalReason::Unreviewed),
        "{:?}",
        result.capability_refusals()
    );
    assert_eq!(
        pane.read_with(cx, |p, cx| p.capability_notices(cx)),
        [
            "A script or a module it loads isn't reviewed for packages or files yet, so it ran \
          without them. Send this request again to review it; a script run through \
          bru.runRequest is reviewed when you send its own request."
        ]
    );
    // The grant is already on, so the notice carries no settings link.
    frame(cx, win);
    assert!(!present(cx, win, "response-capability-settings"));
}

// A package refused beside the unreviewed module still needs Script settings, so the link stays.
#[gpui_kit::test]
fn the_settings_link_shows_when_another_notice_joins_the_unreviewed_one(cx: &mut TestAppContext) {
    let code = format!("{REWRITES} try {{ require('left-pad') }} catch (e) {{}}");
    let (_server, col, s) = granted_module_collection(cx, &code);
    let pad = col.path().join("node_modules/left-pad");
    std::fs::create_dir_all(&pad).unwrap();
    std::fs::write(pad.join("index.js"), "module.exports = 1;").unwrap();
    let model = sender(cx, &s.ws);
    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    finished(cx, &model);
    wait_real(cx, |_| recorded(&s));
    std::fs::write(col.path().join("flag"), "").unwrap();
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
    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    finished(cx, &model);
    let notices = pane.read_with(cx, |p, cx| p.capability_notices(cx));
    assert_eq!(notices.len(), 2, "{notices:?}");
    assert!(
        notices.iter().any(|n| n.contains("packages are off")),
        "{notices:?}"
    );
    assert!(
        notices.iter().any(|n| n.contains("isn't reviewed")),
        "{notices:?}"
    );
    frame(cx, win);
    assert!(present(cx, win, "response-capability-settings"));
}
