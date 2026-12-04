//! The actor answers a WebSocket tab with its current draft and variable context.

use crate::support::*;

use apinata_app::command::{Command, WsPrepared};
use gpui_kit::TestAppContext;

fn prepare(
    cx: &mut TestAppContext,
    model: &gpui_kit::Entity<apinata_app::model::CollectionModel>,
    rel: &str,
) -> Result<WsPrepared, String> {
    let (reply, answer) = async_channel::bounded(1);
    send(
        cx,
        model,
        Command::WsPrepare {
            item: ip(rel),
            reply,
        },
    );
    cx.run_until_parked();
    answer.try_recv().expect("answered")
}

#[gpui_kit::test]
fn the_draft_and_its_context_resolve_to_a_target(cx: &mut TestAppContext) {
    let col = ws_collection("ws://127.0.0.1:9/ws");
    let model = open(cx, &col);
    send(cx, &model, edit_url("echo.yml", "ws://127.0.0.1:9/edited"));
    let prepared = prepare(cx, &model, "echo.yml").expect("prepared");
    assert_eq!(
        prepared.file.url(),
        "ws://127.0.0.1:9/edited",
        "the unsaved draft, not the disk"
    );
    let target = apinata_core::prepare_ws(&prepared.file, &prepared.context).expect("resolves");
    assert_eq!(target.url(), "ws://127.0.0.1:9/edited");
}

#[gpui_kit::test]
fn other_kinds_and_missing_items_are_refused(cx: &mut TestAppContext) {
    let col = ws_collection("ws://127.0.0.1:9/ws");
    let model = open(cx, &col);
    let e = prepare(cx, &model, "a.yml").err().expect("refused");
    assert!(e.contains("is not a WebSocket request"), "{e}");
    let e = prepare(cx, &model, "gone.yml").err().expect("refused");
    assert!(e.contains("gone.yml"), "{e}");
}
