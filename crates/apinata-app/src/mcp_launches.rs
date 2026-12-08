//! The stdio MCP sessions the app started, so quitting can end every child still running.

use std::sync::{Arc, Weak};

use apinata_core::McpSession;
use gpui_kit::{App, Global};

/// Weak handles to every stdio session started this run; a dropped one is skipped.
#[derive(Default)]
struct LiveLaunches(Vec<Weak<McpSession>>);

impl Global for LiveLaunches {}

/// Records a started stdio session, pruning entries whose session is gone.
pub fn track(session: &Arc<McpSession>, cx: &mut App) {
    let live = cx.default_global::<LiveLaunches>();
    live.0.retain(|s| s.strong_count() > 0);
    live.0.push(Arc::downgrade(session));
}

/// Kills every tracked session still alive; returns how many it reached.
pub fn kill_all(cx: &mut App) -> usize {
    let Some(live) = cx.try_global::<LiveLaunches>() else {
        return 0;
    };
    let sessions: Vec<_> = live.0.iter().filter_map(Weak::upgrade).collect();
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
