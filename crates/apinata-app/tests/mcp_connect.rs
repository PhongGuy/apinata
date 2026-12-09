//! A tab's MCP session against the in-process fixture: prepare, connect, tools, disconnect, races.

use crate::support::*;

use apinata_app::command::{Command, McpPrepared};
use apinata_app::mcp_model::{McpModel, McpPhase, badge};
use apinata_core::McpEventKind;
use gpui_kit::{AppContext as _, Entity, TestAppContext};

pub struct Live {
    pub _server: mcp_fixture::McpServer,
    pub _col: tempfile::TempDir,
    pub _state: tempfile::TempDir,
    pub _ws: Entity<apinata_app::workspace::Workspace>,
    pub root: std::path::PathBuf,
    pub model: Entity<McpModel>,
}

/// The fixture, `tools.yml` pointing at it, and a model.
pub fn live(cx: &mut TestAppContext) -> Live {
    http_ready(cx);
    let server = mcp_served(cx);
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

/// A model over a collection whose `tools.yml` points at `url`; nothing serves it.
fn offline(
    cx: &mut TestAppContext,
    url: &str,
) -> (
    tempfile::TempDir,
    tempfile::TempDir,
    std::path::PathBuf,
    Entity<McpModel>,
) {
    http_ready(cx);
    model_over(cx, mcp_collection(url))
}

/// A model over `col`, on the runtime the test already started.
fn model_over(
    cx: &mut TestAppContext,
    col: tempfile::TempDir,
) -> (
    tempfile::TempDir,
    tempfile::TempDir,
    std::path::PathBuf,
    Entity<McpModel>,
) {
    let (state, ws, root) = open_dir(cx, &col);
    let model = cx.new(|_| McpModel::new(ws.clone()));
    (col, state, root, model)
}

pub fn phase(cx: &mut TestAppContext, m: &Entity<McpModel>) -> McpPhase {
    m.read_with(cx, |m, _| m.phase().clone())
}

pub fn connect(cx: &mut TestAppContext, l: &Live) {
    let root = l.root.clone();
    assert!(
        l.model
            .update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx)),
        "a connect starts"
    );
}

pub fn wait_open(cx: &mut TestAppContext, l: &Live) {
    wait_real(cx, |cx| {
        phase(cx, &l.model) == McpPhase::Open && l.model.read_with(cx, |m, _| !m.tools().is_empty())
    });
}

fn failed(cx: &mut TestAppContext, m: &Entity<McpModel>) -> String {
    wait_real(cx, |cx| matches!(phase(cx, m), McpPhase::Failed(_)));
    match phase(cx, m) {
        McpPhase::Failed(reason) => reason,
        other => panic!("{other:?}"),
    }
}

fn log(cx: &mut TestAppContext, m: &Entity<McpModel>) -> Vec<(McpEventKind, String)> {
    m.read_with(cx, |m, _| {
        m.log()
            .events()
            .map(|e| (e.kind.clone(), e.data.clone()))
            .collect()
    })
}

fn prepare(
    cx: &mut TestAppContext,
    col: &tempfile::TempDir,
    rel: &str,
) -> Result<McpPrepared, String> {
    let model = open(cx, col);
    let (reply, answer) = async_channel::bounded(1);
    send(
        cx,
        &model,
        Command::McpPrepare {
            item: ip(rel),
            reply,
        },
    );
    cx.run_until_parked();
    answer.try_recv().expect("answered")
}

#[gpui_kit::test]
fn prepare_answers_with_the_draft_and_refuses_other_kinds(cx: &mut TestAppContext) {
    let col = mcp_collection("http://127.0.0.1:9/mcp");
    let prepared = prepare(cx, &col, "tools.yml").expect("prepared");
    assert_eq!(prepared.file.url(), "http://127.0.0.1:9/mcp");
    let e = prepare(cx, &col, "a.yml").err().expect("refused");
    assert!(e.contains("is not an MCP request"), "{e}");
    let e = prepare(cx, &col, "gone.yml").err().expect("refused");
    assert!(e.contains("gone.yml"), "{e}");
}

