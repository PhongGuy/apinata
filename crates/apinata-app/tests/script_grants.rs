//! The app gates packages and file access per script text: an accepted text runs with the
//! collection's grants, anything else asks or runs without them.

use crate::script_capabilities::{grant, scripted_collection};
use crate::support;
use crate::support::Opened as _;

use apinata_app::script_gate::{
    GRANT_PARAGRAPH, Gate, GrantStep, grant_question, grant_step, trust_question,
};
use apinata_core::ScriptDecision;
use apinata_core::{ModuleRecord, module_changes};
use apinata_core::{RefusalReason, ScriptCapability, ScriptFs, ScriptTrust, script_hash};
use gpui_kit::AppContext as _;
use gpui_kit::TestAppContext;
use gpui_kit::test::TestWindowExt as _;
use support::*;
use wiremock::ResponseTemplate;

pub(crate) const READS: &str = "try { require('fs').readFileSync('data.txt') } catch (e) {}";

pub(crate) fn trust(s: &Started) -> ScriptTrust {
    ScriptTrust::load(s.files.path().join("script-trust.json")).unwrap()
}

pub(crate) fn refused(r: &apinata_core::RequestResult) -> Vec<(ScriptCapability, RefusalReason)> {
    r.capability_refusals()
        .iter()
        .map(|r| (r.capability(), r.reason()))
        .collect()
}

pub(crate) fn shows(cx: &mut TestAppContext, s: &Started, id: &'static str) -> bool {
    cx.run_until_parked();
    frame(cx, s.win);
    present(cx, s.win, id)
}

pub(crate) fn start(
    cx: &mut TestAppContext,
    s: &Started,
) -> gpui_kit::Entity<apinata_app::send_model::SendModel> {
    let model = sender(cx, &s.ws);
    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    model
}

/// A collection whose script reads `data.txt` under a read grant. `decided` stores Allowed;
/// `approved` and `granted` seed READS' hash.
pub(crate) fn setup(
    cx: &mut TestAppContext,
    decided: bool,
    approved: bool,
    granted: bool,
) -> (wiremock::MockServer, tempfile::TempDir, Started) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = scripted_collection(&server.uri(), READS);
    let root = col.path().to_path_buf();
    let s = started_with(cx, &col, |p| {
        if decided {
            grant(p, &root, false, ScriptFs::Read);
        } else {
            ScriptTrust::update(p.script_trust.clone(), |t| {
                t.set_script_fs(&root, ScriptFs::Read)
            })
            .unwrap()
            .unwrap();
        }
        ScriptTrust::update(p.script_trust.clone(), |t| {
            if approved {
                t.approve(&root, [script_hash(READS)]);
            }
            if granted {
                t.grant(&root, [script_hash(READS)]);
            }
        })
        .unwrap();
    });
    (server, col, s)
}

#[test]
fn the_grant_step_follows_the_decision_table() {
    use GrantStep::*;
    for approved in [false, true] {
        for empty in [false, true] {
            assert_eq!(grant_step(Gate::Skip, approved, empty), Skip);
        }
        assert_eq!(grant_step(Gate::Run, approved, true), Run);
        assert_eq!(grant_step(Gate::Run, approved, false), Review);
    }
    assert_eq!(grant_step(Gate::Ask, true, true), RunApproved);
    assert_eq!(grant_step(Gate::Ask, true, false), Ask { grants: true });
    assert_eq!(grant_step(Gate::Ask, false, true), Ask { grants: false });
    assert_eq!(grant_step(Gate::Ask, false, false), Ask { grants: true });
}

#[gpui_kit::test]
fn an_allowed_granted_script_runs_with_grants_without_asking(cx: &mut TestAppContext) {
    let (_server, _col, s) = setup(cx, true, true, true);
    let model = start(cx, &s);
    let result = finished(cx, &model);
    assert_eq!(refused(&result), []);
    assert!(!shows(cx, &s, "script-grant-run"));
    assert!(!shows(cx, &s, "script-trust-run"));
}

#[gpui_kit::test]
fn an_undecided_approved_and_granted_script_runs_without_asking(cx: &mut TestAppContext) {
    let (_server, _col, s) = setup(cx, false, true, true);
    let model = start(cx, &s);
    let result = finished(cx, &model);
    assert_eq!(refused(&result), []);
    assert_eq!(trust(&s).decision(&s.root), None);
}

pub(crate) fn click(cx: &mut TestAppContext, s: &Started, id: &'static str) {
    cx.update_window(s.win, |_, w, cx| w.click(id, cx)).unwrap();
    frame(cx, s.win);
}

