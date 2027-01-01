//! The Generate Code dialog: resolves a request as Copy as curl does and shows it as a snippet
//! in a chosen target, highlighted and read-only, with a Copy button. Secrets show masked until
//! "Show secrets" is ticked, and Copy copies what is shown.

use crate::ui::PushToast as _;
use std::path::Path;

use apinata_core::{ItemPath, NamedSecret, ResolvedRequest, Target, generate_masked};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Editor, EditorState};
use gpui_kit::component::select::{SelectEvent, SelectState};
use gpui_kit::component::{IndexPath, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ClipboardItem, Entity, Global, Rems, Subscription, TestSupportExt, WeakEntity, Window, div,
};

use crate::copy_curl::{Resolved, plan_and_resolve};
use crate::ui::{RingRoom as _, RingSides};
use crate::workspace::Workspace;
use crate::{style, ui};

// Below this many rems of room the target sits beside the preview instead of above it.
const SIDE_BY_SIDE_BELOW: f32 = 12.;

// The target column's width beside the preview: eight 24 px steps, 192 px at 100%.
const TARGET_COLUMN_WIDTH: Rems = Rems(style::SPACE_5.0 * 8.);

// The target last picked, so the next dialog opens on it.
struct LastTarget(Target);
impl Global for LastTarget {}

// The most recently opened dialog's view; it lapses once the dialog lets go of it.
struct OpenView(WeakEntity<GenerateCodeView>);
impl Global for OpenView {}

/// Registers the grammars the kit lacks or links without a highlights query, so their snippets
/// are painted rather than shown plain. Safe to call more than once.
pub fn init() {
    use gpui_kit::component::highlighter::{LanguageConfig, LanguageRegistry};
    let csharp = LanguageConfig::new(
        "csharp",
        tree_sitter_c_sharp::LANGUAGE.into(),
        Vec::new(),
        tree_sitter_c_sharp::HIGHLIGHTS_QUERY,
        "",
        "",
    );
    LanguageRegistry::singleton().register("csharp", &csharp);
    let powershell = LanguageConfig::new(
        "powershell",
        tree_sitter_powershell::LANGUAGE.into(),
        Vec::new(),
        tree_sitter_powershell::HIGHLIGHTS_QUERY,
        "",
        "",
    );
    LanguageRegistry::singleton().register("powershell", &powershell);
    let swift = LanguageConfig::new(
        "swift",
        tree_sitter_swift::LANGUAGE.into(),
        Vec::new(),
        tree_sitter_swift::HIGHLIGHTS_QUERY,
        "",
        "",
    );
    LanguageRegistry::singleton().register("swift", &swift);
}

/// The open dialog's view, for tests and the pilot; None when no dialog is open.
pub fn current(cx: &App) -> Option<Entity<GenerateCodeView>> {
    cx.try_global::<OpenView>().and_then(|v| v.0.upgrade())
}

/// Resolves `item` as Send would, then opens the dialog on the last target with its secrets
/// masked; on failure it opens nothing and toasts why.
pub fn open_generate_code(
    workspace: &Entity<Workspace>,
    root: &Path,
    item: ItemPath,
    window: &mut Window,
    cx: &mut App,
) {
    let planned = plan_and_resolve(workspace, root, item, window, cx);
    window
        .spawn(cx, async move |cx| {
            let Resolved { request, secrets } = match planned.recv().await {
                Ok(Ok(r)) => r,
                Ok(Err(message)) => {
                    let note =
                        crate::ui::error_toast(format!("Could not generate code: {message}"));
                    cx.update(|window, cx| window.push_toast(note, cx)).ok();
                    return;
                }
                Err(_) => return,
            };
            cx.update(|window, cx| show(request, secrets, window, cx))
                .ok();
        })
        .detach();
}

