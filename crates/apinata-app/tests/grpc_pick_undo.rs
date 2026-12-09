//! Undo of a gRPC method pick and a proto source pick: the file and the pickers return to
//! what was saved.

use crate::support::*;

use apinata_app::command::{Command, Target};
use apinata_app::grpc_model::SchemaState;
use apinata_app::request_editor::RequestEditor;
use apinata_core::GrpcMethodType;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext};

struct Rig {
    col: tempfile::TempDir,
    _state: tempfile::TempDir,
    ws: Entity<apinata_app::workspace::Workspace>,
    root: std::path::PathBuf,
    win: AnyWindowHandle,
    ed: Entity<RequestEditor>,
}

// An editor on `rel` of the gRPC collection; a proto item has compiled its schema.
fn rig(cx: &mut TestAppContext, rel: &str) -> Rig {
    http_ready(cx);
    let col = grpc_collection("grpc://127.0.0.1:1");
    let (state, ws, root) = open_dir(cx, &col);
    let (win, ed) = editor_for(cx, &ws, &root, rel, false);
    let model = ed.read_with(cx, |e, _| e.grpc_model().clone());
    wait_real(cx, |cx| model.read_with(cx, |m, _| !m.is_loading()));
    settle(cx);
    Rig {
        col,
        _state: state,
        ws,
        root,
        win,
        ed,
    }
}

impl Rig {
    fn undo(&self, cx: &mut TestAppContext) {
        cx.update_window(self.win, |_, w, cx| {
            self.ed.update(cx, |e, cx| e.undo_edit(w, cx))
        })
        .unwrap();
        cx.run_until_parked();
        frame(cx, self.win);
    }

    fn click(&self, cx: &mut TestAppContext, id: &str) {
        frame(cx, self.win);
        cx.update_window(self.win, |_, w, cx| w.click(id.to_owned(), cx))
            .unwrap();
        cx.run_until_parked();
    }

    // What the select `id` reads out as picked.
    fn picked(&self, cx: &mut TestAppContext, id: &'static str) -> Option<String> {
        frame(cx, self.win);
        cx.update_window(self.win, |_, w, _| w.find(id).value().map(str::to_owned))
            .unwrap()
    }

    fn grpc(&self, cx: &mut TestAppContext, rel: &str) -> (apinata_app::snapshot::GrpcView, bool) {
        let view = view_of(cx, &self.ws, &self.root, rel);
        (view.grpc.clone().expect("a gRPC view"), view.dirty)
    }

    // Saves `rel` and returns its bytes on disk.
    fn saved(&self, cx: &mut TestAppContext, rel: &str) -> String {
        let root = self.root.clone();
        self.ws.update(cx, |w, cx| {
            w.send(&root, Command::Save(Target::Request(ip(rel))), cx)
        });
        settle(cx);
        std::fs::read_to_string(self.col.path().join(rel)).unwrap()
    }
}

#[gpui_kit::test]
fn undoing_a_method_pick_restores_the_saved_method(cx: &mut TestAppContext) {
    let r = rig(cx, "g.yml");
    let before = std::fs::read_to_string(r.col.path().join("g.yml")).unwrap();
    let model = r.ed.read_with(cx, |e, _| e.grpc_model().clone());
    assert!(model.read_with(cx, |m, _| matches!(m.state(), SchemaState::Loaded { .. })));
    assert_eq!(
        r.picked(cx, "grpc-method").as_deref(),
        Some("/demo.Demo/Get")
    );
    r.click(cx, "grpc-method");
    r.click(cx, "grpc-method-option-/demo.Demo/Watch");
    let (grpc, dirty) = r.grpc(cx, "g.yml");
    assert_eq!(grpc.method, "/demo.Demo/Watch");
    assert_eq!(grpc.method_type, Some(GrpcMethodType::ServerStreaming));
    assert!(dirty);
    assert_eq!(
        r.picked(cx, "grpc-method").as_deref(),
        Some("/demo.Demo/Watch")
    );
    r.undo(cx);
    let (grpc, dirty) = r.grpc(cx, "g.yml");
    assert_eq!(grpc.method, "/demo.Demo/Get");
    assert_eq!(grpc.method_type, Some(GrpcMethodType::Unary));
    assert!(!dirty, "undo returns the item to its saved state");
    assert_eq!(
        r.picked(cx, "grpc-method").as_deref(),
        Some("/demo.Demo/Get")
    );
    assert_eq!(r.saved(cx, "g.yml"), before);
}

#[gpui_kit::test]
fn undoing_a_proto_source_pick_restores_reflection(cx: &mut TestAppContext) {
    let r = rig(cx, "r.yml");
    let before = std::fs::read_to_string(r.col.path().join("r.yml")).unwrap();
    assert_eq!(
        r.picked(cx, "grpc-source").as_deref(),
        Some("Server reflection")
    );
    // The picker lists reflection first and the collection's one proto file next; the keys
    // pick that file without naming its row.
    r.click(cx, "grpc-source");
    cx.simulate_keystrokes(r.win, "down enter");
    cx.run_until_parked();
    let (grpc, dirty) = r.grpc(cx, "r.yml");
    assert_eq!(grpc.proto_path.as_deref(), Some("protos/svc.proto"));
    assert!(dirty);
    assert_eq!(
        r.picked(cx, "grpc-source").as_deref(),
        Some("protos/svc.proto")
    );
    r.undo(cx);
    let (grpc, dirty) = r.grpc(cx, "r.yml");
    assert_eq!(grpc.proto_path, None);
    assert!(!dirty, "undo returns the item to its saved state");
    assert_eq!(
        r.picked(cx, "grpc-source").as_deref(),
        Some("Server reflection")
    );
    assert_eq!(r.saved(cx, "r.yml"), before);
}
