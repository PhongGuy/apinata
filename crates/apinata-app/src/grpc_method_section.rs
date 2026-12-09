//! The Method section of a gRPC tab: where the schema comes from, Reflect or Reload, the
//! method picker, and the chosen method's example message.

use gpui_kit::component::button::Button;
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Entity, EventEmitter, Hsla, SharedString, Subscription, TestSupportExt, Window, div,
};

use crate::command::Edit;
use crate::grpc_model::{GrpcModel, SchemaState};
use crate::response_pane::sentence_case;
use crate::section::SectionEdit;
use crate::snapshot::GrpcView;
use crate::style::{self, SPACE_1, SPACE_2};
use crate::ui::{self, IdItem, IdSelect, LockButton as _, SolidRing as _};

/// The source row that stands for server reflection.
const REFLECTION: &str = "Server reflection";

type MethodSelect = SelectState<SearchableVec<IdItem>>;

/// Shows a gRPC item's schema source and method, and edits both.
pub struct GrpcMethodSection {
    model: Entity<GrpcModel>,
    view: Option<GrpcView>,
    proto_files: Vec<String>,
    source: Entity<IdSelect>,
    method: Entity<MethodSelect>,
    // The rows each select was last filled with, so a redraw refills only on a change.
    source_rows: Vec<String>,
    method_rows: Vec<String>,
    _subs: Vec<Subscription>,
}

/// Asks the editor to load the schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrpcMethodEvent {
    /// Reflect or Reload was clicked.
    Load,
}

impl EventEmitter<SectionEdit> for GrpcMethodSection {}
impl EventEmitter<GrpcMethodEvent> for GrpcMethodSection {}

impl GrpcMethodSection {
    /// A section showing `model`'s schema; it shows no item until `load`.
    pub fn new(model: Entity<GrpcModel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let source = cx.new(|cx| SelectState::new(Vec::new(), None, window, cx));
        let method = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::new()), None, window, cx).searchable(true)
        });
        // Only a person's pick in a select writes the file; a pick of what is already saved
        // writes nothing.
        let subs = vec![
            cx.observe_in(&model, window, |this, _, window, cx| this.sync(window, cx)),
            cx.subscribe_in(
                &source,
                window,
                |this, _, event: &SelectEvent<Vec<IdItem>>, _, cx| {
                    if let SelectEvent::Confirm(Some(label)) = event {
                        let proto = (label.as_ref() != REFLECTION).then_some(label.as_ref());
                        let saved = this.view.as_ref().and_then(|v| v.proto_path.as_deref());
                        if proto != saved {
                            this.choose_source(proto, cx);
                        }
                    }
                },
            ),
            cx.subscribe_in(
                &method,
                window,
                |this, _, event: &SelectEvent<SearchableVec<IdItem>>, _, cx| {
                    if let SelectEvent::Confirm(Some(path)) = event {
                        // Without a kind from the schema, the saved method keeps the type it has.
                        let kind = this.model.read(cx).method_kind(path);
                        let same = (this.view.as_ref()).is_some_and(|v| {
                            v.method == path.as_ref() && (kind.is_none() || v.method_type == kind)
                        });
                        if !same {
                            this.choose(path, cx);
                        }
                    }
                },
            ),
        ];
        GrpcMethodSection {
            model,
            view: None,
            proto_files: Vec::new(),
            source,
            method,
            source_rows: Vec::new(),
            method_rows: Vec::new(),
            _subs: subs,
        }
    }

    /// Shows the item's saved method and source, and the collection's proto files to pick from.
    pub fn load(
        &mut self,
        view: &GrpcView,
        proto_files: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.view = Some(view.clone());
        self.proto_files = proto_files.to_vec();
        self.sync(window, cx);
    }

    /// Emits Edit::GrpcMethod with the schema's kind for `path` (None when the schema lacks it).
    pub fn choose(&mut self, path: &str, cx: &mut Context<Self>) {
        let kind = self.model.read(cx).method_kind(path);
        if let Some(view) = &mut self.view {
            view.method = path.to_owned();
            view.method_type = kind;
        }
        cx.emit(SectionEdit::new(Edit::GrpcMethod {
            path: path.to_owned(),
            kind,
        }));
        cx.notify();
    }

    /// Emits Edit::GrpcProtoPath: None is server reflection.
    pub fn choose_source(&mut self, proto: Option<&str>, cx: &mut Context<Self>) {
        if let Some(view) = &mut self.view {
            view.proto_path = proto.map(str::to_owned);
        }
        cx.emit(SectionEdit::new(Edit::GrpcProtoPath(
            proto.map(str::to_owned),
        )));
        cx.notify();
    }

    // Refills both selects from the saved item and the schema, without emitting anything.
    // The saved source and method are offered even when the lists lack them, so they show.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = &self.view else {
            return;
        };
        // A proto file named like the reflection row would read back as reflection, so it is
        // not offered.
        let mut sources = vec![REFLECTION.to_owned()];
        sources.extend(
            self.proto_files
                .iter()
                .filter(|p| *p != REFLECTION)
                .cloned(),
        );
        let shown_source = view.proto_path.clone().unwrap_or_else(|| REFLECTION.into());
        if !sources.contains(&shown_source) {
            sources.push(shown_source.clone());
        }
        let mut methods: Vec<String> = (self.model.read(cx).services().into_iter())
            .flat_map(|s| s.methods.into_iter().map(|m| m.path))
            .collect();
        if !view.method.is_empty() && !methods.contains(&view.method) {
            methods.push(view.method.clone());
        }
        let shown_method: SharedString = view.method.clone().into();
        if self.source_rows != sources {
            let rows = ui::id_items("grpc-source", sources.iter().cloned());
            self.source
                .update(cx, |s, cx| s.set_items(rows, window, cx));
            self.source_rows = sources;
        }
        if self.method_rows != methods {
            let rows: Vec<IdItem> = (methods.iter())
                .map(|p| IdItem::new("grpc-method", p, p.clone()))
                .collect();
            (self.method).update(cx, |s, cx| {
                s.set_items(SearchableVec::new(rows), window, cx)
            });
            self.method_rows = methods;
        }
        let shown_source: SharedString = shown_source.into();
        self.source
            .update(cx, |s, cx| s.set_selected_value(&shown_source, window, cx));
        self.method
            .update(cx, |s, cx| s.set_selected_value(&shown_method, window, cx));
        cx.notify();
    }
}