fn show(request: ResolvedRequest, secrets: Vec<NamedSecret>, window: &mut Window, cx: &mut App) {
    let target = cx.try_global::<LastTarget>().map_or(Target::Curl, |t| t.0);
    let view = cx.new(|cx| GenerateCodeView::new(request, secrets, target, window, cx));
    cx.set_global(OpenView(view.downgrade()));
    crate::ui::open_dialog(window, cx, move |d, window, _| {
        // Code reads best unbroken, so the dialog is wider than the default, within the window.
        let width = (style::resolve(style::CODE_DIALOG_WIDTH, window)
            + style::DIALOG_SIDE_PADDINGS)
            .min(window.viewport_size().width * 0.9);
        ui::with_close(
            crate::dialog_frame::place(d, window).width(width),
            "Generate code",
        )
        // Enter on the target picker must not close the dialog.
        .on_ok(|_, _, _| false)
        .child(view.clone())
    });
}

/// The dialog body: the resolved request, the chosen target and its snippet.
pub struct GenerateCodeView {
    request: ResolvedRequest,
    secrets: Vec<NamedSecret>,
    revealed: bool,
    target: Target,
    text: String,
    select: Entity<ui::IdSelect>,
    editor: Entity<EditorState>,
    hidden: crate::hidden_inlays::Watched,
    _picked: Subscription,
    _line_numbers: Option<Subscription>,
}

impl GenerateCodeView {
    fn new(
        request: ResolvedRequest,
        secrets: Vec<NamedSecret>,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let labels: Vec<ui::IdItem> = Target::ALL
            .iter()
            .map(|t| ui::IdItem::new("generate-code-target", t.id(), t.label()))
            .collect();
        let at = Target::ALL.iter().position(|t| *t == target).unwrap_or(0);
        let select = cx.new(|cx| SelectState::new(labels, Some(IndexPath::new(at)), window, cx));
        // Code scrolls sideways rather than breaking a URL or string literal mid-token.
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .searchable(false)
                .match_brackets(false)
                .soft_wrap(false)
        });
        let line_numbers = ui::follow_line_numbers(&editor, window, cx);
        let hidden = crate::hidden_inlays::watch(&editor, cx);
        let picked = cx.subscribe_in(
            &select,
            window,
            |this, _, event: &SelectEvent<Vec<ui::IdItem>>, window, cx| {
                if let SelectEvent::Confirm(Some(label)) = event
                    && let Some(t) = Target::ALL.iter().find(|t| t.label() == label.as_ref())
                {
                    this.set_target(*t, window, cx);
                }
            },
        );
        let mut view = GenerateCodeView {
            request,
            secrets,
            revealed: false,
            target,
            text: String::new(),
            select,
            editor,
            hidden,
            _picked: picked,
            _line_numbers: line_numbers,
        };
        view.set_target(target, window, cx);
        view
    }

    /// The shown target.
    pub fn target(&self) -> Target {
        self.target
    }

    /// The shown snippet: `generate(&request, target)`, its secrets masked unless revealed.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Shows the secret values when `on`, else their `{{name}}` or `[redacted]` stand-ins.
    pub fn set_revealed(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.revealed = on;
        self.set_target(self.target, window, cx);
    }

    /// The read-only editor showing the snippet.
    pub fn editor(&self) -> &Entity<EditorState> {
        &self.editor
    }

    /// Shows `target`'s snippet with its highlighter and remembers it for the next dialog.
    pub fn set_target(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.target = target;
        self.text = if self.revealed {
            apinata_core::generate(&self.request, target)
        } else {
            let masks: Vec<(&str, &str)> = (self.secrets.iter())
                .map(|s| (s.value(), s.placeholder()))
                .collect();
            generate_masked(&self.request, target, &masks, "[redacted]")
        };
        cx.set_global(LastTarget(target));
        let text = self.text.clone();
        self.editor.update(cx, |e, cx| {
            e.set_highlighter(highlighter(target), cx);
            e.set_value(text, window, cx);
        });
        if let Some(at) = Target::ALL.iter().position(|t| *t == target) {
            self.select.update(cx, |s, cx| {
                s.set_selected_index(Some(IndexPath::new(at)), window, cx)
            });
        }
        cx.notify();
    }

    fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(self.text.clone()));
        window.push_toast(ui::info_toast("Copied code"), cx);
    }
}