#[test]
fn the_grant_part_keeps_the_title_and_offers_both_runs() {
    let plain = trust_question();
    let ask = grant_question(trust_question());
    assert_eq!(ask.title, plain.title);
    let detail = ask.detail.as_deref().unwrap();
    assert_eq!(
        detail,
        format!("{}\n\n{GRANT_PARAGRAPH}", plain.detail.as_deref().unwrap())
    );
    assert!(GRANT_PARAGRAPH.starts_with("This collection lets its scripts load packages"));
    let ids: Vec<&str> = ask.choices.iter().map(|c| c.id).collect();
    assert_eq!(
        ids,
        [
            "script-trust-run",
            "script-trust-run-ungranted",
            "script-trust-never",
            "script-trust-skip"
        ]
    );
    let labels: Vec<&str> = ask.choices.iter().map(|c| c.label.as_ref()).collect();
    assert_eq!(
        labels,
        [
            "Run with packages and files",
            "Run without packages and files",
            "Never for this collection",
            "Don't run",
        ]
    );
    assert_eq!((ask.default, ask.cancel), (3, 3));
}

#[gpui_kit::test]
fn an_approved_but_ungranted_script_asks_with_the_grant_part(cx: &mut TestAppContext) {
    let (_server, _col, s) = setup(cx, false, true, false);
    let model = start(cx, &s);
    wait_real(cx, |cx| shows(cx, &s, "script-trust-run-ungranted"));
    assert!(present(cx, s.win, ("script-grant-script", 0usize)));
    cx.simulate_keystrokes(s.win, "escape");
    finished(cx, &model);
    assert_eq!(trust(&s).decision(&s.root), None);
}

#[gpui_kit::test]
fn run_without_packages_and_files_runs_the_scripts_without_grants(cx: &mut TestAppContext) {
    let (_server, _col, s) = setup(cx, false, false, false);
    let model = start(cx, &s);
    wait_real(cx, |cx| shows(cx, &s, "script-trust-run-ungranted"));
    click(cx, &s, "script-trust-run-ungranted");
    let result = finished(cx, &model);
    // The refusal proves the script ran, and ran without file access: the setting is on, but
    // the script was never accepted for it.
    assert_eq!(
        refused(&result),
        [(ScriptCapability::Files, RefusalReason::Unreviewed)]
    );
    let t = trust(&s);
    assert_eq!(t.decision(&s.root), Some(ScriptDecision::Allowed));
    assert!(t.is_approved(&s.root, &script_hash(READS)));
    assert!(!t.granted(&s.root).contains(&script_hash(READS)));
}

#[gpui_kit::test]
fn run_on_the_trust_question_grants_the_scripts(cx: &mut TestAppContext) {
    let (_server, _col, s) = setup(cx, false, false, false);
    let model = start(cx, &s);
    wait_real(cx, |cx| shows(cx, &s, "script-trust-run"));
    click(cx, &s, "script-trust-run");
    let result = finished(cx, &model);
    assert_eq!(refused(&result), []);
    let t = trust(&s);
    assert_eq!(t.decision(&s.root), Some(ScriptDecision::Allowed));
    assert!(t.granted(&s.root).contains(&script_hash(READS)));
}

#[gpui_kit::test]
fn a_blocked_collection_gets_options_without_grants(cx: &mut TestAppContext) {
    use apinata_app::script_gate::{Prepared, prepare};
    use std::cell::RefCell;
    use std::rc::Rc;
    let (_server, _col, s) = setup(cx, false, false, false);
    ScriptTrust::update(s.files.path().join("script-trust.json"), |t| {
        t.set_decision(&s.root, Some(ScriptDecision::Blocked))
    })
    .unwrap();
    let collection = apinata_core::Collection::open(&s.root).unwrap();
    let planned = apinata_app::command::Planned {
        plan: collection.plan(&s.root.join("a.yml")).unwrap(),
        context: apinata_core::VarContext::new(&collection, apinata_core::ContextOptions::new())
            .unwrap(),
    };
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let root = s.root.clone();
    cx.update(|cx| {
        cx.spawn(async move |cx| {
            let opts = match prepare(root, &planned, cx) {
                Prepared::Ready(gated) => Some(gated.scripts),
                Prepared::Ask(_) => None,
            };
            *out.borrow_mut() = Some(opts);
        })
        .detach()
    });
    cx.run_until_parked();
    let opts = slot
        .take()
        .unwrap()
        .expect("a blocked collection asks nothing");
    assert!(!opts.is_enabled());
    assert!(!opts.allows_packages());
    assert!(matches!(opts.script_fs(), ScriptFs::Off));
}

