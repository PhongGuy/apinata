//! The "AI access" settings of a collection: its trusted and denied hosts from the per-user
//! trust file, which this view edits in place.

use crate::hidden_tokens::HiddenTokens as _;
use crate::ui::SolidRing as _;
use std::path::{Path, PathBuf};

use apinata_core::{TrustError, TrustStore, typed_host};
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Entity, Result, Subscription, TestSupportExt, Window, div,
};

use crate::app::AppState;
use crate::approval_prompt::untrusted_text;
use crate::{style, ui};

/// What the lists govern, so trusting nothing never looks like a broken send.
pub const HOSTS_NOTE: &str = "These lists only apply to requests an AI assistant sends through the MCP server: a trusted host goes through, a denied one is refused, and any other remote host is refused until you approve it in the app. Requests you send from the app are not checked against these lists.";

/// The one-line summary at the top of the tab.
pub const HOSTS_SUMMARY: &str = "Hosts an AI assistant may call without asking.";

/// Why the tab has no Save: the lists live in the per-user trust file, not the collection.
pub const HOSTS_SAVED_NOTE: &str = "Changes apply at once. The lists are kept for you on this computer, not in the collection's files.";

/// Why no host is trusted while the denied list holds an entry that names no host.
pub const HOSTS_PAUSED: &str =
    "Trusted hosts are paused until you remove the denied entry that names no host.";

/// Shows one collection's lists from the trust file; typing a host or URL and pressing Enter
/// or Add trusts its host, Add to denied denies it, and each listed host has a remove button.
pub struct TrustedHostsView {
    trust_file: PathBuf,
    root: PathBuf,
    trusted: Vec<String>,
    denied: Vec<String>,
    unreadable: Vec<String>,
    error: Option<String>,
    input: Entity<InputState>,
    _subs: Vec<Subscription>,
}

impl TrustedHostsView {
    /// A view of the lists for the collection at `root` in `trust_file`, following the
    /// app's approvals when `AppState` is set so decisions made in the modal appear.
    pub fn new(
        trust_file: PathBuf,
        root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = crate::hidden_tokens::input(window, cx, |s| s.placeholder("Host or URL"));
        let mut subs =
            vec![
                cx.subscribe_in(&input, window, |this, _, e: &InputEvent, window, cx| {
                    if matches!(e, InputEvent::PressEnter { .. }) {
                        this.add_typed(false, window, cx);
                    }
                }),
            ];
        if let Some(state) = cx.try_global::<AppState>() {
            let approvals = state.approvals.clone();
            subs.push(cx.observe(&approvals, |this, _, cx| this.reload(cx)));
        }
        let mut view = TrustedHostsView {
            trust_file,
            root,
            trusted: Vec::new(),
            denied: Vec::new(),
            unreadable: Vec::new(),
            error: None,
            input,
            _subs: subs,
        };
        view.reload(cx);
        view
    }

    /// This collection's trusted hosts, in the store's order.
    pub fn trusted(&self) -> &[String] {
        &self.trusted
    }

    /// This collection's denied hosts, in the store's order.
    pub fn denied(&self) -> &[String] {
        &self.denied
    }

    /// This collection's denied entries that name no host, as written.
    pub fn unreadable(&self) -> &[String] {
        &self.unreadable
    }

    /// The last load or write error, if any.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Re-reads the trust file; a file that fails to load shows its error and empty lists.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        match TrustStore::load(&self.trust_file) {
            Ok(store) => {
                self.trusted = store.trusted(&self.root);
                self.denied = store.denied(&self.root);
                self.unreadable = store.unreadable_denied(&self.root);
                self.error = None;
            }
            Err(e) => {
                self.trusted.clear();
                self.denied.clear();
                self.unreadable.clear();
                self.error = Some(e.to_string());
            }
        }
        cx.notify();
    }

    // Trusts or denies the typed host, or a pasted URL's host, and clears the input; anything
    // else shows why instead.
    fn add_typed(&mut self, deny: bool, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.input.read(cx).value().to_string();
        let host = match typed_host(&typed) {
            Ok(host) => host,
            Err(message) => {
                self.error = Some(message);
                cx.notify();
                return;
            }
        };
        let edit = |store: &mut TrustStore, root: &Path| {
            if deny {
                store.deny(root, &host)
            } else {
                store.trust(root, &host)
            }
        };
        if self.write(edit, cx) {
            (self.input).update(cx, |s, cx| s.set_value("", window, cx));
        }
    }

    // Reloads the store right before applying `edit` so entries written elsewhere survive;
    // a store that fails to load, or a host the store refuses, writes nothing.
    fn write(
        &mut self,
        edit: impl FnOnce(&mut TrustStore, &Path) -> Result<(), TrustError>,
        cx: &mut Context<Self>,
    ) -> bool {
        let written = TrustStore::load(&self.trust_file).and_then(|mut store| {
            edit(&mut store, &self.root)?;
            store.save()
        });
        match written {
            Ok(()) => {
                self.reload(cx);
                true
            }
            Err(e) => {
                self.error = Some(e.to_string());
                cx.notify();
                false
            }
        }
    }
}

