//! Fixtures shared by the app's integration tests.
#![allow(dead_code)]

#[path = "../../../apinata-core/tests/common/caseless_store.rs"]
pub mod caseless_store;
pub mod fake_trash;

use apinata_core::ItemPath;
use tempfile::TempDir;

/// Initializes gpui-kit with reduced motion. Every test window starts here: entrance
/// animations run on wall-clock time, so under load a click would land mid-slide.
pub fn init(cx: &mut gpui_kit::TestAppContext) {
    cx.update(|cx| {
        apinata_app::app::init_kit(cx);
        apinata_app::theme::install(cx);
        cx.set_reduce_motion(true);
    });
}

pub const ROOT: &str = "opencollection: 1.0.0\ninfo:\n  name: c\n";

pub fn request(name: &str, url: &str) -> String {
    format!(
        "info:\n  name: {name}\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{url}\"\n"
    )
}

pub fn folder(name: &str) -> String {
    format!("info:\n  name: {name}\n  type: folder\n  seq: 1\n")
}

pub fn write_tree(files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

pub fn ip(rel: &str) -> ItemPath {
    ItemPath::new(rel).unwrap()
}

use apinata_app::command::{Command, Edit, NoticeKind, Target};
use apinata_app::model::CollectionModel;
use apinata_app::snapshot::CollectionSnapshot;
use apinata_core::{MemoryStore, SecretStore};
use gpui_kit::{Entity, TestAppContext};
use std::sync::Arc;

pub fn open(cx: &mut TestAppContext, dir: &TempDir) -> Entity<CollectionModel> {
    open_with(cx, dir, Arc::new(MemoryStore::new()))
}

pub fn open_with(
    cx: &mut TestAppContext,
    dir: &TempDir,
    store: Arc<dyn SecretStore>,
) -> Entity<CollectionModel> {
    let root = dir.path().to_path_buf();
    let model = cx.update(|cx| CollectionModel::open(root, store, cx));
    cx.run_until_parked();
    model
}

pub fn send(cx: &mut TestAppContext, model: &Entity<CollectionModel>, command: Command) -> u64 {
    model.update(cx, |m, _| m.send(command))
}

pub fn snap(cx: &mut TestAppContext, model: &Entity<CollectionModel>) -> Arc<CollectionSnapshot> {
    model.read_with(cx, |m, _| m.snapshot().cloned().expect("opened"))
}

pub fn notices(cx: &mut TestAppContext, model: &Entity<CollectionModel>) -> Vec<NoticeKind> {
    model.update(cx, |m, _| {
        m.take_notices().into_iter().map(|n| n.kind).collect()
    })
}

pub fn edit_url(rel: &str, url: &str) -> Command {
    Command::Edit {
        target: Target::Request(ip(rel)),
        edit: Edit::Url(url.into()),
    }
}

pub fn url(s: &CollectionSnapshot, rel: &str) -> String {
    s.content.requests[&ip(rel)].url.clone()
}

use apinata_core::{SecretError, SecretKey};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// A store that counts reads, can block each one like a keychain prompt, and can refuse deletes.
pub struct CountingStore {
    pub inner: MemoryStore,
    pub gets: AtomicUsize,
    pub delay: Duration,
    pub fail_deletes: bool,
}

impl CountingStore {
    pub fn new(delay: Duration) -> CountingStore {
        CountingStore {
            inner: MemoryStore::new(),
            gets: AtomicUsize::new(0),
            delay,
            fail_deletes: false,
        }
    }
    pub fn gets(&self) -> usize {
        self.gets.load(Ordering::SeqCst)
    }
}

impl SecretStore for CountingStore {
    fn get(&self, key: &SecretKey) -> Result<Option<String>, SecretError> {
        std::thread::sleep(self.delay);
        self.gets.fetch_add(1, Ordering::SeqCst);
        self.inner.get(key)
    }
    fn set(&self, key: &SecretKey, value: &str) -> Result<(), SecretError> {
        self.inner.set(key, value)
    }
    fn delete(&self, key: &SecretKey) -> Result<(), SecretError> {
        if self.fail_deletes {
            return Err(SecretError::Unavailable {
                message: "locked".into(),
            });
        }
        self.inner.delete(key)
    }
}

pub fn session_at(
    cx: &mut gpui_kit::TestAppContext,
    dir: &TempDir,
    start: apinata_app::session::Session,
) -> gpui_kit::Entity<apinata_app::persisted::Persisted<apinata_app::session::Session>> {
    use gpui_kit::AppContext;
    let path = dir.path().join("session.json");
    cx.new(|_| apinata_app::persisted::Persisted::new(start, path))
}

pub fn session_value(
    cx: &mut gpui_kit::TestAppContext,
    session: &gpui_kit::Entity<apinata_app::persisted::Persisted<apinata_app::session::Session>>,
) -> apinata_app::session::Session {
    session.read_with(cx, |p, _| p.get().clone())
}

pub fn workspace(
    cx: &mut gpui_kit::TestAppContext,
    session: &gpui_kit::Entity<apinata_app::persisted::Persisted<apinata_app::session::Session>>,
) -> gpui_kit::Entity<apinata_app::workspace::Workspace> {
    use gpui_kit::AppContext;
    let session = session.clone();
    let store: std::sync::Arc<dyn apinata_core::SecretStore> =
        std::sync::Arc::new(apinata_core::MemoryStore::new());
    cx.new(|cx| apinata_app::workspace::Workspace::new(store, session, cx))
}

/// A collection of `n` requests, enough of them to overflow the sidebar.
pub fn long_collection(n: usize) -> TempDir {
    let mut files = vec![("opencollection.yml".to_owned(), ROOT.to_owned())];
    for i in 0..n {
        files.push((
            format!("r{i:02}.yml"),
            request(&format!("r{i:02}"), "http://x/0"),
        ));
    }
    let refs: Vec<(&str, &str)> = (files.iter())
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    write_tree(&refs)
}

pub fn collection() -> TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/0")),
    ])
}

pub fn events(
    cx: &mut gpui_kit::TestAppContext,
    ws: &gpui_kit::Entity<apinata_app::workspace::Workspace>,
) -> std::rc::Rc<std::cell::RefCell<Vec<apinata_app::workspace::WorkspaceEvent>>> {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = seen.clone();
    cx.update(|cx| {
        cx.subscribe(
            ws,
            move |_, e: &apinata_app::workspace::WorkspaceEvent, _| {
                sink.borrow_mut().push(e.clone())
            },
        )
        .detach()
    });
    seen
}

pub const SOCKET: &str = "info:\n  name: Socket\n  type: websocket\n  seq: 2\n";

/// A WebSocket item at `url`: `hello` (text `hi`, selected), `blank` (no data), `ping`
/// (json `{"op":1}`), so a blank message sits between two with content.
pub fn ws_item(url: &str) -> String {
    "info:\n  name: Echo\n  type: websocket\n  seq: 1\n\nwebsocket:\n  url: \"URL\"\n  message:\n    - title: hello\n      selected: true\n      message:\n        type: text\n        data: hi\n    - title: blank\n      selected: false\n      message:\n        type: text\n        data: \"\"\n    - title: ping\n      selected: false\n      message:\n        type: json\n        data: \"{\\\"op\\\":1}\"\n  auth: inherit\n"
        .replace("URL", url)
}

#[path = "../../../apinata-core/tests/common/ws_peer.rs"]
pub mod ws_script;

/// Starts the scripted WebSocket peer on a free 127.0.0.1 port, on the app's tokio runtime.
pub fn ws_scripted(
    cx: &mut gpui_kit::TestAppContext,
    script: ws_script::Script,
) -> ws_script::Peer {
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    handle.block_on(ws_script::peer(script))
}

/// A collection holding `echo.yml` (`ws_item(url)`) and an HTTP `a.yml`.
pub fn ws_collection(url: &str) -> TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("echo.yml", &ws_item(url)),
        ("a.yml", &request("a", "http://x/0")),
    ])
}

/// A Socket.IO item at `url` on `/chat` with the fixture's token as connect auth, and three
/// saved events: `hello` (`echo ["hi"]`), `acked` (`ack me`, ack asked) and `blank` (no event).
pub fn sio_item(url: &str) -> String {
    let token = crate::common::sio_server::CHAT_TOKEN;
    format!(
        "info:\n  name: Chat\n  type: socketio\n  seq: 1\n\nsocketio:\n  url: \"{url}\"\n  namespace: /chat\n  auth: inherit\n  connectAuth: '{{\"token\": \"{token}\"}}'\n  message:\n    - title: hello\n      selected: false\n      event: echo\n      args: '[\"hi\"]'\n      ack: false\n    - title: acked\n      selected: false\n      event: ack me\n      args: '[{{\"n\": 1}}]'\n      ack: true\n    - title: blank\n      selected: false\n      event: \"\"\n      args: \"[]\"\n      ack: false\n"
    )
}

/// A collection holding `chat.yml` (`sio_item(url)`) and an HTTP `a.yml`.
pub fn sio_collection(url: &str) -> TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("chat.yml", &sio_item(url)),
        ("a.yml", &request("a", "http://x/0")),
    ])
}

/// Starts core's socketioxide fixture on a free 127.0.0.1 port, on the app's tokio runtime.
pub fn sio_serve(cx: &mut gpui_kit::TestAppContext) -> crate::common::sio_server::SioServer {
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    handle.block_on(crate::common::sio_server::sio_server())
}

/// An MCP item whose transport the app does not know, which the app lists as an opaque row.
pub const ODD_MCP: &str =
    "info:\n  name: Chatter\n  type: mcp\n  seq: 3\n\nmcp:\n  transport: smtp\n  command: node\n";

pub fn sidebar_files() -> Vec<(&'static str, String)> {
    vec![
        ("opencollection.yml", ROOT.to_string()),
        ("users/folder.yml", folder("Users")),
        ("users/list.yml", request("List users", "http://x/users")),
        ("health.yml", request("Health", "http://x/health")),
        ("status.yml", request("Status", "http://x/status")),
        ("ws.yml", SOCKET.to_string()),
    ]
}

pub struct SidebarHarness {
    pub col: TempDir,
    pub state: TempDir,
    pub root: std::path::PathBuf,
    pub win: gpui_kit::AnyWindowHandle,
    pub ws: gpui_kit::Entity<apinata_app::workspace::Workspace>,
    pub view: gpui_kit::Entity<apinata_app::sidebar::Sidebar>,
}

pub fn open_sidebar(cx: &mut gpui_kit::TestAppContext) -> SidebarHarness {
    open_sidebar_with(cx, sidebar_files())
}

pub fn open_sidebar_with(
    cx: &mut gpui_kit::TestAppContext,
    files: Vec<(&'static str, String)>,
) -> SidebarHarness {
    open_sidebar_trash(cx, files, None)
}

/// `open_sidebar_with` over a workspace that deletes into `trash`, when given one.
pub fn open_sidebar_trash(
    cx: &mut gpui_kit::TestAppContext,
    files: Vec<(&'static str, String)>,
    trash: Option<std::sync::Arc<dyn apinata_core::Trash>>,
) -> SidebarHarness {
    use gpui_kit::AppContext;
    init(cx);
    cx.update(apinata_app::keymap::init);
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    let col = write_tree(&refs);
    let root = col.path().to_path_buf();
    let state = tempfile::tempdir().unwrap();
    let session = session_at(cx, &state, apinata_app::session::Session::default());
    let ws = workspace(cx, &session);
    if let Some(trash) = trash {
        ws.update(cx, |w, _| w.set_trash(trash));
    }
    ws.update(cx, |w, cx| w.open(root.clone(), cx));
    cx.run_until_parked();
    let shared = ws.clone();
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |window, cx| {
                cx.new(|cx| apinata_app::sidebar::Sidebar::new(shared, window, cx))
            })
        })
        .opened(cx)
        .unwrap();
    frame(cx, win);
    SidebarHarness {
        col,
        state,
        root,
        win,
        ws,
        view,
    }
}

pub fn frame(cx: &mut gpui_kit::TestAppContext, win: gpui_kit::AnyWindowHandle) {
    use gpui_kit::AppContext;
    use gpui_kit::test::TestWindowExt;
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| w.render_frame(cx))
        .unwrap();
}

pub fn row(path: &str) -> gpui_kit::SharedString {
    apinata_app::sidebar::model::node_id(0, &ip(path))
}

pub fn shown(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) -> bool {
    use gpui_kit::AppContext;
    use gpui_kit::test::TestWindowExt;
    frame(cx, win);
    let id = id.into();
    cx.update_window(win, |_, w, _| w.try_find(id).is_some())
        .unwrap()
}

pub fn sidebar_events(
    cx: &mut gpui_kit::TestAppContext,
    view: &gpui_kit::Entity<apinata_app::sidebar::Sidebar>,
) -> std::rc::Rc<std::cell::RefCell<Vec<apinata_app::sidebar::SidebarEvent>>> {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = seen.clone();
    cx.update(|cx| {
        cx.subscribe(view, move |_, e: &apinata_app::sidebar::SidebarEvent, _| {
            sink.borrow_mut().push(e.clone())
        })
        .detach()
    });
    seen
}

pub fn secondary(key: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("cmd-{key}")
    } else {
        format!("ctrl-{key}")
    }
}

pub fn focus_tree(cx: &mut gpui_kit::TestAppContext, h: &SidebarHarness) {
    use gpui_kit::AppContext;
    let tree = h.view.read_with(cx, |s, _| s.tree().clone());
    cx.update_window(h.win, |_, w, cx| tree.update(cx, |t, cx| t.focus(w, cx)))
        .unwrap();
}

pub fn two_requests() -> TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/0")),
        ("b.yml", &request("b", "http://x/b")),
    ])
}

pub fn open_dir(
    cx: &mut gpui_kit::TestAppContext,
    col: &TempDir,
) -> (
    TempDir,
    gpui_kit::Entity<apinata_app::workspace::Workspace>,
    std::path::PathBuf,
) {
    let state = tempfile::tempdir().unwrap();
    let session = session_at(cx, &state, apinata_app::session::Session::default());
    let ws = workspace(cx, &session);
    let root = col.path().to_path_buf();
    ws.update(cx, |w, cx| w.open(root.clone(), cx));
    cx.run_until_parked();
    (state, ws, root)
}

pub fn open_tab(
    cx: &mut gpui_kit::TestAppContext,
    ws: &gpui_kit::Entity<apinata_app::workspace::Workspace>,
    root: &std::path::Path,
    rel: &str,
) -> apinata_app::tabs::TabId {
    ws.update(cx, |w, cx| w.open_item(root, ip(rel), false, cx))
        .expect("a request")
}

pub fn tab_names(
    cx: &mut gpui_kit::TestAppContext,
    ws: &gpui_kit::Entity<apinata_app::workspace::Workspace>,
) -> Vec<String> {
    ws.read_with(cx, |w, _| {
        w.tabs()
            .entries()
            .iter()
            .filter_map(|e| e.item())
            .map(|p| p.as_str().to_owned())
            .collect()
    })
}

pub fn editor_for(
    cx: &mut gpui_kit::TestAppContext,
    ws: &gpui_kit::Entity<apinata_app::workspace::Workspace>,
    root: &std::path::Path,
    rel: &str,
    preview: bool,
) -> (
    gpui_kit::AnyWindowHandle,
    gpui_kit::Entity<apinata_app::request_editor::RequestEditor>,
) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    init(cx);
    cx.update(apinata_app::keymap::init);
    let tab = ws
        .update(cx, |w, cx| w.open_item(root, ip(rel), preview, cx))
        .expect("a request");
    let ws = ws.clone();
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, move |w, cx| {
                cx.new(|cx| apinata_app::request_editor::RequestEditor::new(ws, tab, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| w.render_frame(cx))
        .unwrap();
    (win, view)
}

pub fn type_at_end(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    scope: Option<&'static str>,
    id: impl Into<gpui_kit::ElementId>,
    text: &str,
) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    cx.update_window(win, |_, w, cx| {
        match scope {
            Some(s) => w.within(s).click(id, cx),
            None => w.click(id, cx),
        }
        w.press("end", cx);
        w.input(text, cx);
    })
    .unwrap();
}

