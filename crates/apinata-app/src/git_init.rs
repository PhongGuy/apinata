//! Making a collection outside any repository a new git repository, shared by the collection
//! row's menu and the palette command.

use std::path::PathBuf;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::{App, Entity, Window};

use crate::ui;
use crate::workspace::{GitWrite, GitWriteDone, Workspace};

/// Run `git init` for the open collection at `root` in the background, then say how it went in
/// a toast. The workspace's own refresh brings in the new repository's status.
pub fn init_repository(
    workspace: &Entity<Workspace>,
    root: PathBuf,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(task) = workspace.update(cx, |w, cx| w.run_git_write(&root, GitWrite::Init, cx))
    else {
        return;
    };
    window
        .spawn(cx, async move |cx| {
            let done = task.await;
            cx.update(|window, cx| match done {
                GitWriteDone::Failed(text) => {
                    window.push_notification(Notification::error(not_created_text(&text)), cx)
                }
                _ => window.push_notification(ui::info_toast("Initialised a git repository"), cx),
            })
            .ok();
        })
        .detach();
}

/// The toast for an init that made no repository, `reason` being a capitalized sentence.
pub fn not_created_text(reason: &str) -> String {
    format!("No git repository was created. {reason}")
}
