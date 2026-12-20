//! A gRPC, WebSocket, Socket.IO or MCP tab whose OAuth 2 token is missing or cannot be
//! fetched still shows the hidden characters its request holds, and never a secret.

use crate::support::Opened as _;
use crate::support::*;

use apinata_app::grpc_call_model::{GrpcCallModel, GrpcCallPhase};
use apinata_app::grpc_log_view::GrpcLogView;
use apinata_app::grpc_method_section::GrpcMethodSection;
use apinata_app::grpc_model::{GrpcModel, SchemaInputs, SchemaState};
use apinata_app::mcp_model::{McpModel, McpPhase};
use apinata_app::mcp_output_view::McpOutputView;
use apinata_app::ws_log_view::WsLogView;
use apinata_app::ws_model::{WsModel, WsPhase};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Render, TestAppContext, WindowOptions, point, px,
    size,
};

const CLIENT_SECRET: &str = "cs-77aa-SECRET";
const SHOWN: &str = "Hidden character U+200B in the value of header \"X-Key\"";

/// A local address nothing listens on.
fn closed_port() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    format!("http://{}", listener.local_addr().expect("addr"))
}

/// An `X-Key` row with a zero-width space under `rows`, then client-credentials auth whose
/// token endpoint is a closed port, both under a kind's block.
fn marked(rows: &str) -> String {
    format!(
        "  {rows}:\n    - name: X-Key\n      value: \"a\u{200b}b\"\n  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{}/token\"\n    credentials:\n      clientId: app\n      clientSecret: {CLIENT_SECRET}\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n",
        closed_port()
    )
}

/// A gRPC item calling the echo method at a closed port, from `protos/echo.proto` or, when
/// `proto` is false, by reflection.
fn grpc_item(proto: bool) -> String {
    let proto = if proto {
        "  protoFilePath: protos/echo.proto\n"
    } else {
        ""
    };
    format!(
        "info:\n  name: G\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: \"grpc://127.0.0.1:9\"\n  method: /echo.Echo/Unary\n  methodType: unary\n{proto}{}  message:\n    - title: m\n      message: '{{\"text\":\"hi\"}}'\n",
        marked("metadata")
    )
}

fn grpc_collection(proto: bool) -> tempfile::TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("protos/echo.proto", ECHO_PROTO),
        ("g.yml", &grpc_item(proto)),
    ])
}

/// A window of `width` by `height` showing the view `build` makes.
fn window<V: Render + 'static>(
    cx: &mut TestAppContext,
    (width, height): (f32, f32),
    build: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::Context<V>) -> V + 'static,
) -> AnyWindowHandle {
    crate::support::init(cx);
    let options = WindowOptions {
        window_bounds: Some(gpui_kit::WindowBounds::Windowed(Bounds::new(
            point(px(0.), px(0.)),
            size(px(width), px(height)),
        ))),
        ..WindowOptions::default()
    };
    let (win, _view) = cx
        .update(|cx| gpui_kit::open_window(options, cx, |w, cx| cx.new(|cx| build(w, cx))))
        .opened(cx)
        .unwrap();
    win
}

/// The labels of the rows `(id, 0..)`, in order.
fn rows(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) -> Vec<String> {
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        (0..16usize)
            .map_while(|ix| w.try_find((id, ix)))
            .filter_map(|e| e.label().map(str::to_owned))
            .collect()
    })
    .unwrap()
}

/// Whether row `(id, 0)` lies wholly inside a window `height` tall.
fn in_view(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str, height: f32) -> bool {
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        let bounds = w.try_find((id, 0usize)).expect("the row").bounds();
        bounds.top() >= px(0.) && bounds.bottom() <= px(height)
    })
    .unwrap()
}

