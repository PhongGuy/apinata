//! The grant dialog: the script texts and module changes a run with packages and files would
//! load, or the texts a plain trust question approves, in a scrolling list under a question
//! whose choices the caller supplies.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::{ActiveTheme, WindowExt, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    App, Div, InteractiveElement, ParentElement, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled, TestSupportExt, Window, div,
};

use apinata_core::{GrantReview, ModuleChange, ModuleChangeKind};

use crate::approval_prompt::untrusted_text;
use crate::confirm::{Ask, Choice, Quoted};
use crate::mcp_launch_dialog::Question;
use crate::script_prompt::{kind_label, untrusted_lines};
use crate::ui::{SolidRing as _, dialog_footer};

/// The most bytes of one script text the dialog shows.
pub const TEXT_CAP: usize = 64 * 1024;
/// How many module changes the dialog lists before "and N more".
pub const MODULES_SHOWN: usize = 20;

/// `text` as dialog lines, escaped as `script_prompt::untrusted_lines`, whether the first
/// line is cut (it then ends in a cut mark) and how many further lines are hidden.
pub fn capped_lines(text: &str) -> (Vec<String>, bool, usize) {
    let total = text.split('\n').count();
    // Keep whole lines while they and the newlines between them fit the cap, on raw bytes.
    let (mut end, mut kept) = (0usize, 0usize);
    for line in text.split('\n') {
        let next = if kept == 0 {
            line.len()
        } else {
            end + 1 + line.len()
        };
        if next > TEXT_CAP {
            break;
        }
        end = next;
        kept += 1;
    }
    if kept > 0 {
        return (untrusted_lines(&text[..end]), false, total - kept);
    }
    // Not even the first line fits: show its longest prefix that ends on a char boundary,
    // marked so the cut is visible.
    let cut = text
        .char_indices()
        .map(|(ix, c)| ix + c.len_utf8())
        .take_while(|&end| end <= TEXT_CAP)
        .last()
        .unwrap_or(0);
    let mut first: Vec<String> = untrusted_lines(&text[..cut]).into_iter().take(1).collect();
    if let Some(line) = first.first_mut() {
        line.push('\u{2026}');
    }
    (first, true, total - 1)
}

/// "1 more line; show the full scripts to read all" or "N more lines; show the full scripts
/// to read all". A cut always brings the reveal, so the note points at it.
pub fn more_lines(n: usize) -> String {
    match n {
        1 => "1 more line; show the full scripts to read all".to_owned(),
        n => format!("{n} more lines; show the full scripts to read all"),
    }
}

/// The note under a script with hidden text: `more_lines(more)`, or for a cut first line
/// "The rest of this line is cut" or "The rest of this line and N more line(s)", each with
/// how to read all; `None` when nothing is hidden.
pub fn more_note(cut: bool, more: usize) -> Option<String> {
    const READ: &str = "show the full scripts to read all";
    match (cut, more) {
        (false, 0) => None,
        (false, n) => Some(more_lines(n)),
        (true, 0) => Some(format!("The rest of this line is cut; {READ}")),
        (true, 1) => Some(format!("The rest of this line and 1 more line; {READ}")),
        (true, n) => Some(format!("The rest of this line and {n} more lines; {READ}")),
    }
}

/// "<path> changed", "<path> is missing", "<specifier> now loads <path>" or
/// "<specifier> no longer loads"; each name passes through `untrusted_text`.
pub fn module_line(change: &ModuleChange) -> String {
    match &change.kind {
        ModuleChangeKind::File { path, now: Some(_) } => {
            format!("{} changed", untrusted_text(path))
        }
        ModuleChangeKind::File { path, now: None } => {
            format!("{} is missing", untrusted_text(path))
        }
        ModuleChangeKind::Resolution {
            specifier,
            now: Some(now),
            ..
        } => format!(
            "{} now loads {}",
            untrusted_text(specifier),
            untrusted_text(now)
        ),
        ModuleChangeKind::Resolution { specifier, .. } => {
            format!("{} no longer loads", untrusted_text(specifier))
        }
        _ => "a module changed".to_owned(),
    }
}

/// The first MODULES_SHOWN lines, then "and N more" when there are more.
pub fn module_lines(changes: &[ModuleChange]) -> Vec<String> {
    let mut lines: Vec<String> = changes
        .iter()
        .take(MODULES_SHOWN)
        .map(module_line)
        .collect();
    if changes.len() > MODULES_SHOWN {
        lines.push(format!("and {} more", changes.len() - MODULES_SHOWN));
    }
    lines
}