pub fn view_of(
    cx: &mut gpui_kit::TestAppContext,
    ws: &gpui_kit::Entity<apinata_app::workspace::Workspace>,
    root: &std::path::Path,
    rel: &str,
) -> std::sync::Arc<apinata_app::snapshot::RequestView> {
    ws.read_with(cx, |w, cx| w.request(root, &ip(rel), cx))
        .expect("a request")
}

pub fn key(k: &str) -> String {
    secondary(k)
}

pub struct Area {
    pub col: TempDir,
    pub state: TempDir,
    pub ws: gpui_kit::Entity<apinata_app::workspace::Workspace>,
    pub root: std::path::PathBuf,
    pub win: gpui_kit::AnyWindowHandle,
    pub view: gpui_kit::Entity<apinata_app::tab_area::TabArea>,
}

pub fn open_area(cx: &mut gpui_kit::TestAppContext) -> Area {
    open_area_of(cx, two_requests())
}

pub fn open_area_of(cx: &mut gpui_kit::TestAppContext, col: TempDir) -> Area {
    use gpui_kit::AppContext as _;
    let (state, ws, root) = open_dir(cx, &col);
    init(cx);
    let shared = ws.clone();
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| apinata_app::tab_area::TabArea::new(shared, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    cx.run_until_parked();
    Area {
        col,
        state,
        ws,
        root,
        win,
        view,
    }
}

/// The quads of the last frame as elements painted them. The renderer splits a rounded or
/// bordered quad into an interior and four strips that keep the whole quad's bounds and draw
/// order; this folds each such run back into one quad, so tests count and read borders as painted.
pub fn whole_quads(w: &gpui_kit::Window) -> Vec<gpui_kit::Quad> {
    let quads = w.painted_quads();
    let mut whole = Vec::with_capacity(quads.len());
    let mut run: Vec<gpui_kit::Quad> = Vec::new();
    for q in quads {
        // A split's pieces sit next to each other and never overlap, which two separately
        // painted quads with the same bounds would.
        let joins = run.first().is_some_and(|first| {
            first.bounds == q.bounds
                && first.order == q.order
                && run.iter().all(|p| !masked(p).intersects(&masked(&q)))
        });
        if !joins && !run.is_empty() {
            whole.push(fold_pieces(std::mem::take(&mut run)));
        }
        run.push(q);
    }
    if !run.is_empty() {
        whole.push(fold_pieces(run));
    }
    whole
}

fn masked(q: &gpui_kit::Quad) -> gpui_kit::Bounds<gpui_kit::ScaledPixels> {
    q.bounds.intersect(&q.content_mask.bounds)
}

// A rounded or styled border keeps the whole quad in each strip, so any strip is the quad. A plain
// border's strips are fills of the border colour after the interior, and their widths are the
// strips' depths.
fn fold_pieces(run: Vec<gpui_kit::Quad>) -> gpui_kit::Quad {
    use gpui_kit::{Corners, Edges, ScaledPixels};
    let mut quad = run[0];
    if run.len() == 1 {
        return quad;
    }
    let (b, mut mask) = (quad.bounds, masked(&quad));
    for p in &run[1..] {
        mask = mask.union(&masked(p));
    }
    quad.content_mask.bounds = mask;
    if let Some(styled) = run
        .iter()
        .find(|p| p.corner_radii != Corners::default() || p.border_widths != Edges::default())
    {
        return gpui_kit::Quad {
            content_mask: quad.content_mask,
            ..*styled
        };
    }
    let colour = run[run.len() - 1].background;
    let interior = (run[0].background != colour).then_some(run[0].background);
    let mut widths = Edges::<ScaledPixels>::default();
    for p in &run[usize::from(interior.is_some())..] {
        let m = masked(p);
        let full_width = m.left() == b.left() && m.right() == b.right();
        if full_width && m.top() == b.top() {
            widths.top = m.size.height;
        } else if full_width && m.bottom() == b.bottom() {
            widths.bottom = m.size.height;
        } else if m.left() == b.left() {
            widths.left = m.size.width;
        } else if m.right() == b.right() {
            widths.right = m.size.width;
        }
    }
    gpui_kit::Quad {
        background: interior.unwrap_or_else(|| gpui_kit::transparent_black().into()),
        border_color: colour.as_solid().unwrap_or_default(),
        border_widths: widths,
        ..quad
    }
}

/// How the mark `id` paints: the fills and the border colours of the quads that cover its
/// box, so a test can tell a filled dot from a hollow ring.
pub fn mark_paint(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) -> (Vec<gpui_kit::Hsla>, Vec<gpui_kit::Hsla>) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    let id = id.into();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let scale = w.scale_factor();
        let b = w.find(id).bounds();
        let (l, t) = (b.left().as_f32() * scale, b.top().as_f32() * scale);
        let (r, bt) = (b.right().as_f32() * scale, b.bottom().as_f32() * scale);
        let quads: Vec<_> = crate::support::whole_quads(w)
            .into_iter()
            .filter(|q| {
                let (x, y) = (q.bounds.origin.x.0, q.bounds.origin.y.0);
                let (x2, y2) = (x + q.bounds.size.width.0, y + q.bounds.size.height.0);
                (x - l).abs() < 1.
                    && (y - t).abs() < 1.
                    && (x2 - r).abs() < 1.
                    && (y2 - bt).abs() < 1.
            })
            .collect();
        let fills = (quads.iter())
            .filter_map(|q| q.background.as_solid())
            .filter(|c| c.a > 0.)
            .collect();
        let edges = (quads.iter())
            .filter(|q| q.border_widths.left.0 > 0. && q.border_color.a > 0.)
            .map(|q| q.border_color)
            .collect();
        (fills, edges)
    })
    .unwrap()
}

pub fn present(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) -> bool {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    let id = id.into();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.try_find(id).is_some()
    })
    .unwrap()
}

/// Opens the response body's format menu and returns its entries' labels, leaving it open.
pub fn format_entries(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
) -> Vec<String> {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    cx.update_window(win, |_, w, cx| w.click("body-format-button", cx))
        .unwrap();
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        (0..24usize)
            .filter_map(|ix| {
                let menu = w.within("popup-menu");
                menu.try_find(ix).and_then(|e| e.label().map(str::to_owned))
            })
            .collect()
    })
    .unwrap()
}

/// Opens the response body's format menu and chooses the entry labelled `label`.
pub fn choose_format(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    label: &str,
) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    cx.update_window(win, |_, w, cx| w.click("body-format-button", cx))
        .unwrap();
    frame(cx, win);
    let ix = cx
        .update_window(win, |_, w, _| {
            (0..24usize).find(|ix| {
                w.within("popup-menu")
                    .try_find(*ix)
                    .is_some_and(|e| e.label() == Some(label))
            })
        })
        .unwrap()
        .unwrap_or_else(|| panic!("no {label} entry in the format menu"));
    cx.update_window(win, |_, w, cx| w.within("popup-menu").click(ix, cx))
        .unwrap();
    cx.run_until_parked();
    frame(cx, win);
}

/// Presses Tab (a full key press) until the element `id` holds focus, at most 64 times (a
/// long form such as Preferences has many stops), then presses Enter on it: a keyboard
/// user's way to activate one dialog button.
pub fn enter_on(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) {
    key_on(cx, win, id, "enter");
}

/// `enter_on` with any `key`: Tabs to element `id`, then presses `key` on it.
pub fn key_on(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
    key: &str,
) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    let id: gpui_kit::ElementId = id.into();
    let on = |cx: &mut gpui_kit::TestAppContext| {
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.find(id.clone()).focused()
        })
        .unwrap()
            == Some(true)
    };
    for _ in 0..64 {
        if on(cx) {
            break;
        }
        cx.update_window(win, |_, w, cx| w.press("tab", cx))
            .unwrap();
    }
    assert!(on(cx), "Tab reaches {id}");
    cx.update_window(win, |_, w, cx| w.press(key, cx)).unwrap();
    cx.run_until_parked();
}

/// Whether element `id` holds focus in a freshly drawn frame; false when it is not drawn.
pub fn holds_focus(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) -> bool {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    let id = id.into();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.try_find(id).and_then(|e| e.focused())
    })
    .unwrap()
        == Some(true)
}

/// A full press of `key` in `win`, then a drawn frame once the app settles.
pub fn press_key(cx: &mut gpui_kit::TestAppContext, win: gpui_kit::AnyWindowHandle, key: &str) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    cx.update_window(win, |_, w, cx| w.press(key, cx)).unwrap();
    frame(cx, win);
}

/// How long a wait polls before failing. Generous because a loaded machine can
/// stall a git subprocess for many seconds; a passing wait never reaches it.
const WAIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(60);

pub fn wait_for(
    cx: &mut gpui_kit::TestAppContext,
    what: &str,
    done: impl FnMut(&mut gpui_kit::TestAppContext) -> bool,
) {
    wait_or_say(cx, done, |_| what.to_owned());
}

// Waits like `wait_for`, but asks `what` only once the wait has failed, so the message can tell
// the state the app was stuck in.
fn wait_or_say(
    cx: &mut gpui_kit::TestAppContext,
    mut done: impl FnMut(&mut gpui_kit::TestAppContext) -> bool,
    what: impl FnOnce(&mut gpui_kit::TestAppContext) -> String,
) {
    let start = std::time::Instant::now();
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        if start.elapsed() >= WAIT_LIMIT {
            panic!("timed out waiting for {}", what(cx));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Waits until `win` shows no dialog; a failure tells what the branch picker was doing and the
/// notice it showed.
pub fn wait_for_branch_dialog_to_close(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
) {
    use gpui_kit::AppContext as _;
    use gpui_kit::component::WindowExt as _;
    let closed = |cx: &mut gpui_kit::TestAppContext| {
        !cx.update_window(win, |_, w, cx| w.has_active_dialog(cx))
            .unwrap()
    };
    wait_or_say(cx, closed, |cx| {
        let picker = cx.update(|cx| apinata_app::branch_dialog::current(cx));
        let state = match picker {
            Some(p) => p.read_with(cx, |p, _| {
                format!("activity {:?}, notice {:?}", p.activity(), p.notice())
            }),
            None => "no branch picker is open".to_owned(),
        };
        format!("the dialog to close: {state}")
    });
}

/// Four debounce windows: whatever the watcher was going to deliver has been applied.
pub fn settle(cx: &mut gpui_kit::TestAppContext) {
    let until = std::time::Instant::now() + std::time::Duration::from_millis(1000);
    while std::time::Instant::now() < until {
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    cx.run_until_parked();
}

pub fn ws_snap(
    cx: &mut gpui_kit::TestAppContext,
    ws: &gpui_kit::Entity<apinata_app::workspace::Workspace>,
    root: &std::path::Path,
) -> std::sync::Arc<apinata_app::snapshot::CollectionSnapshot> {
    ws.read_with(cx, |w, cx| w.snapshot(root, cx).expect("opened"))
}

pub struct Watched {
    pub state: TempDir,
    pub ws: gpui_kit::Entity<apinata_app::workspace::Workspace>,
    pub root: std::path::PathBuf,
}

/// Opens `dir` in a fresh workspace using `factory`, without waiting.
pub fn watching(
    cx: &mut gpui_kit::TestAppContext,
    dir: &TempDir,
    factory: Option<apinata_app::watch::set::WatchFactory>,
) -> Watched {
    cx.executor().allow_parking();
    let state = tempfile::tempdir().unwrap();
    let session = session_at(cx, &state, apinata_app::session::Session::default());
    let ws = workspace(cx, &session);
    ws.update(cx, |w, cx| w.set_watch_factory(factory, cx));
    let root = dir.path().to_path_buf();
    ws.update(cx, |w, cx| w.open(root.clone(), cx));
    cx.run_until_parked();
    Watched { state, ws, root }
}

/// As `watching` with the real watcher, returned once the first gap reload (snapshot 2) has landed.
pub fn watched(cx: &mut gpui_kit::TestAppContext, dir: &TempDir) -> Watched {
    let w = watching(cx, dir, Some(apinata_app::watch::set::notify_factory()));
    wait_for(cx, "watching to start", |cx| {
        ws_snap(cx, &w.ws, &w.root).seq >= 2
    });
    w
}

struct FailOn {
    inner: Box<dyn apinata_app::watch::set::Watch>,
    dir: std::path::PathBuf,
}

impl apinata_app::watch::set::Watch for FailOn {
    fn watch(&mut self, dir: &std::path::Path) -> Result<(), apinata_app::watch::set::WatchError> {
        if dir == self.dir {
            return Err(apinata_app::watch::set::WatchError::Failed(
                "OS file watch limit reached.".into(),
            ));
        }
        self.inner.watch(dir)
    }
    fn unwatch(&mut self, dir: &std::path::Path) {
        self.inner.unwatch(dir)
    }
}

/// The real watcher, except that watching `dir` fails as the inotify limit does.
pub fn failing_on(dir: std::path::PathBuf) -> apinata_app::watch::set::WatchFactory {
    let real = apinata_app::watch::set::notify_factory();
    std::sync::Arc::new(move |handler| {
        let inner = real(handler)?;
        Ok(Box::new(FailOn {
            inner,
            dir: dir.clone(),
        }) as Box<dyn apinata_app::watch::set::Watch>)
    })
}

pub struct SectionHost<V: 'static> {
    pub view: gpui_kit::Entity<V>,
    pub edits: Vec<apinata_app::command::Edit>,
    /// The typing key each edit carried, in step with `edits`.
    pub typed: Vec<Option<(usize, u8)>>,
    /// Whether the view is in the tree; a hidden one is not drawn, as under another tab.
    pub shown: bool,
    /// A focus target outside the view, always drawn.
    pub elsewhere: gpui_kit::FocusHandle,
    _sub: gpui_kit::Subscription,
}

impl<V: gpui_kit::Render> gpui_kit::Render for SectionHost<V> {
    fn render(
        &mut self,
        _: &mut gpui_kit::Window,
        _: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        use gpui_kit::{InteractiveElement as _, ParentElement as _, Styled as _};
        gpui_kit::div()
            .size_full()
            .flex()
            .flex_col()
            .child(gpui_kit::div().track_focus(&self.elsewhere))
            .children(self.shown.then(|| self.view.clone()))
    }
}

pub fn host_section<V>(
    cx: &mut gpui_kit::TestAppContext,
    build: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::Context<V>) -> V + 'static,
) -> (gpui_kit::AnyWindowHandle, gpui_kit::Entity<SectionHost<V>>)
where
    V: gpui_kit::Render + gpui_kit::EventEmitter<apinata_app::section::SectionEdit>,
{
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    init(cx);
    let (win, host) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, move |w, cx| {
                cx.new(|cx| {
                    let view = cx.new(|cx| build(w, cx));
                    let sub = cx.subscribe(
                        &view,
                        |h: &mut SectionHost<V>, _, e: &apinata_app::section::SectionEdit, _| {
                            h.edits.push(e.edit.clone());
                            h.typed.push(e.typed);
                        },
                    );
                    SectionHost {
                        view,
                        edits: Vec::new(),
                        typed: Vec::new(),
                        shown: true,
                        elsewhere: cx.focus_handle(),
                        _sub: sub,
                    }
                })
            })
        })
        .opened(cx)
        .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| w.render_frame(cx))
        .unwrap();
    (win, host)
}

/// Where tests click a code editor: its first line, since a click at the wrapper's centre misses it.
pub fn code_at() -> gpui_kit::Point<gpui_kit::Pixels> {
    gpui_kit::point(gpui_kit::px(200.), gpui_kit::px(10.))
}

/// Replace a code editor's text by typing. Typing `{` into an empty editor auto-closes it.
pub fn replace_code(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    scope: Option<&'static str>,
    id: impl Into<gpui_kit::ElementId>,
    text: &str,
) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    cx.update_window(win, |_, w, cx| {
        match scope {
            Some(s) => w.within(s).click_at(id, code_at(), cx),
            None => w.click_at(id, code_at(), cx),
        }
        w.press(&key("a"), cx);
        w.press("backspace", cx);
        w.input(text, cx);
    })
    .unwrap();
}

/// Replace a single-line input's value by typing.
pub fn replace_input(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    scope: Option<&'static str>,
    id: impl Into<gpui_kit::ElementId>,
    text: &str,
) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    cx.update_window(win, |_, w, cx| {
        match scope {
            Some(s) => w.within(s).click(id, cx),
            None => w.click(id, cx),
        }
        w.press(&key("a"), cx);
        w.press("backspace", cx);
        w.input(text, cx);
    })
    .unwrap();
}

