//! The script approval prompt: a modal listing the script texts an agent asked to run, each
//! as it is on disk now with secrets masked, for the human to approve or leave unapproved.

use crate::ui::PushToast as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme, WindowExt, v_flex};
use gpui_kit::{
    App, Entity, FocusHandle, InteractiveElement, ParentElement, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt, WeakEntity, Window, div,
};

use apinata_core::{ScriptTextKind, is_hidden_char, is_variation_selector};

use crate::approval_prompt::untrusted_text;
use crate::approvals::{Approvals, ScriptPrompt};
use crate::script_grant_dialog::{GrantScript, GrantView, listed, reveal_block, script_list};
use crate::shell::Shell;
use crate::ui::dialog_footer;
use gpui_kit::prelude::FluentBuilder as _;
use std::cell::Cell;
use std::rc::Rc;

/// `text` split into lines and uncut: a tab becomes four spaces, a line's trailing carriage
/// return is dropped, and each hidden character or variation selector becomes U+FFFD.
pub fn untrusted_lines(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            let mut shown = String::with_capacity(line.len());
            // Script text is what runs, so selectors are marked rather than dropped: a run of
            // them can carry a payload that would otherwise read as an empty string.
            for c in line.chars() {
                match c {
                    '\t' => shown.push_str("    "),
                    c if is_hidden_char(c) || is_variation_selector(c) => shown.push('\u{fffd}'),
                    c => shown.push(c),
                }
            }
            shown
        })
        .collect()
}

/// Where a text comes from, in words.
pub(crate) fn kind_label(kind: &ScriptTextKind) -> String {
    match kind {
        ScriptTextKind::Script { phase, level } => {
            format!("{} script, {}", phase.as_str(), untrusted_text(level))
        }
        ScriptTextKind::Variable { name } => {
            format!("post-response variable {}", untrusted_text(name))
        }
        ScriptTextKind::AssertionLeft => "assertion".to_owned(),
        ScriptTextKind::AssertionRight => "assertion value".to_owned(),
        _ => "script".to_owned(),
    }
}