// A question that never listed the module changes must not accept them: an expression-only
// send in a granted collection leaves the record alone, so the next granted send still reviews.
#[gpui_kit::test]
fn an_expression_only_run_does_not_accept_unseen_module_changes(cx: &mut TestAppContext) {
    use apinata_app::script_gate::{Prepared, prepare};
    use std::cell::RefCell;
    use std::rc::Rc;
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let a = format!(
        "{}runtime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"${{1+1}}\"\n",
        request("a", &format!("{}/ok", server.uri()))
    );
    let b = format!(
        "{}runtime:\n  scripts:\n    - type: before-request\n      code: \"{READS}\"\n",
        request("b", &format!("{}/ok", server.uri()))
    );
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &a),
        ("b.yml", &b),
        ("data.txt", "d"),
        ("lib/m.js", "module.exports = 2;"),
    ]);
    let canon = std::fs::canonicalize(col.path()).unwrap();
    let mut rec = ModuleRecord::new();
    rec.set_file("lib/m.js".into(), Some("0".repeat(64)));
    let seeded = rec.clone();
    let s = started_with(cx, &col, move |p| {
        ScriptTrust::update(p.script_trust.clone(), |t| {
            t.set_script_fs(&canon, ScriptFs::Read).unwrap();
            t.grant(&canon, [script_hash(READS)]);
            t.record_modules(&canon, &seeded);
        })
        .unwrap();
    });
    let canon = std::fs::canonicalize(&s.root).unwrap();
    let model = sender(cx, &s.ws);
    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    wait_real(cx, |cx| shows(cx, &s, "script-trust-run"));
    assert!(!present(cx, s.win, ("script-grant-module", 0usize)));
    click(cx, &s, "script-trust-run");
    finished(cx, &model);
    let t = trust(&s);
    assert_eq!(t.decision(&s.root), Some(ScriptDecision::Allowed));
    assert_eq!(t.module_record(&canon), rec);
    assert!(!module_changes(&canon, &t.module_record(&canon)).is_empty());

    // The granted script's send must not get file access without the module review.
    let collection = apinata_core::Collection::open(&s.root).unwrap();
    let planned = apinata_app::command::Planned {
        plan: collection.plan(&s.root.join("b.yml")).unwrap(),
        context: apinata_core::VarContext::new(&collection, apinata_core::ContextOptions::new())
            .unwrap(),
    };
    let slot = Rc::new(RefCell::new(None));
    let out = slot.clone();
    let root = s.root.clone();
    cx.update(|cx| {
        cx.spawn(async move |cx| {
            let asks = matches!(prepare(root, &planned, cx), Prepared::Ask(_));
            *out.borrow_mut() = Some(asks);
        })
        .detach()
    });
    cx.run_until_parked();
    let asks = slot.take().expect("prepare finished");
    assert!(asks, "the changed module goes to the grant dialog");
}

#[gpui_kit::test]
fn accepting_the_grant_dialog_runs_with_grants_and_stops_asking(cx: &mut TestAppContext) {
    let (_server, _col, s) = setup(cx, true, false, false);
    let model = start(cx, &s);
    wait_real(cx, |cx| shows(cx, &s, "script-grant-run"));
    assert!(present(cx, s.win, ("script-grant-script", 0usize)));
    click(cx, &s, "script-grant-run");
    let result = finished(cx, &model);
    assert_eq!(refused(&result), []);
    assert!(trust(&s).granted(&s.root).contains(&script_hash(READS)));
    let second = start(cx, &s);
    let again = finished(cx, &second);
    assert_eq!(refused(&again), []);
    assert!(!shows(cx, &s, "script-grant-run"));
}

#[gpui_kit::test]
fn escape_on_the_grant_dialog_runs_the_scripts_without_grants(cx: &mut TestAppContext) {
    let (_server, _col, s) = setup(cx, true, false, false);
    let model = start(cx, &s);
    wait_real(cx, |cx| shows(cx, &s, "script-grant-without"));
    cx.simulate_keystrokes(s.win, "escape");
    let result = finished(cx, &model);
    assert_eq!(
        refused(&result),
        [(ScriptCapability::Files, RefusalReason::Unreviewed)]
    );
    let t = trust(&s);
    assert!(!t.granted(&s.root).contains(&script_hash(READS)));
    assert_eq!(t.decision(&s.root), Some(ScriptDecision::Allowed));
}

const POST_READS: &str = "try { require('fs').existsSync('data.txt') } catch (e) {}";

