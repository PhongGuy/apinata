//! The Method section: source, Reflect or Reload, the method picker, the example and notes.

use crate::support::*;

use apinata_app::command::Edit;
use apinata_app::grpc_method_section::{GrpcMethodEvent, GrpcMethodSection};
use apinata_app::grpc_model::{GrpcModel, SchemaInputs};
use apinata_app::snapshot::GrpcView;
use apinata_core::GrpcMethodType;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};
use std::cell::RefCell;
use std::rc::Rc;

struct Fixture {
    _col: tempfile::TempDir,
    _state: tempfile::TempDir,
    win: AnyWindowHandle,
    host: Entity<SectionHost<GrpcMethodSection>>,
    section: Entity<GrpcMethodSection>,
    model: Entity<GrpcModel>,
    root: std::path::PathBuf,
    inputs: SchemaInputs,
}

// A section over `rel`'s view; for g.yml the model has compiled its proto first.
fn fixture(cx: &mut TestAppContext, rel: &str, view: impl FnOnce(&mut GrpcView)) -> Fixture {
    http_ready(cx);
    fixture_at(cx, "grpc://127.0.0.1:1", rel, view)
}

// `fixture` over a collection whose items aim at `url`; the HTTP client must be ready.
fn fixture_at(
    cx: &mut TestAppContext,
    url: &str,
    rel: &str,
    view: impl FnOnce(&mut GrpcView),
) -> Fixture {
    fixture_in(cx, grpc_collection(url), rel, view)
}

// `fixture_at` over a collection already written.
fn fixture_in(
    cx: &mut TestAppContext,
    col: tempfile::TempDir,
    rel: &str,
    view: impl FnOnce(&mut GrpcView),
) -> Fixture {
    let (state, ws, root) = open_dir(cx, &col);
    let model = cx.new(|_| GrpcModel::new(ws.clone()));
    let inputs = ws.read_with(cx, |w, cx| {
        SchemaInputs::of(&w.snapshot(&root, cx).expect("open"), &ip(rel)).expect("gRPC")
    });
    model.update(cx, |m, cx| {
        m.note_inputs(&root, ip(rel), inputs.clone(), cx)
    });
    wait_real(cx, |cx| model.read_with(cx, |m, _| !m.is_loading()));
    let mut grpc = view_of(cx, &ws, &root, rel)
        .grpc
        .clone()
        .expect("a gRPC view");
    view(&mut grpc);
    let shown = model.clone();
    let (win, host) = host_section(cx, move |w, cx| GrpcMethodSection::new(shown, w, cx));
    let section = host.read_with(cx, |h, _| h.view.clone());
    cx.update_window(win, |_, w, cx| {
        section.update(cx, |s, cx| {
            s.load(&grpc, &["protos/svc.proto".to_owned()], w, cx)
        })
    })
    .unwrap();
    Fixture {
        _col: col,
        _state: state,
        win,
        host,
        section,
        model,
        root,
        inputs,
    }
}

// Loads the fixture's item now, as Reflect or Reload does, and waits for the load to settle.
fn load_now(cx: &mut TestAppContext, f: &Fixture, rel: &str) {
    let (root, inputs) = (f.root.clone(), f.inputs.clone());
    f.model
        .update(cx, |m, cx| m.load(&root, ip(rel), inputs, cx));
    wait_real(cx, |cx| f.model.read_with(cx, |m, _| !m.is_loading()));
}

fn tooltip(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    on: &'static str,
    tip: &'static str,
) -> Option<String> {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.hover(on, cx)).unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(800));
    label(cx, win, tip)
}

fn label(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) -> Option<String> {
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        w.try_find(id)
            .map(|e| e.label().unwrap_or_default().to_owned())
    })
    .unwrap()
}

#[gpui_kit::test]
fn choosing_a_method_sends_its_path_and_kind_as_one_edit(cx: &mut TestAppContext) {
    let f = fixture(cx, "g.yml", |_| {});
    f.section
        .update(cx, |s, cx| s.choose("/demo.Demo/Watch", cx));
    let edits = f.host.read_with(cx, |h, _| h.edits.clone());
    let [Edit::GrpcMethod { path, kind }] = edits.as_slice() else {
        panic!("{edits:?}")
    };
    assert_eq!(path, "/demo.Demo/Watch");
    assert_eq!(*kind, Some(GrpcMethodType::ServerStreaming));
}

