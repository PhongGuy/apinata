//! The runner window with contract checks on: the row's reason, the Contract line under the
//! summary, and the note when the description could not be loaded.

use crate::contract_cache::{BROKEN, ON, PETS, SPEC, on_with, tree};
use crate::contract_send::json_server;
use crate::contract_view::TYPE_AT;
use crate::support;

use apinata_app::runner_model::{RunState, RunnerModel};
use apinata_core::ItemPath;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use support::*;

fn label(
    cx: &mut TestAppContext,
    s: &Started,
    id: impl Into<gpui_kit::ElementId>,
) -> Option<String> {
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, _| {
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

/// Runs the whole collection (one request answered `BROKEN`) in the real runner tab.
fn ran(cx: &mut TestAppContext, extensions: &str) -> (Started, Entity<RunnerModel>) {
    http_ready(cx);
    let server = json_server(cx, BROKEN);
    let col = tree(&server.uri(), extensions, SPEC, PETS);
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_runner(&s.root, ItemPath::root(), cx))
            .expect("a runner tab");
    let view = s
        .shell
        .read_with(cx, |v, cx| v.tab_area().read(cx).runner(tab).cloned())
        .expect("a runner view");
    let model = view.read_with(cx, |v, _| v.model().clone());
    frame(cx, s.win);
    cx.update_window(s.win, |_, w, cx| w.click("run-start", cx))
        .unwrap();
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| matches!(m.state(), RunState::Finished(_)))
    });
    // Keep the server and collection alive until the run is read.
    std::mem::forget((server, col));
    (s, model)
}

#[gpui_kit::test]
fn a_failed_check_is_the_rows_reason_and_the_run_counts_the_checks(cx: &mut TestAppContext) {
    let (s, _model) = ran(cx, ON);
    assert_eq!(
        label(cx, &s, ("run-outcome", 0usize)).as_deref(),
        Some("Failed")
    );
    assert_eq!(
        label(cx, &s, ("run-reason", 0usize)),
        Some(format!(
            "Contract body: /items/1/id: expected integer, found string ({TYPE_AT})"
        ))
    );
    assert_eq!(
        label(cx, &s, "run-contract-summary").as_deref(),
        Some("Contract: 2 passed, 1 failed, 0 skipped")
    );
    assert!(!present(cx, s.win, "run-contract-note"));
}

#[gpui_kit::test]
fn a_description_that_did_not_load_is_noted_and_the_run_goes_on(cx: &mut TestAppContext) {
    let (s, _model) = ran(cx, &on_with("missing.json"));
    assert_eq!(
        label(cx, &s, "run-contract-note").as_deref(),
        Some(
            "Not checked: the OpenAPI description could not be read: there is no file at that path"
        )
    );
    assert!(!present(cx, s.win, "run-contract-summary"));
}
