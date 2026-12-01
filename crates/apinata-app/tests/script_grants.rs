//! The app gates packages and file access per script text: an accepted text runs with the
//! collection's grants, anything else asks or runs without them.

use crate::script_capabilities::{grant, scripted_collection};
use crate::support;

use apinata_app::script_gate::{Gate, GrantStep, grant_step};
use apinata_core::{RefusalReason, ScriptCapability, ScriptFs, ScriptTrust, script_hash};
use gpui_kit::TestAppContext;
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
