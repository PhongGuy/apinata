//! The Capture tab: the recording proxy's options as `apinata capture` takes them, Start and
//! Stop, the live rows the model has masked, and importing a stopped capture into a folder.

use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClipboardItem, ElementId, Entity, FocusHandle, Focusable, Hsla, ScrollHandle,
    Subscription, TestSupportExt as _, Window, div,
};

use apinata_core::capture;

use crate::capture_model::{
    CaptureModel, CaptureSettings, CaptureState, ImportState, RowKind, recipe_line,
};
use crate::hidden_tokens::HiddenTokens as _;
use crate::runner_view::{option_label, option_row, option_slot};
use crate::style;
use crate::ui;
use crate::ui::LockButton as _;
use crate::ui::SolidRing as _;
use crate::workspace::Workspace;

const NOTE: &str = "HTTPS passes through as a tunnel and is not recorded unless its host is \
    listed to decrypt. Credentials are redacted by name (headers, query, form and JSON fields), \
    and this collection's secret values are masked.";

/// The tab's text inputs, made on first render since they need a window.
struct CaptureInputs {
    bind: Entity<InputState>,
    port: Entity<InputState>,
    upstream: Entity<InputState>,
    body_bytes: Entity<InputState>,
    max_entries: Entity<InputState>,
    max_bytes: Entity<InputState>,
    intercept_hosts: Entity<InputState>,
    folder: Entity<InputState>,
    _subs: [Subscription; 7],
}

/// A setting a text input writes.
type Field = fn(&mut CaptureSettings) -> &mut String;

impl CaptureInputs {
    // Each field starts from the model's settings and writes every edit straight back.
    fn new(
        model: &Entity<CaptureModel>,
        window: &mut Window,
        cx: &mut Context<CaptureView>,
    ) -> Self {
        let s = model.read(cx).settings().clone();
        let mut input = |text: &str, hint: &str| {
            crate::hidden_tokens::input(window, cx, |s| {
                s.placeholder(hint.to_owned())
                    .default_value(text.to_owned())
            })
        };
        let bind = input(&s.bind, "127.0.0.1");
        let port = input(&s.port, "8888");
        let upstream = input(&s.upstream, "Blank runs a forward proxy");
        let body_bytes = input(&s.body_bytes, "1MiB");
        let max_entries = input(&s.max_entries, "5000");
        let max_bytes = input(&s.max_bytes, "64MiB");
        let intercept_hosts = input(&s.intercept_hosts, "api.example.com, auth.example.com");
        let folder = input("captures", "Blank imports into the collection root");
        let mut watch = |input: &Entity<InputState>, field: Field| {
            let model = model.clone();
            cx.subscribe_in(input, window, move |_, input, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    model.update(cx, |m, cx| {
                        let mut settings = m.settings().clone();
                        *field(&mut settings) = text;
                        m.set_settings(settings, cx);
                    });
                }
            })
        };
        let subs = [
            watch(&bind, |s| &mut s.bind),
            watch(&port, |s| &mut s.port),
            watch(&upstream, |s| &mut s.upstream),
            watch(&body_bytes, |s| &mut s.body_bytes),
            watch(&max_entries, |s| &mut s.max_entries),
            watch(&max_bytes, |s| &mut s.max_bytes),
            watch(&intercept_hosts, |s| &mut s.intercept_hosts),
        ];
        CaptureInputs {
            bind,
            port,
            upstream,
            body_bytes,
            max_entries,
            max_bytes,
            intercept_hosts,
            folder,
            _subs: subs,
        }
    }
}

/// A Capture tab over one collection. It owns its model, so closing the tab drops the model
/// and its handle, which stops the proxy.
pub struct CaptureView {
    model: Entity<CaptureModel>,
    inputs: Option<CaptureInputs>,
    focus: FocusHandle,
    rows_scroll: ScrollHandle,
    _observer: Subscription,
}