pub fn open_dir_with(
    cx: &mut gpui_kit::TestAppContext,
    col: &TempDir,
    store: std::sync::Arc<dyn apinata_core::SecretStore>,
) -> (
    TempDir,
    gpui_kit::Entity<apinata_app::workspace::Workspace>,
    std::path::PathBuf,
) {
    use gpui_kit::AppContext as _;
    let state = tempfile::tempdir().unwrap();
    let session = session_at(cx, &state, apinata_app::session::Session::default());
    let ws = cx.new(|cx| apinata_app::workspace::Workspace::new(store, session, cx));
    let root = col.path().to_path_buf();
    ws.update(cx, |w, cx| w.open(root.clone(), cx));
    cx.run_until_parked();
    (state, ws, root)
}

pub fn env_editor(
    cx: &mut gpui_kit::TestAppContext,
    ws: &gpui_kit::Entity<apinata_app::workspace::Workspace>,
    root: &std::path::Path,
) -> (
    gpui_kit::AnyWindowHandle,
    gpui_kit::Entity<apinata_app::env_editor::EnvEditor>,
) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    init(cx);
    cx.update(apinata_app::keymap::init);
    let (ws, root) = (ws.clone(), root.to_path_buf());
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| apinata_app::env_editor::EnvEditor::new(ws, root, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| w.render_frame(cx))
        .unwrap();
    (win, view)
}

pub fn env_view(
    cx: &mut gpui_kit::TestAppContext,
    ws: &gpui_kit::Entity<apinata_app::workspace::Workspace>,
    root: &std::path::Path,
    name: &str,
) -> std::sync::Arc<apinata_app::snapshot::EnvView> {
    let s = ws
        .read_with(cx, |w, cx| w.snapshot(root, cx))
        .expect("open");
    s.content
        .environments
        .iter()
        .find(|e| e.name == name)
        .cloned()
        .expect("an environment")
}

/// Store `sid` and `theme` for 127.0.0.1 in `exec`'s jar through a real send.
#[expect(
    clippy::disallowed_methods,
    reason = "sends a request it resolves itself"
)]
pub fn fill_jar(exec: &apinata_core::Executor) {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::path};
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let server = MockServer::start().await;
        let set = ResponseTemplate::new(200)
            .append_header("set-cookie", "sid=S1; Path=/")
            .append_header("set-cookie", "theme=dark; Path=/; Max-Age=3600");
        Mock::given(path("/set"))
            .respond_with(set)
            .mount(&server)
            .await;
        let dir = write_tree(&[
            ("opencollection.yml", ROOT),
            ("set.yml", &request("set", &format!("{}/set", server.uri()))),
        ]);
        let c = apinata_core::Collection::open(dir.path()).unwrap();
        let ctx = apinata_core::VarContext::new(&c, apinata_core::ContextOptions::new()).unwrap();
        let req = apinata_core::resolve(c.request(&ip("set.yml")).unwrap(), &ctx).unwrap();
        exec.send(&req).await.unwrap();
    });
}

/// Waits until the executors are built from the current settings, so a rebuild still reading
/// the proxy password off thread has landed before the next send.
pub fn network_installed(cx: &mut gpui_kit::TestAppContext) {
    wait_for(cx, "the network settings to install", |cx| {
        cx.update(|cx| {
            let state = cx.global::<apinata_app::app::AppState>();
            let now = state.settings.read(cx).get().clone();
            apinata_app::executor::installed_for(&now, cx)
        })
    });
}

/// Sends a GET to `<uri>/ok` through `exec` directly, on the app's tokio runtime.
#[expect(
    clippy::disallowed_methods,
    reason = "sends a request it resolves itself"
)]
pub fn send_direct(cx: &mut gpui_kit::TestAppContext, exec: &apinata_core::Executor, uri: &str) {
    let col = collection_for(uri, "");
    let c = apinata_core::Collection::open(col.path()).unwrap();
    let ctx = apinata_core::VarContext::new(&c, apinata_core::ContextOptions::new()).unwrap();
    let req = apinata_core::resolve(c.request(&ip("a.yml")).unwrap(), &ctx).unwrap();
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    let _ = handle.block_on(exec.send(&req));
}

/// The default settings with the proxy Off, so no test send follows an ambient `HTTP_PROXY`.
pub fn test_settings() -> apinata_app::settings::Settings {
    let mut settings = apinata_app::settings::Settings::default();
    settings.proxy.mode = apinata_app::settings::ProxyMode::Off;
    settings
}

pub fn http_ready(cx: &mut gpui_kit::TestAppContext) {
    cx.executor().allow_parking();
    cx.update(apinata_app::tokio_bridge::init);
    let store = MemoryStore::new();
    cx.update(|cx| apinata_app::executor::install(&test_settings(), &store, cx))
        .unwrap();
}

pub fn mock_server(
    cx: &mut gpui_kit::TestAppContext,
    response: wiremock::ResponseTemplate,
) -> wiremock::MockServer {
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    // A dedicated server, not one from wiremock's process-wide pool: a pooled server is
    // handed to the next test with the previous test's in-flight requests still arriving.
    let server = handle.block_on(wiremock::MockServer::builder().start());
    handle.block_on(
        wiremock::Mock::given(wiremock::matchers::any())
            .respond_with(response)
            .mount(&server),
    );
    server
}

#[path = "../../../apinata-core/tests/common/potluck.rs"]
pub mod potluck;

pub mod team;

#[path = "../../../apinata-core/tests/common/sse_server.rs"]
pub mod sse_server;

#[path = "../../../apinata-core/tests/common/body_server.rs"]
pub mod body_server;

/// Starts a raw body server on a free 127.0.0.1 port, on the app's tokio runtime.
pub fn bodies(
    cx: &mut gpui_kit::TestAppContext,
    routes: Vec<(&str, body_server::Reply)>,
) -> body_server::BodyServer {
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    handle.block_on(body_server::body_server(routes))
}

/// Starts `script` on a free 127.0.0.1 port, on the app's tokio runtime.
pub fn sse(
    cx: &mut gpui_kit::TestAppContext,
    script: sse_server::Script,
) -> sse_server::SlowServer {
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    handle.block_on(sse_server::slow_sse_server(script))
}

/// Starts the QA server (`/large` and `/fast` routes) on the app's tokio runtime.
pub fn qa_sse(cx: &mut gpui_kit::TestAppContext) -> sse_server::SlowServer {
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    handle.block_on(sse_server::qa_sse_server())
}

/// `collection_for` aimed at `server`.
pub fn sse_collection(server: &sse_server::SlowServer) -> TempDir {
    collection_for(&format!("http://127.0.0.1:{}", server.port()), "")
}

#[path = "../../../apinata-cli/tests/common/ws_server.rs"]
pub mod ws_server;

#[path = "../../../apinata-core/tests/common/raw_server.rs"]
pub mod raw_server;

/// A GraphQL-over-WebSocket peer on the app's tokio runtime: replies with subprotocol
/// `protocol`, acks, and after the subscribe sends `frames`, `gap` apart. Returns its port.
pub fn ws_peer(
    cx: &mut gpui_kit::TestAppContext,
    protocol: &'static str,
    frames: Vec<String>,
    gap: std::time::Duration,
) -> u16 {
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    handle.block_on(ws_server::ws_server(protocol, frames, gap))
}

/// A raw server answering each request head with `reply`, on the app's runtime. Returns its port.
pub fn raw_peer(cx: &mut gpui_kit::TestAppContext, reply: &'static str) -> u16 {
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    handle.block_on(raw_server::raw_server(reply))
}

/// Request file `a`: a graphql item whose body is `subscription { tick }`, sent to `url`.
pub fn subscription_item(url: &str) -> String {
    format!(
        "info:\n  name: a\n  type: graphql\n  seq: 1\ngraphql:\n  method: POST\n  url: \"{url}\"\n  body:\n    query: \"subscription {{ tick }}\"\n"
    )
}

/// A collection whose `a.yml` is `subscription_item("http://127.0.0.1:<port>/graphql")`.
pub fn subscription_collection(port: u16) -> TempDir {
    let a = subscription_item(&format!("http://127.0.0.1:{port}/graphql"));
    write_tree(&[("opencollection.yml", ROOT), ("a.yml", &a)])
}

/// A response pane in its own window over a fresh send model for `col`:
/// (window, pane, model, collection root).
pub fn pane_for(
    cx: &mut gpui_kit::TestAppContext,
    col: &TempDir,
) -> (
    gpui_kit::AnyWindowHandle,
    gpui_kit::Entity<apinata_app::response_pane::ResponsePane>,
    gpui_kit::Entity<apinata_app::send_model::SendModel>,
    std::path::PathBuf,
) {
    use gpui_kit::AppContext as _;
    let (_state, ws, root) = open_dir(cx, col);
    let model = sender(cx, &ws);
    init(cx);
    let m = model.clone();
    let (win, pane) = cx
        .update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| apinata_app::response_pane::ResponsePane::new(m, w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    (win, pane, model, root)
}

pub fn served(cx: &mut gpui_kit::TestAppContext, server: &wiremock::MockServer) -> Vec<String> {
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    let requests = handle
        .block_on(server.received_requests())
        .unwrap_or_default();
    requests.iter().map(|r| r.url.path().to_owned()).collect()
}

// Real sockets finish on tokio threads, so poll against a wall-clock deadline.
#[track_caller]
pub fn wait_real(
    cx: &mut gpui_kit::TestAppContext,
    mut done: impl FnMut(&mut gpui_kit::TestAppContext) -> bool,
) {
    let deadline = std::time::Instant::now() + WAIT_LIMIT;
    loop {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting on real I/O at {}",
            std::panic::Location::caller()
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// A collection whose `a.yml` targets `<uri>/ok`, with `extra` appended to the request file.
pub fn collection_for(uri: &str, extra: &str) -> TempDir {
    let a = format!("{}{extra}", request("a", &format!("{uri}/ok")));
    write_tree(&[("opencollection.yml", ROOT), ("a.yml", &a)])
}

pub fn sender(
    cx: &mut gpui_kit::TestAppContext,
    ws: &gpui_kit::Entity<apinata_app::workspace::Workspace>,
) -> gpui_kit::Entity<apinata_app::send_model::SendModel> {
    use gpui_kit::AppContext as _;
    let ws = ws.clone();
    cx.new(|_| apinata_app::send_model::SendModel::new(ws))
}

pub fn finished(
    cx: &mut gpui_kit::TestAppContext,
    model: &gpui_kit::Entity<apinata_app::send_model::SendModel>,
) -> std::sync::Arc<apinata_core::RequestResult> {
    use apinata_app::send_model::SendState;
    wait_real(cx, |cx| model.read_with(cx, |m, _| !m.is_sending()));
    model.read_with(cx, |m, _| match m.state() {
        SendState::Done(r) => r.clone(),
        _ => panic!("no result"),
    })
}

pub struct Sent {
    pub server: wiremock::MockServer,
    pub col: TempDir,
    pub state: TempDir,
    pub ws: gpui_kit::Entity<apinata_app::workspace::Workspace>,
    pub root: std::path::PathBuf,
    pub model: gpui_kit::Entity<apinata_app::send_model::SendModel>,
    pub result: std::sync::Arc<apinata_core::RequestResult>,
}

/// Serves `response`, sends `a.yml` once and waits for its result.
pub fn send_once(
    cx: &mut gpui_kit::TestAppContext,
    response: wiremock::ResponseTemplate,
    extra: &str,
) -> Sent {
    http_ready(cx);
    let server = mock_server(cx, response);
    let col = collection_for(&server.uri(), extra);
    let (state, ws, root) = open_dir(cx, &col);
    let model = sender(cx, &ws);
    let r = root.clone();
    assert!(model.update(cx, |m, cx| m.send(&r, ip("a.yml"), cx)));
    let result = finished(cx, &model);
    Sent {
        server,
        col,
        state,
        ws,
        root,
        model,
        result,
    }
}

pub struct Started {
    pub files: TempDir,
    pub root: std::path::PathBuf,
    pub win: gpui_kit::AnyWindowHandle,
    pub shell: gpui_kit::Entity<apinata_app::shell::Shell>,
    pub ws: gpui_kit::Entity<apinata_app::workspace::Workspace>,
}

/// The real `app::start` over a temporary settings directory, with `col` open.
pub fn started(cx: &mut gpui_kit::TestAppContext, col: &TempDir) -> Started {
    started_with(cx, col, |_| {})
}

/// `started`, with `prepare` run on the temporary paths before `app::start` reads them.
pub fn started_with(
    cx: &mut gpui_kit::TestAppContext,
    col: &TempDir,
    prepare: impl FnOnce(&apinata_app::persist::Paths),
) -> Started {
    let store = std::sync::Arc::new(apinata_core::MemoryStore::new());
    started_on(cx, col, prepare, store)
}

/// Marks the collection at `root` as allowed to run scripts in `paths`' script trust file.
pub fn allow_scripts(paths: &apinata_app::persist::Paths, root: &std::path::Path) {
    let mut t = apinata_core::ScriptTrust::load(paths.script_trust.clone()).unwrap();
    t.set_decision(root, Some(apinata_core::ScriptDecision::Allowed));
    t.save().unwrap();
}

/// `started`, with secrets read from `store`.
pub fn started_with_store(
    cx: &mut gpui_kit::TestAppContext,
    col: &TempDir,
    store: std::sync::Arc<dyn apinata_core::SecretStore>,
) -> Started {
    started_on(cx, col, |_| {}, store)
}

pub fn started_on(
    cx: &mut gpui_kit::TestAppContext,
    col: &TempDir,
    prepare: impl FnOnce(&apinata_app::persist::Paths),
    store: std::sync::Arc<dyn apinata_core::SecretStore>,
) -> Started {
    start_session(cx, &[col.path()], prepare, |_| {}, store)
}

/// `started`, with the saved session holding every one of `roots` open, in order.
pub fn started_with_session(
    cx: &mut gpui_kit::TestAppContext,
    roots: &[&std::path::Path],
) -> Started {
    let store = std::sync::Arc::new(apinata_core::MemoryStore::new());
    start_session(cx, roots, |_| {}, |_| {}, store)
}

/// `started`, with `edit` run on the saved session before `app::start` reads it.
pub fn started_with_saved_session(
    cx: &mut gpui_kit::TestAppContext,
    col: &TempDir,
    edit: impl FnOnce(&mut apinata_app::session::Session),
) -> Started {
    let store = std::sync::Arc::new(apinata_core::MemoryStore::new());
    start_session(cx, &[col.path()], |_| {}, edit, store)
}

fn start_session(
    cx: &mut gpui_kit::TestAppContext,
    roots: &[&std::path::Path],
    prepare: impl FnOnce(&apinata_app::persist::Paths),
    edit: impl FnOnce(&mut apinata_app::session::Session),
    store: std::sync::Arc<dyn apinata_core::SecretStore>,
) -> Started {
    use gpui_kit::AppContext;
    use gpui_kit::test::TestWindowExt as _;
    init(cx);
    let files = tempfile::tempdir().unwrap();
    let paths = apinata_app::persist::Paths::in_dir(files.path());
    apinata_app::persist::save_json(&paths.settings, &test_settings()).unwrap();
    prepare(&paths);
    let mut session = apinata_app::session::Session {
        open: roots.iter().map(|r| r.to_path_buf()).collect(),
        ..Default::default()
    };
    edit(&mut session);
    apinata_app::persist::save_json(&paths.session, &session).unwrap();
    let (win, shell) = cx
        .update(|cx| apinata_app::app::start(&paths, store, Vec::new(), cx))
        .opened(cx)
        .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| w.render_frame(cx))
        .unwrap();
    let ws = shell.read_with(cx, |s, _| s.workspace().clone());
    Started {
        files,
        root: roots[0].to_path_buf(),
        win,
        shell,
        ws,
    }
}

/// A data directory with settings saved and no session, as on a first launch.
pub fn blank_data_dir() -> TempDir {
    let files = tempfile::tempdir().unwrap();
    let paths = apinata_app::persist::Paths::in_dir(files.path());
    apinata_app::persist::save_json(&paths.settings, &test_settings()).unwrap();
    files
}

/// The real `app::start` over `files` with nothing open; `root` is the scratch's directory.
pub fn started_blank(cx: &mut gpui_kit::TestAppContext, files: TempDir) -> Started {
    use gpui_kit::AppContext;
    use gpui_kit::test::TestWindowExt as _;
    init(cx);
    let paths = apinata_app::persist::Paths::in_dir(files.path());
    let store = std::sync::Arc::new(apinata_core::MemoryStore::new());
    let (win, shell) = cx
        .update(|cx| apinata_app::app::start(&paths, store, Vec::new(), cx))
        .opened(cx)
        .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| w.render_frame(cx))
        .unwrap();
    let ws = shell.read_with(cx, |s, _| s.workspace().clone());
    Started {
        root: files.path().join("scratch"),
        files,
        win,
        shell,
        ws,
    }
}

/// The active tab's collection root and draft item; panics when it is not a draft request.
pub fn active_draft(
    cx: &mut gpui_kit::TestAppContext,
    ws: &gpui_kit::Entity<apinata_app::workspace::Workspace>,
) -> (std::path::PathBuf, ItemPath) {
    ws.read_with(cx, |w, _| {
        let tab = w.tabs().active().expect("an active tab");
        match &tab.kind {
            apinata_app::tabs::TabKind::Request(p) if p.is_draft() => (tab.root.clone(), p.clone()),
            other => panic!("the active tab is not a draft: {other:?}"),
        }
    })
}

pub fn choose_menu(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    path: &str,
    kind: apinata_app::sidebar::model::NodeKind,
    entry: apinata_app::sidebar::menu::MenuEntry,
) {
    use gpui_kit::AppContext;
    use gpui_kit::test::TestWindowExt as _;
    assert!(
        apinata_app::sidebar::menu::menu_entries(kind).contains(&entry),
        "entry offered"
    );
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.right_click(row(path), cx)
    })
    .unwrap();
    frame(cx, win);
    if let Some(kind) = new_request_row(entry) {
        click_menu(cx, win, apinata_app::app_menu::NEW_REQUEST_MENU);
        frame(cx, win);
        click_submenu(cx, win, kind);
        return;
    }
    // An export sits in the row's Export submenu; a greyed Export row opens none, so there is
    // nothing to pick.
    if entry.is_export() {
        click_menu(cx, win, apinata_app::app_menu::EXPORT_MENU);
        frame(cx, win);
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            if let Some(ix) = submenu_index(w, entry.label()) {
                w.within("submenu").click(ix, cx);
            }
        })
        .unwrap();
        cx.run_until_parked();
        return;
    }
    // A GraphQL row names its conversion entry after the other kind.
    let label = cx
        .update_window(win, |_, w, _| {
            let other = apinata_app::sidebar::menu::MenuEntry::ConvertToHttp.label();
            match try_menu_index(w, entry.label()) {
                None if entry == apinata_app::sidebar::menu::MenuEntry::ConvertToGraphql => other,
                _ => entry.label(),
            }
        })
        .unwrap();
    click_menu(cx, win, label);
}