/// One script in the dialog: its heading, its shown lines, how many lines are cut, and the
/// whole raw text's lines a reveal swaps in when the shown text hides or cuts anything.
pub struct GrantScript {
    /// Where the text comes from, escaped.
    pub head: String,
    /// The text's lines as shown.
    pub lines: Vec<String>,
    /// Whether the first line is cut.
    pub cut: bool,
    /// How many further lines are hidden.
    pub more: usize,
    /// Whether `lines` hide parts of the text that match a secret value.
    pub masked: bool,
    /// The whole raw text's lines, which are what a grant covers.
    pub raw: Vec<String>,
}

impl GrantScript {
    /// `head` escaped with `untrusted_text`, `text` through `capped_lines`.
    pub fn new(head: &str, text: &str) -> GrantScript {
        let (lines, cut, more) = capped_lines(text);
        GrantScript {
            head: untrusted_text(head),
            raw: untrusted_lines(text),
            lines,
            cut,
            more,
            masked: false,
        }
    }

    /// `new` over `shown`, the text with secret values masked, keeping `text` for the reveal.
    pub fn masked(head: &str, shown: &str, text: &str) -> GrantScript {
        GrantScript {
            masked: true,
            raw: untrusted_lines(text),
            ..GrantScript::new(head, shown)
        }
    }
}

/// What the grant dialog lists: scripts first, then module change lines.
pub struct GrantView {
    /// The scripts to accept.
    pub scripts: Vec<GrantScript>,
    /// The module change lines.
    pub modules: Vec<String>,
}

impl GrantView {
    /// Each review script as "<item> (<kind_label>)" over its masked `shown` text, then
    /// `module_lines(&review.modules)`.
    pub fn from_review(review: &GrantReview) -> GrantView {
        let scripts = review
            .scripts
            .iter()
            .map(|(item, text)| {
                let head = format!("{item} ({})", kind_label(&text.kind));
                if text.masked {
                    GrantScript::masked(&head, &text.shown, &text.text)
                } else {
                    GrantScript::new(&head, &text.text)
                }
            })
            .collect();
        GrantView {
            scripts,
            modules: module_lines(&review.modules),
        }
    }

    /// Whether a script hides or cuts part of what a grant would cover, so the person must
    /// show it whole before a granting choice is offered.
    pub fn needs_reveal(&self) -> bool {
        self.reveal_note().is_some()
    }

    /// The note saying what the reveal would show; `None` when every script is shown whole.
    pub fn reveal_note(&self) -> Option<&'static str> {
        self.reveal_note_for(true)
    }

    /// `reveal_note`, worded for a run with packages and files when `packages`, else for a
    /// plain run.
    pub fn reveal_note_for(&self, packages: bool) -> Option<&'static str> {
        let masked = self.scripts.iter().any(|s| s.masked);
        let cut = self.scripts.iter().any(|s| s.cut || s.more > 0);
        let notes = if packages {
            [CUT_HIDDEN_NOTE, HIDDEN_NOTE, CUT_NOTE]
        } else {
            [PLAIN_CUT_HIDDEN_NOTE, PLAIN_HIDDEN_NOTE, PLAIN_CUT_NOTE]
        };
        match (masked, cut) {
            (true, true) => Some(notes[0]),
            (true, false) => Some(notes[1]),
            (false, true) => Some(notes[2]),
            (false, false) => None,
        }
    }
}

/// The note over a list whose scripts hide parts matching a secret value.
pub const HIDDEN_NOTE: &str = "Part of a script matches a secret value and is hidden. Show the \
    full scripts to review them before running with packages and files.";
/// The note over a list with a script too long to show whole.
pub const CUT_NOTE: &str = "A script is too long to show whole. Show the full scripts to \
    review them before running with packages and files.";
/// The note over a list with both a cut script and hidden secret parts.
pub const CUT_HIDDEN_NOTE: &str = "A script is too long to show whole, and part of a script \
    matches a secret value and is hidden. Show the full scripts to review them before running \
    with packages and files.";

/// `HIDDEN_NOTE` for a question whose Run approves the scripts without packages and files.
pub const PLAIN_HIDDEN_NOTE: &str = "Part of a script matches a secret value and is hidden. \
    Show the full scripts to review them before running them.";
/// `CUT_NOTE` for a question whose Run approves the scripts without packages and files.
pub const PLAIN_CUT_NOTE: &str = "A script is too long to show whole. Show the full scripts to \
    review them before running them.";
/// `CUT_HIDDEN_NOTE` for a question whose Run approves the scripts without packages and files.
pub const PLAIN_CUT_HIDDEN_NOTE: &str = "A script is too long to show whole, and part of a \
    script matches a secret value and is hidden. Show the full scripts to review them before \
    running them.";

/// The choices that run with grants or approve the listed scripts, offered only once nothing
/// is hidden. Running without grants from the trust question still approves them.
const GRANTING: [&str; 3] = [
    "script-grant-run",
    "script-trust-run",
    "script-trust-run-ungranted",
];
/// The choices only a question about packages and files offers.
const PACKAGES: [&str; 2] = ["script-grant-run", "script-trust-run-ungranted"];