/// Opens the modal for `prompt` over `window`, naming its collection `name`. Only a click on
/// "Approve scripts" records anything, offered once no listed text is masked or cut or the
/// person showed them whole; Enter, Escape, "Don't approve" and every other way out dismiss
/// the request.
pub fn open(
    shell: WeakEntity<Shell>,
    approvals: Entity<Approvals>,
    prompt: ScriptPrompt,
    name: SharedString,
    window: &mut Window,
    cx: &mut App,
) {
    let collection: SharedString = untrusted_text(&name).into();
    let path = prompt.collection.clone();
    let request: SharedString = match prompt.request.as_str() {
        "" => "the whole collection".into(),
        request => untrusted_text(request).into(),
    };
    let scripts = prompt
        .texts
        .iter()
        .map(|(item, text)| {
            let head = format!("{} ({})", item, kind_label(&text.kind));
            if text.masked {
                GrantScript::masked(&head, &text.shown, &text.text)
            } else {
                GrantScript::new(&head, &text.text)
            }
        })
        .collect();
    // As in the grant dialog, Approve stays off the footer until the person reveals what a
    // mask or a cut hides, since approving covers the whole raw text.
    let view = GrantView {
        scripts,
        modules: Vec::new(),
    };
    let note = view.reveal_note_for(false);
    let revealed = Rc::new(Cell::new(note.is_none()));
    let scripts = listed(view.scripts);
    let scroll = ScrollHandle::new();
    // The builder runs every frame, so each handler clones what it captures.
    crate::ui::open_dialog(window, cx, move |dialog, window, cx| {
        // The list scrolls in what the titled body leaves after four lines of header, the
        // reveal note and button while they show, the footer's buttons, its top padding and
        // its ring room.
        let header = if revealed.get() { 10. } else { 14. };
        let room = crate::dialog_frame::titled_body_room(window)
            - window.rem_size() * header
            - crate::style::resolve(crate::style::DIALOG_FOOTER_GAP, window)
            - crate::style::FOCUS_RING_ROOM;
        let dialog = crate::dialog_frame::place(dialog, window);
        // The text list takes focus so Enter and Escape reach the dialog; the answer buttons
        // are no tab stops and ignore keys, and the reveal button only reveals.
        let focus = window.use_keyed_state("script-approval-focus", cx, |_, cx| {
            cx.focus_handle().tab_stop(true)
        });
        let focus: FocusHandle = focus.read(cx).clone();
        let on_key =
            |shell: &WeakEntity<Shell>, approvals: &Entity<Approvals>, prompt: &ScriptPrompt| {
                let (shell, approvals, prompt) = (shell.clone(), approvals.clone(), prompt.clone());
                move |_: &_, _: &mut Window, cx: &mut App| {
                    answer(&shell, &approvals, &prompt, false, cx);
                    true
                }
            };
        let button = |id: &'static str, label: &'static str, approve: bool| {
            let (shell, approvals, prompt) = (shell.clone(), approvals.clone(), prompt.clone());
            Button::new(id)
                .label(label)
                .tab_stop(false)
                .on_click(move |event, window, cx| {
                    // The next prompt opens in the same place, so the second half of a
                    // double click must not answer it; a key never answers either.
                    if event.click_count() > 1 || event.is_keyboard() {
                        return;
                    }
                    let note = answer(&shell, &approvals, &prompt, approve, cx);
                    window.close_dialog(cx);
                    if let Some(note) = note {
                        window.push_toast(note, cx);
                    }
                })
        };
        let shown = revealed.get();
        let list = script_list(&scripts, shown, cx);
        dialog
            .title("Run these scripts?")
            .close_button(false)
            .overlay_closable(false)
            .on_ok(on_key(&shell, &approvals, &prompt))
            .on_cancel(on_key(&shell, &approvals, &prompt))
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .id("script-approval-collection")
                            .test_support()
                            .child(format!("Collection: {collection}")),
                    )
                    .child(crate::approval_prompt::collection_path_line(
                        "script-approval-collection-path",
                        &path,
                        window,
                        cx,
                    ))
                    .child(
                        div()
                            .id("script-approval-request")
                            .test_support()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("Requested by the agent for {request}")),
                    )
                    .child(
                        div()
                            .id("script-approval-untrusted-note")
                            .test_support()
                            .text_color(cx.theme().muted_foreground)
                            .child("Untrusted text from the collection files; read it before approving."),
                    )
                    .when_some(note.filter(|_| !shown), |el, note| {
                        el.child(reveal_block(note, &revealed, cx))
                    })
                    .child(
                        div()
                            .relative()
                            .child(
                                div()
                                    .id("script-approval-text")
                                    .test_support()
                                    .track_focus(&focus)
                                    .max_h(room.max(window.rem_size() * 5.))
                                    .overflow_y_scroll()
                                    .track_scroll(&scroll)
                                    .child(list),
                            )
                            .vertical_scrollbar(&scroll),
                    ),
            )
            // Enter and Escape only dismiss, so the footer says so on the left.
            .footer(
                if shown {
                    dialog_footer(
                        Some(button("script-approval-deny", "Don't approve", false)),
                        [],
                        button("script-approval-approve", "Approve scripts", true).primary(),
                    )
                } else {
                    dialog_footer(
                        None,
                        [],
                        button("script-approval-deny", "Don't approve", false),
                    )
                }
                .hint(
                    div()
                        .id("script-approval-dismiss-hint")
                        .test_support()
                        .text_size(crate::style::TEXT_SMALL)
                        .text_color(cx.theme().muted_foreground)
                        .child("Esc: dismiss"),
                ),
            )
    });
}

/// Clears the shell's script prompt, then approves or dismisses. Returns the notification to
/// show, if any; the closing notify lets the shell open the next prompt.
fn answer(
    shell: &WeakEntity<Shell>,
    approvals: &Entity<Approvals>,
    prompt: &ScriptPrompt,
    approve: bool,
    cx: &mut App,
) -> Option<Notification> {
    let _ = shell.update(cx, |s, _| s.script_approval_answered());
    approvals.update(cx, |a, cx| {
        let note = if approve {
            a.approve_scripts(prompt, cx).err().map(|e| {
                crate::ui::error_toast(format!("Could not save the script approvals: {e}"))
            })
        } else {
            a.dismiss_scripts(prompt, cx);
            None
        };
        cx.notify();
        note
    })
}