// Whether `path` runs through a submenu opened below `menu`.
fn in_submenu(menu: &[gpui_kit::ElementId], path: &[gpui_kit::ElementId]) -> bool {
    let submenu = gpui_kit::ElementId::Name("submenu".into());
    path[menu.len()..].contains(&submenu)
}

/// The open top-level popup menu, or `None` when no menu is open. Unlike `find("popup-menu")`
/// this also works while a submenu, which is a popup menu itself, is showing.
pub fn top_menu(w: &gpui_kit::Window) -> Option<gpui_kit::base::test_support::ElementSnapshot> {
    let id = gpui_kit::ElementId::Name("popup-menu".into());
    gpui_kit::base::test_support::find_all(w, &[], &id)
        .into_iter()
        .min_by_key(|menu| menu.path().len())
}

/// Row `ix` of the open top-level popup menu, separators counted; works with a submenu showing.
pub fn top_menu_row(
    w: &gpui_kit::Window,
    ix: usize,
) -> Option<gpui_kit::base::test_support::ElementSnapshot> {
    let menu = top_menu(w)?;
    let id = gpui_kit::ElementId::Integer(ix as u64);
    gpui_kit::base::test_support::find_all(w, menu.path(), &id)
        .into_iter()
        .find(|row| !in_submenu(menu.path(), row.path()))
}

/// The labels of the open top-level popup menu's entries in order, `None` for each separator
/// and empty when no menu is open; works with a submenu showing.
pub fn top_menu_labels(w: &gpui_kit::Window) -> Vec<Option<String>> {
    let Some(menu) = top_menu(w) else {
        return Vec::new();
    };
    let all = gpui_kit::base::test_support::snapshots(w);
    (0..64usize)
        .map_while(|ix| top_menu_row(w, ix))
        .map(|row| {
            row.label().map(str::to_owned).or_else(|| {
                // A drawn entry carries its label on an element inside the row.
                all.iter()
                    .filter(|e| e.path().len() > row.path().len())
                    .filter(|e| e.path().starts_with(row.path()))
                    .filter(|e| !in_submenu(menu.path(), e.path()))
                    .find_map(|e| e.label().map(str::to_owned))
            })
        })
        .collect()
}

/// The label of `entry`'s row inside the New request submenu; `None` for any other entry.
pub fn new_request_row(entry: apinata_app::sidebar::menu::MenuEntry) -> Option<&'static str> {
    use apinata_app::app_menu::{NEW_REQUEST_COMMANDS, submenu_row_label};
    use apinata_app::sidebar::menu::MenuEntry;
    (NEW_REQUEST_COMMANDS.iter())
        .find(|id| MenuEntry::new_request(id) == Some(entry))
        .map(|id| submenu_row_label(id))
}

/// Clicks the open submenu's entry labelled `label`, then lets it run.
pub fn click_submenu(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    label: &str,
) {
    use gpui_kit::AppContext;
    use gpui_kit::test::TestWindowExt as _;
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let ix = submenu_index(w, label).unwrap_or_else(|| panic!("{label:?} is in the submenu"));
        w.within("submenu").click(ix, cx)
    })
    .unwrap();
    cx.run_until_parked();
}

/// Opens the app menu and chooses the row that dispatches `action`, inside the submenu its
/// top-level row opens when it sits in one.
pub fn app_menu_choose(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    action: &dyn gpui_kit::Action,
) {
    use gpui_kit::AppContext;
    use gpui_kit::test::TestWindowExt as _;
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.within("title-bar").click("app-menu", cx)
    })
    .unwrap();
    frame(cx, win);
    app_menu_click(cx, win, action);
}

/// Chooses the open app menu's row that dispatches `action`, as [`app_menu_choose`] does.
pub fn app_menu_click(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    action: &dyn gpui_kit::Action,
) {
    use gpui_kit::AppContext;
    use gpui_kit::test::TestWindowExt as _;
    let top = apinata_app::app_menu::app_menu_index(action).expect("in the app menu");
    cx.update_window(win, |_, w, cx| w.within("popup-menu").click(top, cx))
        .unwrap();
    if let Some(sub) = apinata_app::app_menu::app_menu_submenu_index(action) {
        frame(cx, win);
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.within("submenu").click(sub, cx)
        })
        .unwrap();
    }
    cx.run_until_parked();
}

/// The index of the open popup menu's entry labelled `label`; separators count, so this is
/// the index `within("popup-menu").click` takes. Panics when no entry has the label.
pub fn menu_index(w: &mut gpui_kit::Window, label: &str) -> usize {
    try_menu_index(w, label).unwrap_or_else(|| panic!("{label:?} is in the menu"))
}

/// [`menu_index`], or `None` when no entry of the open menu has the label.
pub fn try_menu_index(w: &mut gpui_kit::Window, label: &str) -> Option<usize> {
    use gpui_kit::test::TestWindowExt as _;
    // A plain entry carries its label itself; a drawn one (Delete, a greyed-out entry in a
    // high-contrast theme) carries it on the element inside.
    (0..64usize).find(|&ix| {
        let mut menu = w.within("popup-menu");
        match menu.try_find(ix) {
            None => false,
            Some(item) if item.label() == Some(label) => true,
            Some(_) => menu.within(ix).try_find_by_label(label).is_some(),
        }
    })
}

/// The index of the open submenu's entry labelled `label`, or `None` when no submenu is open
/// or none of its entries has the label.
pub fn submenu_index(w: &mut gpui_kit::Window, label: &str) -> Option<usize> {
    use gpui_kit::test::TestWindowExt as _;
    w.try_find("submenu")?;
    // A greyed row is drawn as an element and carries its label on the element inside.
    (0..32usize).find(|&ix| {
        let mut sub = w.within("submenu");
        match sub.try_find(ix) {
            None => false,
            Some(item) if item.label() == Some(label) => true,
            Some(_) => sub.within(ix).try_find_by_label(label).is_some(),
        }
    })
}

/// The labels of the open submenu's entries in order, empty when none is open.
pub fn submenu_labels(w: &mut gpui_kit::Window) -> Vec<String> {
    use gpui_kit::test::TestWindowExt as _;
    if w.try_find("submenu").is_none() {
        return Vec::new();
    }
    (0..32usize)
        .filter_map(|ix| {
            let mut sub = w.within("submenu");
            let item = sub.try_find(ix)?;
            item.label().map(str::to_owned).or_else(|| {
                let inner = sub.within(ix).elements();
                inner.iter().find_map(|e| e.label().map(str::to_owned))
            })
        })
        .collect()
}

/// The labels of the open popup menu's entries in order, `None` for each separator.
pub fn menu_labels(w: &mut gpui_kit::Window) -> Vec<Option<String>> {
    use gpui_kit::test::TestWindowExt as _;
    let mut labels = Vec::new();
    for ix in 0..64usize {
        let mut menu = w.within("popup-menu");
        let Some(item) = menu.try_find(ix) else {
            break;
        };
        let label = item.label().map(str::to_owned).or_else(|| {
            let inner = menu.within(ix).elements();
            inner.iter().find_map(|e| e.label().map(str::to_owned))
        });
        labels.push(label);
    }
    labels
}

/// Clicks the open popup menu's entry labelled `label`, then lets it run.
pub fn click_menu(cx: &mut gpui_kit::TestAppContext, win: gpui_kit::AnyWindowHandle, label: &str) {
    use gpui_kit::AppContext;
    use gpui_kit::test::TestWindowExt as _;
    cx.update_window(win, |_, w, cx| {
        let ix = menu_index(w, label);
        w.within("popup-menu").click(ix, cx)
    })
    .unwrap();
    cx.run_until_parked();
}

/// The key hints painted on the open popup menu's entry `label`, without the label itself.
pub fn menu_row_keys(w: &mut gpui_kit::Window, label: &str) -> Vec<String> {
    use gpui_kit::test::TestWindowExt as _;
    let ix = menu_index(w, label);
    let row = w.within("popup-menu").find(ix).bounds();
    let menu = gpui_kit::ElementId::Name("popup-menu".into());
    let mut keys: Vec<String> = gpui_kit::base::test_support::texts(w)
        .into_iter()
        .filter(|t| t.path().contains(&menu) && row.contains(&t.bounds().center()))
        // The label starts at the row's left edge; a hint sits at its right end.
        .filter(|t| t.bounds().origin.x > row.center().x)
        .map(|t| t.text().to_owned())
        .collect();
    keys.dedup();
    keys
}

/// Opens the title bar's collection switcher and clicks `id` in its dropdown.
pub fn switcher_click(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: &'static str,
) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    cx.update_window(win, |_, w, cx| {
        w.within("title-bar").click("collection-switcher", cx)
    })
    .unwrap();
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.click(id, cx)).unwrap();
    cx.run_until_parked();
}

/// The window showing the confirm dialog, if any.
pub fn confirm_window(cx: &mut gpui_kit::TestAppContext) -> Option<gpui_kit::AnyWindowHandle> {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    cx.run_until_parked();
    cx.windows().into_iter().find(|&win| {
        cx.update_window(win, |_, w, cx| {
            w.render_frame(cx);
            w.try_find("confirm-dialog").is_some()
        })
        .unwrap_or(false)
    })
}

/// True when some window shows the confirm dialog.
pub fn confirm_open(cx: &mut gpui_kit::TestAppContext) -> bool {
    confirm_window(cx).is_some()
}

/// Clicks the confirm dialog's button `id`, then lets the answer run.
pub fn answer_confirm(cx: &mut gpui_kit::TestAppContext, id: &'static str) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    let win = confirm_window(cx).expect("a confirm dialog is open");
    cx.update_window(win, |_, w, cx| w.click(id, cx)).unwrap();
    cx.run_until_parked();
}

/// The keymap overrides AppState holds now.
pub fn keymap_overrides(cx: &mut gpui_kit::TestAppContext) -> apinata_app::shortcuts::Overrides {
    cx.update(|cx| {
        let keymap = cx.global::<apinata_app::app::AppState>().keymap.clone();
        keymap.read(cx).get().clone()
    })
}

/// Overrides from `(id, chords)` pairs.
pub fn overrides(entries: &[(&str, &[&str])]) -> apinata_app::shortcuts::Overrides {
    entries
        .iter()
        .map(|(id, keys)| (id.to_string(), keys.iter().map(|k| k.to_string()).collect()))
        .collect()
}

/// Edits the live keymap through `keymap::set_overrides` and lets the windows settle.
pub fn edit_keys(
    cx: &mut gpui_kit::TestAppContext,
    f: impl FnOnce(&mut apinata_app::shortcuts::Overrides),
) {
    cx.update(|cx| apinata_app::keymap::set_overrides(f, cx));
    cx.run_until_parked();
}

/// Presses `ks` verbatim with the shell root focused.
pub fn press_in_shell(cx: &mut gpui_kit::TestAppContext, s: &Started, ks: &str) {
    use gpui_kit::Focusable as _;
    let shell = s.shell.clone();
    let mut v = gpui_kit::VisualTestContext::from_window(s.win, cx);
    v.update(|w, cx| shell.read(cx).focus_handle(cx).focus(w, cx));
    v.simulate_keystrokes(ks);
    v.run_until_parked();
}

/// Opens Preferences over the window and renders it.
pub fn open_prefs(
    cx: &mut gpui_kit::TestAppContext,
    s: &Started,
) -> gpui_kit::Entity<apinata_app::preferences::PreferencesView> {
    use gpui_kit::AppContext as _;
    let view = cx
        .update_window(s.win, |_, w, cx| apinata_app::preferences::open(w, cx))
        .unwrap()
        .expect("AppState is set");
    frame(cx, s.win);
    view
}

/// The `aria_label` of Preferences row `key-<id>-keys` after a frame.
pub fn key_label(cx: &mut gpui_kit::TestAppContext, s: &Started, id: &str) -> Option<String> {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    let element = format!("key-{id}-keys");
    cx.update_window(s.win, |_, w, cx| {
        w.render_frame(cx);
        w.find(element).label().map(str::to_owned)
    })
    .unwrap()
}

/// Clicks element `id` in Preferences, wheeling the dialog body until it shows, then renders.
pub fn prefs_click(cx: &mut gpui_kit::TestAppContext, s: &Started, id: &str) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    prefs_reveal(cx, s, id);
    let id = id.to_string();
    cx.update_window(s.win, |_, w, cx| w.click(id, cx)).unwrap();
    frame(cx, s.win);
}

/// The Preferences pages in their order.
pub const PREFS_PAGES: [&str; 9] = [
    "prefs-general",
    "prefs-appearance",
    "prefs-editor",
    "prefs-network",
    "prefs-scripts",
    "prefs-history",
    "prefs-mcp",
    "prefs-keyboard",
    "prefs-updates",
];

/// The id of the entry that opens Preferences page `page`.
pub fn prefs_entry(page: &str) -> String {
    page.replacen("prefs-", "prefs-nav-", 1)
}

/// Draws, runs what waits for the next frame, and draws again, as a real window does by itself.
pub fn prefs_settle(cx: &mut gpui_kit::TestAppContext, s: &Started) {
    for _ in 0..2 {
        frame(cx, s.win);
        next_frame(cx, s.win);
        cx.run_until_parked();
    }
    frame(cx, s.win);
}

