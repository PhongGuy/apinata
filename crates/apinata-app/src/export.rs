//! Export to Postman, OpenAPI or HTML documentation: ask where to save, export the collection's
//! saved files off the UI thread, write the file atomically and toast what was not carried over.
//! One environment exports the same way, as a Postman environment; every environment of a
//! collection or of the global set goes to a chosen folder, one file each.

use crate::ui::SolidRing as _;
use std::path::{Path, PathBuf};

use apinata_core::export::{ExportNote, ExportNoteKind};
use apinata_core::{Collection, GlobalEnvironments, IgnorePolicy, OpenOptions};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{Sizable as _, WindowExt as _};
use gpui_kit::{
    App, AppContext as _, Entity, IntoElement as _, ParentElement as _, PathPromptOptions,
    Styled as _, Window,
};

use crate::ui;
use crate::workspace::Workspace;

/// The file format an export writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    /// Postman v2.1 collection JSON.
    Postman {
        /// Write scripts as they are instead of translating them to Postman's script API.
        keep_scripts: bool,
    },
    /// OpenAPI 3.1, JSON or YAML by the chosen file's extension.
    OpenApi,
    /// One HTML documentation page.
    Html,
}

/// The save dialog's suggested name: the sanitized collection name plus the Postman suffix.
pub fn default_file_name(collection_name: &str) -> String {
    format!(
        "{}.postman_collection.json",
        apinata_core::export::file_stem(collection_name)
    )
}

/// The OpenAPI save dialog's suggested name: the sanitized collection name plus `.openapi.json`.
pub fn openapi_file_name(collection_name: &str) -> String {
    format!(
        "{}.openapi.json",
        apinata_core::export::file_stem(collection_name)
    )
}

/// The HTML save dialog's suggested name: the sanitized collection name plus `.docs.html`.
pub fn html_file_name(collection_name: &str) -> String {
    format!(
        "{}.docs.html",
        apinata_core::export::file_stem(collection_name)
    )
}

/// The environment save dialog's suggested name: the sanitized environment name plus the Postman
/// environment suffix.
pub fn environment_file_name(name: &str) -> String {
    format!(
        "{}.postman_environment.json",
        apinata_core::export::file_stem(name)
    )
}

/// The toast after an environment export; `dirty` notes that unsaved edits were left out.
pub fn environment_exported_message(path: &Path, dirty: bool) -> String {
    let shown = path.display();
    if dirty {
        format!("Exported to {shown} (unsaved edits not included)")
    } else {
        format!("Exported to {shown}")
    }
}

/// The toast after exporting `count` environments to the folder `dir`; `dirty` notes that
/// unsaved edits were left out.
pub fn environments_exported_message(dir: &Path, count: usize, dirty: bool) -> String {
    let noun = if count == 1 {
        "environment"
    } else {
        "environments"
    };
    let done = format!("Exported {count} {noun} to {}", dir.display());
    if dirty {
        format!("{done} (unsaved edits not included)")
    } else {
        done
    }
}

/// The toast after a successful export, naming the file: how many items were not carried
/// over, or, when nothing was lost, how many were changed to fit.
pub fn exported_message(file: &Path, notes: &[ExportNote]) -> String {
    let shown = file_name(file);
    match (
        count(notes, ExportNoteKind::Lost),
        count(notes, ExportNoteKind::Changed),
    ) {
        (0, 0) => format!("Exported to {shown}"),
        (0, 1) => format!("Exported to {shown} (1 item changed to fit)"),
        (0, n) => format!("Exported to {shown} ({n} items changed to fit)"),
        (1, _) => format!("Exported to {shown} (1 item not carried over)"),
        (n, _) => format!("Exported to {shown} ({n} items not carried over)"),
    }
}

/// The export report's summary: how many items `file` could not carry, or that everything was
/// carried with some changed to fit.
pub fn report_summary(file: &Path, notes: &[ExportNote]) -> String {
    let shown = file_name(file);
    match (
        count(notes, ExportNoteKind::Lost),
        count(notes, ExportNoteKind::Changed),
    ) {
        (0, 1) => format!("Everything was carried over to {shown}; 1 item was changed to fit."),
        (0, n) => format!("Everything was carried over to {shown}; {n} items were changed to fit."),
        (1, _) => format!("1 item was not carried over to {shown}."),
        (n, _) => format!("{n} items were not carried over to {shown}."),
    }
}

