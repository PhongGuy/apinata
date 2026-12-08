//! An HTTP MCP item opens in a tab with only the sections it uses; a stdio one stays a row.

use crate::support::*;

use apinata_app::request_editor::Section;
use apinata_app::snapshot::{RowKind, Unsupported};
use apinata_core::RequestKind;
use gpui_kit::TestAppContext;

#[gpui_kit::test]
fn an_http_mcp_item_opens_in_a_tab_without_http_parts(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = mcp_collection("http://127.0.0.1:9/mcp");
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("tools.yml"), true, cx));
    assert!(tab.is_some(), "an HTTP MCP item opens");
    frame(cx, s.win);
    assert!(shown(cx, s.win, "mcp-tag"));
    assert!(!shown(cx, s.win, "send-button"));
    assert!(!shown(cx, s.win, "generate-code-button"));
    let sections = Section::for_kind(RequestKind::Mcp);
    for absent in [
        Section::Params,
        Section::Body,
        Section::Script,
        Section::Assertions,
        Section::Settings,
    ] {
        assert!(!sections.contains(&absent), "{absent:?}");
    }
    for present in [
        Section::Headers,
        Section::Auth,
        Section::Vars,
        Section::Docs,
    ] {
        assert!(sections.contains(&present), "{present:?}");
    }
}

#[gpui_kit::test]
fn a_stdio_mcp_item_stays_a_closed_row(cx: &mut TestAppContext) {
    let col = mcp_collection("http://127.0.0.1:9/mcp?x=1");
    let model = open(cx, &col);
    let snap = snap(cx, &model);
    let row = |rel: &str| {
        snap.content
            .rows
            .iter()
            .find(|r| r.path == ip(rel))
            .expect("a row")
            .clone()
    };
    assert_eq!(row("tools.yml").kind, RowKind::Request);
    assert_eq!(row("tools.yml").unsupported, None);
    assert_eq!(row("local.yml").kind, RowKind::Opaque);
    assert_eq!(row("local.yml").unsupported, Some(Unsupported::Mcp));
    assert!(
        snap.content.requests[&ip("tools.yml")].params.is_empty(),
        "no params from the URL query"
    );
}
