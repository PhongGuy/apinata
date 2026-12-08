//! Resources and prompts are listed once a session is open, only when the server offers them,
//! and a list that fails never takes the tools or the other list with it.

use crate::mcp_connect::{Live, connect, live, phase, wait_open};
use crate::support::*;

use apinata_app::mcp_model::{McpListing, McpModel, McpPhase};
use apinata_core::McpEventKind;
use gpui_kit::{AppContext as _, TestAppContext};

fn live_with(cx: &mut TestAppContext, script: mcp_fixture::McpScript) -> Live {
    http_ready(cx);
    let server = mcp_served_with(cx, script);
    let col = mcp_collection(&server.url);
    let (state, ws, root) = open_dir(cx, &col);
    let shared = ws.clone();
    let model = cx.new(|_| McpModel::new(shared));
    Live {
        _server: server,
        _col: col,
        _state: state,
        _ws: ws,
        root,
        model,
    }
}

fn settled<T>(l: &McpListing<T>) -> bool {
    !matches!(l, McpListing::Unlisted | McpListing::Listing)
}

fn wait_lists(cx: &mut TestAppContext, l: &Live) {
    wait_open(cx, l);
    wait_real(cx, |cx| {
        l.model
            .read_with(cx, |m, _| settled(m.resources()) && settled(m.prompts()))
    });
}

fn sent(cx: &mut TestAppContext, l: &Live, method: &str) -> usize {
    let kind = McpEventKind::Sent {
        method: Some(method.into()),
    };
    l.model.read_with(cx, |m, _| {
        m.log().events().filter(|e| e.kind == kind).count()
    })
}

#[gpui_kit::test]
fn resources_and_prompts_list_once_open_and_the_first_is_selected(cx: &mut TestAppContext) {
    let l = live(cx);
    assert_eq!(
        l.model.read_with(cx, |m, _| m.resources().clone()),
        McpListing::Unlisted
    );
    connect(cx, &l);
    wait_lists(cx, &l);
    l.model.read_with(cx, |m, _| {
        let McpListing::Listed(resources) = m.resources() else {
            panic!("{:?}", m.resources())
        };
        assert_eq!(resources[0].uri, "file:///readme.md");
        let McpListing::Listed(prompts) = m.prompts() else {
            panic!("{:?}", m.prompts())
        };
        assert_eq!(prompts[0].name, "summarise");
        assert_eq!(m.selected_resource(), Some("file:///readme.md"));
        assert_eq!(m.selected_prompt(), Some("summarise"));
    });
}

#[gpui_kit::test]
fn a_tools_only_server_connects_and_sends_no_list(cx: &mut TestAppContext) {
    let l = live_with(
        cx,
        mcp_fixture::McpScript {
            tools_only: true,
            ..Default::default()
        },
    );
    connect(cx, &l);
    wait_lists(cx, &l);
    l.model.read_with(cx, |m, _| {
        assert_eq!(*m.phase(), McpPhase::Open);
        assert!(!m.tools().is_empty());
        assert_eq!(*m.resources(), McpListing::NotOffered);
        assert_eq!(*m.prompts(), McpListing::NotOffered);
    });
    assert_eq!(sent(cx, &l, "resources/list"), 0);
    assert_eq!(sent(cx, &l, "prompts/list"), 0);
}

#[gpui_kit::test]
fn a_failing_prompt_list_leaves_tools_and_resources_usable(cx: &mut TestAppContext) {
    let l = live_with(
        cx,
        mcp_fixture::McpScript {
            prompts_fail: true,
            ..Default::default()
        },
    );
    connect(cx, &l);
    wait_lists(cx, &l);
    l.model.read_with(cx, |m, _| {
        let McpListing::Failed(message) = m.prompts() else {
            panic!("{:?}", m.prompts())
        };
        assert!(message.contains("prompts are broken"), "{message}");
        assert!(matches!(m.resources(), McpListing::Listed(_)));
        assert!(!m.tools().is_empty());
        assert_eq!(*m.phase(), McpPhase::Open);
    });
}

#[gpui_kit::test]
fn method_not_found_reads_as_not_offered_and_stays_in_the_log(cx: &mut TestAppContext) {
    let l = live_with(
        cx,
        mcp_fixture::McpScript {
            resources_missing: true,
            ..Default::default()
        },
    );
    connect(cx, &l);
    wait_lists(cx, &l);
    assert_eq!(
        l.model.read_with(cx, |m, _| m.resources().clone()),
        McpListing::NotOffered
    );
    assert_eq!(sent(cx, &l, "resources/list"), 1);
    let answered = l.model.read_with(cx, |m, _| {
        m.log()
            .events()
            .any(|e| e.kind == McpEventKind::Received { method: None } && e.data.contains("-32601"))
    });
    assert!(answered, "the -32601 answer is a log row");
}

#[gpui_kit::test]
fn a_reconnect_lists_again_and_keeps_the_selection(cx: &mut TestAppContext) {
    let l = live(cx);
    connect(cx, &l);
    wait_lists(cx, &l);
    l.model.update(cx, |m, cx| m.disconnect(cx));
    wait_real(cx, |cx| phase(cx, &l.model) == McpPhase::Closed);
    assert!(matches!(
        l.model.read_with(cx, |m, _| m.resources().clone()),
        McpListing::Listed(_)
    ));
    connect(cx, &l);
    wait_lists(cx, &l);
    assert_eq!(
        l.model
            .read_with(cx, |m, _| m.selected_resource().map(str::to_owned))
            .as_deref(),
        Some("file:///readme.md")
    );
}