impl CaptureView {
    /// An idle capture for the collection at `root`.
    pub fn new(workspace: Entity<Workspace>, root: PathBuf, cx: &mut Context<Self>) -> Self {
        let model = cx.new(|_| CaptureModel::new(workspace, root));
        let observer = cx.observe(&model, |_, _, cx| cx.notify());
        CaptureView {
            model,
            inputs: None,
            focus: cx.focus_handle().tab_stop(true),
            rows_scroll: ScrollHandle::new(),
            _observer: observer,
        }
    }

    /// The capture this tab runs.
    pub fn model(&self) -> &Entity<CaptureModel> {
        &self.model
    }

    /// The text input with element id `id`, once the tab has rendered.
    pub fn input(&self, id: &str) -> Option<&Entity<InputState>> {
        let i = self.inputs.as_ref()?;
        Some(match id {
            "capture-bind" => &i.bind,
            "capture-port" => &i.port,
            "capture-upstream" => &i.upstream,
            "capture-body-bytes" => &i.body_bytes,
            "capture-max-entries" => &i.max_entries,
            "capture-max-bytes" => &i.max_bytes,
            "capture-intercept-hosts" => &i.intercept_hosts,
            "capture-import-folder" => &i.folder,
            _ => return None,
        })
    }

    // Start in Idle, Stopped and Failed; Stop while starting or running.
    fn action(&self, cx: &mut Context<Self>) -> AnyElement {
        let model = self.model.clone();
        match self.model.read(cx).state() {
            CaptureState::Starting | CaptureState::Running(_) => Button::new("capture-stop")
                .solid_ring(cx)
                .min_w(style::SEND_SLOT_WIDTH)
                .label("Stop")
                .on_click(move |_, _, cx| model.update(cx, |m, cx| m.stop(cx)))
                .into_any_element(),
            CaptureState::Stopping => Button::new("capture-stopping")
                .solid_ring(cx)
                .min_w(style::SEND_SLOT_WIDTH)
                .label("Stopping\u{2026}")
                .lock(true, cx)
                .into_any_element(),
            _ => Button::new("capture-start")
                .solid_ring(cx)
                .primary()
                .min_w(style::SEND_SLOT_WIDTH)
                .label("Start capture")
                .on_click(move |_, _, cx| model.update(cx, |m, cx| m.start(cx)))
                .into_any_element(),
        }
    }

    // The checkboxes write their setting into the model unless `locked`.
    fn switch(
        &self,
        id: &'static str,
        label: &'static str,
        checked: bool,
        locked: bool,
        field: fn(&mut CaptureSettings) -> &mut bool,
    ) -> impl IntoElement + use<> {
        let model = self.model.clone();
        ui::checkbox(id, checked)
            .label(label)
            .disabled(locked)
            .on_click(move |on: &bool, _, cx| {
                let on = *on;
                model.update(cx, |m, cx| {
                    let mut settings = m.settings().clone();
                    *field(&mut settings) = on;
                    m.set_settings(settings, cx);
                });
            })
    }
}

/// The how-to line under the address, worded as the CLI prints it; `decrypted` lists the hosts
/// of an intercepting run.
fn how_to(addr: &str, upstream: &str, decrypted: Option<&str>) -> String {
    if let Some(hosts) = decrypted {
        format!(
            "Set {addr} as the client's HTTP proxy. HTTPS to {hosts} is decrypted and recorded; other HTTPS passes through as a tunnel and is not recorded."
        )
    } else if upstream.is_empty() {
        format!(
            "Set {addr} as the client's HTTP proxy. HTTPS passes through as a tunnel and is not recorded; to record an HTTPS API, set an upstream https://<host> and point the client at this address."
        )
    } else {
        format!("Point the client's base URL at {addr}; requests go to {upstream}.")
    }
}

fn import_text(state: &ImportState) -> Option<String> {
    match state {
        ImportState::Done { folders, requests } => Some(format!(
            "Imported {requests} request(s) into {}",
            folders.join(", ")
        )),
        ImportState::Failed(why) => Some(why.clone()),
        _ => None,
    }
}

