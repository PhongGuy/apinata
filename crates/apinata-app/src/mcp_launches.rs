//! The stdio MCP sessions the app started, so quitting can end every child still running.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use apinata_core::McpSession;
use gpui_kit::{App, Global};

/// Weak handles to every stdio session started this run, each with its collection; a dropped
/// one is skipped.
#[derive(Default)]
struct LiveLaunches(Vec<(PathBuf, Weak<McpSession>)>);

impl Global for LiveLaunches {}

/// Records a stdio session started for the collection at `root`, pruning entries whose
/// session is gone.
pub fn track(session: &Arc<McpSession>, root: &Path, cx: &mut App) {
    track_weak(Arc::downgrade(session), root, cx);
}

/// As `track`, holding only `session`'s weak handle, so the run's drop still kills the child.
pub fn track_weak(session: Weak<McpSession>, root: &Path, cx: &mut App) {
    let live = cx.default_global::<LiveLaunches>();
    live.0.retain(|(_, s)| s.strong_count() > 0);
    live.0.push((root.to_path_buf(), session));
}

/// How many tracked sessions of the collection at `root` are still open.
pub fn open_under(root: &Path, cx: &App) -> usize {
    let Some(live) = cx.try_global::<LiveLaunches>() else {
        return 0;
    };
    live.0
        .iter()
        .filter(|(r, _)| crate::mcp_model::same_root(r, root))
        .filter_map(|(_, s)| s.upgrade())
        .filter(|s| !s.is_closed())
        .count()
}

/// Kills every tracked session still alive; returns how many it reached.
pub fn kill_all(cx: &mut App) -> usize {
    let Some(live) = cx.try_global::<LiveLaunches>() else {
        return 0;
    };
    let sessions: Vec<_> = live.0.iter().filter_map(|(_, s)| s.upgrade()).collect();
    cx.set_global(LiveLaunches::default());
    sessions
        .iter()
        .filter(|session| {
            let was_open = !session.is_closed();
            session.kill();
            was_open
        })
        .count()
}