/// Clicks the entry of Preferences page `page` in the list.
pub fn prefs_page(cx: &mut gpui_kit::TestAppContext, s: &Started, page: &str) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    frame(cx, s.win);
    let entry = prefs_entry(page);
    cx.update_window(s.win, |_, w, cx| w.click(entry, cx))
        .unwrap();
    prefs_settle(cx, s);
}

/// Opens the Preferences page that draws element `id`, unless it is drawn already.
pub fn prefs_show(cx: &mut gpui_kit::TestAppContext, s: &Started, id: &str) {
    if present(cx, s.win, id.to_owned()) {
        return;
    }
    for page in PREFS_PAGES {
        if !present(cx, s.win, prefs_entry(page)) {
            continue;
        }
        prefs_page(cx, s, page);
        if present(cx, s.win, id.to_owned()) {
            return;
        }
    }
    panic!("no Preferences page draws {id}");
}

/// Changes the app's settings the way another part of the app would.
pub fn set_prefs(
    cx: &mut gpui_kit::TestAppContext,
    f: impl FnOnce(&mut apinata_app::settings::Settings),
) {
    cx.update(|cx| {
        let p = cx.global::<apinata_app::app::AppState>().settings.clone();
        p.update(cx, |p, cx| p.update(cx, f));
    });
    cx.run_until_parked();
}

/// Wheels the Preferences body until element `id` lies wholly inside its scrolled rows.
pub fn prefs_reveal(cx: &mut gpui_kit::TestAppContext, s: &Started, id: &str) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    prefs_show(cx, s, id);
    let id = id.to_string();
    // The Keyboard section sits below the fold of a long dialog, and the status line under
    // the rows clips them, so the target must sit inside the rows' viewport, if one is open.
    // A target above the rows (scrolled past, or a control over them) wheels the body up.
    // Enough steps to pass the whole shortcut list when a narrow window stacks its rows.
    for _ in 0..100 {
        let (visible, above) = cx
            .update_window(s.win, |_, w, cx| {
                w.render_frame(cx);
                let target = w.find(id.clone());
                let at = target.bounds();
                let rows = w.try_find("preferences-rows").map(|d| d.bounds());
                let inside = rows.is_none_or(|d| at.top() >= d.top() && at.bottom() <= d.bottom());
                let above = rows.is_some_and(|d| at.top() < d.top());
                (target.visible() && inside, above)
            })
            .unwrap();
        if visible {
            break;
        }
        let dy = if above { 200. } else { -200. };
        cx.update_window(s.win, |_, w, cx| {
            let delta =
                gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(dy)));
            w.scroll("preferences", delta, cx)
        })
        .unwrap();
    }
}

/// Clicks the button that opens the environments tab: the icon strip's, or the title bar's in a
/// window without the strip.
pub fn click_environments(w: &mut gpui_kit::Window, cx: &mut gpui_kit::App) {
    use gpui_kit::test::TestWindowExt as _;
    if w.try_find("strip-environments").is_some() {
        w.click("strip-environments", cx)
    } else {
        w.within("title-bar").click("environments", cx)
    }
}

/// Steps keyboard focus through the window's Tab order until element `id` reports focus.
pub fn tab_to(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    let id = id.into();
    for _ in 0..300 {
        let on = cx
            .update_window(win, |_, w, cx| {
                w.render_frame(cx);
                w.try_find(id.clone()).and_then(|e| e.focused())
            })
            .unwrap();
        if on == Some(true) {
            return;
        }
        cx.update_window(win, |_, w, cx| w.focus_next(cx)).unwrap();
        cx.run_until_parked();
    }
    panic!("Tab never reached {id:?}");
}

/// Presses Tab until element `id` inside the element named `scope` reports focus.
pub fn tab_within_to(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    scope: &'static str,
    id: impl Into<gpui_kit::ElementId>,
) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    let id = id.into();
    for _ in 0..40 {
        let on = cx
            .update_window(win, |_, w, cx| {
                w.render_frame(cx);
                w.within(scope)
                    .try_find(id.clone())
                    .and_then(|e| e.focused())
            })
            .unwrap();
        if on == Some(true) {
            return;
        }
        cx.simulate_keystrokes(win, "tab");
        cx.run_until_parked();
    }
    panic!("Tab never reached {id:?} in {scope}");
}

/// Opens the environment editor's "…" menu and clicks entry `ix` (the separator counts).
pub fn env_menu(cx: &mut gpui_kit::TestAppContext, win: gpui_kit::AnyWindowHandle, ix: usize) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        w.click("env-more", cx)
    })
    .unwrap();
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.within("popup-menu").click(ix, cx))
        .unwrap();
    cx.run_until_parked();
}

/// Picks entry `ix` of the global editor's "…" menu inside one update of `w`, drawing before
/// each click so the button and then the menu are there to press.
pub fn global_menu_in(w: &mut gpui_kit::Window, cx: &mut gpui_kit::App, ix: usize) {
    use gpui_kit::test::TestWindowExt as _;
    w.render_frame(cx);
    w.click("global-env-more", cx);
    w.render_frame(cx);
    w.within("popup-menu").click(ix, cx);
}

/// Opens the global editor's Rename field from its "…" menu, inside one update of `w`.
pub fn global_rename_in(w: &mut gpui_kit::Window, cx: &mut gpui_kit::App) {
    global_menu_in(
        w,
        cx,
        apinata_app::global_env_editor::GLOBAL_ENV_MENU_RENAME,
    );
}

/// Asks to delete the global editor's environment from its "…" menu, inside one update.
pub fn global_delete_in(w: &mut gpui_kit::Window, cx: &mut gpui_kit::App) {
    global_menu_in(
        w,
        cx,
        apinata_app::global_env_editor::GLOBAL_ENV_MENU_DELETE,
    );
}

/// Gives `ed`'s tab a finished result, as a restored kept send does on open.
pub fn give_result(
    cx: &mut gpui_kit::TestAppContext,
    ed: &gpui_kit::Entity<apinata_app::request_editor::RequestEditor>,
) {
    use apinata_core::{Outcome, RequestResult, Response};
    let model = ed.read_with(cx, |e, _| e.send_model().clone());
    let result = RequestResult::from_parts(
        ip("a.yml"),
        "a",
        Outcome::Passed,
        Some(Response::new(200).with_text_body("ok")),
        Vec::new(),
    );
    let restored = apinata_app::send_model::Restored {
        saved_at: std::time::UNIX_EPOCH,
        body_dropped: false,
        body_masked: false,
        masked_headers: Vec::new(),
        header_digests: None,
        tls_unverified: false,
        preview_clean: true,
    };
    model.update(cx, |m, cx| {
        m.restore(std::sync::Arc::new(result), restored, cx)
    });
}

/// The request editor of `tab` in a started app's tab area.
pub fn editor_of(
    cx: &mut gpui_kit::TestAppContext,
    s: &Started,
    tab: apinata_app::tabs::TabId,
) -> gpui_kit::Entity<apinata_app::request_editor::RequestEditor> {
    s.shell.read_with(cx, |sh, cx| {
        sh.tab_area()
            .read(cx)
            .editor(tab)
            .expect("an editor")
            .clone()
    })
}

/// The stacked request pane's height beside what its rows need: every row above the section
/// body plus one editor row and its gutter.
pub fn request_pane_and_rows(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    ed: &gpui_kit::Entity<apinata_app::request_editor::RequestEditor>,
) -> (gpui_kit::Pixels, gpui_kit::Pixels) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    let split = ed.read_with(cx, |e, _| e.split().clone());
    let pane = split.read_with(cx, |s, _| s.sizes()[0]);
    cx.update_window(win, |_, w, _| {
        let row = apinata_app::style::resolve(apinata_app::style::ROW_HEIGHT, w)
            + apinata_app::style::resolve(apinata_app::style::SPACE_2, w);
        let need =
            w.find("section-body").bounds().top() - w.find("breadcrumb").bounds().top() + row;
        (pane, need)
    })
    .unwrap()
}

/// A new draft in `parent`, opened as the active tab: its item path and history key.
pub fn new_draft_at(
    cx: &mut gpui_kit::TestAppContext,
    s: &Started,
    parent: ItemPath,
) -> (String, ItemPath) {
    s.ws.update(cx, |w, cx| w.new_draft(&s.root, parent, cx))
        .expect("open");
    cx.run_until_parked();
    s.ws.read_with(cx, |w, _| {
        let e = w.tabs().active().expect("the draft tab");
        let key = w.tabs().history_key(e.id).cloned().expect("keyed");
        (e.item().expect("a request").as_str().to_owned(), key)
    })
}

/// Sends `edit` to request `item` of `s`'s collection, without waiting for it.
pub fn edit_item(
    cx: &mut gpui_kit::TestAppContext,
    s: &Started,
    item: &str,
    edit: apinata_app::command::Edit,
) {
    let command = Command::Edit {
        target: Target::Request(ip(item)),
        edit,
    };
    s.ws.update(cx, |w, cx| w.send(&s.root, command, cx));
}

/// Lets pending work run, then the draft save delay pass.
pub fn wait_save(cx: &mut gpui_kit::TestAppContext) {
    cx.run_until_parked();
    cx.executor()
        .advance_clock(apinata_app::persisted::SAVE_DELAY + std::time::Duration::from_millis(50));
    cx.run_until_parked();
}

/// Where draft `key` of `s` is kept.
pub fn draft_path(s: &Started, key: &ItemPath) -> std::path::PathBuf {
    s.files
        .path()
        .join("drafts")
        .join(apinata_app::draft_file::file_name(key))
}

/// `started`, with this test holding the drafts lock, so the app keeps no drafts and prompts
/// for them on close as a second instance would. Keep the returned file alive.
pub fn started_without_drafts(
    cx: &mut gpui_kit::TestAppContext,
    col: &TempDir,
) -> (Started, std::fs::File) {
    let held = std::cell::RefCell::new(None);
    let s = started_with(cx, col, |paths| {
        *held.borrow_mut() = apinata_app::draft_file::lock(&paths.drafts)
    });
    let lock = held.into_inner().expect("the drafts lock is free");
    (s, lock)
}

/// Whether element `id` paints a bordered quad at its own origin in the theme's border colour.
pub fn outlined(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) -> bool {
    use gpui_kit::AppContext as _;
    use gpui_kit::component::ActiveTheme as _;
    use gpui_kit::test::TestWindowExt as _;
    let id = id.into();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let at = w.find(id.clone()).bounds();
        let scale = w.scale_factor();
        let border = cx.theme().border;
        crate::support::whole_quads(w).into_iter().any(|q| {
            (q.bounds.origin.x.0 / scale - f32::from(at.left())).abs() < 1.
                && (q.bounds.origin.y.0 / scale - f32::from(at.top())).abs() < 1.
                && q.border_widths.left.0 > 0.
                && q.border_color == border
        })
    })
    .unwrap()
}

/// Clicks element `id` with `modifiers` held, as raw events: the stock helpers take none.
pub fn click_with(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
    modifiers: gpui_kit::Modifiers,
) {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, InputEvent as _, MouseButton, MouseDownEvent, MouseUpEvent};
    let id = id.into();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let at = w.find(id).bounds().center();
        let down = MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers,
            click_count: 1,
            first_mouse: false,
        };
        let up = MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            modifiers,
            click_count: 1,
        };
        w.dispatch_event(down.to_platform_input(), cx);
        w.dispatch_event(up.to_platform_input(), cx);
        // The keys come up after the click, as a real release reports; the window keeps the
        // last modifiers it saw, and the kit's own clicks reuse them.
        if modifiers != gpui_kit::Modifiers::none() {
            let release = gpui_kit::ModifiersChangedEvent {
                modifiers: gpui_kit::Modifiers::none(),
                capslock: w.capslock(),
            };
            w.dispatch_event(release.to_platform_input(), cx);
        }
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
}

/// A left click as the platform delivers it, at `id`'s centre in the last drawn frame: mouse
/// down and up with no forced frame, so only a redraw the app scheduled shows its effect.
pub fn platform_click(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, InputEvent as _, MouseButton, MouseDownEvent, MouseUpEvent};
    let id = id.into();
    cx.update_window(win, |_, w, cx| {
        let at = w.find(id).bounds().center();
        let down = MouseDownEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Default::default(),
            click_count: 1,
            first_mouse: false,
        };
        let up = MouseUpEvent {
            button: MouseButton::Left,
            position: at,
            modifiers: Default::default(),
            click_count: 1,
        };
        w.dispatch_event(down.to_platform_input(), cx);
        w.dispatch_event(up.to_platform_input(), cx);
    })
    .unwrap();
    cx.run_until_parked();
}

/// The value element `id` showed in the last drawn frame; empty when it shows none.
pub fn drawn_text(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) -> String {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    let id = id.into();
    cx.update_window(win, |_, w, _| {
        w.try_find(id).and_then(|e| e.value().map(str::to_owned))
    })
    .unwrap()
    .unwrap_or_default()
}

pub fn secondary_click(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) {
    let secondary = cx.update(|cx| gpui_kit::Modifiers::secondary_key(cx));
    click_with(cx, win, id, secondary);
}

pub fn shift_click(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) {
    click_with(cx, win, id, gpui_kit::Modifiers::shift());
}

/// The sidebar fixture of the multi-selection tests: four sibling requests (names sort a to d),
/// a folder with one request, and an opaque item.
pub fn multi_files() -> Vec<(&'static str, String)> {
    vec![
        ("opencollection.yml", ROOT.to_string()),
        ("a.yml", request("A", "http://x/a")),
        ("b.yml", request("B", "http://x/b")),
        ("c.yml", request("C", "http://x/c")),
        ("d.yml", request("D", "http://x/d")),
        ("f/folder.yml", folder("F")),
        ("f/x.yml", request("X", "http://x/x")),
        ("w.yml", ODD_MCP.to_string()),
    ]
}

/// Two folders, e with one request and f with two, so a shift range from e's request to f's
/// first one crosses the f row and leaves f's second request unselected.
pub fn range_files() -> Vec<(&'static str, String)> {
    vec![
        ("opencollection.yml", ROOT.to_string()),
        ("e/folder.yml", folder("E")),
        ("e/y.yml", request("Y", "http://x/y")),
        ("f/folder.yml", folder("F")),
        ("f/x.yml", request("X", "http://x/x")),
        ("f/z.yml", request("Z", "http://x/z")),
        ("a.yml", request("A", "http://x/a")),
    ]
}

/// Whether element `id` paints a solid quad of `color` at its own origin.
pub fn filled(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
    color: gpui_kit::Hsla,
) -> bool {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    let id = id.into();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let at = w.find(id.clone()).bounds();
        let scale = w.scale_factor();
        crate::support::whole_quads(w).into_iter().any(|q| {
            (q.bounds.origin.x.0 / scale - f32::from(at.left())).abs() < 1.
                && (q.bounds.origin.y.0 / scale - f32::from(at.top())).abs() < 1.
                && q.background == gpui_kit::Background::from(color)
        })
    })
    .unwrap()
}

#[path = "../../../apinata-core/tests/common/refusing.rs"]
mod refusing;
pub use refusing::{dead_port, dead_url};