/// The highlighter name for a target's language; the shell targets share bash. PowerShell and
/// Swift use the grammars `init` registers, and raw HTTP shows as plain `"text"`.
pub fn highlighter(target: Target) -> &'static str {
    match target {
        Target::Curl | Target::Httpie | Target::Wget => "bash",
        Target::PythonRequests | Target::PythonHttpClient => "python",
        Target::JsFetch | Target::NodeAxios | Target::NodeHttp => "javascript",
        Target::GoNative => "go",
        Target::PhpCurl => "php",
        Target::RustReqwest => "rust",
        Target::JavaHttpClient => "java",
        Target::CSharpHttpClient => "csharp",
        Target::PowerShellRestMethod => "powershell",
        Target::RubyNetHttp => "ruby",
        Target::KotlinOkHttp => "kotlin",
        Target::SwiftUrlSession => "swift",
        _ => "text",
    }
}

impl Render for GenerateCodeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let room = crate::dialog_frame::titled_body_room(window);
        // Too short to stack the target above three code lines, so the target moves beside the
        // preview and the preview takes the whole height.
        let rem = window.rem_size();
        let side_by_side = room < rem * SIDE_BY_SIDE_BELOW;
        let preview_h = if side_by_side {
            room - style::FOCUS_RING_ROOM * 2.
        } else {
            style::CODE_PREVIEW_HEIGHT.to_pixels(rem).min(room * 0.6)
        };
        // Enter on Copy copies; the target select keeps its own Enter.
        let copy = ui::icon_button("generate-code-copy", IconName::Copy, "Copy", None, cx)
            .key_context(ui::DIALOG_FOOTER_CONTEXT)
            .on_click(cx.listener(|this, _, window, cx| this.copy(window, cx)));
        // Only a request with secrets has anything to reveal.
        let reveal = (!self.secrets.is_empty()).then(|| {
            ui::checkbox("generate-code-show-secrets", self.revealed)
                .label("Show secrets")
                .on_click(
                    cx.listener(|this, on: &bool, window, cx| this.set_revealed(*on, window, cx)),
                )
        });
        // Tall enough that every target shows without scrolling.
        let target = div().min_w_0().child(ui::dialog_select(
            ui::select_field(&self.select)
                .id("generate-code-target")
                .menu_max_h(ui::menu_fits(Target::ALL.len())),
        ));
        let preview = div()
            .id("generate-code-preview")
            .test_support()
            .min_w_0()
            .child(ui::ringed_editor(
                Editor::new(&self.editor).readonly(true).h_full(),
                &self.editor,
            ));
        // The note takes its own line, so the code keeps its height.
        let hidden = self.hidden.note("generate-code-hidden", cx);
        // Copy sits outside the code, which the kit editor's paddings cannot make room for:
        // right of the target when stacked, under it when side by side, so the code keeps the
        // short layout's whole height. The kit body clips flush with the view, so the padding
        // keeps the rings whole.
        if side_by_side {
            h_flex()
                .id("generate-code")
                .test_support()
                .ring_room(RingSides::ALL)
                .items_start()
                .gap_2()
                .child(
                    v_flex()
                        .w(TARGET_COLUMN_WIDTH)
                        .flex_none()
                        .gap_2()
                        .child(target)
                        .child(h_flex().gap_2().justify_end().children(reveal).child(copy))
                        .children(hidden),
                )
                .child(preview.h(preview_h).flex_1())
        } else {
            v_flex()
                .id("generate-code")
                .test_support()
                .ring_room(RingSides::ALL)
                .gap_2()
                .child(
                    h_flex()
                        .gap_2()
                        .child(target.flex_1())
                        .children(reveal.map(|r| div().flex_none().child(r)))
                        .child(div().flex_none().child(copy)),
                )
                .child(preview.h(preview_h))
                .children(hidden)
        }
    }
}