// Takes a host off the trusted list alone: the file may deny it by now, and that must stand.
fn remove_trusted(store: &mut TrustStore, root: &Path, host: &str) {
    store.untrust(root, host);
}

// Takes a denied host off the lists.
fn remove_denied(store: &mut TrustStore, root: &Path, host: &str) {
    store.remove(root, host);
}

// Takes an unreadable denied entry off the list. Once it is gone from the file its text may
// parse to another denied host, whose refusal must stand.
fn remove_unreadable(store: &mut TrustStore, root: &Path, raw: &str) {
    if store.unreadable_denied(root).iter().any(|r| r == raw) {
        store.remove(root, raw);
    }
}

// A listed entry as shown: through `untrusted_text`, since the trust file can be hand-edited,
// with words standing in for one that would show nothing.
fn entry_text(entry: &str) -> String {
    let shown = untrusted_text(entry);
    if shown.trim().is_empty() {
        "(blank entry)".to_owned()
    } else {
        shown
    }
}

// One list's rows: each entry beside a button that applies `take_off` to exactly that entry.
fn host_rows(
    hosts: &[String],
    kind: &'static str,
    remove: &'static str,
    take_off: fn(&mut TrustStore, &Path, &str),
    cx: &mut Context<TrustedHostsView>,
) -> Vec<AnyElement> {
    hosts
        .iter()
        .enumerate()
        .map(|(ix, host)| {
            let target = host.clone();
            h_flex()
                .gap_2()
                .child(div().id((kind, ix)).test_support().child(entry_text(host)))
                .child(
                    Button::new((remove, ix))
                        .solid_ring(cx)
                        .label("Remove")
                        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                            // The next host moves up under the pointer, so the second half
                            // of a double click must not remove it too.
                            if event.click_count() > 1 {
                                return;
                            }
                            let host = target.clone();
                            this.write(
                                |store, root| {
                                    take_off(store, root, &host);
                                    Ok(())
                                },
                                cx,
                            );
                        })),
                )
                .into_any_element()
        })
        .collect()
}

/// A muted line standing in for a list with no hosts.
fn empty_row(id: &'static str, text: &'static str, cx: &App) -> impl IntoElement {
    div()
        .id(id)
        .test_support()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

impl Render for TrustedHostsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let trusted = host_rows(
            &self.trusted,
            "trusted-host",
            "trusted-remove",
            remove_trusted,
            cx,
        );
        let mut denied = host_rows(
            &self.denied,
            "denied-host",
            "denied-remove",
            remove_denied,
            cx,
        );
        denied.extend(host_rows(
            &self.unreadable,
            "denied-raw",
            "denied-raw-remove",
            remove_unreadable,
            cx,
        ));
        let add = h_flex()
            .gap_2()
            .child(ui::padded_input(
                Input::new(&self.input)
                    .hidden_tokens()
                    .unmarked_badge("hosts-add", &self.input, cx)
                    .id("hosts-add")
                    .w(style::WIDE_INPUT_WIDTH)
                    .max_w_full()
                    .bg(ui::field_fill(false, cx)),
                &self.input,
            ))
            .child(
                Button::new("hosts-add-button")
                    .solid_ring(cx)
                    .label("Add")
                    .on_click(cx.listener(|this, _, window, cx| this.add_typed(false, window, cx))),
            )
            .child(
                Button::new("hosts-deny-button")
                    .solid_ring(cx)
                    .label("Add to denied")
                    .on_click(cx.listener(|this, _, window, cx| this.add_typed(true, window, cx))),
            );
        // Each list is a labelled row like every other settings tab, its hosts in the control
        // column.
        let list = |rows: Vec<AnyElement>, empty: Option<AnyElement>| {
            v_flex().gap_2().children(empty).children(rows)
        };
        let trusted_empty = trusted
            .is_empty()
            .then(|| empty_row("trusted-empty", "No trusted hosts yet.", cx).into_any_element());
        let denied_empty = denied
            .is_empty()
            .then(|| empty_row("denied-empty", "No denied hosts.", cx).into_any_element());
        v_flex()
            .id("trusted-hosts")
            .w_full()
            .gap_2()
            .child(ui::form_note("hosts-summary", HOSTS_SUMMARY))
            .child(ui::form_row("hosts-add-row", "Host", add))
            .when_some(self.error.clone(), |el, error| {
                el.child(ui::form_note("hosts-error", untrusted_text(&error)).danger())
            })
            .child(ui::form_note("hosts-note", HOSTS_NOTE))
            .child(ui::form_note("hosts-saved-note", HOSTS_SAVED_NOTE))
            .when(!self.unreadable.is_empty(), |el| {
                el.child(ui::form_note("hosts-paused", HOSTS_PAUSED).danger())
            })
            .child(ui::form_row(
                "trusted-row",
                "Trusted",
                list(trusted, trusted_empty),
            ))
            .child(ui::form_row(
                "denied-row",
                "Denied",
                list(denied, denied_empty),
            ))
    }
}