#[gpui_kit::test]
fn choosing_a_source_sends_the_proto_path_or_none(cx: &mut TestAppContext) {
    let f = fixture(cx, "r.yml", |_| {});
    f.section
        .update(cx, |s, cx| s.choose_source(Some("protos/svc.proto"), cx));
    f.section.update(cx, |s, cx| s.choose_source(None, cx));
    let edits = f.host.read_with(cx, |h, _| h.edits.clone());
    assert!(
        matches!(edits.as_slice(), [Edit::GrpcProtoPath(Some(p)), Edit::GrpcProtoPath(None)] if p == "protos/svc.proto"),
        "{edits:?}"
    );
}

#[gpui_kit::test]
fn a_proto_item_shows_its_file_the_example_and_reload(cx: &mut TestAppContext) {
    let f = fixture(cx, "g.yml", |_| {});
    assert_eq!(
        label(cx, f.win, "grpc-source-label").as_deref(),
        Some("protos/svc.proto")
    );
    assert_eq!(label(cx, f.win, "grpc-load").as_deref(), Some("Reload"));
    assert!(
        label(cx, f.win, "grpc-example")
            .expect("an example")
            .contains("\"id\"")
    );
    assert_eq!(label(cx, f.win, "grpc-method-note"), None);
    assert_eq!(label(cx, f.win, "grpc-schema-note"), None);
}

#[gpui_kit::test]
fn a_saved_method_missing_from_the_schema_is_kept_and_marked(cx: &mut TestAppContext) {
    let f = fixture(cx, "g.yml", |v| v.method = "/demo.Demo/Gone".into());
    assert_eq!(
        label(cx, f.win, "grpc-method-note").as_deref(),
        Some("Not in the loaded schema")
    );
    assert!(
        f.host.read_with(cx, |h, _| h.edits.is_empty()),
        "nothing is rewritten"
    );
}

#[gpui_kit::test]
fn a_reflection_item_offers_reflect_and_emits_load(cx: &mut TestAppContext) {
    let f = fixture(cx, "r.yml", |_| {});
    assert_eq!(
        label(cx, f.win, "grpc-source-label").as_deref(),
        Some("Server reflection")
    );
    assert_eq!(label(cx, f.win, "grpc-load").as_deref(), Some("Reflect"));
    assert_eq!(
        label(cx, f.win, "grpc-schema-note").as_deref(),
        Some("Reflect to list the server's methods.")
    );
    let loads = Rc::new(RefCell::new(0));
    let counted = loads.clone();
    let _sub = cx.update(|cx| {
        cx.subscribe(&f.section, move |_, e: &GrpcMethodEvent, _| {
            if *e == GrpcMethodEvent::Load {
                *counted.borrow_mut() += 1;
            }
        })
    });
    frame(cx, f.win);
    cx.update_window(f.win, |_, w, cx| w.click("grpc-load", cx))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(*loads.borrow(), 1);
}

#[gpui_kit::test]
fn an_item_with_scripts_says_they_do_not_run(cx: &mut TestAppContext) {
    let f = fixture(cx, "g.yml", |v| v.runs_nothing = true);
    assert_eq!(
        label(cx, f.win, "grpc-runs-nothing").as_deref(),
        Some("Scripts and assertions run in the collection runner, not on a single send.")
    );
}

#[gpui_kit::test]
fn the_source_and_method_pickers_are_named(cx: &mut TestAppContext) {
    let f = fixture(cx, "g.yml", |_| {});
    assert_eq!(label(cx, f.win, "grpc-source").as_deref(), Some("Source"));
    assert_eq!(label(cx, f.win, "grpc-method").as_deref(), Some("Method"));
}

#[gpui_kit::test]
fn a_proto_file_named_like_reflection_is_offered_as_a_file(cx: &mut TestAppContext) {
    let f = fixture(cx, "r.yml", |_| {});
    let view = GrpcView {
        method: String::new(),
        method_type: None,
        proto_path: None,
        messages: Vec::new(),
        runs_nothing: false,
    };
    let protos = [
        "Server reflection".to_owned(),
        "protos/svc.proto".to_owned(),
    ];
    cx.update_window(f.win, |_, w, cx| {
        f.section.update(cx, |s, cx| s.load(&view, &protos, w, cx))
    })
    .unwrap();
    frame(cx, f.win);
    cx.update_window(f.win, |_, w, cx| w.click("grpc-source", cx))
        .unwrap();
    cx.run_until_parked();
    let rows = cx
        .update_window(f.win, |_, w, cx| {
            w.render_frame(cx);
            gpui_kit::base::test_support::snapshots(w)
                .into_iter()
                .filter(|e| e.visible())
                .map(|e| format!("{:?}", e.path().last().unwrap()))
                .filter(|id| id.contains("grpc-source-option-"))
                .collect::<Vec<_>>()
        })
        .unwrap();
    assert_eq!(rows.len(), 3, "{rows:?}");
    for key in [
        "reflection",
        "file-Server reflection",
        "file-protos/svc.proto",
    ] {
        let id = format!("grpc-source-option-{key}\"");
        assert!(rows.iter().any(|r| r.contains(&id)), "{id} in {rows:?}");
    }
}

