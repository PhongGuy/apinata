//! Convert to GraphQL and Convert to HTTP: the collection actor rewrites a saved request as the
//! other kind, and a toast reports it with an Undo that puts the file back as it was.

use crate::ui::PushToast as _;
use std::path::{Path, PathBuf};

use apinata_core::{ConversionPreview, ItemPath, KindConversion, RequestKind};
use gpui_kit::{App, Entity, Window};

use crate::command::Command;
use crate::confirm::{Ask, Choice};
use crate::notice_log::{NoticeAction, Rearm};
use crate::workspace::Workspace;

/// The id type of a conversion's toast, so a later conversion replaces it.
pub struct ConvertToast;

/// Converts `item` of `root` to `to` and toasts what happened. A conversion that would drop
/// the body or saved examples asks first, naming them; unsaved edits refuse it with a toast.
pub fn convert(
    workspace: &Entity<Workspace>,
    root: &Path,
    item: ItemPath,
    to: RequestKind,
    window: &mut Window,
    cx: &mut App,
) {
    let (reply, answer) = async_channel::bounded(1);
    let command = Command::ConvertPreview {
        item: item.clone(),
        kind: to,
        reply,
    };
    let root = root.to_path_buf();
    if workspace
        .update(cx, |w, cx| w.send(&root, command, cx))
        .is_none()
    {
        return;
    }
    let workspace = workspace.clone();
    window
        .spawn(cx, async move |cx| {
            let preview = match answer.recv().await {
                Ok(Ok(preview)) => preview,
                Ok(Err(message)) => {
                    cx.update(|window, cx| window.push_toast(crate::ui::error_toast(message), cx))
                        .ok();
                    return;
                }
                Err(_) => return,
            };
            if !preview.dropped().is_empty() {
                let Ok(answer) =
                    cx.update(|window, cx| crate::confirm::ask(loss_ask(to, &preview), window, cx))
                else {
                    return;
                };
                if answer.recv().await != Ok(1) {
                    return;
                }
            }
            cx.update(|window, cx| run(&workspace, root, item, to, preview, window, cx))
                .ok();
        })
        .detach();
}

// The prompt before a lossy conversion: what goes, and anything else worth knowing.
fn loss_ask(to: RequestKind, preview: &ConversionPreview) -> Ask {
    let detail = preview
        .dropped()
        .iter()
        .chain(preview.notes())
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    Ask {
        title: format!("Convert to {}?", to.label()).into(),
        detail: Some(detail.into()),
        choices: vec![
            Choice {
                id: "confirm-cancel",
                label: "Cancel".into(),
                danger: false,
            },
            Choice {
                id: "confirm-convert",
                label: "Convert".into(),
                danger: true,
            },
        ],
        default: 1,
        cancel: 0,
    }
}

// Sends the conversion with the previewed drops and toasts its result; a file that changed
// since the preview refuses with an error toast.
fn run(
    workspace: &Entity<Workspace>,
    root: PathBuf,
    item: ItemPath,
    to: RequestKind,
    expected: ConversionPreview,
    window: &mut Window,
    cx: &mut App,
) {
    let (reply, answer) = async_channel::bounded(1);
    let command = Command::ConvertKind {
        item: item.clone(),
        kind: to,
        expected,
        reply,
    };
    // Taken before the conversion is sent, so its Undo never reaches a reopened instance.
    let generation = workspace.read(cx).generation(&root);
    if workspace
        .update(cx, |w, cx| w.send(&root, command, cx))
        .is_none()
    {
        return;
    }
    let workspace = workspace.clone();
    window
        .spawn(cx, async move |cx| {
            let Ok(result) = answer.recv().await else {
                return;
            };
            cx.update(|window, cx| {
                let toast = match result {
                    Ok(done) => converted(&workspace, root, generation, item, done, cx),
                    Err(message) => crate::ui::error_toast(message),
                };
                window.push_toast(toast, cx);
            })
            .ok();
        })
        .detach();
}

/// The kind a request of `kind` converts to; a WebSocket request converts to nothing.
pub fn other_kind(kind: RequestKind) -> Option<RequestKind> {
    match kind {
        RequestKind::Http => Some(RequestKind::Graphql),
        RequestKind::Graphql => Some(RequestKind::Http),
        _ => None,
    }
}

// Names the new kind, anything the conversion dropped and anything else it notes; its Undo sends the conversion back.
fn converted(
    workspace: &Entity<Workspace>,
    root: PathBuf,
    generation: Option<u64>,
    item: ItemPath,
    done: KindConversion,
    cx: &App,
) -> crate::ui::Notice {
    let message = std::iter::once(format!("Converted to {}.", done.kind().label()))
        .chain(done.dropped().iter().cloned())
        .chain(done.notes().iter().cloned())
        .collect::<Vec<_>>()
        .join(" ");
    let (weak, at) = (workspace.downgrade(), root.clone());
    let undo = NoticeAction::new("undo-convert", "Undo", move |window, cx, rearm| {
        if let Some(workspace) = weak.upgrade() {
            undo(
                &workspace,
                &at,
                item.clone(),
                done.clone(),
                rearm,
                window,
                cx,
            );
        }
    });
    crate::ui::info_toast(message)
        .id::<ConvertToast>()
        .action(undo.for_collection(workspace, &root, generation, cx))
        // An action turns the timer off; the Undo is only offered for a few seconds.
        .autohide(true)
}

// Puts the file back; a refusal toasts why and leaves the Undo ready, since a file that is
// changed back or a lock that is let go makes it work.
fn undo(
    workspace: &Entity<Workspace>,
    root: &Path,
    item: ItemPath,
    conversion: KindConversion,
    rearm: Rearm,
    window: &mut Window,
    cx: &mut App,
) {
    let (reply, answer) = async_channel::bounded(1);
    let command = Command::UndoConvert {
        item,
        conversion,
        reply,
    };
    if workspace
        .update(cx, |w, cx| w.send(root, command, cx))
        .is_none()
    {
        return rearm.again(cx);
    }
    window
        .spawn(cx, async move |cx| {
            if let Ok(Err(message)) = answer.recv().await {
                cx.update(|window, cx| {
                    rearm.again(cx);
                    window.push_toast(crate::ui::error_toast(message), cx)
                })
                .ok();
            }
        })
        .detach();
}