/// The report's sections, "Left out" then "Changed", each only when it has notes, with each
/// kind of note as one line over its places, as [`crate::import_report::kind_lines`] writes it.
pub fn report_groups(notes: &[ExportNote]) -> Vec<(Option<&'static str>, Vec<String>)> {
    [
        ("Left out", ExportNoteKind::Lost),
        ("Changed", ExportNoteKind::Changed),
    ]
    .into_iter()
    .filter_map(|(heading, kind)| {
        let lines =
            crate::import_report::kind_lines(notes.iter().filter(|n| n.kind == kind).map(|n| {
                crate::import_report::KindNote {
                    detail: &n.detail,
                    place: n.source.clone(),
                    file: None,
                }
            }));
        (!lines.is_empty()).then_some((Some(heading), lines))
    })
    .collect()
}

// The file's own name; the folder is one click away in the toast.
fn file_name(file: &Path) -> String {
    file.file_name().map_or_else(
        || file.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

fn count(notes: &[ExportNote], kind: ExportNoteKind) -> usize {
    notes.iter().filter(|n| n.kind == kind).count()
}

/// How long a toast for an export with a report shows, three times the kit's own timeout.
pub const EXPORT_TOAST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// The id type of every export's toast; its key counts the session's exports.
pub struct ExportToast;

gpui_kit::actions!(
    apinata,
    [
        /// Opens the report of this session's most recent export, if it left one.
        ShowLastExportReport
    ]
);

// A report's summary and its groups, as `import_report::open_report` takes them.
type Report = (String, Vec<(Option<&'static str>, Vec<String>)>);

// The session's most recent export: how many have toasted, and its report, None when it
// carried everything over unchanged.
#[derive(Default)]
struct LastExport {
    count: u64,
    report: Option<Report>,
}

impl gpui_kit::Global for LastExport {}

/// Whether this session's most recent export left a report to reopen.
pub fn has_last_report(cx: &App) -> bool {
    cx.try_global::<LastExport>()
        .is_some_and(|l| l.report.is_some())
}

/// Opens the report of this session's most recent export; does nothing if it left none.
pub fn open_last_report(window: &mut Window, cx: &mut App) {
    let report = cx.try_global::<LastExport>().and_then(|l| l.report.clone());
    if let Some((summary, groups)) = report {
        crate::import_report::open_report("Export report", REPORT_IDS, summary, groups, window, cx);
    }
}

// Toasts a finished export and keeps its report for the palette. A toast with a report stays
// longer than the kit's fixed timeout allows, so it turns that off and a timer closes it.
fn show_exported(path: &Path, notes: Vec<ExportNote>, window: &mut Window, cx: &mut App) {
    let report = (!notes.is_empty()).then(|| (report_summary(path, &notes), report_groups(&notes)));
    let last = cx.default_global::<LastExport>();
    last.count += 1;
    last.report = report.clone();
    let key = gpui_kit::ElementId::from(last.count as usize);
    window.push_notification(
        exported_toast(
            path,
            exported_message(path, &notes),
            report.clone(),
            key.clone(),
        ),
        cx,
    );
    if report.is_none() {
        return;
    }
    window
        .spawn(cx, async move |cx| {
            cx.background_executor().timer(EXPORT_TOAST_TIMEOUT).await;
            cx.update(|window, cx| window.remove_notification1::<ExportToast>(key, cx))
                .ok();
        })
        .detach();
}

// The toast after a collection export, with a button that shows the file in its folder. When
// the export left a report, "Show details" opens it, so the reader can judge the file before
// sharing it.
fn exported_toast(
    path: &Path,
    message: String,
    details: Option<Report>,
    key: gpui_kit::ElementId,
) -> Notification {
    let toast = ui::info_toast(message)
        .id1::<ExportToast>(key)
        .autohide(details.is_none());
    let folder = path.parent().map(Path::to_path_buf).unwrap_or_default();
    toast.content(move |_, _, cx| {
        let this = cx.entity();
        let details = details.clone().map(|(summary, groups)| {
            let this = this.clone();
            Button::new("export-details")
                .solid_ring(cx)
                .ghost()
                .small()
                .label("Show details")
                .on_click(move |_, window, cx| {
                    this.update(cx, |n, cx| n.dismiss(window, cx));
                    crate::import_report::open_report(
                        "Export report",
                        REPORT_IDS,
                        summary.clone(),
                        groups.clone(),
                        window,
                        cx,
                    );
                })
        });
        let folder = folder.clone();
        let show = Button::new("export-show-folder")
            .solid_ring(cx)
            .ghost()
            .small()
            .label("Show in file manager")
            .on_click(move |_, window, cx| {
                this.update(cx, |n, cx| n.dismiss(window, cx));
                if !crate::open_external::open_path(&folder, cx) {
                    let failure = crate::ui::error_toast("Could not open the file manager");
                    window.push_notification(failure, cx);
                }
            });
        gpui_kit::component::h_flex()
            .mt(crate::style::SPACE_2)
            .gap(crate::style::SPACE_2)
            .children(details)
            .child(show)
            .into_any_element()
    })
}

const REPORT_IDS: crate::import_report::ReportIds = crate::import_report::ReportIds {
    summary: "export-summary",
    group: "export-group",
    note: "export-note",
    scroll: "export-report-scroll",
    close: "export-report-close",
};

/// Writes the export atomically; the error names the file in plain words, as the CLI's does.
pub fn write_export(path: &Path, bytes: &[u8]) -> Result<(), String> {
    apinata_core::export::write_atomic(path, bytes).map_err(|e| e.to_string())
}

/// Prompts for a target file, starting in the collection's parent directory, then exports the
/// collection at `root` there in `format` and toasts the outcome.
pub fn export_collection(
    workspace: &Entity<Workspace>,
    root: &Path,
    format: ExportFormat,
    window: &mut Window,
    cx: &mut App,
) {
    if crate::scratch::refuse(workspace, root, window, cx) {
        return;
    }
    let name = workspace.read(cx).collection_name(root, cx);
    let dir = root
        .parent()
        .map(Path::to_path_buf)
        .or_else(dirs::home_dir)
        .unwrap_or_default();
    let file_name = match format {
        ExportFormat::Postman { .. } => default_file_name(&name),
        ExportFormat::OpenApi => openapi_file_name(&name),
        ExportFormat::Html => html_file_name(&name),
    };
    let reply = cx.prompt_for_new_path(&dir, Some(file_name.as_str()));
    let root = root.to_path_buf();
    window
        .spawn(cx, async move |cx| {
            let Some(path) = crate::file_dialog::picked(reply, "export the collection", cx).await
            else {
                return;
            };
            // Saved files only, opened fresh off the UI thread, as the actor's plan_saved does.
            let job = cx.background_spawn(async move {
                let options = OpenOptions::new().ignore(IgnorePolicy::BrunoApp);
                let collection =
                    Collection::open_with(&root, &options).map_err(|e| e.to_string())?;
                let (text, notes) = match format {
                    ExportFormat::Postman { keep_scripts } => {
                        let options =
                            apinata_core::export::PostmanOptions::new().keep_scripts(keep_scripts);
                        let out = apinata_core::export::postman_with(&collection, &options);
                        (out.json, out.notes)
                    }
                    ExportFormat::OpenApi => {
                        let out = apinata_core::export::openapi(&collection);
                        // The chosen file name decides the syntax, so renaming to .yaml is enough.
                        let text = if apinata_core::export::is_yaml_path(&path) {
                            out.yaml()?
                        } else {
                            out.json.clone()
                        };
                        (text, out.notes)
                    }
                    ExportFormat::Html => {
                        let out = apinata_core::export::html(&collection);
                        (out.html, out.notes)
                    }
                };
                write_export(&path, text.as_bytes())?;
                Ok::<_, String>((path, notes))
            });
            let outcome = job.await;
            cx.update(|window, cx| match outcome {
                Ok((path, notes)) => show_exported(&path, notes, window, cx),
                Err(e) => {
                    let note =
                        crate::ui::error_toast(format!("Could not export the collection: {e}"));
                    window.push_notification(note, cx);
                }
            })
            .ok();
        })
        .detach();
}

/// Prompts for a target file, starting in the collection's parent directory, then writes the
/// saved environment `name` of the collection at `root` there as Postman environment JSON and
/// toasts the outcome; `dirty` adds a note that unsaved edits were not included.
pub fn export_environment(root: &Path, name: &str, dirty: bool, window: &mut Window, cx: &mut App) {
    let dir = root
        .parent()
        .map(Path::to_path_buf)
        .or_else(dirs::home_dir)
        .unwrap_or_default();
    let file_name = environment_file_name(name);
    let reply = cx.prompt_for_new_path(&dir, Some(file_name.as_str()));
    let root = root.to_path_buf();
    let name = name.to_string();
    window
        .spawn(cx, async move |cx| {
            let Some(path) = crate::file_dialog::picked(reply, "export the environment", cx).await
            else {
                return;
            };
            // Core reads the saved files, so the export is what is on disk, secrets blanked.
            let job = cx.background_spawn(async move {
                let options = OpenOptions::new().ignore(IgnorePolicy::BrunoApp);
                let collection =
                    Collection::open_with(&root, &options).map_err(|e| e.to_string())?;
                let out = apinata_core::export::postman_environment(&collection, &name)
                    .ok_or_else(|| "it no longer exists".to_string())?;
                write_export(&path, out.json.as_bytes())?;
                Ok::<_, String>(path)
            });
            let note = match job.await {
                Ok(path) => ui::info_toast(environment_exported_message(&path, dirty)),
                Err(e) => crate::ui::error_toast(format!("Could not export the environment: {e}")),
            };
            cx.update(|window, cx| window.push_notification(note, cx))
                .ok();
        })
        .detach();
}

/// Where a folder export reads its environments from.
#[derive(Debug, Clone)]
pub enum EnvironmentSource {
    /// The collection at this root.
    Collection(PathBuf),
    /// The global environments directory.
    Global(PathBuf),
}

/// Prompts for a folder, then writes every saved environment of `source` there as Postman
/// environment files, named and numbered as `apinata export --env-dir` names them, replacing
/// files of the same name. `available` is how many environments there are; with none, a toast
/// says so instead of prompting. `dirty` adds a note that unsaved edits were not included.
pub fn export_environments(
    source: EnvironmentSource,
    available: usize,
    dirty: bool,
    window: &mut Window,
    cx: &mut App,
) {
    if available == 0 {
        window.push_notification(
            crate::ui::error_toast("There are no environments to export"),
            cx,
        );
        return;
    }
    let reply = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some("Export Postman environments to".into()),
    });
    window
        .spawn(cx, async move |cx| {
            let Some(dir) = crate::file_dialog::picked_one(reply, "export environments", cx).await
            else {
                return;
            };
            // Core reads the saved files, so the export is what is on disk, secrets blanked.
            let job = cx.background_spawn(async move {
                let files = match source {
                    EnvironmentSource::Collection(root) => {
                        let options = OpenOptions::new().ignore(IgnorePolicy::BrunoApp);
                        let collection =
                            Collection::open_with(&root, &options).map_err(|e| e.to_string())?;
                        apinata_core::export::postman_environment_files(&collection)
                    }
                    EnvironmentSource::Global(globals) => {
                        let globals =
                            GlobalEnvironments::open(&globals).map_err(|e| e.to_string())?;
                        apinata_core::export::postman_global_environment_files(&globals)
                    }
                };
                for file in &files {
                    write_export(&dir.join(&file.file_name), file.export.json.as_bytes())?;
                }
                Ok::<_, String>((dir, files.len()))
            });
            let note = match job.await {
                Ok((dir, count)) => {
                    ui::info_toast(environments_exported_message(&dir, count, dirty))
                }
                Err(e) => crate::ui::error_toast(format!("Could not export the environments: {e}")),
            };
            cx.update(|window, cx| window.push_notification(note, cx))
                .ok();
        })
        .detach();
}