// Running listed scripts without grants must not take the grants of scripts accepted earlier.
#[gpui_kit::test]
fn run_without_keeps_an_already_granted_phase_granted(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let a = format!(
        "{}runtime:\n  scripts:\n    - type: before-request\n      code: \"{READS}\"\n    - type: after-response\n      code: \"{POST_READS}\"\n",
        request("a", &format!("{}/ok", server.uri()))
    );
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &a),
        ("data.txt", "d"),
    ]);
    let root = col.path().to_path_buf();
    let s = started_with(cx, &col, |p| {
        grant(p, &root, false, ScriptFs::Read);
        ScriptTrust::update(p.script_trust.clone(), |t| {
            t.grant(&root, [script_hash(READS)])
        })
        .unwrap();
    });
    let model = start(cx, &s);
    wait_real(cx, |cx| shows(cx, &s, "script-grant-without"));
    click(cx, &s, "script-grant-without");
    let result = finished(cx, &model);
    // Only the post-response script is refused; the granted pre-request read went through.
    assert_eq!(
        refused(&result),
        [(ScriptCapability::Files, RefusalReason::Unreviewed)]
    );
    let granted = trust(&s).granted(&s.root);
    assert!(granted.contains(&script_hash(READS)));
    assert!(!granted.contains(&script_hash(POST_READS)));
}

// The setting is on, so a run without grants explains the review, not Script settings.
#[gpui_kit::test]
fn a_run_without_send_shows_the_unreviewed_notice_without_the_settings_link(
    cx: &mut TestAppContext,
) {
    use apinata_app::response_pane::ResponsePane;
    use gpui_kit::WindowOptions;
    let (_server, _col, s) = setup(cx, true, false, false);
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
    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    wait_real(cx, |cx| shows(cx, &s, "script-grant-without"));
    click(cx, &s, "script-grant-without");
    finished(cx, &model);
    let notices = pane.read_with(cx, |p, cx| p.capability_notices(cx));
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].contains("isn't reviewed"), "{notices:?}");
    frame(cx, win);
    assert!(present(cx, win, ("response-capability", 0usize)));
    assert!(!present(cx, win, "response-capability-settings"));
}

#[gpui_kit::test]
fn a_changed_module_is_listed_and_accepting_records_it(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = scripted_collection(&server.uri(), READS);
    std::fs::create_dir_all(col.path().join("lib")).unwrap();
    std::fs::write(col.path().join("lib/m.js"), "module.exports = 1;").unwrap();
    let root = col.path().to_path_buf();
    let s = started_with(cx, &col, |p| {
        grant(p, &root, false, ScriptFs::Read);
        ScriptTrust::update(p.script_trust.clone(), |t| {
            t.grant(&root, [script_hash(READS)]);
            let mut rec = ModuleRecord::new();
            rec.set_file("lib/m.js".into(), Some("0".repeat(64)));
            t.record_modules(&root, &rec);
        })
        .unwrap();
    });
    let model = start(cx, &s);
    wait_real(cx, |cx| shows(cx, &s, "script-grant-run"));
    assert!(!present(cx, s.win, ("script-grant-script", 0usize)));
    let line = cx
        .update_window(s.win, |_, w, cx| {
            w.render_frame(cx);
            w.try_find(("script-grant-module", 0usize))
                .and_then(|e| e.label().map(str::to_owned))
        })
        .unwrap();
    assert_eq!(line.as_deref(), Some("lib/m.js changed"));
    click(cx, &s, "script-grant-run");
    finished(cx, &model);
    let canonical = std::fs::canonicalize(&s.root).unwrap();
    assert!(module_changes(&canonical, &trust(&s).module_record(&s.root)).is_empty());
}

#[gpui_kit::test]
fn a_failed_accept_write_still_runs_with_grants(cx: &mut TestAppContext) {
    let (_server, _col, s) = setup(cx, true, false, false);
    // A directory where the lock file goes makes every update fail while loads still work.
    let lock = s.files.path().join("script-trust.json.lock");
    let _ = std::fs::remove_file(&lock);
    std::fs::create_dir(&lock).unwrap();
    let model = start(cx, &s);
    wait_real(cx, |cx| shows(cx, &s, "script-grant-run"));
    click(cx, &s, "script-grant-run");
    let result = finished(cx, &model);
    assert_eq!(refused(&result), []);
    assert!(!trust(&s).granted(&s.root).contains(&script_hash(READS)));
}