// A wrapped line of text, findable by `id`, in `color` or the default text color.
fn line(id: impl Into<ElementId>, text: String, color: Option<Hsla>) -> impl IntoElement + Styled {
    div()
        .id(id)
        .test_support()
        .aria_label(text.clone())
        .whitespace_normal()
        .when_some(color, |d, c| d.text_color(c))
        .child(text)
}

impl Focusable for CaptureView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CaptureView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.inputs.is_none() {
            self.inputs = Some(CaptureInputs::new(&self.model, window, cx));
        }
        let action = self.action(cx);
        let m = self.model.read(cx);
        let settings = m.settings().clone();
        // The settings lock from Start until the proxy has stopped, so what they show is what
        // the running proxy uses.
        let locked = !matches!(
            m.state(),
            CaptureState::Idle | CaptureState::Stopped | CaptureState::Failed(_)
        );
        let allow = self.switch(
            "capture-allow-non-loopback",
            "Allow non-loopback",
            settings.allow_non_loopback,
            locked,
            |s| &mut s.allow_non_loopback,
        );
        let insecure = self.switch(
            "capture-insecure",
            "Skip upstream certificate checks",
            settings.insecure,
            locked,
            |s| &mut s.insecure,
        );
        let intercept = self.switch(
            "capture-intercept",
            "Decrypt HTTPS for hosts",
            settings.intercept,
            locked,
            |s| &mut s.intercept,
        );
        let Some(inputs) = self.inputs.as_ref() else {
            return div().into_any_element();
        };
        let input = |state: &Entity<InputState>, id: &'static str, locked: bool| {
            ui::padded_input(
                Input::new(state)
                    .hidden_tokens()
                    .unmarked_badge(id, state, cx)
                    .id(id)
                    .w(style::FORM_INPUT_WIDTH)
                    .disabled(locked)
                    .bg(ui::field_fill(locked, cx)),
                state,
            )
        };
        let field = |state: &Entity<InputState>, id: &'static str| input(state, id, locked);
        let theme = cx.theme();
        let (danger, muted) = (theme.danger, theme.muted_foreground);
        let status = match m.state() {
            CaptureState::Running(addr) => {
                let addr = format!("http://{addr}");
                // Only a run that made a CA decrypts, and the locked settings name its hosts.
                let hosts = m.ca_file().map(|_| {
                    let hosts = settings
                        .intercept_hosts
                        .split(|c: char| c == ',' || c.is_whitespace());
                    hosts
                        .filter(|h| !h.is_empty())
                        .collect::<Vec<_>>()
                        .join(", ")
                });
                let text = format!(
                    "Capturing on {addr}. {}",
                    how_to(&addr, settings.upstream.trim(), hosts.as_deref())
                );
                Some(line("capture-address", text, None))
            }
            CaptureState::Failed(why) => Some(line("capture-error", why.clone(), Some(danger))),
            _ => None,
        };
        // The CA line holds while the file exists; its recipes need the address, so only a
        // running proxy lists them.
        let ca = m.ca_file().map(|file| {
            let path = file.to_string_lossy().into_owned();
            let recipes = match (m.state(), m.spki_pin()) {
                (CaptureState::Running(addr), Some(pin)) => {
                    capture::trust_recipes(file, pin, *addr)
                }
                _ => Vec::new(),
            };
            let copy = Button::new("capture-ca-copy")
                .solid_ring(cx)
                .label("Copy path")
                .on_click({
                    let path = path.clone();
                    move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(path.clone()))
                });
            v_flex()
                .w_full()
                .flex_none()
                .gap_1()
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .child(
                            line(
                                "capture-ca-path",
                                format!(
                                    "CA for this capture (it expires within a day and is deleted on stop): {path}"
                                ),
                                None,
                            )
                            .flex_1()
                            .min_w_0(),
                        )
                        .child(copy),
                )
                .child(
                    v_flex()
                        .id("capture-recipes")
                        .test_support()
                        .w_full()
                        .gap_1()
                        .text_size(style::TEXT_SMALL)
                        .children(recipes.into_iter().enumerate().map(|(i, r)| {
                            line(("capture-recipe", i), recipe_line(&r), Some(muted))
                        })),
                )
        });
        let rows = (m.rows().iter().enumerate()).map(|(i, row)| {
            let color = match row.kind {
                RowKind::Exchange | RowKind::Intercepted => None,
                RowKind::Tunnel => Some(muted),
                RowKind::Failed | RowKind::Refused => Some(danger),
                RowKind::Warning => Some(theme.warning),
            };
            div()
                .id(("capture-row", i))
                .test_support()
                .aria_label(row.text.clone())
                .whitespace_normal()
                .when_some(color, |d, c| d.text_color(c))
                .child(row.text.clone())
        });
        let import = m.can_import().then(|| {
            let (model, folder) = (self.model.clone(), inputs.folder.clone());
            option_row()
                .child(option_slot(
                    Some(option_label(
                        "capture-import-folder-label",
                        "Into folder",
                        cx,
                    )),
                    input(&inputs.folder, "capture-import-folder", false),
                ))
                .child(
                    Button::new("capture-import")
                        .solid_ring(cx)
                        .label("Import into the collection")
                        .on_click(move |_, _, cx| {
                            let into = folder.read(cx).value().to_string();
                            model.update(cx, |m, cx| m.import(&into, cx));
                        }),
                )
        });
        let result = import_text(m.import_state()).map(|text| {
            let failed = matches!(m.import_state(), ImportState::Failed(_));
            line("capture-import-result", text, failed.then_some(danger))
        });
        v_flex()
            .id("capture")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .p(style::PANE_INSET)
            .pl(style::tab_content_inset(window))
            .pt(style::tab_content_inset(window))
            .gap_2()
            .child(h_flex().w_full().flex_none().justify_end().child(action))
            .child(
                option_row()
                    .child(option_slot(
                        Some(option_label("capture-bind-label", "Listen address", cx)),
                        field(&inputs.bind, "capture-bind"),
                    ))
                    .child(option_slot(
                        Some(option_label("capture-port-label", "Port", cx)),
                        field(&inputs.port, "capture-port"),
                    ))
                    .child(allow),
            )
            .child(
                option_row()
                    .child(option_slot(
                        Some(option_label("capture-upstream-label", "Upstream", cx)),
                        field(&inputs.upstream, "capture-upstream"),
                    ))
                    .child(insecure),
            )
            .child(
                option_row()
                    .child(intercept)
                    .child(field(&inputs.intercept_hosts, "capture-intercept-hosts")),
            )
            .child(
                option_row()
                    .child(option_slot(
                        Some(option_label("capture-body-bytes-label", "Body limit", cx)),
                        field(&inputs.body_bytes, "capture-body-bytes"),
                    ))
                    .child(option_slot(
                        Some(option_label(
                            "capture-max-entries-label",
                            "Most exchanges",
                            cx,
                        )),
                        field(&inputs.max_entries, "capture-max-entries"),
                    ))
                    .child(option_slot(
                        Some(option_label("capture-max-bytes-label", "Most bytes", cx)),
                        field(&inputs.max_bytes, "capture-max-bytes"),
                    )),
            )
            .child(
                line("capture-note", NOTE.to_owned(), Some(muted))
                    .flex_none()
                    .text_size(style::TEXT_SMALL),
            )
            .children(status)
            .children(ca)
            .children(import)
            .children(result)
            .child(
                v_flex()
                    .id("capture-rows")
                    .test_support()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .pr(style::SCROLLBAR_GUTTER)
                    .overflow_y_scroll()
                    .track_scroll(&self.rows_scroll)
                    .gap_1()
                    .font_family(theme.mono_font_family.clone())
                    .text_size(theme.mono_font_size)
                    .children(rows),
            )
            .into_any_element()
    }
}
