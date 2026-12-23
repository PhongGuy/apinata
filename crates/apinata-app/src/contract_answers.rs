//! The kept answers about fetching one collection's OpenAPI description, from the per-user
//! trust file, each with a Remove that makes the app ask again.

use std::path::PathBuf;

use apinata_core::{ContractAnswer, ScriptTrust};
use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, ClickEvent, EventEmitter, FocusHandle, Subscription, TestSupportExt, Window, div,
};

use crate::app::AppState;
use crate::approval_prompt::untrusted_text;
use crate::ui;
use crate::ui::SolidRing as _;

/// What an answer covers and what taking it back does.
pub const ANSWERS_NOTE: &str = "Allowed covers that address only; Never covers every address on the host. After you remove an answer, the app asks again before the next fetch, except for a link you typed since opening this collection. A description already loaded stays in use until then. Kept for you on this computer, not in the collection's files.";

/// The answer a successful Remove took back.
pub struct AnswerRemoved(pub ContractAnswer);

impl EventEmitter<AnswerRemoved> for ContractAnswersView {}

/// Lists one collection's kept answers; each Remove forgets exactly the answer its row shows
/// and emits [`AnswerRemoved`].
pub struct ContractAnswersView {
    trust_file: PathBuf,
    root: PathBuf,
    answers: Vec<ContractAnswer>,
    error: Option<String>,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl ContractAnswersView {
    /// A view of the answers for the collection at `root` in `trust_file`, following the app's
    /// approvals when `AppState` is set so answers given elsewhere appear.
    pub fn new(trust_file: PathBuf, root: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut subs = Vec::new();
        if let Some(state) = cx.try_global::<AppState>() {
            let approvals = state.approvals.clone();
            subs.push(cx.observe(&approvals, |this, _, cx| this.reload(cx)));
        }
        let mut view = ContractAnswersView {
            trust_file,
            root,
            answers: Vec::new(),
            error: None,
            focus: cx.focus_handle(),
            _subs: subs,
        };
        view.reload(cx);
        view
    }

    /// The listed answers, in the store's order.
    pub fn answers(&self) -> &[ContractAnswer] {
        &self.answers
    }

    /// The last load or write error, if any.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Re-reads the trust file; a file that fails to load shows its error and no answers.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        match ScriptTrust::load(&self.trust_file) {
            Ok(trust) => {
                self.answers = trust.contract_answers(&self.root);
                self.error = None;
            }
            Err(e) => {
                self.answers.clear();
                self.error = Some(e.to_string());
            }
        }
        cx.notify();
    }

    // Forgets `answer` in the file as it stands now. A failed write keeps the rows, since an
    // empty list would read as removed.
    fn remove(&mut self, answer: ContractAnswer, cx: &mut Context<Self>) {
        let written = ScriptTrust::update(self.trust_file.clone(), |t| {
            t.forget_contract_answer(&self.root, &answer)
        });
        if let Err(e) = written {
            self.error = Some(e.to_string());
            cx.notify();
            return;
        }
        self.reload(cx);
        // The same collection's settings in another window follow through the approvals.
        if let Some(state) = cx.try_global::<AppState>() {
            let approvals = state.approvals.clone();
            approvals.update(cx, |a, cx| a.note_contract_answers(cx));
        }
        cx.emit(AnswerRemoved(answer));
    }

    // One answer beside its Remove. The address is cleaned before the scope is added, so a
    // long one never cuts the scope off.
    fn row(&self, ix: usize, answer: &ContractAnswer, cx: &mut Context<Self>) -> AnyElement {
        let shown = untrusted_text(&answer.shown());
        let line = match answer {
            ContractAnswer::Allowed(_) => format!("{shown}, Allowed"),
            ContractAnswer::Never(_) => format!("{shown}, Never (whole host)"),
            _ => shown.clone(),
        };
        let target = answer.clone();
        let remove = Button::new(("contract-answer-remove", ix))
            .solid_ring(cx)
            .label("Remove")
            .accessibility_label(format!("Remove the answer for {shown}"))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                // The next row moves up under the pointer, so the second half of a double
                // click must not remove it too.
                if event.click_count() > 1 {
                    return;
                }
                this.remove(target.clone(), cx);
                // With no row left to take over this button, Tab goes on from the list.
                if event.is_keyboard() && ix >= this.answers.len() {
                    this.focus.focus(window, cx);
                }
            }));
        h_flex()
            .w_full()
            .gap_2()
            .child(
                div()
                    .id(("contract-answer", ix))
                    .test_support()
                    .aria_label(line.clone())
                    .min_w_0()
                    .whitespace_normal()
                    .child(line),
            )
            .child(div().flex_none().child(remove))
            .into_any_element()
    }
}

impl Render for ContractAnswersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let answers = self.answers.clone();
        let rows: Vec<AnyElement> = (answers.iter().enumerate())
            .map(|(ix, answer)| self.row(ix, answer, cx))
            .collect();
        // An unread file is not an empty list, so an error stands alone.
        let empty = (rows.is_empty() && self.error.is_none()).then(|| {
            let text = "No remembered answers.";
            div()
                .id("contract-answers-empty")
                .test_support()
                .aria_label(text)
                .text_color(cx.theme().muted_foreground)
                .child(text)
        });
        let list = v_flex()
            .track_focus(&self.focus)
            .w_full()
            .min_w_0()
            .gap_2()
            .children(empty)
            .children(rows);
        v_flex()
            .id("contract-answers")
            .w_full()
            .gap_2()
            .child(ui::form_row("contract-answers-row", "Remembered", list))
            .when_some(self.error.clone(), |el, error| {
                el.child(ui::form_note("contract-answers-error", untrusted_text(&error)).danger())
            })
            .child(ui::form_note("contract-answers-note", ANSWERS_NOTE))
    }
}
