//! The collection's Protobuf section: the proto files and import paths gRPC requests load.

use std::path::{Component, Path, PathBuf};

use apinata_core::{ImportPath, ProtobufConfig, collection_relative};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ElementId, EventEmitter, PathPromptOptions, SharedString, TestSupportExt as _, Window, div,
};

use crate::command::Edit;
use crate::section::SectionEdit;
use crate::ui::SolidRing as _;
use crate::{style, ui};

/// The note shown after a pick outside the collection folder.
const REFUSED: &str = "Pick a file or folder inside the collection folder.";

/// `picked` as `config.protobuf` stores it: relative to `root` with `/` separators, or `None`
/// when it is the root itself or lies outside it.
pub fn proto_relative(root: &Path, picked: &Path) -> Option<String> {
    // The shared helper hands back the picked path unchanged when it is not inside the root,
    // and its prefix match is textual, so a `..` part can still lead out; only plain names pass.
    let rel = collection_relative(root, picked);
    let plain = Path::new(&rel)
        .components()
        .all(|c| matches!(c, Component::Normal(_)));
    plain.then(|| rel.replace('\\', "/"))
}

/// The Protobuf section.
pub struct ProtobufSection {
    root: PathBuf,
    config: ProtobufConfig,
    // Set by a pick outside the collection, cleared by the next good pick or changed settings.
    refused: bool,
}

impl EventEmitter<SectionEdit> for ProtobufSection {}

impl ProtobufSection {
    /// An empty section for the collection at `root`.
    pub fn new(root: PathBuf, _window: &mut Window, _cx: &mut Context<Self>) -> Self {
        ProtobufSection {
            root,
            config: ProtobufConfig::default(),
            refused: false,
        }
    }

    /// Shows `config` from a snapshot without emitting an edit.
    pub fn load(&mut self, config: &ProtobufConfig, _window: &mut Window, cx: &mut Context<Self>) {
        // Every workspace change reloads, so only new protobuf settings retire the refusal note.
        if self.config != *config {
            self.config.clone_from(config);
            self.refused = false;
        }
        cx.notify();
    }

    /// Whether `edit`, which this section sent, was built from settings a load has since
    /// replaced.
    pub fn lags(&self, edit: &Edit) -> bool {
        matches!(edit, Edit::Protobuf(sent) if *sent != self.config)
    }

    // Asks for one proto file, or one import folder, and adds it when it lies inside the
    // collection and is not listed yet. A cancelled prompt does nothing.
    fn browse(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        let reply = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: None,
        });
        let action = if folder {
            "choose an import folder"
        } else {
            "choose a proto file"
        };
        cx.spawn_in(window, async move |this, cx| {
            let Some(path) = crate::file_dialog::picked_one(reply, action, cx).await else {
                return;
            };
            let _ = this.update(cx, |this, cx| this.add(folder, &path, cx));
        })
        .detach();
    }

    fn add(&mut self, folder: bool, picked: &Path, cx: &mut Context<Self>) {
        let Some(rel) = proto_relative(&self.root, picked) else {
            self.refused = true;
            cx.notify();
            return;
        };
        self.refused = false;
        let listed = if folder {
            self.config.import_paths.iter().any(|p| p.path == rel)
        } else {
            self.config.proto_files.contains(&rel)
        };
        if listed {
            cx.notify();
            return;
        }
        if folder {
            self.config.import_paths.push(ImportPath::new(rel, true));
        } else {
            self.config.proto_files.push(rel);
        }
        self.emit(cx);
    }

    fn remove_file(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.config.proto_files.len() {
            self.config.proto_files.remove(ix);
            self.emit(cx);
        }
    }

    fn remove_import(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.config.import_paths.len() {
            self.config.import_paths.remove(ix);
            self.emit(cx);
        }
    }

    fn set_import_enabled(&mut self, ix: usize, on: bool, cx: &mut Context<Self>) {
        if let Some(entry) = self.config.import_paths.get_mut(ix) {
            entry.enabled = on;
            self.emit(cx);
        }
    }

    fn emit(&mut self, cx: &mut Context<Self>) {
        cx.emit(SectionEdit::new(Edit::Protobuf(self.config.clone())));
        cx.notify();
    }
}

// One listed path: its text, found by `id`, filling the row.
fn path_text(id: ElementId, path: &str) -> impl IntoElement {
    let text = SharedString::from(path.to_owned());
    div()
        .id(id)
        .test_support()
        .aria_label(text.clone())
        .flex_1()
        .min_w_0()
        .truncate()
        .child(text)
}

fn note(id: &'static str, text: &'static str, danger: bool, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    div()
        .id(id)
        .test_support()
        .aria_label(text)
        .text_size(style::TEXT_SMALL)
        .text_color(if danger {
            theme.danger
        } else {
            theme.muted_foreground
        })
        .child(text)
}

impl Render for ProtobufSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let row = |id: ElementId| {
            h_flex()
                .id(id)
                .h(style::ROW_HEIGHT)
                .gap(style::SPACE_2)
                .items_center()
                .w_full()
        };
        let remove = |id: ElementId, tip: &str, cx: &App| {
            ui::icon_button(id, IconName::Close, tip, None, cx).tab_stop(false)
        };
        let files = self
            .config
            .proto_files
            .iter()
            .enumerate()
            .map(|(ix, path)| {
                row(("protobuf-file-row", ix).into())
                    .child(path_text(("protobuf-file", ix).into(), path))
                    .child(
                        remove(("protobuf-file-remove", ix).into(), "Remove proto file", cx)
                            .on_click(cx.listener(move |this, _, _, cx| this.remove_file(ix, cx))),
                    )
            })
            .collect::<Vec<_>>();
        let imports = self
            .config
            .import_paths
            .iter()
            .enumerate()
            .map(|(ix, entry)| {
                row(("protobuf-import-row", ix).into())
                    .child(
                        ui::checkbox(("protobuf-import-enabled", ix), entry.enabled)
                            .tab_stop(false)
                            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                                this.set_import_enabled(ix, *on, cx)
                            })),
                    )
                    .child(path_text(("protobuf-import", ix).into(), &entry.path))
                    .child(
                        remove(
                            ("protobuf-import-remove", ix).into(),
                            "Remove import path",
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.remove_import(ix, cx))),
                    )
            })
            .collect::<Vec<_>>();
        let add =
            |id: &'static str, label: &'static str, folder: bool, cx: &mut Context<Self>| {
                h_flex().child(Button::new(id).solid_ring(cx).label(label).on_click(
                    cx.listener(move |this, _, window, cx| this.browse(folder, window, cx)),
                ))
            };
        v_flex()
            .gap(style::SPACE_2)
            .child(ui::form_heading("protobuf-files-heading", "Proto files"))
            .child(note(
                "protobuf-files-note",
                "gRPC requests in this collection can load their methods from these files.",
                false,
                cx,
            ))
            .children(files)
            .child(add("protobuf-add-file", "Add proto file", false, cx))
            .child(ui::form_heading("protobuf-imports-heading", "Import paths"))
            .child(note(
                "protobuf-imports-note",
                "Folders searched for the files a proto file imports.",
                false,
                cx,
            ))
            .children(imports)
            .child(add("protobuf-add-import", "Add import path", true, cx))
            .when(self.refused, |el| {
                el.child(note("protobuf-refused", REFUSED, true, cx))
            })
    }
}