/// A directory holding a `git` that stalls on `verb` (writes its sleeper's pid to `pid`, prints
/// 10% progress, and for `clone` creates the destination) and runs the real git for any other call.
pub fn stalling_git(sb: &crate::git_support::Sandbox, verb: &str) -> std::path::PathBuf {
    const BODY: &str = r#"#!/bin/sh
dir=${0%/*}
case " $* " in
*" VERB "*)
  for last; do :; done
  if [ "VERB" = clone ]; then mkdir -p "$last"; echo partial > "$last/part"; fi
  sleep 60 &
  echo $! > "$dir/pid"
  echo "Receiving objects:  10% (1/10)" >&2
  wait ;;
*) PATH=${PATH#*:}; exec git "$@" ;;
esac
"#;
    sb.fake_git("stalling", &BODY.replace("VERB", verb))
}

/// The pid a `stalling_git` sleeper wrote.
pub fn sleeper_pid(bin: &std::path::Path) -> u32 {
    std::fs::read_to_string(bin.join("pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

/// A git whose `switch` blocks until the file `release` appears in the returned
/// directory, so a test holds a switch open and ends it by calling `release_git`; `reached`
/// appears once git is waiting.
pub fn latched_git(sb: &crate::git_support::Sandbox) -> std::path::PathBuf {
    const BODY: &str = r#"#!/bin/sh
dir=${0%/*}
case "$*" in
*" switch "*)
  : > "$dir/reached"
  while [ ! -e "$dir/release" ]; do sleep 0.02; done ;;
esac
exec /usr/bin/git "$@"
"#;
    sb.fake_git("latched", BODY)
}

/// Lets a `latched_git` carry on.
pub fn release_git(bin: &std::path::Path) {
    std::fs::write(bin.join("release"), "").unwrap();
}

/// Drops a path's permissions for one test and puts the original mode back on drop, so a
/// failing assertion never leaves a temp dir the cleanup cannot remove. Bind it with
/// `let _g =` after the `TempDir` so it drops first.
#[cfg(unix)]
pub struct ModeGuard {
    path: std::path::PathBuf,
    original: u32,
}

#[cfg(unix)]
impl ModeGuard {
    /// Records the current mode, then applies `mode`. The guard exists before the chmod, so a
    /// panic right after still restores.
    pub fn set(path: impl AsRef<std::path::Path>, mode: u32) -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        let path = path.as_ref().to_path_buf();
        let original = std::fs::metadata(&path).expect("stat").permissions().mode();
        let guard = Self { path, original };
        std::fs::set_permissions(&guard.path, std::fs::Permissions::from_mode(mode))
            .expect("chmod");
        guard
    }

    /// Puts the original mode back now; the drop does it again harmlessly.
    pub fn restore(&self) {
        use std::os::unix::fs::PermissionsExt as _;
        let _ =
            std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(self.original));
    }
}

#[cfg(unix)]
impl Drop for ModeGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Makes the registered theme `name` the active one, in its own mode.
pub fn use_theme(cx: &mut gpui_kit::TestAppContext, name: &str) {
    use gpui_kit::component::{Theme, ThemeRegistry};
    init(cx);
    cx.update(|cx| {
        let config = ThemeRegistry::global(cx)
            .themes()
            .get(name)
            .cloned()
            .unwrap();
        let mode = config.mode;
        Theme::update(cx, |t| {
            if mode.is_dark() {
                t.dark_theme = config;
            } else {
                t.light_theme = config;
            }
        });
        apinata_app::theme::set_mode(mode, None, cx);
    });
}

/// The WCAG contrast ratio of two opaque colours.
pub fn contrast(a: gpui_kit::Hsla, b: gpui_kit::Hsla) -> f32 {
    let lum = |c: gpui_kit::Hsla| {
        let c = c.to_rgb();
        let ch = |v: f32| {
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(c.r) + 0.7152 * ch(c.g) + 0.0722 * ch(c.b)
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// One left press `dx` pixels inside the left edge of the element `id`, where the kit's input
/// frame has padding rather than text.
pub fn press_in(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
    dx: f32,
) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{InputEvent as _, MouseButton, MouseDownEvent, MouseMoveEvent, point, px};
    let id = id.into();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let b = w.find(id).bounds();
        let p = point(b.left() + px(dx), b.center().y);
        let at = MouseMoveEvent {
            position: p,
            pressed_button: None,
            modifiers: Default::default(),
        };
        w.dispatch_event(at.to_platform_input(), cx);
        let down = MouseDownEvent {
            button: MouseButton::Left,
            position: p,
            modifiers: Default::default(),
            click_count: 1,
            first_mouse: false,
        };
        w.dispatch_event(down.to_platform_input(), cx);
    })
    .unwrap();
    cx.run_until_parked();
}

/// A key press as the platform delivers it: key-down (with its text, except Enter and Tab) and
/// key-up, each drawing first only if the window asked for a frame. No forced test frame can
/// paint a focus move that the app never scheduled a redraw for.
pub fn platform_press(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    key: &str,
) {
    use gpui_kit::AppContext as _;
    use gpui_kit::{InputEvent as _, KeyDownEvent, KeyUpEvent, Keystroke};
    let k = Keystroke::parse_with_os(key, apinata_app::shortcuts::HOST_OS).unwrap();
    cx.update_window(win, |_, w, cx| {
        if matches!(key, "enter" | "tab") {
            let down = KeyDownEvent {
                keystroke: k.clone(),
                is_held: false,
                prefer_character_input: false,
            };
            w.dispatch_event(down.to_platform_input(), cx);
        } else {
            w.dispatch_keystroke(k.clone(), cx);
        }
        w.dispatch_event(KeyUpEvent { keystroke: k }.to_platform_input(), cx);
    })
    .unwrap();
    cx.run_until_parked();
}

/// The platform's next frame: the frame callbacks run, then it is drawn only when the window is
/// dirty, as the real frame source does.
pub fn next_frame(cx: &mut gpui_kit::TestAppContext, win: gpui_kit::AnyWindowHandle) {
    use gpui_kit::AppContext as _;
    use gpui_kit::{InputEvent as _, ModifiersChangedEvent};
    cx.update_window(win, |_, w, cx| {
        w.simulate_next_frame(cx);
        w.dispatch_event(ModifiersChangedEvent::default().to_platform_input(), cx);
    })
    .unwrap();
}

/// Whether the last drawn frame shows `id` focused, which is what paints its ring.
pub fn ring_on(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) -> bool {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    let id = id.into();
    cx.update_window(win, |_, w, _| w.try_find(id).and_then(|e| e.focused()))
        .unwrap()
        == Some(true)
}

/// Tabs to `id` with test presses, then presses Enter as the platform does and lets the
/// resulting frame draw: the state a keyboard user sees after activating `id`.
pub fn platform_enter_on(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) {
    tab_to(cx, win, id);
    platform_press(cx, win, "enter");
    next_frame(cx, win);
    next_frame(cx, win);
}

/// Selects `tab`; the Cookies tab opens on its Jar view, which the jar-table tests read.
pub fn jar_tab(
    p: &mut apinata_app::response_pane::ResponsePane,
    tab: apinata_app::response_pane::ResponseTab,
    cx: &mut gpui_kit::Context<apinata_app::response_pane::ResponsePane>,
) {
    use apinata_app::response_pane::{CookiesView, ResponseTab};
    p.set_tab(tab, cx);
    if tab == ResponseTab::Cookies {
        p.set_cookies_view(CookiesView::Jar, cx);
    }
}

/// Whether a table's name or value cell (`kv-name`, `kv-value`) holds focus in a freshly drawn
/// frame, inside the element named `scope` when one is given.
pub fn focus_within(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    scope: Option<&str>,
) -> bool {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    let name = scope.map(|s| format!("Name({s:?})"));
    let cell = |id: &gpui_kit::ElementId| {
        let id = format!("{id:?}");
        ["kv-name", "kv-value"]
            .iter()
            .any(|c| id.starts_with(&format!("NamedInteger({c:?}")))
    };
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        gpui_kit::base::test_support::snapshots(w)
            .into_iter()
            .filter(|e| e.path().last().is_some_and(cell))
            .filter(|e| {
                (name.as_ref()).is_none_or(|n| e.path().iter().any(|p| &format!("{p:?}") == n))
            })
            .any(|e| e.focused() == Some(true))
    })
    .unwrap()
}

/// Whether the frame last drawn, not a fresh one, paints a focus ring in the theme's ring
/// colour around element `id`: a bordered quad enclosing it, at most a few pixels outside.
pub fn ring_drawn(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) -> bool {
    use gpui_kit::AppContext as _;
    use gpui_kit::component::ActiveTheme as _;
    use gpui_kit::test::TestWindowExt as _;
    let id = id.into();
    cx.update_window(win, |_, w, cx| {
        let ring = cx.theme().ring.to_rgb();
        let scale = w.scale_factor();
        let b = w.find(id).bounds();
        let (l, t) = (b.left().as_f32() * scale, b.top().as_f32() * scale);
        let (r, bt) = (b.right().as_f32() * scale, b.bottom().as_f32() * scale);
        crate::support::whole_quads(w).into_iter().any(|q| {
            let (x, y) = (q.bounds.origin.x.0, q.bounds.origin.y.0);
            let (x2, y2) = (x + q.bounds.size.width.0, y + q.bounds.size.height.0);
            let c = q.border_color.to_rgb();
            q.border_widths.left.0 > 0.
                && q.border_color.a > 0.
                && (c.r - ring.r).abs() < 0.01
                && (c.g - ring.g).abs() < 0.01
                && (c.b - ring.b).abs() < 0.01
                && x <= l + 1.
                && y <= t + 1.
                && x2 >= r - 1.
                && y2 >= bt - 1.
                && (x - l).abs() < 6. * scale
                && (y - t).abs() < 6. * scale
        })
    })
    .unwrap()
}

/// Clears the selected environment of the collection at `root`, for a test whose collection
/// has one environment (so it opens selected) but needs to start without it.
pub fn clear_environment(
    cx: &mut gpui_kit::TestAppContext,
    ws: &gpui_kit::Entity<apinata_app::workspace::Workspace>,
    root: &std::path::Path,
) {
    let _ = ws.update(cx, |w, cx| w.select_environment(root, None, cx));
    cx.run_until_parked();
}

// The edge colours painted along `id`'s box, one per bordered quad that covers it.
pub fn painted_edges(
    cx: &mut TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: &'static str,
) -> Vec<gpui_kit::Hsla> {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let scale = w.scale_factor();
        let b = w.find(id).bounds();
        let (l, t) = (b.left().as_f32() * scale, b.top().as_f32() * scale);
        let (r, bt) = (b.right().as_f32() * scale, b.bottom().as_f32() * scale);
        crate::support::whole_quads(w)
            .into_iter()
            .filter(|q| {
                let (x, y) = (q.bounds.origin.x.0, q.bounds.origin.y.0);
                let (x2, y2) = (x + q.bounds.size.width.0, y + q.bounds.size.height.0);
                q.border_widths.left.0 > 0.
                    && (x - l).abs() < 2.
                    && (y - t).abs() < 2.
                    && (x2 - r).abs() < 2.
                    && (y2 - bt).abs() < 2.
            })
            .map(|q| q.border_color)
            .collect()
    })
    .unwrap()
}

/// A real send of a request that uses no secret, answered with `body` as `ct`, so the
/// result knows it hid nothing; the server and files stay alive with the returned guard.
pub fn plain_send(
    cx: &mut gpui_kit::TestAppContext,
    ct: &str,
    body: &[u8],
) -> (
    std::sync::Arc<apinata_core::RequestResult>,
    impl Sized + use<>,
) {
    http_ready(cx);
    let server = mock_server(
        cx,
        wiremock::ResponseTemplate::new(200).set_body_raw(body.to_vec(), ct),
    );
    let a = format!(
        "info:\n  name: a\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: \"{}/ok\"\n",
        server.uri()
    );
    let col = write_tree(&[("opencollection.yml", ROOT), ("a.yml", &a)]);
    let s = started_on(cx, &col, |_| {}, std::sync::Arc::new(MemoryStore::new()));
    let model = sender(cx, &s.ws);
    assert!(model.update(cx, |m, cx| m.send(&s.root, ip("a.yml"), cx)));
    let result = finished(cx, &model);
    assert!(result.error.is_none(), "{:?}", result.error);
    (result, (server, col, s, model))
}

/// The texts of `saved`, in order, for asserting what an editor's save would vouch for.
pub fn script_texts(saved: Vec<apinata_app::script_approve::SavedScript>) -> Vec<String> {
    saved.into_iter().map(|s| s.text).collect()
}

#[path = "../../../apinata-core/tests/common/mcp_server.rs"]
pub mod mcp_fixture;

/// Starts the MCP fixture on a free 127.0.0.1 port, on the app's tokio runtime.
pub fn mcp_served(cx: &mut gpui_kit::TestAppContext) -> mcp_fixture::McpServer {
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    handle.block_on(mcp_fixture::mcp_server(mcp_fixture::McpScript::default()))
}

/// An HTTP MCP item named Tools at `url`, with a 2 s call timeout.
pub fn mcp_item(url: &str) -> String {
    format!(
        "info:\n  name: Tools\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: http\n  url: \"{url}\"\n  auth: inherit\n\nsettings:\n  timeout: 10000\n  callTimeout: 2000\n"
    )
}

/// A stdio MCP item running `node server.js`.
pub const MCP_STDIO: &str = "info:\n  name: Local\n  type: mcp\n  seq: 2\n\nmcp:\n  transport: stdio\n  command: node\n  args:\n    - server.js\n";

/// `mcp_served` with the fixture's failure `script`.
pub fn mcp_served_with(
    cx: &mut gpui_kit::TestAppContext,
    script: mcp_fixture::McpScript,
) -> mcp_fixture::McpServer {
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    handle.block_on(mcp_fixture::mcp_server(script))
}

/// A collection holding `tools.yml` (`mcp_item(url)`), the stdio `local.yml` and an HTTP `a.yml`.
pub fn mcp_collection(url: &str) -> TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("tools.yml", &mcp_item(url)),
        ("local.yml", MCP_STDIO),
        ("a.yml", &request("a", "http://x/0")),
    ])
}

/// `demo.Demo`: `Get` (unary) and `Watch` (server streaming) over `common` types.
pub const GRPC_SVC: &str = "syntax = \"proto3\";\npackage demo;\nimport \"common/types.proto\";\nservice Demo {\n  rpc Get(common.Req) returns (common.Res);\n  rpc Watch(common.Req) returns (stream common.Res);\n}\n";
/// `common.Req` and `common.Res`, each with a string `id`.
pub const GRPC_TYPES: &str = "syntax = \"proto3\";\npackage common;\nmessage Req { string id = 1; }\nmessage Res { string id = 1; }\n";
/// The collection root listing `protos/svc.proto`, with `vendor` as its one import path.
pub const GRPC_ROOT: &str = "opencollection: 1.0.0\ninfo:\n  name: c\nconfig:\n  protobuf:\n    protoFiles:\n      - type: file\n        path: protos/svc.proto\n    importPaths:\n      - path: vendor\n";

/// A gRPC item `name` at `url` calling `/demo.Demo/Get`, naming `proto` (blank: reflection).
pub fn grpc_item(name: &str, url: &str, proto: &str) -> String {
    let line = if proto.is_empty() {
        String::new()
    } else {
        format!("  protoFilePath: {proto}\n")
    };
    format!(
        "info:\n  name: {name}\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: \"{url}\"\n  method: /demo.Demo/Get\n  methodType: unary\n{line}  auth: inherit\n"
    )
}

/// `g.yml` from `protos/svc.proto`, `r.yml` reflecting `url`, and the proto files.
pub fn grpc_collection(url: &str) -> TempDir {
    write_tree(&[
        ("opencollection.yml", GRPC_ROOT),
        ("g.yml", &grpc_item("Proto", url, "protos/svc.proto")),
        ("r.yml", &grpc_item("Reflect", url, "")),
        ("protos/svc.proto", GRPC_SVC),
        ("vendor/common/types.proto", GRPC_TYPES),
    ])
}

/// Starts core's reflection fixture, offering `offer`, on the app's tokio runtime.
pub fn grpc_served(
    cx: &mut gpui_kit::TestAppContext,
    offer: crate::common::reflection_server::Offer,
) -> crate::common::reflection_server::RefServer {
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    handle.block_on(crate::common::reflection_server::reflection_server(offer))
}

/// `echo.Echo` as core's `grpc_server` serves it, for proto-mode calls.
pub const ECHO_PROTO: &str = "syntax = \"proto3\";\npackage echo;\nmessage EchoRequest { string text = 1; int32 count = 2; }\nmessage EchoReply { string text = 1; }\nservice Echo {\n  rpc Unary(EchoRequest) returns (EchoReply);\n  rpc ServerStream(EchoRequest) returns (stream EchoReply);\n  rpc ClientStream(stream EchoRequest) returns (EchoReply);\n  rpc Bidi(stream EchoRequest) returns (stream EchoReply);\n}\n";

/// A gRPC item calling `/echo.Echo/<method>` at `url` from `protos/echo.proto` (blank `proto`:
/// reflection), with one card per message, titled `message N`.
pub fn echo_item(
    name: &str,
    url: &str,
    method: &str,
    kind: &str,
    proto: &str,
    messages: &[&str],
) -> String {
    let proto = if proto.is_empty() {
        String::new()
    } else {
        format!("  protoFilePath: {proto}\n")
    };
    let mut text = format!(
        "info:\n  name: {name}\n  type: grpc\n  seq: 1\n\ngrpc:\n  url: \"{url}\"\n  method: /echo.Echo/{method}\n  methodType: {kind}\n{proto}  auth: inherit\n"
    );
    if !messages.is_empty() {
        text.push_str("  message:\n");
        for (i, m) in messages.iter().enumerate() {
            text.push_str(&format!(
                "    - title: message {}\n      message: '{m}'\n",
                i + 1
            ));
        }
    }
    text
}

/// Echo items at `url`: unary `hi`, `fail`, `sleep`, a blank message and an unknown method;
/// a server stream of three; a client stream and a bidi stream of two; `reflect.yml`.
pub fn echo_collection(url: &str) -> TempDir {
    let p = "protos/echo.proto";
    write_tree(&[
        ("opencollection.yml", ROOT),
        (p, ECHO_PROTO),
        (
            "unary.yml",
            &echo_item("Unary", url, "Unary", "unary", p, &["{\"text\":\"hi\"}"]),
        ),
        (
            "fail.yml",
            &echo_item("Fail", url, "Unary", "unary", p, &["{\"text\":\"fail\"}"]),
        ),
        (
            "sleep.yml",
            &echo_item("Sleep", url, "Unary", "unary", p, &["{\"text\":\"sleep\"}"]),
        ),
        (
            "blank.yml",
            &echo_item("Blank", url, "Unary", "unary", p, &[""]),
        ),
        (
            "nope.yml",
            &echo_item("Nope", url, "Nope", "unary", p, &["{}"]),
        ),
        (
            "stream.yml",
            &echo_item(
                "Stream",
                url,
                "ServerStream",
                "server-streaming",
                p,
                &["{\"text\":\"t\",\"count\":3}"],
            ),
        ),
        (
            "client.yml",
            &echo_item(
                "Client",
                url,
                "ClientStream",
                "client-streaming",
                p,
                &["{\"text\":\"a\"}", "{\"text\":\"b\"}"],
            ),
        ),
        (
            "bidi.yml",
            &echo_item(
                "Bidi",
                url,
                "Bidi",
                "bidi-streaming",
                p,
                &["{\"text\":\"one\"}", "{\"text\":\"two\"}"],
            ),
        ),
        (
            "reflect.yml",
            &echo_item("Reflect", url, "Unary", "unary", "", &["{\"text\":\"hi\"}"]),
        ),
    ])
}

/// Starts core's echo server (`echo.Echo`, plaintext) on the app's tokio runtime.
pub fn grpc_echo(cx: &mut gpui_kit::TestAppContext) -> crate::common::grpc_server::GrpcServer {
    let handle = cx.update(|cx| apinata_app::tokio_bridge::handle(cx));
    handle.block_on(crate::common::grpc_server::grpc_server())
}

/// The env row that turns the app's stdio MCP fixture on.
pub const STDIO_MODE: &str = "APINATA_APP_MCP_MODE";
/// The env row naming a file the fixture writes its process id to as it starts.
pub const STDIO_MARKER: &str = "APINATA_APP_MCP_MARKER";
/// The env row that keeps the fixture running for 30 s after its input ends, as a server that
/// ignores EOF would, so only a kill ends it early.
pub const STDIO_HOLD: &str = "APINATA_APP_MCP_HOLD";

/// A stdio MCP item named Local running this test binary as the fixture, which writes its pid
/// to `marker`, with `extra` env rows after the fixture's two.
pub fn stdio_item(marker: &std::path::Path, extra: &[(&str, &str)]) -> String {
    let q = |t: &str| serde_json::to_string(t).expect("quote");
    let exe = std::env::current_exe().expect("exe");
    let args = [
        "mcp_stdio_child::serve",
        "--exact",
        "--test-threads=1",
        "--quiet",
    ]
    .map(q)
    .join(", ");
    let mut text = format!(
        "info:\n  name: Local\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: stdio\n  command: {}\n  args: [{args}]\n  env:\n    - name: {STDIO_MODE}\n      value: serve\n    - name: {STDIO_MARKER}\n      value: {}\n",
        q(&exe.to_string_lossy()),
        q(&marker.to_string_lossy())
    );
    for (name, value) in extra {
        text.push_str(&format!("    - name: {name}\n      value: {}\n", q(value)));
    }
    text.push_str("\nsettings:\n  timeout: 10000\n  callTimeout: 2000\n");
    text
}

/// A collection holding only `local.yml`, the fixture item writing its pid to `marker`.
pub fn stdio_collection(marker: &std::path::Path, extra: &[(&str, &str)]) -> TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("local.yml", &stdio_item(marker, extra)),
    ])
}

/// The pid the fixture wrote to `marker`, once it has.
pub fn marker_pid(marker: &std::path::Path) -> Option<u32> {
    std::fs::read_to_string(marker).ok()?.trim().parse().ok()
}

/// Whether `pid` runs; a zombie has exited and counts as gone.
#[cfg(target_os = "linux")]
pub fn pid_alive(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rsplit_once(") ")
            .and_then(|(_, rest)| rest.chars().next())
            .is_some_and(|state| state != 'Z')
    })
}

/// Waits up to 10 s for `pid` to end.
#[cfg(target_os = "linux")]
pub fn pid_gone(pid: u32) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if !pid_alive(pid) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    false
}

/// Waits out a window open or an `app::start` in a test: the window opens on a later tick,
/// so this runs the app only until the task resolves, leaving later work pending as before.
pub trait Opened<T> {
    fn opened(self, cx: &gpui_kit::TestAppContext) -> gpui_kit::Result<T>;
}

impl<T: 'static> Opened<T> for gpui_kit::Task<gpui_kit::Result<T>> {
    fn opened(self, cx: &gpui_kit::TestAppContext) -> gpui_kit::Result<T> {
        cx.foreground_executor().block_test(self)
    }
}

/// Each hidden-character token of `input` as its byte range and label, after the app settles.
pub fn hidden_tokens(
    cx: &mut gpui_kit::TestAppContext,
    input: &gpui_kit::Entity<gpui_kit::component::input::InputState>,
) -> Vec<(std::ops::Range<usize>, String)> {
    cx.run_until_parked();
    cx.read(|app| {
        (input.read(app).tokens().iter())
            .map(|span| (span.range(), span.token().label().to_string()))
            .collect()
    })
}

/// The one token an override at byte 1 gets, as [`hidden_tokens`] reports it.
pub fn rlo_token() -> Vec<(std::ops::Range<usize>, String)> {
    vec![(1..4, "U+202E".to_owned())]
}

/// What the badge of a field holding one hidden character without a token is called.
pub const ONE_UNMARKED: &str = "+1 hidden: 1 hidden character not marked";

/// The id of the "+N hidden" badge of the field, or the field's edge, with id `of`.
pub fn unmarked_badge_id(of: impl Into<gpui_kit::ElementId>) -> gpui_kit::ElementId {
    let part = gpui_kit::SharedString::from("hidden-unmarked");
    gpui_kit::ElementId::from((of.into(), part))
}

/// The accessible name of the "+N hidden" badge of `of`, while one is drawn.
pub fn unmarked_badge(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    of: impl Into<gpui_kit::ElementId>,
) -> Option<String> {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    frame(cx, win);
    let id = unmarked_badge_id(of);
    cx.update_window(win, |_, w, _| {
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

/// The accessible name of every "+N hidden" badge drawn in the window, whatever its id.
pub fn unmarked_badges(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
) -> Vec<String> {
    use gpui_kit::AppContext as _;
    use gpui_kit::base::test_support::snapshots;
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        (snapshots(w).iter())
            .filter_map(|e| e.label().map(str::to_owned))
            .filter(|label| label.ends_with("not marked"))
            .collect()
    })
    .unwrap()
}

/// Where the element `id` sits in a fresh frame.
pub fn bounds_of(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) -> gpui_kit::Bounds<gpui_kit::Pixels> {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    frame(cx, win);
    let id = id.into();
    cx.update_window(win, |_, w, _| w.find(id).bounds())
        .unwrap()
}

// Replaces the text of the input drawn at `id` by typing, as a paste would. With no `id`
// the text goes to the input that has focus, for a field a click elsewhere would close.
fn retype(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: Option<&gpui_kit::ElementId>,
    text: &str,
) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    let id = id.cloned();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        if let Some(id) = id {
            w.click(id, cx);
        }
        w.press(&key("a"), cx);
        w.press("backspace", cx);
        w.input(text, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

// Whether a hidden-character token is drawn over byte 1 of some input in the window.
fn token_drawn(cx: &mut gpui_kit::TestAppContext, win: gpui_kit::AnyWindowHandle) -> bool {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        w.try_find(("hidden-token", 1usize)).is_some()
    })
    .unwrap()
}

/// Types into the input at `id` and checks what a watched one draws: a token for a direction
/// override, the "+1 hidden" badge named after `badge` for a character that takes no token,
/// neither for clean text, and the same bounds whatever it holds.
pub fn assert_marks_hidden_as(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
    badge: impl Into<gpui_kit::ElementId>,
) {
    marks_hidden(cx, win, id.into(), badge.into(), true);
}

/// [`assert_marks_hidden_as`] for the input that has focus, such as a rename field: `frame`
/// is an element around it whose bounds must hold, and nothing is clicked.
pub fn assert_focused_marks_hidden_as(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    frame: impl Into<gpui_kit::ElementId>,
    badge: impl Into<gpui_kit::ElementId>,
) {
    marks_hidden(cx, win, frame.into(), badge.into(), false);
}

fn marks_hidden(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: gpui_kit::ElementId,
    badge: gpui_kit::ElementId,
    click: bool,
) {
    let target = id.clone();
    let retype = |cx: &mut gpui_kit::TestAppContext, text: &str| {
        retype(cx, win, click.then_some(&target), text)
    };
    retype(cx, "ab");
    let plain = bounds_of(cx, win, id.clone());
    assert!(!token_drawn(cx, win), "{id:?}: clean text has a token");
    assert_eq!(unmarked_badge(cx, win, badge.clone()), None, "{id:?}");

    retype(cx, "a\u{202e}b");
    assert!(token_drawn(cx, win), "{id:?}: the override has no token");
    assert_eq!(unmarked_badge(cx, win, badge.clone()), None, "{id:?}");
    assert_eq!(bounds_of(cx, win, id.clone()), plain, "{id:?}: token");

    retype(cx, "a\u{1b}b");
    assert!(!token_drawn(cx, win), "{id:?}: the old token stayed");
    assert_eq!(
        unmarked_badge(cx, win, badge.clone()).as_deref(),
        Some(ONE_UNMARKED),
        "{id:?}"
    );
    assert_eq!(bounds_of(cx, win, id.clone()), plain, "{id:?}: badge");
    let drawn = bounds_of(cx, win, unmarked_badge_id(badge.clone()));
    assert!(
        plain.contains(&drawn.origin) && plain.contains(&drawn.bottom_right()),
        "{id:?}: badge {drawn:?} outside {plain:?}"
    );

    retype(cx, "ab");
    assert!(!token_drawn(cx, win), "{id:?}: clean again");
    assert_eq!(unmarked_badge(cx, win, badge), None, "{id:?}");
}

/// [`assert_marks_hidden_as`] for an input whose badge is named after its own id.
pub fn assert_marks_hidden(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) {
    let id = id.into();
    assert_marks_hidden_as(cx, win, id.clone(), id);
}

/// Types hidden characters into the masked input at `id` and checks that nothing describes
/// them: no token and no badge anywhere in the window, and the same bounds.
pub fn assert_masked_shows_no_marks(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) {
    let id = id.into();
    retype(cx, win, Some(&id), "ab");
    let plain = bounds_of(cx, win, id.clone());
    retype(cx, win, Some(&id), "a\u{202e}b\u{1b}");
    assert!(!token_drawn(cx, win), "{id:?}: a masked field drew a token");
    assert_eq!(unmarked_badges(cx, win), [] as [&str; 0], "{id:?}");
    assert_eq!(bounds_of(cx, win, id.clone()), plain, "{id:?}");
}

/// What the secret-field checks type: an override, which takes a token, and a control
/// character, which only the badge counts.
pub const SECRET_TEXT: &str = "a\u{202e}b\u{1b}";

// Presses the eye of the input at `id` and draws exactly one frame, with no settling pass
// between the press and the draw.
fn press_eye_one_frame(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: &gpui_kit::ElementId,
) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    let id = id.clone();
    cx.update_window(win, |_, w, cx| w.within(id).click("toggle-mask", cx))
        .unwrap();
    cx.update_window(win, |_, w, cx| w.render_frame(cx))
        .unwrap();
}

// Checks the frame already drawn, without drawing another: nothing in the window names,
// counts or carries the hidden characters or the value of the masked input at `id`.
fn assert_frame_describes_no_secret(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: &gpui_kit::ElementId,
    state: &gpui_kit::Entity<gpui_kit::component::input::InputState>,
    when: &str,
) {
    use gpui_kit::AppContext as _;
    use gpui_kit::base::test_support::{snapshots, texts};
    use gpui_kit::test::TestWindowExt as _;
    // A name or a count of a hidden character, or any piece of text that holds one raw.
    let telling = |s: &str| {
        s.contains("U+")
            || s.contains("hidden")
            || s.contains("not marked")
            || s.contains(['\u{202e}', '\u{1b}'])
    };
    let (token, value, told, drawn) = cx
        .update_window(win, |_, w, _| {
            let all = snapshots(w);
            let token = (all.iter()).any(|e| {
                (e.path().last()).is_some_and(|last| format!("{last:?}").contains("hidden-token"))
            });
            let told: Vec<String> = (all.iter())
                .flat_map(|e| [e.label(), e.value(), e.description()])
                .flatten()
                .filter(|s| telling(s))
                .map(str::to_owned)
                .collect();
            let drawn: Vec<String> = (texts(w).iter())
                .map(|t| t.text().to_owned())
                .filter(|s| telling(s))
                .collect();
            let value = w.find(id.clone()).value().map(str::to_owned);
            (token, value, told, drawn)
        })
        .unwrap();
    assert!(!token, "{id:?} {when}: a token element is drawn");
    assert_eq!(value, None, "{id:?} {when}: an accessible value");
    assert_eq!(told, [] as [&str; 0], "{id:?} {when}: accessible text");
    assert_eq!(drawn, [] as [&str; 0], "{id:?} {when}: drawn text");
    let unmarked = cx.read(|cx| apinata_app::hidden_tokens::unmarked(state, cx));
    assert_eq!(unmarked, 0, "{id:?} {when}: a count");
    assert!(
        state.read_with(cx, |input, _| input.presentation().is_masked()),
        "{id:?} {when}: not masked"
    );
}

// Where the eye of the input at `id` sits in the frame already drawn.
fn eye_bounds(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: &gpui_kit::ElementId,
) -> gpui_kit::Bounds<gpui_kit::Pixels> {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    let id = id.clone();
    cx.update_window(win, |_, w, _| w.within(id).find("toggle-mask").bounds())
        .unwrap()
}

/// Checks the secret input at `id`, which starts masked: typed while masked it asks for no
/// tokens, holds none and nothing describes it; shown by its eye it draws the token and the
/// badge of a plain field; masked again, the very next frame describes nothing. Its bounds
/// and its eye's hold throughout, so two presses at one point show it and hide it again.
pub fn assert_secret_marks_only_while_shown(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) {
    use gpui_kit::AppContext as _;
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::test::TestWindowExt as _;
    let id = id.into();
    retype(cx, win, Some(&id), "ab");
    let state = cx
        .update_window(win, |_, w, cx| w.focused_input(cx))
        .unwrap()
        .and_then(|input| input.as_input().cloned())
        .unwrap_or_else(|| panic!("{id:?}: no focused input"));
    let plain = bounds_of(cx, win, id.clone());

    // Typed while masked and never shown: no request for tokens, none held, nothing told.
    let calls = apinata_app::hidden_tokens::set_tokens_calls();
    retype(cx, win, Some(&id), SECRET_TEXT);
    assert_eq!(
        apinata_app::hidden_tokens::set_tokens_calls(),
        calls,
        "{id:?}: typing while masked asked the input for tokens"
    );
    assert_eq!(hidden_tokens(cx, &state), [], "{id:?}: never shown");
    assert_eq!(bounds_of(cx, win, id.clone()), plain, "{id:?}: masked");
    assert_frame_describes_no_secret(cx, win, &id, &state, "never shown");

    // Two presses at the point the eye is at while masked: shown with its badge, then hidden.
    let eye = eye_bounds(cx, win, &id);
    let at = eye.center() - plain.origin;
    let press_there = |cx: &mut gpui_kit::TestAppContext| {
        let id = id.clone();
        cx.update_window(win, |_, w, cx| w.click_at(id, at, cx))
            .unwrap();
        cx.update_window(win, |_, w, cx| w.render_frame(cx))
            .unwrap();
    };
    press_there(cx);
    assert!(
        !state.read_with(cx, |input, _| input.presentation().is_masked()),
        "{id:?}: the press on the eye did not show it"
    );
    assert_eq!(
        unmarked_badge(cx, win, id.clone()).as_deref(),
        Some(ONE_UNMARKED),
        "{id:?}: shown by a press"
    );
    press_there(cx);
    assert_frame_describes_no_secret(cx, win, &id, &state, "a second press at the same point");

    // Shown: the frame after the press has the token, the badge and the value.
    press_eye_one_frame(cx, win, &id);
    assert_eq!(
        eye_bounds(cx, win, &id),
        eye,
        "{id:?}: the eye moved for the badge"
    );
    let (token, badge, value, at) = cx
        .update_window(win, |_, w, _| {
            let badge = w.try_find(unmarked_badge_id(id.clone()));
            (
                w.try_find(("hidden-token", 1usize)).is_some(),
                badge.as_ref().and_then(|e| e.label().map(str::to_owned)),
                w.find(id.clone()).value().map(str::to_owned),
                (w.find(id.clone()).bounds(), badge.map(|e| e.bounds())),
            )
        })
        .unwrap();
    assert!(token, "{id:?}: shown, the override has no token");
    assert_eq!(badge.as_deref(), Some(ONE_UNMARKED), "{id:?}: shown");
    assert_eq!(value.as_deref(), Some(SECRET_TEXT), "{id:?}: shown");
    assert_eq!(hidden_tokens(cx, &state), rlo_token(), "{id:?}: shown");
    assert_eq!(at.0, plain, "{id:?}: shown with a token and a badge");
    let drawn = at.1.expect("the badge");
    assert!(
        plain.contains(&drawn.origin) && plain.contains(&drawn.bottom_right()),
        "{id:?}: badge {drawn:?} outside {plain:?}"
    );

    // Masked again: the one frame after the press already describes nothing.
    press_eye_one_frame(cx, win, &id);
    assert_frame_describes_no_secret(cx, win, &id, &state, "masked again");
    assert_eq!(
        bounds_of(cx, win, id.clone()),
        plain,
        "{id:?}: masked again"
    );
    let calls = apinata_app::hidden_tokens::set_tokens_calls();
    retype(cx, win, Some(&id), "a\u{202e}b\u{1b}c");
    assert_eq!(
        apinata_app::hidden_tokens::set_tokens_calls(),
        calls,
        "{id:?}: typing while masked again asked the input for tokens"
    );
    frame(cx, win);
    assert_frame_describes_no_secret(cx, win, &id, &state, "typed masked again");

    // Shown and clean, the field is the size it always was and carries no mark.
    press_eye_one_frame(cx, win, &id);
    assert!(token_drawn(cx, win), "{id:?}: shown again, no token");
    retype(cx, win, Some(&id), "ab");
    assert!(!token_drawn(cx, win), "{id:?}: clean text has a token");
    assert_eq!(unmarked_badge(cx, win, id.clone()), None, "{id:?}: clean");
    assert_eq!(bounds_of(cx, win, id.clone()), plain, "{id:?}: shown clean");
    assert_eq!(
        eye_bounds(cx, win, &id),
        eye,
        "{id:?}: the eye moved, shown clean"
    );
}

/// [`assert_marks_hidden_as`] for an input drawn with an invalid cue, whose badge is named
/// after that cue's ring, `<id>-danger-ring`.
pub fn assert_marks_hidden_ringed(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: &'static str,
) {
    let ring = gpui_kit::SharedString::from(format!("{id}-danger-ring"));
    assert_marks_hidden_as(cx, win, id, ring);
}

/// Wheels the section body, where there is one, until the element `id` lies above its
/// bottom edge.
pub fn reveal_in_section(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    id: impl Into<gpui_kit::ElementId>,
) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    let id = id.into();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let Some(body) = w.try_find("section-body").map(|body| body.bounds()) else {
            return;
        };
        let below = w.find(id).bounds().bottom() - body.bottom();
        if below > gpui_kit::px(0.) {
            let up = gpui_kit::point(gpui_kit::px(0.), -below - gpui_kit::px(8.));
            w.scroll("section-body", gpui_kit::ScrollDelta::Pixels(up), cx);
        }
    })
    .unwrap();
    frame(cx, win);
}

/// A data file's lock, held as another program in the middle of a write holds it. It lets go
/// after a time limit, so a write that waits for ever fails its test instead of hanging it.
pub struct HeldLock {
    letting_go: std::sync::mpsc::Sender<()>,
    holder: std::thread::JoinHandle<()>,
}

impl HeldLock {
    /// Frees the lock and returns once it is free.
    pub fn release(self) {
        drop(self.letting_go);
        self.holder.join().unwrap();
    }
}

/// Holds the lock of the data file at `data` until released, or for 20 s at most.
pub fn hold_lock(data: &std::path::Path) -> HeldLock {
    let mut name = data.file_name().unwrap().to_os_string();
    name.push(".lock");
    let lock = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(data.with_file_name(name))
        .unwrap();
    lock.try_lock().unwrap();
    let (letting_go, told) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        // Dropping the sender ends the wait at once.
        let _ = told.recv_timeout(std::time::Duration::from_secs(20));
        lock.unlock().unwrap();
    });
    HeldLock { letting_go, holder }
}

/// What a write to `data` says while another program holds its lock.
pub fn busy_text(data: &std::path::Path) -> String {
    format!(
        "{}: another program is changing this file; try again",
        data.display()
    )
}

/// The stock test text system with its own list of installed families and glyph width.
pub struct StubText {
    /// The families it lists; the stock one lists none.
    pub families: &'static [&'static str],
    /// How wide a glyph is per step of its id, in thousandths of an em.
    pub glyph_advance: f32,
}

impl Default for StubText {
    fn default() -> Self {
        StubText {
            families: &[],
            glyph_advance: 600.0,
        }
    }
}

impl gpui_kit::PlatformTextSystem for StubText {
    fn add_fonts(&self, f: Vec<std::borrow::Cow<'static, [u8]>>) -> gpui_kit::Result<()> {
        gpui_kit::NoopTextSystem.add_fonts(f)
    }
    fn all_font_names(&self) -> Vec<String> {
        self.families.iter().map(|f| f.to_string()).collect()
    }
    fn font_id(&self, d: &gpui_kit::Font) -> gpui_kit::Result<gpui_kit::FontId> {
        gpui_kit::NoopTextSystem.font_id(d)
    }
    fn font_metrics(&self, id: gpui_kit::FontId) -> gpui_kit::FontMetrics {
        gpui_kit::NoopTextSystem.font_metrics(id)
    }
    fn typographic_bounds(
        &self,
        id: gpui_kit::FontId,
        g: gpui_kit::GlyphId,
    ) -> gpui_kit::Result<gpui_kit::Bounds<f32>> {
        gpui_kit::NoopTextSystem.typographic_bounds(id, g)
    }
    fn advance(
        &self,
        _id: gpui_kit::FontId,
        g: gpui_kit::GlyphId,
    ) -> gpui_kit::Result<gpui_kit::Size<f32>> {
        Ok(gpui_kit::size(self.glyph_advance * g.0 as f32, 0.0))
    }
    fn glyph_for_char(&self, id: gpui_kit::FontId, ch: char) -> Option<gpui_kit::GlyphId> {
        gpui_kit::NoopTextSystem.glyph_for_char(id, ch)
    }
    fn glyph_raster_bounds(
        &self,
        p: &gpui_kit::RenderGlyphParams,
    ) -> gpui_kit::Result<gpui_kit::Bounds<gpui_kit::DevicePixels>> {
        gpui_kit::NoopTextSystem.glyph_raster_bounds(p)
    }
    fn rasterize_glyph(
        &self,
        p: &gpui_kit::RenderGlyphParams,
        b: gpui_kit::Bounds<gpui_kit::DevicePixels>,
    ) -> gpui_kit::Result<(gpui_kit::Size<gpui_kit::DevicePixels>, Vec<u8>)> {
        gpui_kit::NoopTextSystem.rasterize_glyph(p, b)
    }
    fn layout_line(
        &self,
        t: &str,
        s: gpui_kit::Pixels,
        r: &[gpui_kit::FontRun],
    ) -> gpui_kit::LineLayout {
        gpui_kit::NoopTextSystem.layout_line(t, s, r)
    }
    fn recommended_rendering_mode(
        &self,
        id: gpui_kit::FontId,
        s: gpui_kit::Pixels,
    ) -> gpui_kit::TextRenderingMode {
        gpui_kit::NoopTextSystem.recommended_rendering_mode(id, s)
    }
}

fn held_move(position: gpui_kit::Point<gpui_kit::Pixels>) -> gpui_kit::PlatformInput {
    use gpui_kit::InputEvent as _;
    gpui_kit::MouseMoveEvent {
        position,
        pressed_button: Some(gpui_kit::MouseButton::Left),
        modifiers: Default::default(),
    }
    .to_platform_input()
}

/// Presses on the middle of `from` and drags to `to` in steps, leaving the button down.
pub fn hold_drag(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    from: impl Into<gpui_kit::ElementId>,
    to: gpui_kit::Point<gpui_kit::Pixels>,
) {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, InputEvent as _, MouseButton, MouseDownEvent, point};
    let from = from.into();
    cx.update_window(win, |_, w, cx| {
        w.render_frame(cx);
        let start = w.find(from).bounds().center();
        let hover = gpui_kit::MouseMoveEvent {
            position: start,
            pressed_button: None,
            modifiers: Default::default(),
        };
        w.dispatch_event(hover.to_platform_input(), cx);
        let down = MouseDownEvent {
            button: MouseButton::Left,
            position: start,
            modifiers: Default::default(),
            click_count: 1,
            first_mouse: false,
        };
        w.dispatch_event(down.to_platform_input(), cx);
        for step in 1..=8 {
            let f = step as f32 / 8.;
            let at = point(
                start.x + (to.x - start.x) * f,
                start.y + (to.y - start.y) * f,
            );
            w.dispatch_event(held_move(at), cx);
            w.render_frame(cx);
        }
    })
    .unwrap();
    cx.run_until_parked();
}

/// Moves a drag begun by `hold_drag` on to `to`.
pub fn move_held(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    to: gpui_kit::Point<gpui_kit::Pixels>,
) {
    use gpui_kit::AppContext as _;
    use gpui_kit::test::TestWindowExt as _;
    cx.update_window(win, |_, w, cx| {
        w.dispatch_event(held_move(to), cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
}

/// Releases a drag begun by `hold_drag` at `at`, forcing no frame.
pub fn release_held(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    at: gpui_kit::Point<gpui_kit::Pixels>,
) {
    use gpui_kit::{AppContext as _, InputEvent as _};
    let up = gpui_kit::MouseUpEvent {
        button: gpui_kit::MouseButton::Left,
        position: at,
        modifiers: Default::default(),
        click_count: 1,
    };
    cx.update_window(win, |_, w, cx| w.dispatch_event(up.to_platform_input(), cx))
        .unwrap();
    cx.run_until_parked();
}

/// Hides the sidebar under a drag held at `at`, releases it there and shows the sidebar again,
/// so no row or space of it hears the drag end. Then drags a folder from outside the app to `at`.
pub fn file_drag_after_a_hidden_release(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    at: gpui_kit::Point<gpui_kit::Pixels>,
) {
    use gpui_kit::{AppContext as _, ExternalPaths, FileDropEvent, InputEvent as _};
    let toggle = |cx: &mut gpui_kit::TestAppContext| {
        cx.update_window(win, |_, w, cx| {
            w.dispatch_action(Box::new(apinata_app::keymap::ToggleSidebar), cx)
        })
        .unwrap();
        frame(cx, win);
    };
    toggle(cx);
    assert!(!present(cx, win, "sidebar-view"), "the sidebar is hidden");
    release_held(cx, win, at);
    toggle(cx);
    assert!(present(cx, win, "sidebar-view"), "the sidebar is back");
    let paths = ExternalPaths([std::env::temp_dir()].into_iter().collect());
    cx.update_window(win, |_, w, cx| {
        let entered = FileDropEvent::Entered {
            position: at,
            paths,
        };
        w.dispatch_event(entered.to_platform_input(), cx);
        assert!(cx.has_active_drag());
    })
    .unwrap();
}

/// The rows `text` is drawn on at font size `size` when it wraps at `width`, in the window's font.
pub fn wrapped_rows(
    w: &gpui_kit::Window,
    text: &str,
    size: gpui_kit::Pixels,
    width: gpui_kit::Pixels,
) -> Vec<String> {
    let run = w.text_style().to_run(text.len());
    let lines = (w.text_system())
        .shape_text(text.to_owned().into(), size, &[run], Some(width), None)
        .unwrap();
    let mut rows = Vec::new();
    for line in &lines {
        let mut from = 0;
        for at in line.wrap_boundaries() {
            let glyph = &line.unwrapped_layout.runs[at.run_ix].glyphs[at.glyph_ix];
            rows.push(line.text[from..glyph.index].to_owned());
            from = glyph.index;
        }
        rows.push(line.text[from..].to_owned());
    }
    rows
}

/// The texts the last frame drew inside every element of `ids`, in paint order.
pub fn drawn_in(w: &gpui_kit::Window, ids: &[gpui_kit::ElementId]) -> Vec<String> {
    (gpui_kit::base::test_support::texts(w).iter())
        .filter(|t| ids.iter().all(|id| t.path().contains(id)))
        .map(|t| t.text().to_owned())
        .collect()
}

/// Types `text` in `input`, which must be drawn, then empties it again and leaves focus there.
pub fn type_then_empty(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    input: &gpui_kit::Entity<gpui_kit::component::input::InputState>,
    text: &str,
) {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, Focusable as _};
    cx.update_window(win, |_, w, cx| {
        w.activate_window();
        input.read(cx).focus_handle(cx).focus(w, cx);
    })
    .unwrap();
    frame(cx, win);
    let value = |cx: &mut gpui_kit::TestAppContext| input.read_with(cx, |i, _| i.value());
    cx.update_window(win, |_, w, cx| {
        w.press(&key("a"), cx);
        w.press("backspace", cx);
        w.input(text, cx);
    })
    .unwrap();
    assert_eq!(value(cx), text, "typed");
    cx.update_window(win, |_, w, cx| {
        w.press(&key("a"), cx);
        w.press("backspace", cx);
    })
    .unwrap();
    frame(cx, win);
    assert_eq!(value(cx), "", "emptied");
}

/// The texts `input` shows after each of several undos by the kit's own action.
pub fn texts_undone_to(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    input: &gpui_kit::Entity<gpui_kit::component::input::InputState>,
) -> std::collections::BTreeSet<String> {
    use gpui_kit::{AppContext as _, Focusable as _};
    let undo = |cx: &mut gpui_kit::TestAppContext| {
        cx.update_window(win, |_, w, cx| {
            let focus = input.read(cx).focus_handle(cx);
            focus.focus(w, cx);
            focus.dispatch_action(&gpui_kit::component::input::Undo, w, cx);
        })
        .unwrap();
        frame(cx, win);
        input.read_with(cx, |i, _| i.value().to_string())
    };
    (0..8).map(|_| undo(cx)).collect()
}

/// Checks that no undo changes the `text` that `input` shows.
pub fn assert_undo_keeps(
    cx: &mut gpui_kit::TestAppContext,
    win: gpui_kit::AnyWindowHandle,
    input: &gpui_kit::Entity<gpui_kit::component::input::InputState>,
    text: &str,
    what: &str,
) {
    let seen = texts_undone_to(cx, win, input);
    assert_eq!(seen, [text.to_owned()].into(), "{what}");
}