/// Title "Run these scripts with packages and files?", choices
/// [script-grant-run "Run with packages and files", script-grant-without "Run without them"],
/// default 1 and cancel 1.
pub fn grant_ask() -> Ask {
    Ask {
        title: "Run these scripts with packages and files?".into(),
        detail: None,
        choices: vec![
            Choice {
                id: "script-grant-run",
                label: "Run with packages and files".into(),
                danger: false,
            },
            Choice {
                id: "script-grant-without",
                label: "Run without them".into(),
                danger: false,
            },
        ],
        default: 1,
        cancel: 1,
    }
}

/// `grant_ask`, titled "Run scripts with these changed modules?" when `view` lists module
/// changes and no scripts.
pub fn grant_ask_for(view: &GrantView) -> Ask {
    let mut ask = grant_ask();
    if view.scripts.is_empty() && !view.modules.is_empty() {
        ask.title = "Run scripts with these changed modules?".into();
    }
    ask
}

/// Opens `ask`'s title, detail and choices over a scrolling body listing `view`, on the next
/// effect cycle, as `confirm::ask` does. Enter answers `ask.default` (`ask.cancel` while a
/// granting default is hidden behind the reveal), Escape `ask.cancel`. The receiver yields
/// the chosen index once.
pub fn open(
    ask: Ask,
    view: GrantView,
    window: &mut Window,
    cx: &mut App,
) -> (async_channel::Receiver<usize>, Question) {
    // A one-slot channel and try_send: whichever answer lands first wins, later ones drop.
    let (tx, rx) = async_channel::bounded(1);
    let question = Question::default();
    let this = question.clone();
    // Until the person reveals what a mask hides, the granting choices stay off the footer.
    let packages = ask.choices.iter().any(|c| PACKAGES.contains(&c.id));
    let note = view.reveal_note_for(packages);
    let revealed = Rc::new(Cell::new(note.is_none()));
    let scripts = listed(view.scripts);
    let modules: Vec<SharedString> = view.modules.into_iter().map(Into::into).collect();
    let scroll = ScrollHandle::new();
    window.defer(cx, move |window, cx| {
        if this.is_withdrawn() {
            return;
        }
        let nested = window.has_active_dialog(cx);
        let watch = this.clone();
        // The builder runs every frame, so each handler clones what it captures.
        crate::ui::open_dialog(window, cx, move |dialog, window, cx| {
            watch.on_frame(window, cx);
            // The list scrolls in what the titled body leaves after the detail line and the
            // footer's buttons, its top padding and its ring room.
            let header = if ask.detail.is_some() { 3. } else { 1. };
            let room = crate::dialog_frame::titled_body_room(window)
                - window.rem_size() * header
                - window.rem_size() * 2.5
                - crate::style::resolve(crate::style::DIALOG_FOOTER_GAP, window)
                - crate::style::FOCUS_RING_ROOM;
            let dialog = if nested {
                crate::dialog_frame::place_nested(dialog, window)
            } else {
                crate::dialog_frame::place(dialog, window)
            };
            let cancel = {
                let tx = tx.clone();
                let ix = ask.cancel;
                move |_: &_, _: &mut Window, _: &mut App| {
                    let _ = tx.try_send(ix);
                    true
                }
            };
            // Enter closes at once like the buttons, so focus returns before the answer moves it.
            // Before the reveal it may only answer a choice the footer shows, so never a grant.
            let enter = {
                let tx = tx.clone();
                let revealed = Rc::clone(&revealed);
                let (default, cancel) = (ask.default, ask.cancel);
                let grants = ask
                    .choices
                    .get(default)
                    .is_some_and(|c| GRANTING.contains(&c.id));
                move |_: &_, window: &mut Window, cx: &mut App| {
                    let ix = if grants && !revealed.get() {
                        cancel
                    } else {
                        default
                    };
                    let _ = tx.try_send(ix);
                    window.close_dialog(cx);
                    false
                }
            };
            let shown = revealed.get();
            let mut buttons: Vec<Button> = ask
                .choices
                .iter()
                .enumerate()
                .filter(|(_, c)| shown || !GRANTING.contains(&c.id))
                .map(|(ix, c)| {
                    let tx = tx.clone();
                    Button::new(c.id)
                        .solid_ring(cx)
                        .label(c.label.shown())
                        .when(c.danger, |b| b.danger())
                        .when(!c.danger && ix == ask.default, |b| b.primary())
                        .on_click(move |_, window, cx| {
                            let _ = tx.try_send(ix);
                            window.close_dialog(cx);
                        })
                })
                .collect();
            let last = buttons.pop();
            let muted = cx.theme().muted_foreground;
            let list = script_list(&scripts, shown, cx).when(!modules.is_empty(), |el| {
                let head = div()
                    .id("script-grant-modules")
                    .test_support()
                    .aria_label("Changed modules")
                    .text_size(crate::style::TEXT_SMALL)
                    .text_color(muted)
                    .child("Changed modules");
                el.child(
                    v_flex()
                        .gap_1()
                        .child(head)
                        .children(modules.iter().enumerate().map(|(ix, line)| {
                            div()
                                .id(("script-grant-module", ix))
                                .test_support()
                                .aria_label(line.clone())
                                .child(line.clone())
                        })),
                )
            });
            dialog
                .title(ask.title.shown())
                .close_button(false)
                .on_ok(enter)
                .on_cancel(cancel)
                .child(
                    v_flex()
                        .id("script-grant-dialog")
                        .aria_label(ask.title.shown())
                        .test_support()
                        .gap_2()
                        .when_some(ask.detail.as_ref().map(Quoted::shown), |el, detail| {
                            el.child(
                                div()
                                    .id("script-grant-detail")
                                    .test_support()
                                    .aria_label(detail.clone())
                                    .text_color(muted)
                                    .child(detail),
                            )
                        })
                        .when_some(note.filter(|_| !shown), |el, note| {
                            el.child(reveal_block(note, &revealed, cx))
                        })
                        .child(
                            div()
                                .relative()
                                .child(
                                    div()
                                        .id("script-grant-list")
                                        .max_h(room.max(window.rem_size() * 5.))
                                        .overflow_y_scroll()
                                        .track_scroll(&scroll)
                                        .child(list),
                                )
                                .vertical_scrollbar(&scroll),
                        )
                        .when_some(last, |el, last| {
                            el.child(dialog_footer(None, buttons, last))
                        }),
                )
        });
        this.record_host(window, cx);
    });
    (rx, question)
}

