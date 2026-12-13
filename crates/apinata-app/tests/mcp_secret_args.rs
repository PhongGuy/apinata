//! A secret variable used in a tool or prompt argument and echoed back by the server shows
//! masked in the MCP tab's Result.

use crate::support::*;

use apinata_app::mcp_model::{McpCallOutcome, McpListing, McpModel};
use apinata_app::mcp_result::ResultBlock;
use apinata_app::tabs::TabId;
use gpui_kit::AppContext as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Entity, TestAppContext};

// Plain letters and digits, so every echo carries it as typed.
const ARG_SECRET: &str = "ArgS3cretValue77";

struct Tab {
    _server: mcp_fixture::McpServer,
    _col: tempfile::TempDir,
    s: Started,
    model: Entity<McpModel>,
}

// The app with `tools.yml` open on the fixture and environment dev selected, whose secret
// `token` holds `ARG_SECRET`; the session is open with its prompts listed.
fn open_tab(cx: &mut TestAppContext) -> Tab {
    http_ready(cx);
    let server = mcp_served(cx);
    let dev = "name: dev\nvariables:\n  - name: token\n    secret: true\n";
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", dev),
        ("tools.yml", &mcp_item(&server.url)),
    ]);
    let c = apinata_core::Collection::open(col.path()).unwrap();
    let store = apinata_core::MemoryStore::new();
    apinata_core::SecretStore::set(&store, &c.secret_key("dev", "token"), ARG_SECRET).unwrap();
    let s = started_with_store(cx, &col, std::sync::Arc::new(store));
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| {
        w.select_environment(&root, Some("dev".into()), cx)
    });
    cx.run_until_parked();
    let tab: TabId =
        s.ws.update(cx, |w, cx| w.open_item(&root, ip("tools.yml"), true, cx))
            .expect("opens");
    frame(cx, s.win);
    let model = cx.read(|app| {
        let area = s.shell.read(app).tab_area().read(app);
        area.editor(tab)
            .expect("editor")
            .read(app)
            .mcp_model()
            .clone()
    });
    assert!(model.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx)));
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| matches!(m.prompts(), McpListing::Listed(_)))
    });
    Tab {
        _server: server,
        _col: col,
        s,
        model,
    }
}

fn finished(cx: &mut TestAppContext, t: &Tab) -> Vec<ResultBlock> {
    wait_real(cx, |cx| t.model.read_with(cx, |m, _| !m.is_calling()));
    match t.model.read_with(cx, |m, _| m.last_call().cloned()) {
        Some(McpCallOutcome::Done { blocks, .. }) => blocks,
        other => panic!("{other:?}"),
    }
}

// Every label and value the window drew; none may hold the secret.
fn drawn(cx: &mut TestAppContext, t: &Tab) -> Vec<String> {
    frame(cx, t.s.win);
    cx.update_window(t.s.win, |_, w, _| {
        gpui_kit::base::test_support::snapshots(w)
            .iter()
            .flat_map(|n| [n.label(), n.value()])
            .flatten()
            .map(str::to_owned)
            .collect()
    })
    .unwrap()
}

fn shows_no_secret(cx: &mut TestAppContext, t: &Tab) {
    let drawn = drawn(cx, t);
    assert!(
        drawn.iter().all(|text| !text.contains(ARG_SECRET)),
        "{drawn:?}"
    );
}

#[gpui_kit::test]
fn a_tool_result_masks_a_secret_argument_it_echoes(cx: &mut TestAppContext) {
    let t = open_tab(cx);
    let root = t.s.root.clone();
    // The echo tool is unlisted, so it runs as a saved call would.
    let args = "{\"texts\": [\"tool got {{token}}\"]}";
    assert!(t.model.update(cx, |m, cx| {
        m.run_saved(&root, ip("tools.yml"), "echo", args, None, cx)
    }));
    let blocks = finished(cx, &t);
    // The drawn Result is checked first, so a lost mask fails on what the person sees.
    shows_no_secret(cx, &t);
    assert_eq!(
        blocks,
        [ResultBlock {
            label: "Text".into(),
            body: "tool got [redacted]".into()
        }]
    );
    assert_eq!(
        label_of(cx, &t, ("mcp-block", 0usize)).as_deref(),
        Some("Text")
    );
}

#[gpui_kit::test]
fn a_prompt_result_masks_a_secret_argument_it_echoes(cx: &mut TestAppContext) {
    let t = open_tab(cx);
    let root = t.s.root.clone();
    t.model.update(cx, |m, cx| {
        m.select_prompt("summarise", cx);
        m.set_prompt_arg("summarise", "topic", "{{token}}".into(), cx);
        m.set_prompt_arg("summarise", "style", "like {{token}}".into(), cx);
    });
    assert!(
        t.model
            .update(cx, |m, cx| m.get_prompt(&root, ip("tools.yml"), cx))
    );
    let blocks = finished(cx, &t);
    let bodies: Vec<&str> = blocks.iter().map(|b| b.body.as_str()).collect();
    assert_eq!(
        bodies,
        [
            "Summarises a topic",
            "Summarise [redacted]",
            "style like [redacted]"
        ]
    );
    shows_no_secret(cx, &t);
}

fn label_of(
    cx: &mut TestAppContext,
    t: &Tab,
    id: impl Into<gpui_kit::ElementId>,
) -> Option<String> {
    frame(cx, t.s.win);
    let id = id.into();
    cx.update_window(t.s.win, |_, w, _| {
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}