// A question that listed no module changes accepts none, so a value accepted elsewhere while
// it was open is not rolled back to the record it saw.
#[gpui_kit::test]
fn a_question_without_module_changes_keeps_a_record_accepted_meanwhile(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let a = format!(
        "{}runtime:\n  assertions:\n    - expression: res.status\n      operator: eq\n      value: \"${{1+1}}\"\n",
        request("a", &format!("{}/ok", server.uri()))
    );
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &a),
        ("lib/m.js", "module.exports = 2;"),
    ]);
    let canon = std::fs::canonicalize(col.path()).unwrap();
    let file = |hash: char| {
        let mut rec = ModuleRecord::new();
        rec.set_file("lib/m.js".into(), Some(hash.to_string().repeat(64)));
        rec
    };
    let seeded = file('0');
    let s = started_with(cx, &col, move |p| {
        ScriptTrust::update(p.script_trust.clone(), |t| {
            t.set_script_fs(&canon, ScriptFs::Read).unwrap();
            t.record_modules(&canon, &seeded);
        })
        .unwrap();
    });
    let canon = std::fs::canonicalize(&s.root).unwrap();
    let model = sender(cx, &s.ws);
    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    wait_real(cx, |cx| shows(cx, &s, "script-trust-run"));
    let path = s.files.path().join("script-trust.json");
    ScriptTrust::update(&path, |t| t.accept_modules(&canon, &file('1'))).unwrap();
    click(cx, &s, "script-trust-run");
    finished(cx, &model);
    assert_eq!(trust(&s).module_record(&canon), file('1'));
}

const LOADS_M: &str = "try { require('./lib/m.js') } catch (e) {}";

// Running without grants accepts none of the module changes the dialog listed: the granted
// phase's load of the changed module is still refused and its record keeps the old digest.
#[gpui_kit::test]
fn run_without_keeps_a_listed_module_change_refused(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = scripted_collection(&server.uri(), LOADS_M);
    std::fs::create_dir_all(col.path().join("lib")).unwrap();
    std::fs::write(col.path().join("lib/m.js"), "module.exports = 1;").unwrap();
    let root = col.path().to_path_buf();
    let mut rec = ModuleRecord::new();
    rec.set_resolution(String::new(), "./lib/m.js".into(), Some("lib/m.js".into()));
    rec.set_file("lib/m.js".into(), Some("0".repeat(64)));
    let seeded = rec.clone();
    let s = started_with(cx, &col, move |p| {
        grant(p, &root, false, ScriptFs::Read);
        ScriptTrust::update(p.script_trust.clone(), |t| {
            t.grant(&root, [script_hash(LOADS_M)]);
            t.record_modules(&root, &seeded);
        })
        .unwrap();
    });
    let model = start(cx, &s);
    wait_real(cx, |cx| shows(cx, &s, "script-grant-without"));
    assert!(present(cx, s.win, ("script-grant-module", 0usize)));
    click(cx, &s, "script-grant-without");
    let result = finished(cx, &model);
    assert_eq!(
        refused(&result),
        [(ScriptCapability::Files, RefusalReason::Unreviewed)]
    );
    let t = trust(&s);
    let zeros = "0".repeat(64);
    assert_eq!(
        t.module_record(&s.root).file("lib/m.js"),
        Some(Some(zeros.as_str()))
    );
    assert_eq!(t.granted(&s.root).len(), 1);
}

// Local modules still load in an ungranted phase, but such a load is never recorded as
// reviewed, so a later grant cannot inherit it.
#[gpui_kit::test]
fn run_without_never_records_a_module_only_an_unreviewed_script_loaded(cx: &mut TestAppContext) {
    const LOADS_X: &str = "require('./lib/x.js');";
    http_ready(cx);
    let server = mock_server(cx, ResponseTemplate::new(200));
    let col = scripted_collection(&server.uri(), LOADS_X);
    std::fs::create_dir_all(col.path().join("lib")).unwrap();
    std::fs::write(col.path().join("lib/x.js"), READS).unwrap();
    let root = col.path().to_path_buf();
    let s = started_with(cx, &col, |p| grant(p, &root, false, ScriptFs::Read));
    let model = start(cx, &s);
    wait_real(cx, |cx| shows(cx, &s, "script-grant-without"));
    click(cx, &s, "script-grant-without");
    let result = finished(cx, &model);
    // The module's own refused read proves it loaded and ran, without grants.
    assert_eq!(
        refused(&result),
        [(ScriptCapability::Files, RefusalReason::Unreviewed)]
    );
    let t = trust(&s);
    assert_eq!(t.module_record(&s.root).file("lib/x.js"), None);
    assert!(t.granted(&s.root).is_empty());
}
