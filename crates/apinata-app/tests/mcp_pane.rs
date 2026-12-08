//! An HTTP MCP item opens in a tab with only the sections it uses; a stdio one stays a row.

use crate::support::*;

use apinata_app::request_editor::Section;
use apinata_app::snapshot::RowKind;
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
fn a_stdio_mcp_item_opens_with_its_launch_fields(cx: &mut TestAppContext) {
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
    assert_eq!(row("local.yml").kind, RowKind::Request);
    assert_eq!(row("local.yml").unsupported, None);
    let mcp = snap.content.requests[&ip("local.yml")]
        .mcp
        .clone()
        .expect("mcp view");
    assert_eq!(mcp.transport, apinata_core::McpTransport::Stdio);
    assert_eq!(mcp.command, "node");
    assert_eq!(mcp.args, vec!["server.js".to_owned()]);
    assert_eq!(mcp.cwd, None);
    assert!(
        snap.content.requests[&ip("tools.yml")].params.is_empty(),
        "no params from the URL query"
    );
}

#[gpui_kit::test]
fn edits_write_the_command_args_cwd_and_env(cx: &mut TestAppContext) {
    use apinata_app::command::{Command, Edit, Target};
    let col = mcp_collection("http://127.0.0.1:9/mcp");
    let model = open(cx, &col);
    let target = || Target::Request(ip("local.yml"));
    for edit in [
        Edit::McpCommand("uvx".into()),
        Edit::McpArgs(vec!["a".into(), "b c".into()]),
        Edit::McpCwd(Some("sub".into())),
        Edit::McpEnv(vec![apinata_core::KeyValue::new("K", "v")]),
    ] {
        send(
            cx,
            &model,
            Command::Edit {
                target: target(),
                edit,
            },
        );
        cx.run_until_parked();
    }
    let mcp = snap(cx, &model).content.requests[&ip("local.yml")]
        .mcp
        .clone()
        .expect("mcp view");
    assert_eq!(mcp.command, "uvx");
    assert_eq!(mcp.args, vec!["a".to_owned(), "b c".to_owned()]);
    assert_eq!(mcp.cwd.as_deref(), Some("sub"));
    assert_eq!(
        mcp.env.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
        ["K"]
    );
    send(
        cx,
        &model,
        Command::Edit {
            target: target(),
            edit: Edit::McpCwd(None),
        },
    );
    cx.run_until_parked();
    let mcp = snap(cx, &model).content.requests[&ip("local.yml")]
        .mcp
        .clone()
        .unwrap();
    assert_eq!(mcp.cwd, None);
}