fn a_grpc_call_shows_the_warning(cx: &mut TestAppContext, proto: bool) {
    http_ready(cx);
    let col = grpc_collection(proto);
    let (_state, ws, root) = open_dir(cx, &col);
    let schema = cx.new(|_| GrpcModel::new(ws.clone()));
    let model = cx.new(|_| GrpcCallModel::new(ws.clone(), schema));
    assert!(model.update(cx, |m, cx| m.start(&root, ip("g.yml"), cx)));
    wait_real(cx, |cx| model.read_with(cx, |m, _| !m.is_live()));
    let phase = model.read_with(cx, |m, _| m.phase().clone());
    let GrpcCallPhase::Failed(reason) = &phase else {
        panic!("{phase:?}")
    };
    assert!(reason.contains("/token"), "{reason}");
    assert!(!reason.contains(CLIENT_SECRET), "{reason}");
    assert_eq!(model.read_with(cx, |m, _| m.warnings().to_vec()), [SHOWN]);
    // A short pane still shows the row: it sits above the log, which gives up its height.
    let shown = model.clone();
    let win = window(cx, (480., 120.), move |w, cx| {
        GrpcLogView::new(shown, w, cx)
    });
    assert_eq!(rows(cx, win, "grpc-log-warning"), [SHOWN]);
    assert!(in_view(cx, win, "grpc-log-warning", 120.));
}

#[gpui_kit::test]
fn a_proto_grpc_call_whose_token_fetch_fails_shows_the_warning(cx: &mut TestAppContext) {
    a_grpc_call_shows_the_warning(cx, true);
}

#[gpui_kit::test]
fn a_reflected_grpc_call_whose_token_fetch_fails_shows_the_warning(cx: &mut TestAppContext) {
    a_grpc_call_shows_the_warning(cx, false);
}

#[gpui_kit::test]
fn a_reflection_that_fails_keeps_the_warning_of_its_target(cx: &mut TestAppContext) {
    http_ready(cx);
    let item = "info:\n  name: G\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: \"grpc://127.0.0.1:9\"\n  method: /echo.Echo/Unary\n  methodType: unary\n  metadata:\n    - name: X-Key\n      value: \"a\u{200b}b\"\n";
    let col = write_tree(&[("opencollection.yml", ROOT), ("g.yml", item)]);
    let (_state, ws, root) = open_dir(cx, &col);
    let model = cx.new(|_| GrpcModel::new(ws.clone()));
    let inputs = ws.read_with(cx, |w, cx| {
        SchemaInputs::of(&w.snapshot(&root, cx).expect("open"), &ip("g.yml")).expect("gRPC")
    });
    assert!(model.update(cx, |m, cx| m.load(&root, ip("g.yml"), inputs.clone(), cx)));
    wait_real(cx, |cx| model.read_with(cx, |m, _| !m.is_loading()));
    let state = model.read_with(cx, |m, _| m.state().clone());
    assert!(matches!(state, SchemaState::Failed { .. }), "{state:?}");
    assert_eq!(model.read_with(cx, |m, _| m.warnings().to_vec()), [SHOWN]);
    // The next load starts without the last one's warnings.
    model.update(cx, |m, cx| {
        m.load(&root, ip("g.yml"), inputs, cx);
        assert!(m.warnings().is_empty());
    });
    wait_real(cx, |cx| model.read_with(cx, |m, _| !m.is_loading()));
}

#[gpui_kit::test]
fn a_reflection_whose_token_fetch_fails_shows_the_warning_under_its_note(cx: &mut TestAppContext) {
    http_ready(cx);
    let col = grpc_collection(false);
    let (_state, ws, root) = open_dir(cx, &col);
    let model = cx.new(|_| GrpcModel::new(ws.clone()));
    let inputs = ws.read_with(cx, |w, cx| {
        SchemaInputs::of(&w.snapshot(&root, cx).expect("open"), &ip("g.yml")).expect("gRPC")
    });
    assert!(model.update(cx, |m, cx| m.load(&root, ip("g.yml"), inputs, cx)));
    wait_real(cx, |cx| model.read_with(cx, |m, _| !m.is_loading()));
    let state = model.read_with(cx, |m, _| m.state().clone());
    let SchemaState::Failed { message } = &state else {
        panic!("{state:?}")
    };
    assert!(message.contains("/token"), "{message}");
    assert!(!format!("{state:?}").contains(CLIENT_SECRET));
    assert_eq!(model.read_with(cx, |m, _| m.warnings().to_vec()), [SHOWN]);

    let grpc = view_of(cx, &ws, &root, "g.yml")
        .grpc
        .clone()
        .expect("a gRPC view");
    let shown = model.clone();
    let (win, host) = host_section(cx, move |w, cx| GrpcMethodSection::new(shown, w, cx));
    let section = host.read_with(cx, |h, _| h.view.clone());
    cx.update_window(win, |_, w, cx| {
        section.update(cx, |s, cx| s.load(&grpc, &[], w, cx))
    })
    .unwrap();
    assert!(present(cx, win, "grpc-schema-note"));
    assert_eq!(rows(cx, win, "grpc-schema-warning"), [SHOWN]);
}

