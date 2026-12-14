//! A run whose before-connect script changes a stdio command line asks about the new line
//! mid-run, and spawns it only on a yes.

use std::sync::{Arc, Mutex};

use crate::support::*;

use apinata_app::mcp_launch::{LaunchAnswer, launch_rows};
use apinata_app::run_launch::{
    Approved, MID_ALWAYS, MID_DENY, MID_ONCE, MidRunAsk, mid_answer_of, mid_run_ask, run_consent,
    run_mid_ask,
};
use apinata_core::{Collection, ContextOptions, LaunchConsent, McpTarget, VarContext, prepare_mcp};

/// The resolved target of `dir/local.yml`.
fn local_target(dir: &std::path::Path) -> McpTarget {
    let c = Collection::open(dir).expect("opens");
    let file = (c.tree().requests().iter())
        .find(|r| r.path().ends_with("local.yml"))
        .unwrap()
        .clone();
    let ctx = VarContext::new(&c, ContextOptions::new()).unwrap();
    prepare_mcp(&file, &ctx, dir).expect("resolves")
}

#[test]
fn a_closed_channel_or_a_dropped_reply_answers_none() {
    let spot = tempfile::tempdir().unwrap();
    let col = stdio_collection(&spot.path().join("pid"), &[]);
    let target = local_target(col.path());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (tx, rx) = async_channel::unbounded::<MidRunAsk>();
        let ask = run_mid_ask(tx);
        let pending = ask(&target);
        let got = rx.recv().await.expect("the question is sent");
        assert_eq!(got.rows, launch_rows(target.launch().unwrap()));
        drop(got);
        assert!(pending.await.is_none(), "a dropped reply refuses");
        drop(rx);
        assert!(ask(&target).await.is_none(), "a closed channel refuses");
    });
}

#[test]
fn a_line_approved_mid_run_is_consented_and_the_question_defaults_to_no() {
    let spot = tempfile::tempdir().unwrap();
    let col = stdio_collection(&spot.path().join("pid"), &[]);
    let target = local_target(col.path());
    let approved: Approved = Arc::new(Mutex::new(Vec::new()));
    let consent = run_consent(Arc::clone(&approved), col.path().to_path_buf(), None);
    assert!(consent(&target).is_none());
    let line = LaunchConsent::for_collection(col.path(), &target).unwrap();
    approved.lock().unwrap().push(line);
    assert!(
        consent(&target).is_some(),
        "a yes given mid-run covers later connects"
    );

    let ids = |always| -> Vec<&'static str> {
        mid_run_ask(always).choices.iter().map(|c| c.id).collect()
    };
    assert_eq!(ids(true), [MID_ALWAYS, MID_ONCE, MID_DENY]);
    assert_eq!(ids(false), [MID_ONCE, MID_DENY]);
    let ask = mid_run_ask(true);
    assert_eq!((ask.default, ask.cancel), (2, 2));
    assert_eq!(mid_answer_of(&ask, 0), LaunchAnswer::Always);
    assert_eq!(mid_answer_of(&ask, 1), LaunchAnswer::Once);
    assert_eq!(mid_answer_of(&ask, 2), LaunchAnswer::Cancel);
    assert_eq!(mid_answer_of(&ask, 9), LaunchAnswer::Cancel);
}