#[gpui_kit::test]
fn connect_lists_the_tools_and_disconnect_closes(cx: &mut TestAppContext) {
    let l = live(cx);
    assert_eq!(badge(&phase(cx, &l.model), None), "Not connected");
    connect(cx, &l);
    let root = l.root.clone();
    assert!(
        !l.model
            .update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx)),
        "one session per tab"
    );
    wait_open(cx, &l);
    let (names, selected, label) = l.model.read_with(cx, |m, _| {
        (
            m.tools().iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
            m.selected_tool().map(str::to_owned),
            badge(m.phase(), m.server()),
        )
    });
    assert_eq!(names, ["add", "fail", "slow", "ask", "whoami", "big"]);
    assert_eq!(
        selected.as_deref(),
        Some("add"),
        "the first tool is selected"
    );
    assert_eq!(label, "Connected to fixture 1.2.3");
    l.model.update(cx, |m, cx| m.disconnect(cx));
    wait_real(cx, |cx| phase(cx, &l.model) == McpPhase::Closed);
    let kinds: Vec<McpEventKind> = log(cx, &l.model).into_iter().map(|(k, _)| k).collect();
    assert_eq!(kinds.first(), Some(&McpEventKind::Connecting));
    assert_eq!(kinds.last(), Some(&McpEventKind::Closed));
    let listed = McpEventKind::Sent {
        method: Some("tools/list".into()),
    };
    assert!(kinds.contains(&listed), "{kinds:?}");
}

#[gpui_kit::test]
fn a_reconnect_starts_a_fresh_log_and_keeps_the_selection(cx: &mut TestAppContext) {
    let l = live(cx);
    connect(cx, &l);
    wait_open(cx, &l);
    l.model.update(cx, |m, cx| m.select_tool("whoami", cx));
    l.model
        .update(cx, |m, cx| m.select_tool("no-such-tool", cx));
    l.model.update(cx, |m, cx| m.disconnect(cx));
    wait_real(cx, |cx| phase(cx, &l.model) == McpPhase::Closed);
    connect(cx, &l);
    wait_open(cx, &l);
    let first = log(cx, &l.model).first().map(|(k, _)| k.clone());
    assert_eq!(
        first,
        Some(McpEventKind::Connecting),
        "the old session's rows are gone"
    );
    let selected = l
        .model
        .read_with(cx, |m, _| m.selected_tool().map(str::to_owned));
    assert_eq!(selected.as_deref(), Some("whoami"));
}

#[gpui_kit::test]
fn a_failed_tool_listing_keeps_the_session_open_and_says_why(cx: &mut TestAppContext) {
    http_ready(cx);
    let server = mcp_served_with(
        cx,
        mcp_fixture::McpScript {
            endless_pages: true,
            ..Default::default()
        },
    );
    // A hundred pages outlast the 2 s call timeout of a debug build, so this item waits 30 s.
    let item = mcp_item(&server.url).replace("callTimeout: 2000", "callTimeout: 30000");
    let col = write_tree(&[("opencollection.yml", ROOT), ("tools.yml", &item)]);
    let (_col, _state, root, model) = model_over(cx, col);
    model.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| m.tools_error().is_some())
    });
    let (phase, tools, error) = model.read_with(cx, |m, _| {
        (
            m.phase().clone(),
            m.tools().len(),
            m.tools_error().map(str::to_owned),
        )
    });
    assert_eq!((phase, tools), (McpPhase::Open, 0));
    assert!(
        error.as_deref().is_some_and(|e| e.contains("paging")),
        "{error:?}"
    );
}

#[gpui_kit::test]
fn a_refused_connect_fails_with_the_reason_in_the_log(cx: &mut TestAppContext) {
    // A port bound then released: nothing listens there.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (_col, _state, root, model) = offline(cx, &format!("http://127.0.0.1:{port}/mcp"));
    model.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    let reason = failed(cx, &model);
    assert_eq!(
        reason,
        format!("Couldn't reach 127.0.0.1:{port}: connection refused")
    );
    // The log keeps the whole error behind the short line.
    let rows = log(cx, &model);
    assert!(
        rows.iter().any(|(k, d)| *k == McpEventKind::Error
            && d.contains(&format!("http://127.0.0.1:{port}/mcp"))
            && d.contains("could not connect")),
        "{rows:?}"
    );
    assert!(model.read_with(cx, |m, _| m.tools().is_empty()));
}

#[gpui_kit::test]
fn an_unresolved_variable_fails_the_connect_and_names_it(cx: &mut TestAppContext) {
    let (_col, _state, root, model) = offline(cx, "{{mcp_base}}/mcp");
    model.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx));
    let reason = failed(cx, &model);
    assert!(reason.contains("mcp_base"), "{reason}");
}

#[gpui_kit::test]
fn a_stdio_item_is_refused_before_anything_runs(cx: &mut TestAppContext) {
    let (_col, _state, root, model) = offline(cx, "http://127.0.0.1:9/mcp");
    model.update(cx, |m, cx| m.connect(&root, ip("local.yml"), cx));
    let reason = failed(cx, &model);
    assert!(reason.contains("needs approval in a window"), "{reason}");
}