fn a_socket_shows_the_warning(cx: &mut TestAppContext, sio: bool) {
    http_ready(cx);
    let (kind, url) = match sio {
        true => ("socketio", "http://127.0.0.1:9"),
        false => ("websocket", "ws://127.0.0.1:9/ws"),
    };
    let item = format!(
        "info:\n  name: S\n  type: {kind}\n  seq: 1\n\n{kind}:\n  url: \"{url}\"\n{}",
        marked("headers")
    );
    let col = write_tree(&[("opencollection.yml", ROOT), ("s.yml", &item)]);
    let (_state, ws, root) = open_dir(cx, &col);
    let model = cx.new(|_| WsModel::new(ws.clone()));
    model.update(cx, |m, cx| match sio {
        true => m.connect_sio(&root, ip("s.yml"), cx),
        false => m.connect(&root, ip("s.yml"), cx),
    });
    wait_real(cx, |cx| model.read_with(cx, |m, _| !m.is_live()));
    let phase = model.read_with(cx, |m, _| m.phase().clone());
    assert!(matches!(phase, WsPhase::Failed(_)), "{phase:?}");
    assert!(!format!("{phase:?}").contains(CLIENT_SECRET));
    assert_eq!(model.read_with(cx, |m, _| m.warnings().to_vec()), [SHOWN]);
    let shown = model.clone();
    let win = window(cx, (480., 160.), move |w, cx| WsLogView::new(shown, w, cx));
    assert_eq!(rows(cx, win, "ws-warning"), [SHOWN]);
    assert!(in_view(cx, win, "ws-warning", 160.));
}

#[gpui_kit::test]
fn a_websocket_without_a_cached_token_shows_the_warning(cx: &mut TestAppContext) {
    a_socket_shows_the_warning(cx, false);
}

#[gpui_kit::test]
fn a_socketio_tab_without_a_cached_token_shows_the_warning(cx: &mut TestAppContext) {
    a_socket_shows_the_warning(cx, true);
}

#[gpui_kit::test]
fn an_mcp_tab_without_a_cached_token_shows_the_warning(cx: &mut TestAppContext) {
    http_ready(cx);
    let item = format!(
        "info:\n  name: Tools\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: http\n  url: \"http://127.0.0.1:9/mcp\"\n{}",
        marked("headers")
    );
    let col = write_tree(&[("opencollection.yml", ROOT), ("tools.yml", &item)]);
    let (_state, ws, root) = open_dir(cx, &col);
    let model = cx.new(|_| McpModel::new(ws.clone()));
    assert!(model.update(cx, |m, cx| m.connect(&root, ip("tools.yml"), cx)));
    wait_real(cx, |cx| {
        model.read_with(cx, |m, _| matches!(m.phase(), McpPhase::Failed(_)))
    });
    let phase = model.read_with(cx, |m, _| m.phase().clone());
    assert!(!format!("{phase:?}").contains(CLIENT_SECRET));
    assert_eq!(model.read_with(cx, |m, _| m.warnings().to_vec()), [SHOWN]);
    let shown = model.clone();
    let win = window(cx, (480., 160.), move |w, cx| {
        McpOutputView::new(shown, w, cx)
    });
    assert_eq!(rows(cx, win, "mcp-warning"), [SHOWN]);
    assert!(in_view(cx, win, "mcp-warning", 160.));
}