/// One script as a dialog lists it: its heading, its shown text, the note under a cut text,
/// and the whole raw text the reveal swaps in.
pub(crate) struct Listed {
    head: SharedString,
    text: SharedString,
    more: Option<SharedString>,
    raw: SharedString,
}

/// `scripts` as the dialogs list them.
pub(crate) fn listed(scripts: Vec<GrantScript>) -> Vec<Listed> {
    scripts
        .into_iter()
        .map(|s| Listed {
            more: more_note(s.cut, s.more).map(Into::into),
            head: s.head.into(),
            text: s.lines.join("\n").into(),
            raw: s.raw.join("\n").into(),
        })
        .collect()
}

/// The list of `scripts`, each a heading over its text in a bordered code block: the raw
/// text once `shown`, else the shown text and its cut note.
pub(crate) fn script_list(scripts: &[Listed], shown: bool, cx: &App) -> Div {
    let mono = cx.theme().mono_font_family.clone();
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    v_flex()
        .gap_3()
        .children(scripts.iter().enumerate().map(|(ix, script)| {
            let text = if shown {
                script.raw.clone()
            } else {
                script.text.clone()
            };
            let more = script.more.clone().filter(|_| !shown);
            v_flex()
                .gap_1()
                .child(
                    div()
                        .id(("script-grant-script", ix))
                        .test_support()
                        .aria_label(script.head.clone())
                        .text_size(crate::style::TEXT_SMALL)
                        .text_color(muted)
                        .child(script.head.clone()),
                )
                .child(
                    v_flex()
                        .id(("script-grant-code", ix))
                        .test_support()
                        .aria_label(text.clone())
                        .p_2()
                        .border_1()
                        .border_color(border)
                        .font_family(mono.clone())
                        .children(text.split('\n').map(|line| div().child(line.to_owned()))),
                )
                .when_some(more, |el, more| {
                    el.child(
                        div()
                            .id(("script-grant-more", ix))
                            .test_support()
                            .aria_label(more.clone())
                            .text_size(crate::style::TEXT_SMALL)
                            .text_color(muted)
                            .child(more),
                    )
                })
        }))
}

/// `note` over the "Show the full scripts" button, which sets `revealed` and redraws.
pub(crate) fn reveal_block(note: &'static str, revealed: &Rc<Cell<bool>>, cx: &App) -> Div {
    let revealed = Rc::clone(revealed);
    let reveal = Button::new("script-grant-reveal")
        .solid_ring(cx)
        .label("Show the full scripts")
        .on_click(move |_, window, _| {
            revealed.set(true);
            window.refresh();
        });
    v_flex()
        .gap_2()
        .items_start()
        .child(
            div()
                .id("script-grant-hidden")
                .test_support()
                .aria_label(note)
                .text_color(cx.theme().muted_foreground)
                .child(note),
        )
        .child(reveal)
}