#[gpui_kit::test]
fn disconnect_while_connecting_drops_the_attempt(cx: &mut TestAppContext) {
    let l = live(cx);
    connect(cx, &l);
    l.model.update(cx, |m, cx| m.disconnect(cx));
    assert_eq!(phase(cx, &l.model), McpPhase::Idle);
    // Give a late session time to arrive; it must be closed, never shown.
    for _ in 0..20 {
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(phase(cx, &l.model), McpPhase::Idle);
    assert!(
        l.model
            .read_with(cx, |m, _| m.tools().is_empty() && m.server().is_none())
    );
}

#[gpui_kit::test]
fn a_disconnect_after_the_runtime_is_gone_still_reaches_closed(cx: &mut TestAppContext) {
    let l = live(cx);
    connect(cx, &l);
    wait_open(cx, &l);
    cx.update(apinata_app::tokio_bridge::shutdown);
    l.model.update(cx, |m, cx| m.disconnect(cx));
    wait_real(cx, |cx| phase(cx, &l.model) == McpPhase::Closed);
}

// A URL builder splits this secret at `&` and `=` and encodes the parts one by one.
const SPLIT_SECRET: &str = "Zq9k+Wx7&Mv3 Pp5=Rr8\u{e9}";

#[gpui_kit::test]
fn the_connecting_row_shows_no_piece_of_a_split_secret(cx: &mut TestAppContext) {
    http_ready(cx);
    // A port bound then released: nothing listens there, so the connect fails after its row.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let item = format!(
        "info:\n  name: Tools\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: http\n  url: \"http://127.0.0.1:{port}/mcp?key={{{{token}}}}&n=1\"\n  auth: inherit\nsettings:\n  encodeUrl: true\n"
    );
    let dev = "name: dev\nvariables:\n  - name: token\n    secret: true\n";
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", dev),
        ("tools.yml", &item),
    ]);
    let c = apinata_core::Collection::open(col.path()).unwrap();
    let store = apinata_core::MemoryStore::new();
    apinata_core::SecretStore::set(&store, &c.secret_key("dev", "token"), SPLIT_SECRET).unwrap();
    let state = tempfile::tempdir().unwrap();
    let session = session_at(cx, &state, apinata_app::session::Session::default());
    let ws = cx
        .new(|cx| apinata_app::workspace::Workspace::new(std::sync::Arc::new(store), session, cx));
    let root = col.path().to_path_buf();
    ws.update(cx, |w, cx| w.open(root.clone(), cx));
    cx.run_until_parked();
    ws.update(cx, |w, cx| {
        w.select_environment(&root, Some("dev".into()), cx)
    });
    cx.run_until_parked();
    let model = cx.new(|_| McpModel::new(ws.clone()));
    assert!(model.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx)));
    failed(cx, &model);
    let rows = log(cx, &model);
    let connecting: Vec<&String> = (rows.iter())
        .filter(|(k, _)| *k == McpEventKind::Connecting)
        .map(|(_, d)| d)
        .collect();
    assert_eq!(connecting.len(), 1, "{rows:?}");
    for (_, data) in &rows {
        let shown = data.to_ascii_lowercase();
        for marker in ["zq9k", "wx7", "mv3", "pp5", "rr8"] {
            assert!(!shown.contains(marker), "{marker} shows in {data:?}");
        }
    }
    assert!(connecting[0].contains("key=[redacted]&n=1"), "{rows:?}");
}

#[gpui_kit::test]
fn a_failed_connect_masks_a_secret_the_url_parser_lowercased_in_the_host(cx: &mut TestAppContext) {
    http_ready(cx);
    // The parser lowercases the host, so the error names it in another case than the secret.
    let item = "info:\n  name: Tools\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: http\n  url: \"http://{{tenant}}.invalid/mcp\"\n  auth: inherit\n";
    let dev = "name: dev\nvariables:\n  - name: tenant\n    secret: true\n";
    let col = write_tree(&[
        ("opencollection.yml", ROOT),
        ("environments/dev.yml", dev),
        ("tools.yml", item),
    ]);
    let c = apinata_core::Collection::open(col.path()).unwrap();
    let store = apinata_core::MemoryStore::new();
    apinata_core::SecretStore::set(&store, &c.secret_key("dev", "tenant"), "MyTenant").unwrap();
    let (_state, ws, root) = open_dir_with(cx, &col, std::sync::Arc::new(store));
    ws.update(cx, |w, cx| {
        w.select_environment(&root, Some("dev".into()), cx)
    });
    cx.run_until_parked();
    let model = cx.new(|_| McpModel::new(ws.clone()));
    assert!(model.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx)));
    let mut shown = vec![failed(cx, &model)];
    shown.extend(log(cx, &model).into_iter().map(|(_, data)| data));
    assert!(shown.iter().any(|s| s.contains("[redacted]")), "{shown:?}");
    for text in &shown {
        assert!(!text.to_ascii_lowercase().contains("mytenant"), "{text}");
    }
}
