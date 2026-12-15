//! The Resources and Prompts sections: their empty states, picking a row, Read and Get, and
//! Ctrl+Enter acting on the shown section.

use crate::support::*;

use apinata_app::mcp_model::{McpCallOutcome, McpListing, McpModel, McpSubject};
use apinata_app::request_editor::{RequestEditor, Section};
use apinata_app::tab_area::SendActive;
use apinata_app::tabs::TabId;
use gpui_kit::AppContext as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, Entity, TestAppContext};
use tempfile::TempDir;

fn setup_with(
    cx: &mut TestAppContext,
    script: mcp_fixture::McpScript,
) -> (mcp_fixture::McpServer, TempDir, Started, TabId) {
    http_ready(cx);
    let server = mcp_served_with(cx, script);
    let col = mcp_collection(&server.url);
    let s = started(cx, &col);
    let tab =
        s.ws.update(cx, |w, cx| w.open_item(&s.root, ip("tools.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    (server, col, s, tab)
}

fn editor(cx: &mut TestAppContext, s: &Started, tab: TabId) -> Entity<RequestEditor> {
    cx.read(|app| {
        s.shell
            .read(app)
            .tab_area()
            .read(app)
            .editor(tab)
            .expect("editor")
            .clone()
    })
}

fn model(cx: &mut TestAppContext, s: &Started, tab: TabId) -> Entity<McpModel> {
    let e = editor(cx, s, tab);
    cx.read(|app| e.read(app).mcp_model().clone())
}

fn show(cx: &mut TestAppContext, s: &Started, tab: TabId, section: Section) {
    let e = editor(cx, s, tab);
    e.update(cx, |e, cx| e.show(section, cx));
    frame(cx, s.win);
}

fn label(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) -> Option<String> {
    frame(cx, win);
    let id = id.into();
    cx.update_window(win, |_, w, _| {
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

fn click(cx: &mut TestAppContext, win: AnyWindowHandle, id: impl Into<gpui_kit::ElementId>) {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click(id, cx)).unwrap();
    cx.run_until_parked();
}

fn open_lists(cx: &mut TestAppContext, s: &Started, m: &Entity<McpModel>) {
    let root = s.root.clone();
    m.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| {
            !matches!(m.resources(), McpListing::Unlisted | McpListing::Listing)
                && !matches!(m.prompts(), McpListing::Unlisted | McpListing::Listing)
        })
    });
}

fn finished(cx: &mut TestAppContext, m: &Entity<McpModel>) -> McpCallOutcome {
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| m.last_call().is_some() && !m.is_calling())
    });
    m.read_with(cx, |m, _| m.last_call().cloned())
        .expect("an outcome")
}

#[gpui_kit::test]
fn both_sections_sit_after_tools_and_ask_to_connect(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup_with(cx, Default::default());
    let e = editor(cx, &s, tab);
    assert_eq!(
        cx.read(|app| e.read(app).sections(app)),
        [
            Section::Tools,
            Section::Resources,
            Section::Prompts,
            Section::Calls,
            Section::Headers,
            Section::Auth,
            Section::Vars,
            Section::Script,
            Section::Assertions,
            Section::Docs
        ]
    );
    show(cx, &s, tab, Section::Resources);
    assert_eq!(
        label(cx, s.win, "mcp-resources-empty").as_deref(),
        Some("Connect to list the server's resources")
    );
    show(cx, &s, tab, Section::Prompts);
    assert_eq!(
        label(cx, s.win, "mcp-prompts-empty").as_deref(),
        Some("Connect to list the server's prompts")
    );
}

#[gpui_kit::test]
fn a_resource_row_and_read_show_it_in_the_result(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup_with(cx, Default::default());
    let m = model(cx, &s, tab);
    open_lists(cx, &s, &m);
    show(cx, &s, tab, Section::Resources);
    assert_eq!(
        label(cx, s.win, ("mcp-resource", 0usize)).as_deref(),
        Some("file:///readme.md")
    );
    click(cx, s.win, ("mcp-resource", 0usize));
    click(cx, s.win, "mcp-read");
    let McpCallOutcome::Done {
        subject, blocks, ..
    } = finished(cx, &m)
    else {
        panic!("a read result");
    };
    assert_eq!(subject, McpSubject::Resource("file:///readme.md".into()));
    assert_eq!(blocks[0].body, "# Readme");
}

#[gpui_kit::test]
fn a_prompt_row_and_get_send_the_model_drafts(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup_with(cx, Default::default());
    let m = model(cx, &s, tab);
    open_lists(cx, &s, &m);
    show(cx, &s, tab, Section::Prompts);
    assert_eq!(
        label(cx, s.win, ("mcp-prompt", 0usize)).as_deref(),
        Some("summarise")
    );
    click(cx, s.win, ("mcp-prompt", 0usize));
    m.update(cx, |m, cx| {
        m.set_prompt_arg("summarise", "topic", "rust".into(), cx)
    });
    click(cx, s.win, "mcp-get");
    let McpCallOutcome::Done {
        subject, blocks, ..
    } = finished(cx, &m)
    else {
        panic!("a prompt result");
    };
    assert_eq!(subject, McpSubject::Prompt("summarise".into()));
    assert_eq!(
        blocks.last().map(|b| b.body.as_str()),
        Some("Summarise rust")
    );
}