// A line of small text in `color` under `id`, read out as it reads; `full`, when given, is
// shown on hover as `<id>-tooltip`.
fn note(
    id: &'static str,
    text: impl Into<SharedString>,
    color: Hsla,
    full: Option<String>,
) -> impl IntoElement {
    let text = text.into();
    div()
        .id(id)
        .test_support()
        .aria_label(text.clone())
        .text_size(style::TEXT_SMALL)
        .text_color(color)
        .when_some(full, |d, full| {
            d.tooltip(ui::wrapped_text_tooltip(format!("{id}-tooltip"), full))
        })
        .child(text)
}

impl Render for GrpcMethodSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(view) = &self.view else {
            return div().id("grpc-method-section").into_any_element();
        };
        let state = self.model.read(cx).state();
        let loaded = matches!(state, SchemaState::Loaded { .. });
        let loading = matches!(state, SchemaState::Loading);
        let reflection = view.proto_path.is_none();
        let schema_note = match state {
            SchemaState::Loading => Some("Loading the schema…".into()),
            SchemaState::Failed { message } => Some(sentence_case(message)),
            SchemaState::Loaded { stale: true, .. } => {
                Some("The URL, environment or proto files changed; reload the schema.".into())
            }
            SchemaState::None if reflection => {
                Some("Reflect to list the server's methods.".to_owned())
            }
            _ => None,
        };
        let failed = matches!(state, SchemaState::Failed { .. });
        let detail = self.model.read(cx).failure_detail().map(str::to_owned);
        let muted = cx.theme().muted_foreground;
        let source_label = view.proto_path.as_deref().unwrap_or(REFLECTION).to_owned();
        let has_method = loaded && self.model.read(cx).method_kind(&view.method).is_some();
        let missing = loaded && !view.method.is_empty() && !has_method;
        let example = has_method
            .then(|| self.model.read(cx).example_for(&view.method))
            .flatten();
        let load = Button::new("grpc-load")
            .solid_ring(cx)
            .small()
            .label(if reflection && !loaded {
                "Reflect"
            } else {
                "Reload"
            })
            .lock(loading, cx)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(GrpcMethodEvent::Load)));
        // The source label wraps its select, so the picked source is read out once and drawn once.
        let source = div()
            .id("grpc-source-label")
            .test_support()
            .aria_label(source_label)
            .w(style::FORM_STACK_WIDTH)
            .child(
                Select::new(&self.source)
                    .id("grpc-source")
                    .accessibility_label("Source")
                    .small(),
            );
        let method = Select::new(&self.method)
            .id("grpc-method")
            .accessibility_label("Method")
            .search_placeholder("Search methods")
            .placeholder("Pick a method")
            .small();
        v_flex()
            .id("grpc-method-section")
            .w_full()
            .gap(SPACE_2)
            .child(h_flex().gap(SPACE_2).child(source).child(load))
            .children(schema_note.map(|text| {
                let color = if failed { cx.theme().danger } else { muted };
                note("grpc-schema-note", text, color, detail)
            }))
            .child(
                v_flex()
                    .gap(SPACE_1)
                    .child(div().w(style::FORM_STACK_WIDTH).child(method))
                    .children(missing.then(|| {
                        note("grpc-method-note", "Not in the loaded schema", muted, None)
                    })),
            )
            .children(example.map(|json| {
                div()
                    .id("grpc-example")
                    .test_support()
                    .aria_label(json.clone())
                    .w_full()
                    .p(SPACE_2)
                    .rounded(cx.theme().radius)
                    .bg(cx.theme().muted)
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(style::TEXT_SMALL)
                    .whitespace_normal()
                    .child(json)
            }))
            .children(view.runs_nothing.then(|| {
                note(
                    "grpc-runs-nothing",
                    "Scripts and assertions don't run on gRPC requests yet.",
                    muted,
                    None,
                )
            }))
            .into_any_element()
    }
}