#[gpui_kit::test]
fn reconfirming_the_saved_method_without_a_schema_writes_nothing(cx: &mut TestAppContext) {
    let f = fixture(cx, "r.yml", |v| {
        assert_eq!(
            v.method_type,
            Some(GrpcMethodType::Unary),
            "the file names its type"
        )
    });
    frame(cx, f.win);
    cx.update_window(f.win, |_, w, cx| w.click("grpc-method", cx))
        .unwrap();
    cx.run_until_parked();
    frame(cx, f.win);
    cx.update_window(f.win, |_, w, cx| {
        w.click("grpc-method-option-/demo.Demo/Get", cx)
    })
    .unwrap();
    cx.run_until_parked();
    let edits = f.host.read_with(cx, |h, _| h.edits.clone());
    assert!(
        edits.is_empty(),
        "the saved method and its type stay: {edits:?}"
    );
}

// A reflection that cannot reach the server says so in one short line naming the gRPC server,
// and hovering the line shows the transport's whole error.
#[gpui_kit::test]
fn a_refused_reflection_shows_a_short_line_naming_the_server(cx: &mut TestAppContext) {
    let f = fixture(cx, "r.yml", |_| {});
    // The window QA used, narrower than the whole error on one line.
    gpui_kit::VisualTestContext::from_window(f.win, cx)
        .simulate_resize(gpui_kit::size(gpui_kit::px(1280.), gpui_kit::px(800.)));
    load_now(cx, &f, "r.yml");
    assert_eq!(
        label(cx, f.win, "grpc-schema-note").as_deref(),
        Some("Couldn't reach 127.0.0.1:1: connection refused")
    );
    let full = tooltip(cx, f.win, "grpc-schema-note", "grpc-schema-note-tooltip")
        .expect("the short line has the full error on hover");
    assert!(full.contains("could not connect"), "{full}");
    assert_inside_window(cx, f.win, "grpc-schema-note-tooltip");
}

// The element `id` lies wholly inside the window, so none of its text is cut off.
fn assert_inside_window(cx: &mut TestAppContext, win: AnyWindowHandle, id: &'static str) {
    cx.update_window(win, |_, w, _| {
        let whole = gpui_kit::Bounds::new(gpui_kit::Point::default(), w.viewport_size());
        let tip = w.find(id).bounds();
        assert!(
            tip.left() >= whole.left()
                && tip.right() <= whole.right()
                && tip.top() >= whole.top()
                && tip.bottom() <= whole.bottom(),
            "{id} at {tip:?} leaves the window {whole:?}"
        );
    })
    .unwrap();
}

// Any other failure reads in sentence case, like the notes around it.
#[gpui_kit::test]
fn a_failed_load_reads_in_sentence_case(cx: &mut TestAppContext) {
    use crate::common::reflection_server::Offer;
    http_ready(cx);
    let server = grpc_served(cx, Offer::Neither);
    let f = fixture_at(cx, &server.url, "r.yml", |_| {});
    load_now(cx, &f, "r.yml");
    assert_eq!(
        label(cx, f.win, "grpc-schema-note").as_deref(),
        Some("The server doesn't offer reflection; add the .proto files in collection settings")
    );
}

#[gpui_kit::test]
fn a_failed_load_keeps_the_case_of_the_url_it_starts_with(cx: &mut TestAppContext) {
    http_ready(cx);
    let url = format!("http://127.0.0.1:{}/token", dead_port());
    let col = grpc_collection("grpc://127.0.0.1:1");
    let auth = format!(
        "  auth:\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{url}\"\n    credentials:\n      clientId: app\n"
    );
    let item = grpc_item("Reflect", "grpc://127.0.0.1:1", "").replace("  auth: inherit\n", &auth);
    std::fs::write(col.path().join("r.yml"), item).unwrap();
    let f = fixture_in(cx, col, "r.yml", |_| {});
    load_now(cx, &f, "r.yml");
    let note = label(cx, f.win, "grpc-schema-note").expect("a failure note");
    assert!(
        note.starts_with(&format!("{url}: could not connect")),
        "{note}"
    );
}