#[gpui_kit::test]
fn a_tools_only_server_reads_as_offering_nothing(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup_with(
        cx,
        mcp_fixture::McpScript {
            tools_only: true,
            ..Default::default()
        },
    );
    let m = model(cx, &s, tab);
    open_lists(cx, &s, &m);
    show(cx, &s, tab, Section::Resources);
    assert_eq!(
        label(cx, s.win, "mcp-resources-empty").as_deref(),
        Some("This server offers no resources")
    );
    show(cx, &s, tab, Section::Prompts);
    assert_eq!(
        label(cx, s.win, "mcp-prompts-empty").as_deref(),
        Some("This server offers no prompts")
    );
}

#[gpui_kit::test]
fn a_failed_prompt_list_says_why(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup_with(
        cx,
        mcp_fixture::McpScript {
            prompts_fail: true,
            ..Default::default()
        },
    );
    let m = model(cx, &s, tab);
    open_lists(cx, &s, &m);
    show(cx, &s, tab, Section::Prompts);
    let text = label(cx, s.win, "mcp-prompts-empty").expect("a reason");
    assert!(text.starts_with("Could not list prompts: "), "{text}");
}

#[gpui_kit::test]
fn ctrl_enter_reads_on_resources_and_gets_on_prompts(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup_with(cx, Default::default());
    let m = model(cx, &s, tab);
    open_lists(cx, &s, &m);
    let area = cx.read(|app| s.shell.read(app).tab_area().clone());
    let send = |cx: &mut TestAppContext| {
        cx.update_window(s.win, |_, w, cx| {
            area.update(cx, |a, cx| a.send_active(&SendActive, w, cx))
        })
        .unwrap();
        cx.run_until_parked();
    };
    show(cx, &s, tab, Section::Resources);
    send(cx);
    let McpCallOutcome::Done { subject, .. } = finished(cx, &m) else {
        panic!("read")
    };
    assert_eq!(subject, McpSubject::Resource("file:///readme.md".into()));
    show(cx, &s, tab, Section::Prompts);
    m.update(cx, |m, cx| {
        m.set_prompt_arg("summarise", "topic", "go".into(), cx)
    });
    send(cx);
    wait_real(cx, |cx| {
        m.read_with(cx, |m, _| {
            matches!(
                m.last_call(),
                Some(McpCallOutcome::Done {
                    subject: McpSubject::Prompt(_),
                    ..
                })
            )
        })
    });
}

// A tool call holds the request slot: Read and Get stay locked, but keep their idle labels,
// since neither a read nor a get is running.
#[gpui_kit::test]
fn a_tool_call_leaves_read_and_get_labelled_idle(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup_with(cx, Default::default());
    let m = model(cx, &s, tab);
    open_lists(cx, &s, &m);
    m.update(cx, |m, cx| {
        m.select_resource("file:///readme.md", cx);
        m.select_prompt("summarise", cx);
    });
    let root = s.root.clone();
    let started = m.update(cx, |m, cx| {
        m.run_saved(&root, ip("tools.yml"), "slow", "{}", None, cx)
    });
    assert!(started, "the slow call starts");
    show(cx, &s, tab, Section::Resources);
    assert_eq!(label(cx, s.win, "mcp-read").as_deref(), Some("Read"));
    show(cx, &s, tab, Section::Prompts);
    assert_eq!(label(cx, s.win, "mcp-get").as_deref(), Some("Get"));
    assert_eq!(
        m.read_with(cx, |m, _| m.in_flight().cloned()),
        Some(McpSubject::Tool("slow".into()))
    );
    m.update(cx, |m, cx| m.disconnect(cx));
}

// A read names the resource it runs for, so only that resource's Read says Reading.
#[gpui_kit::test]
fn a_read_in_flight_names_its_resource(cx: &mut TestAppContext) {
    let (_server, _col, s, tab) = setup_with(cx, Default::default());
    let m = model(cx, &s, tab);
    open_lists(cx, &s, &m);
    let subject = m.update(cx, |m, cx| {
        m.select_resource("file:///readme.md", cx);
        assert!(m.read_resource(cx), "the read starts");
        m.in_flight().cloned()
    });
    assert_eq!(
        subject,
        Some(McpSubject::Resource("file:///readme.md".into()))
    );
    finished(cx, &m);
    assert_eq!(m.read_with(cx, |m, _| m.in_flight().cloned()), None);
}

#[gpui_kit::test]
fn read_and_get_read_cancel_while_their_request_runs(cx: &mut TestAppContext) {
    let script = mcp_fixture::McpScript {
        slow_offers: true,
        ..Default::default()
    };
    let (_server, _col, s, tab) = setup_with(cx, script);
    let m = model(cx, &s, tab);
    open_lists(cx, &s, &m);
    m.update(cx, |m, cx| {
        m.select_resource("file:///slow", cx);
        m.select_prompt("slow", cx);
    });
    show(cx, &s, tab, Section::Resources);
    click(cx, s.win, "mcp-read");
    assert_eq!(label(cx, s.win, "mcp-read").as_deref(), Some("Cancel"));
    click(cx, s.win, "mcp-read");
    assert_eq!(
        m.read_with(cx, |m, _| m.last_call().cloned()),
        Some(McpCallOutcome::Cancelled {
            subject: McpSubject::Resource("file:///slow".into())
        })
    );
    assert_eq!(label(cx, s.win, "mcp-read").as_deref(), Some("Read"));
    show(cx, &s, tab, Section::Prompts);
    click(cx, s.win, "mcp-get");
    assert_eq!(label(cx, s.win, "mcp-get").as_deref(), Some("Cancel"));
    click(cx, s.win, "mcp-get");
    assert_eq!(
        m.read_with(cx, |m, _| m.last_call().cloned()),
        Some(McpCallOutcome::Cancelled {
            subject: McpSubject::Prompt("slow".into())
        })
    );
}
