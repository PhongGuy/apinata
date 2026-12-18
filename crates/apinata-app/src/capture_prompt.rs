//! The capture approval prompt: a modal asking the human to let an agent start one
//! host-limited capture, showing the hosts, the time limit and any upstream proxy it asked for.

use crate::ui::PushToast as _;
use gpui_kit::base::TestTextExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme, WindowExt, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Entity, FocusHandle, InteractiveElement, ParentElement, SharedString, Styled,
    TestSupportExt, WeakEntity, Window, div,
};

use crate::approval_prompt::{ESCAPE_HINT, untrusted_text};
use crate::approvals::{Approvals, CapturePrompt};
use crate::shell::Shell;
use crate::ui::dialog_footer;

/// What a granted capture lets other programs do, shown under the hosts.
pub const CAPTURE_NOTE: &str = "Apps on this machine can reach only these hosts through this proxy until it stops. HTTPS passes through unrecorded.";

/// Opens the capture modal for `prompt` over `window`, naming its collection `name`. Only a
/// click on "Allow once" grants; Enter, Escape, "Dismiss" and every other way out dismiss.
pub fn open(
    shell: WeakEntity<Shell>,
    approvals: Entity<Approvals>,
    prompt: CapturePrompt,
    name: SharedString,
    window: &mut Window,
    cx: &mut App,
) {
    let collection: SharedString = untrusted_text(&name).into();
    let path = prompt.collection.clone();
    let hosts: Vec<SharedString> = prompt
        .hosts
        .iter()
        .map(|h| untrusted_text(h).into())
        .collect();
    let duration: SharedString = match prompt.minutes {
        1 => "1 minute".into(),
        n => format!("{n} minutes").into(),
    };
    let upstream: Option<SharedString> =
        prompt.upstream.as_deref().map(|u| untrusted_text(u).into());
    // The builder runs every frame, so each handler clones what it captures.
    crate::ui::open_dialog(window, cx, move |dialog, window, cx| {
        let dialog = crate::dialog_frame::place(dialog, window);
        // The host list is the dialog's only tab stop, so Enter and Escape reach the dialog
        // and no key can press a button.
        let focus = window.use_keyed_state("capture-approval-focus", cx, |_, cx| {
            cx.focus_handle().tab_stop(true)
        });
        let focus: FocusHandle = focus.read(cx).clone();
        let on_key =
            |shell: &WeakEntity<Shell>, approvals: &Entity<Approvals>, prompt: &CapturePrompt| {
                let (shell, approvals, prompt) = (shell.clone(), approvals.clone(), prompt.clone());
                move |_: &_, _: &mut Window, cx: &mut App| {
                    answer(&shell, &approvals, &prompt, false, cx);
                    true
                }
            };
        let button = |id: &'static str, label: &'static str, allow: bool| {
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
                    let note = answer(&shell, &approvals, &prompt, allow, cx);
                    window.close_dialog(cx);
                    if let Some(note) = note {
                        window.push_toast(note, cx);
                    }
                })
        };
        let muted = cx.theme().muted_foreground;
        dialog
            .title("Let the agent start a capture?")
            .close_button(false)
            .overlay_closable(false)
            .on_ok(on_key(&shell, &approvals, &prompt))
            .on_cancel(on_key(&shell, &approvals, &prompt))
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .id("capture-approval-collection")
                            .test_support()
                            .child(format!("Collection: {collection}")),
                    )
                    .child(crate::approval_prompt::collection_path_line(
                        "capture-approval-collection-path",
                        &path,
                        window,
                        cx,
                    ))
                    .child(
                        v_flex()
                            .id("capture-approval-hosts")
                            .test_support()
                            .track_focus(&focus)
                            .font_family(cx.theme().mono_font_family.clone())
                            .children(
                                hosts
                                    .iter()
                                    .map(|h| div().child(h.clone()).test_text(h.clone())),
                            ),
                    )
                    .child(
                        div()
                            .id("capture-approval-duration")
                            .test_support()
                            .child(format!("For up to {duration}"))
                            .test_text(format!("For up to {duration}")),
                    )
                    .when_some(upstream.clone(), |el, upstream| {
                        el.child(
                            div()
                                .id("capture-approval-upstream")
                                .test_support()
                                .child(format!("Through upstream proxy {upstream}"))
                                .test_text(format!("Through upstream proxy {upstream}")),
                        )
                    })
                    .child(
                        div()
                            .id("capture-approval-note")
                            .test_support()
                            .text_color(muted)
                            .child(CAPTURE_NOTE),
                    ),
            )
            // Enter and Escape only dismiss, so the footer says so on the left.
            .footer(
                dialog_footer(
                    Some(button("capture-approval-dismiss", "Dismiss", false)),
                    [],
                    button("capture-approval-allow", "Allow once", true).primary(),
                )
                .hint(
                    div()
                        .id("capture-approval-dismiss-hint")
                        .test_support()
                        .text_size(crate::style::TEXT_SMALL)
                        .text_color(muted)
                        .child(ESCAPE_HINT),
                ),
            )
    });
}

/// Clears the shell's capture prompt, then grants or dismisses. Returns the notification to
/// show, if any: a grant fails when the request is already gone. The closing notify lets the
/// shell open the next prompt.
fn answer(
    shell: &WeakEntity<Shell>,
    approvals: &Entity<Approvals>,
    prompt: &CapturePrompt,
    allow: bool,
    cx: &mut App,
) -> Option<Notification> {
    let _ = shell.update(cx, |s, _| s.capture_approval_answered());
    approvals.update(cx, |a, cx| {
        let note = if allow {
            a.allow_capture(prompt, cx)
                .err()
                .map(|e| crate::ui::error_toast(format!("Could not allow the capture: {e}")))
        } else {
            a.dismiss_capture(prompt, cx);
            None
        };
        cx.notify();
        note
    })
}
