//! The Visualize tab's page: the HTML a script handed `bru.visualize`, laid out by the HTML
//! preview from a redacted copy, as the body's Preview is.

use std::sync::Arc;

use apinata_core::RequestResult;
use gpui_kit::assets::IconName;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::*;
use gpui_kit::{ClickEvent, Context, SharedString, Task, TestSupportExt, Window, div};

use crate::body_view::{
    OPEN_PAGE_TIP, OPEN_PREVIEW_TIP, PREVIEW_CUT_NOTE, browser_html, opened_note,
};
use crate::{html_preview, open_external, style, ui};

/// The line over a visualization whose HTML holds a script, which the preview never runs.
pub const VISUALIZE_SCRIPTS_NOTE: &str = "Scripts and charts don't run here.";

/// What the tab says when the parser fails on the HTML.
pub const VISUALIZE_FAILED_NOTE: &str = "This visualization could not be laid out";

/// What the tab says while the page is still being masked and laid out.
pub const VISUALIZE_PREPARING_NOTE: &str = "Preparing the visualization";

// One result's page as the tab shows it, built once off the UI thread.
struct Prepared {
    // The Markdown and whether it was cut; `None` when the parser failed on the HTML.
    page: Option<(SharedString, bool)>,
    scripts: bool,
}

impl Prepared {
    // The values the send hid, those the scripts read among them, are masked before the layout
    // and again in each piece as shown, exactly as the body's Preview does.
    fn build(result: &RequestResult) -> Prepared {
        let html = result.visualization().unwrap_or_default();
        let redact = result.redactor_shown_as(html_preview::shown_forms);
        let page = html_preview::prepare(&result.redact(html), &redact)
            .map(|page| (SharedString::from(page.markdown), page.cut));
        let scripts = html.to_ascii_lowercase().contains("<script");
        Prepared { page, scripts }
    }
}

/// What the Visualize tab shows for one result.
#[derive(Default)]
pub struct VisualizeView {
    result: Option<Arc<RequestResult>>,
    // `None` until the background build for `result` lands.
    prepared: Option<Prepared>,
    job: Option<Task<()>>,
}

impl VisualizeView {
    /// An empty view, showing nothing until a result with a visualization arrives.
    pub fn new() -> VisualizeView {
        VisualizeView::default()
    }

    /// Shows `result`'s visualization; a result without one leaves the view empty.
    pub fn show(&mut self, result: Option<Arc<RequestResult>>, cx: &mut Context<Self>) {
        let result = result.filter(|r| r.visualization().is_some());
        let same = match (&self.result, &result) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.prepared = None;
        // A newer result drops the older job with its task, so a stale page never lands.
        self.job = result.clone().map(|result| {
            cx.spawn(async move |this, cx| {
                let prepared = cx
                    .background_spawn(async move { Prepared::build(&result) })
                    .await;
                let _ = this.update(cx, |view, cx| {
                    view.prepared = Some(prepared);
                    cx.notify();
                });
            })
        });
        self.result = result;
        cx.notify();
    }

    /// The page as Markdown, made from the redacted copy; `None` without a visualization,
    /// while it is being prepared, or when the parser failed on it.
    pub fn markdown(&self) -> Option<SharedString> {
        let page = self.prepared.as_ref()?.page.as_ref();
        page.map(|(markdown, _)| markdown.clone())
    }

    // Hands the browser the same inert copy the body's Open in browser writes for a page, and
    // toasts a write failure or that the copy was handed over.
    fn open_in_browser(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(result) = self.result.clone() else {
            return;
        };
        let open = open_external::open_page(
            move || browser_html(&result, result.visualization().unwrap_or_default()),
            cx,
        );
        cx.spawn_in(window, async move |_, cx| {
            let note = match open.await {
                Err(e) => Notification::error(format!("Could not open the visualization: {e}")),
                Ok(()) => match opened_note(true) {
                    Some(note) => ui::info_toast(note),
                    None => return,
                },
            };
            cx.update(|window, cx| window.push_notification(note, cx))
                .ok();
        })
        .detach();
    }
}

impl Render for VisualizeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let line = |id: &'static str, text: &'static str| {
            div()
                .id(id)
                .test_support()
                .aria_label(text)
                .text_size(style::TEXT_SMALL)
                .text_color(muted)
                .child(text)
        };
        let prepared = self.prepared.as_ref();
        let page = prepared.and_then(|p| p.page.clone());
        let (note, note_id) = match (prepared, &page) {
            (None, _) => (
                Some(VISUALIZE_PREPARING_NOTE),
                "response-visualize-preparing",
            ),
            (Some(_), Some((_, true))) => (Some(PREVIEW_CUT_NOTE), "response-visualize-note"),
            (Some(_), None) => (Some(VISUALIZE_FAILED_NOTE), "response-visualize-note"),
            (Some(_), Some((_, false))) => (None, "response-visualize-note"),
        };
        let scripts = prepared.is_some_and(|p| p.scripts);
        let notes = h_flex()
            .w_full()
            .items_center()
            .px(style::SPACE_2)
            .gap(style::SPACE_2)
            .when(scripts, |row| {
                row.child(line("response-visualize-scripts", VISUALIZE_SCRIPTS_NOTE))
            })
            .when_some(note, |row, text| row.child(line(note_id, text)))
            .when(open_external::installed(cx), |row| {
                let secrets = self.result.as_ref().is_some_and(|r| !r.hides_nothing());
                let tip = if secrets {
                    OPEN_PREVIEW_TIP
                } else {
                    OPEN_PAGE_TIP
                };
                let open =
                    ui::icon_button(
                        "response-visualize-open",
                        IconName::ExternalLink,
                        "Open in browser",
                        None,
                        cx,
                    )
                    .tooltip(tip)
                    .on_click(cx.listener(
                        |this, _: &ClickEvent, window, cx| this.open_in_browser(window, cx),
                    ));
                row.child(div().flex_1()).child(open)
            });
        let body = page.map(|(markdown, _)| {
            let images = html_preview::images("response-visualize-images", window, cx);
            div().flex_1().min_h_0().w_full().child(
                html_preview::view("response-visualize-page", markdown, &images, window, cx)
                    .size_full(),
            )
        });
        v_flex()
            .id("response-visualize")
            .test_support()
            .size_full()
            .gap(style::SPACE_1)
            .child(notes)
            .children(body)
    }
}
