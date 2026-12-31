//! The command registry: stable ids, and the palette, app menu and key bindings derived from it.

use crate::support;

use std::collections::BTreeSet;

use apinata_app::app_menu::app_menu_items;
use apinata_app::commands::{Scope, binds_in_shell, places, registry};
use apinata_app::keymap::bindings;
use apinata_app::palette::palette_items;
use gpui_kit::{AsKeystroke as _, KeyBinding};
use support::secondary;

const CHORD: &str = if cfg!(target_os = "macos") {
    "cmd-y"
} else {
    "ctrl-h"
};

// The file format: an id is never renamed, so this list only grows.
const IDS: &[&str] = &[
    "collection.open",
    "collection.open_recent",
    "collection.clear_recent",
    "collection.close",
    "collection.collapse_all",
    "collection.expand_all",
    "collection.new_request",
    "collection.new_graphql_request",
    "collection.new_mcp_request",
    "collection.new_grpc_request",
    "collection.new_websocket_request",
    "collection.new_socketio_request",
    "collection.new_folder",
    "collection.sort_by_name",
    "collection.import",
    "collection.import_curl",
    "collection.export",
    "collection.export_keep_scripts",
    "collection.export_openapi",
    "collection.export_html",
    "collection.last_export_report",
    "collection.new",
    "collection.clone",
    "collection.join_team_server",
    "collection.team_workspaces",
    "collection.team_sync",
    "collection.open_demo",
    "collection.switch_branch",
    "collection.pull",
    "collection.push",
    "collection.show_changes",
    "collection.git_init",
    "collection.toggle_mock",
    "collection.settings",
    "collection.folder_settings",
    "environment.cookies",
    "collection.run",
    "collection.check",
    "collection.check_secret_renames",
    "collection.run_folder",
    "collection.capture",
    "request.send",
    "request.stop",
    "request.cancel",
    "request.copy_as_curl",
    "request.generate_code",
    "request.convert_to_graphql",
    "request.convert_to_http",
    "request.beautify_body",
    "request.minify_body",
    "request.beautify_query",
    "request.save_as_example",
    "request.export_har",
    "request.compare_response",
    "request.recheck_assertions",
    "request.copy_json_value",
    "request.copy_json_path",
    "request.set_json_variable",
    "request.assert_json_value",
    "request.save",
    "request.save_all",
    "request.discard",
    "request.undo",
    "request.redo",
    "request.undo_delete",
    "request.redo_in_sidebar",
    "request.move_row_up",
    "request.move_row_down",
    "request.rename",
    "request.rename_in_sidebar",
    "request.duplicate",
    "request.copy",
    "request.cut",
    "request.paste",
    "request.show_in_file_manager",
    "request.open_in_terminal",
    "request.copy_path",
    "request.copy_relative_path",
    "request.delete",
    "request.delete_in_sidebar",
    "request.save_draft",
    "request.close_draft",
    "request.run_selected",
    "tabs.close",
    "tabs.close_all",
    "tabs.close_others",
    "tabs.close_to_left",
    "tabs.close_to_right",
    "tabs.duplicate",
    "tabs.reveal_in_sidebar",
    "tabs.close_saved",
    "tabs.pin",
    "tabs.unpin",
    "tabs.reopen",
    "tabs.switch",
    "tabs.next",
    "tabs.previous",
    "tabs.go_back",
    "tabs.go_forward",
    "tabs.last",
    "tabs.go_to_1",
    "tabs.go_to_2",
    "tabs.go_to_3",
    "tabs.go_to_4",
    "tabs.go_to_5",
    "tabs.go_to_6",
    "tabs.go_to_7",
    "tabs.go_to_8",
    "view.toggle_sidebar",
    "view.toggle_layout",
    "view.toggle_console",
    "view.toggle_theme",
    "view.toggle_line_numbers",
    "view.toggle_icon_strip",
    "view.toggle_strip_names",
    "view.zoom_in",
    "view.zoom_out",
    "view.reset_zoom",
    "view.filter_requests",
    "view.find_in_response",
    "view.find_next_in_response",
    "view.find_previous_in_response",
    "view.find_regex_in_response",
    "view.find_whole_word_in_response",
    "view.focus_url",
    "view.next_section",
    "view.previous_section",
    "view.focus_response",
    "view.focus_next_control",
    "view.focus_previous_control",
    "view.preferences",
    "view.history",
    "view.notices",
    "view.search_collection",
    "view.check_for_updates",
    "view.open_logs_folder",
    "view.copy_diagnostic_info",
    "view.about",
    "view.command_palette",
    "view.go_to_request",
    "environment.open",
    "environment.open_selector",
    "environment.import",
    "environment.export",
    "environment.export_all",
    "environment.variables_overview",
    "environment.variable_at_caret",
    "environment.runtime_variables",
    "environment.manage_globals",
    "edit.percent_encode",
    "edit.percent_decode",
];

type Triple = (String, String, String);

fn triples(list: &[KeyBinding]) -> Vec<Triple> {
    let mut t: Vec<Triple> = list
        .iter()
        .map(|b| {
            let keys: Vec<String> = b
                .keystrokes()
                .iter()
                .map(|k| k.as_keystroke().unparse(apinata_app::shortcuts::HOST_OS))
                .collect();
            let context = b.predicate().map(|p| p.to_string()).unwrap_or_default();
            (keys.join(" "), b.action().name().to_string(), context)
        })
        .collect();
    t.sort();
    t
}

// Today's bindings (main after plan 5x merged), written out by hand.
// Back and Forward take Ctrl+Alt, or plain Ctrl on macOS where Cmd is the primary key.
fn go_chord(key: &str) -> String {
    match cfg!(target_os = "macos") {
        true => format!("ctrl-{key}"),
        false => format!("ctrl-alt-{key}"),
    }
}

fn today() -> Vec<Triple> {
    let s = "Shell";
    let mut e: Vec<(String, &str, &str)> = vec![
        (secondary("enter"), "apinata::SendActive", s),
        ("escape".into(), "apinata::CancelRequest", "RunningRequest"),
        (
            "escape".into(),
            "apinata::CancelRequest",
            "Shell && !(LiveSession > Input)",
        ),
        (
            "escape".into(),
            "apinata::CancelRequest",
            "LiveSession && !Input",
        ),
        (
            "escape".into(),
            "apinata::CancelRequest",
            "LiveSession > RequestUrl",
        ),
        (secondary("enter"), "apinata::SendRequest", "RequestEditor"),
        (
            secondary("enter"),
            "apinata::SendRequest",
            "RequestEditor > Input",
        ),
        (
            secondary("enter"),
            "apinata::SendRequest",
            "RequestEditor > Select",
        ),
        (secondary("enter"), "apinata::SendActive", "Shell > Select"),
        (
            secondary("enter"),
            "apinata::CommitChanges",
            "ChangesMessage > Input",
        ),
        (secondary("s"), "apinata::SaveActive", s),
        (secondary("s"), "apinata::SaveRequest", "RequestEditor"),
        (secondary("s"), "apinata::SaveEnvironment", "EnvEditor"),
        (secondary("s"), "apinata::SaveConfig", "ConfigEditor"),
        (secondary("shift-s"), "apinata::SaveAll", s),
        (secondary("z"), "apinata::UndoActive", s),
        (
            secondary("z"),
            "apinata::UndoEdit",
            "RequestEditor && !Input",
        ),
        (
            secondary("z"),
            "apinata::UndoEdit",
            "ConfigEditor && !Input",
        ),
        (secondary("z"), "apinata::UndoEdit", "EnvEditor && !Input"),
        (
            secondary("z"),
            "apinata::UndoEdit",
            "StructuredRows > Input",
        ),
        (secondary("z"), "apinata::UndoEdit", "EnvTable > Input"),
        (secondary("shift-z"), "apinata::RedoActive", s),
        (
            secondary("shift-z"),
            "apinata::RedoEdit",
            "RequestEditor && !Input",
        ),
        (
            secondary("shift-z"),
            "apinata::RedoEdit",
            "ConfigEditor && !Input",
        ),
        (
            secondary("shift-z"),
            "apinata::RedoEdit",
            "EnvEditor && !Input",
        ),
        (
            secondary("shift-z"),
            "apinata::RedoEdit",
            "StructuredRows > Input",
        ),
        (
            secondary("shift-z"),
            "apinata::RedoEdit",
            "EnvTable > Input",
        ),
        ("alt-up".into(), "apinata::MoveRowUp", "StructuredRows"),
        ("alt-down".into(), "apinata::MoveRowDown", "StructuredRows"),
        ("alt-up".into(), "apinata::MoveRowUp", "EnvTable"),
        ("alt-down".into(), "apinata::MoveRowDown", "EnvTable"),
        (secondary("n"), "apinata::NewRequest", s),
        (secondary("w"), "apinata::CloseTab", s),
        (secondary("shift-w"), "apinata::CloseAllTabs", s),
        (secondary("shift-t"), "apinata::ReopenClosedTab", s),
        (secondary("9"), "apinata::ActivateLastTab", s),
        (secondary("{"), "apinata::ActivatePrevTab", s),
        (secondary("}"), "apinata::ActivateNextTab", s),
        ("ctrl-pageup".into(), "apinata::ActivatePrevTab", s),
        ("ctrl-pagedown".into(), "apinata::ActivateNextTab", s),
        ("ctrl-shift-tab".into(), "apinata::ActivatePrevTab", s),
        ("ctrl-tab".into(), "apinata::ActivateNextTab", s),
        (go_chord("-"), "apinata::GoBack", s),
        (go_chord("_"), "apinata::GoForward", s),
        (secondary("l"), "apinata::FocusUrl", s),
        (secondary("alt-right"), "apinata::NextSection", s),
        (secondary("alt-left"), "apinata::PreviousSection", s),
        (secondary("alt-r"), "apinata::FocusResponse", s),
        ("alt-shift-f".into(), "apinata::BeautifyQuery", s),
        ("ctrl-tab".into(), "apinata::FocusNextControl", "CodeEditor"),
        (
            "ctrl-shift-tab".into(),
            "apinata::FocusPreviousControl",
            "CodeEditor",
        ),
        (secondary("alt-e"), "apinata::OpenEnvironmentSelector", s),
        (secondary("b"), "apinata::ToggleSidebar", s),
        (secondary("j"), "apinata::ToggleOrientation", s),
        ("ctrl-@".into(), "apinata::ToggleConsole", s),
        ("ctrl-`".into(), "apinata::ToggleConsole", s),
        (secondary("e"), "apinata::OpenEnvironments", s),
        (secondary("o"), "apinata::OpenCollection", s),
        (secondary("alt-o"), "apinata::OpenRecent", s),
        (secondary("shift-i"), "apinata::ImportCollection", s),
        (secondary("shift-n"), "apinata::NewCollection", s),
        (secondary(","), "apinata::OpenPreferences", s),
        (CHORD.into(), "apinata::OpenHistory", s),
        (secondary("shift-f"), "apinata::OpenCollectionSearch", s),
        (secondary("shift-p"), "apinata::OpenCommandPalette", s),
        (secondary("p"), "apinata::GoToRequest", s),
        (
            secondary("f"),
            "apinata::FocusPreferencesSearch",
            "Preferences",
        ),
        (
            "escape".into(),
            "apinata::ClearPreferencesSearch",
            "Preferences",
        ),
        (
            "escape".into(),
            "apinata::CloseFindInResponse",
            "ResponseBody",
        ),
        (secondary("f"), "apinata::FindInResponse", "ResponseBody"),
        (
            secondary("f"),
            "apinata::FindInResponse",
            "ResponseBody > Input",
        ),
        (
            if cfg!(target_os = "macos") {
                "cmd-g"
            } else {
                "f3"
            }
            .into(),
            "apinata::FindNextInResponse",
            "ResponseBody",
        ),
        (
            if cfg!(target_os = "macos") {
                "cmd-g"
            } else {
                "f3"
            }
            .into(),
            "apinata::FindNextInResponse",
            "ResponseBody > Input",
        ),
        (
            if cfg!(target_os = "macos") {
                "cmd-shift-g"
            } else {
                "shift-f3"
            }
            .into(),
            "apinata::FindPreviousInResponse",
            "ResponseBody",
        ),
        (
            if cfg!(target_os = "macos") {
                "cmd-shift-g"
            } else {
                "shift-f3"
            }
            .into(),
            "apinata::FindPreviousInResponse",
            "ResponseBody > Input",
        ),
        ("enter".into(), "zed::NoAction", "DialogFooter"),
        ("enter".into(), "ui::Confirm", "DialogList"),
        (
            "enter".into(),
            "dialog_select::OpenSelect",
            "DialogSelect > Select",
        ),
        ("space".into(), "ui::Confirm", "Select"),
        (
            "space".into(),
            "dialog_select::OpenSelect",
            "DialogSelect > Select",
        ),
        ("enter".into(), "segmented::ActivateSegment", "Segmented"),
        ("space".into(), "segmented::ActivateSegment", "Segmented"),
        ("right".into(), "segmented::NextSegment", "Segmented"),
        ("down".into(), "segmented::NextSegment", "Segmented"),
        ("left".into(), "segmented::PrevSegment", "Segmented"),
        ("up".into(), "segmented::PrevSegment", "Segmented"),
        ("up".into(), "apinata::RowUp", "ResponseBody"),
        ("down".into(), "apinata::RowDown", "ResponseBody"),
        ("up".into(), "list_keys::ListUp", "KeyList"),
        ("down".into(), "list_keys::ListDown", "KeyList"),
        ("enter".into(), "list_keys::ListOpen", "KeyList"),
        ("escape".into(), "list_keys::ListBack", "KeyList"),
        (
            "escape".into(),
            "vim::EnterNormal",
            "VimEditor && vim_mode == insert",
        ),
        ("pageup".into(), "apinata::RowPageUp", "ResponseBody"),
        ("pagedown".into(), "apinata::RowPageDown", "ResponseBody"),
        ("home".into(), "apinata::RowFirst", "ResponseBody"),
        ("ctrl-home".into(), "apinata::RowFirst", "ResponseBody"),
        ("end".into(), "apinata::RowLast", "ResponseBody"),
        ("ctrl-end".into(), "apinata::RowLast", "ResponseBody"),
        (secondary("enter"), "zed::NoAction", "SidebarFilter > Input"),
        ("ctrl-y".into(), "zed::NoAction", "SidebarFilter > Input"),
        ("ctrl-y".into(), "zed::NoAction", "Sidebar > Tree > Input"),
        (
            secondary("enter"),
            "zed::NoAction",
            "Sidebar > Tree > Input",
        ),
        ("enter".into(), "sidebar::OpenSelected", "Sidebar > Tree"),
        ("space".into(), "sidebar::PreviewSelected", "Sidebar > Tree"),
        ("menu".into(), "sidebar::OpenRowMenu", "Sidebar > Tree"),
        ("shift-f10".into(), "sidebar::OpenRowMenu", "Sidebar > Tree"),
        ("f2".into(), "sidebar::RenameSelected", "Sidebar > Tree"),
        ("f2".into(), "apinata::RenameTitle", "RequestTitle"),
        (
            "f12".into(),
            "input::GoToDefinition",
            "GraphqlQuery > Input",
        ),
        (
            "shift-enter".into(),
            "sidebar::RunSelected",
            "Sidebar > Tree",
        ),
        ("shift-tab".into(), "sidebar::LeaveTree", "Sidebar > Tree"),
        ("escape".into(), "sidebar::ClearSelection", "Sidebar > Tree"),
        (
            "escape".into(),
            "sidebar::ClearFilter",
            "SidebarFilter > Input",
        ),
        ("escape".into(), "sidebar::ClearFilter", "Sidebar"),
        ("escape".into(), "zed::NoAction", "SidebarActions"),
        ("escape".into(), "icon_strip::HideStripTip", "IconStrip"),
        ("down".into(), "sidebar::EnterTree", "SidebarFilter > Input"),
        ("shift-up".into(), "sidebar::ExtendUp", "Sidebar > Tree"),
        ("shift-down".into(), "sidebar::ExtendDown", "Sidebar > Tree"),
        ("delete".into(), "sidebar::DeleteSelected", "Sidebar > Tree"),
        (
            "shift-delete".into(),
            "apinata::RemoveSelectedRecent",
            "RecentPicker > Input",
        ),
        (
            "backspace".into(),
            "sidebar::DeleteSelected",
            "Sidebar > Tree",
        ),
    ];
    for ctx in [s, "Preferences", "Dialog"] {
        e.push((secondary("="), "apinata::ZoomIn", ctx));
        e.push((secondary("+"), "apinata::ZoomIn", ctx));
        e.push((secondary("-"), "apinata::ZoomOut", ctx));
        e.push((secondary("0"), "apinata::ResetZoom", ctx));
    }
    for n in 1..=8 {
        e.push((secondary(&n.to_string()), "apinata::ActivateTab", s));
    }
    for ctx in [s, "Sidebar"] {
        e.push((secondary("f"), "sidebar::FocusFilter", ctx));
        e.push((secondary("r"), "sidebar::RenameSelected", ctx));
        e.push((secondary("d"), "sidebar::CloneSelected", ctx));
    }
    // Item copy, cut and paste belong to the tree alone, so they are not Shell chords.
    for (k, a) in [
        ("c", "sidebar::CopySelected"),
        ("x", "sidebar::CutSelected"),
        ("v", "sidebar::PasteSelected"),
    ] {
        e.push((secondary(k), a, "Sidebar"));
    }
    e.push((secondary("z"), "sidebar::UndoDelete", "Sidebar"));
    e.push((secondary("shift-z"), "sidebar::RedoInTree", "Sidebar"));
    #[cfg(not(target_os = "macos"))]
    e.push(("ctrl-y".into(), "sidebar::RedoInTree", "Sidebar"));
    // The kit's Redo gets Ctrl+Shift+Z off macOS, where it already has Cmd+Shift+Z.
    #[cfg(not(target_os = "macos"))]
    e.push(("ctrl-shift-z".into(), "input::Redo", "Input"));
    // The find toggles' chords, off macOS only.
    #[cfg(not(target_os = "macos"))]
    for (k, a) in [
        ("alt-r", "apinata::ToggleFindRegex"),
        ("alt-w", "apinata::ToggleFindWholeWord"),
    ] {
        for c in ["ResponseBody", "ResponseBody > Input"] {
            e.push((k.into(), a, c));
        }
    }
    // Redo's extra chord off macOS.
    #[cfg(not(target_os = "macos"))]
    for (a, c) in [
        ("apinata::RedoActive", "Shell"),
        ("apinata::RedoEdit", "RequestEditor && !Input"),
        ("apinata::RedoEdit", "ConfigEditor && !Input"),
        ("apinata::RedoEdit", "EnvEditor && !Input"),
        ("apinata::RedoEdit", "StructuredRows > Input"),
        ("apinata::RedoEdit", "EnvTable > Input"),
    ] {
        e.push(("ctrl-y".into(), a, c));
    }
    // The Emacs and Sublime key maps, inside a code editor.
    let emacs = "EmacsEditor > Input";
    for (k, a) in [
        ("ctrl-a", "input::MoveHome"),
        ("ctrl-e", "input::MoveEnd"),
        ("ctrl-f", "input::MoveRight"),
        ("ctrl-b", "input::MoveLeft"),
        ("ctrl-n", "input::MoveDown"),
        ("ctrl-p", "input::MoveUp"),
        ("alt-f", "input::MoveToNextWord"),
        ("alt-b", "input::MoveToPreviousWord"),
        ("ctrl-d", "input::Delete"),
        ("alt-d", "input::DeleteToNextWordEnd"),
        ("alt-backspace", "input::DeleteToPreviousWordStart"),
        ("ctrl-k", "editor_keys::KillLine"),
        ("ctrl-y", "input::Paste"),
        ("ctrl-w", "input::Cut"),
        ("alt-w", "input::Copy"),
        ("ctrl-/", "input::Undo"),
        ("ctrl-v", "input::MovePageDown"),
        ("alt-v", "input::MovePageUp"),
        ("ctrl-g", "input::Escape"),
    ] {
        e.push((k.into(), a, emacs));
    }
    let sublime = "SublimeEditor > Input";
    let (up, down) = match cfg!(target_os = "macos") {
        true => ("ctrl-cmd-up", "ctrl-cmd-down"),
        false => ("ctrl-shift-up", "ctrl-shift-down"),
    };
    for (k, a) in [
        (secondary("shift-d"), "editor_keys::DuplicateLines"),
        ("ctrl-shift-k".into(), "editor_keys::DeleteLines"),
        (up.into(), "editor_keys::MoveLinesUp"),
        (down.into(), "editor_keys::MoveLinesDown"),
        (secondary("j"), "editor_keys::JoinLines"),
        (secondary("l"), "editor_keys::SelectLines"),
        (secondary("d"), "editor_keys::SelectNextOccurrence"),
    ] {
        e.push((k, a, sublime));
    }
    let mut t: Vec<Triple> = e
        .into_iter()
        .map(|(k, a, c)| (k, a.to_string(), c.to_string()))
        .collect();
    t.sort();
    t
}

#[gpui_kit::test]
fn the_generated_bindings_are_todays(cx: &mut gpui_kit::TestAppContext) {
    assert_eq!(triples(&cx.update(|cx| bindings(cx))), today());
}

#[test]
fn ids_are_stable_unique_and_grouped() {
    let cmds = registry();
    let ids: Vec<&str> = cmds.iter().map(|c| c.id).collect();
    assert_eq!(ids, IDS);
    for c in &cmds {
        let (group, name) = c.id.split_once('.').expect(c.id);
        // An id is never renamed, so a command moved to another group keeps its first prefix.
        let first = match c.id {
            "environment.cookies" => "environment".to_owned(),
            _ => c.group.label().to_lowercase(),
        };
        assert_eq!(group, first, "{}", c.id);
        assert!(
            name.chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_')
        );
        assert!(!c.targets.is_empty(), "{}", c.id);
        assert!(!c.label.is_empty() && !c.label.to_lowercase().contains("bruno"));
        let in_shell = c.targets.iter().any(|t| binds_in_shell(t.context));
        assert_eq!(c.scope == Scope::Shell, in_shell, "{}", c.id);
        // The palette runs the first target, so a window command's first target is its window action.
        let shell_action = (c.targets.iter())
            .find(|t| binds_in_shell(t.context))
            .map(|t| t.action.as_ref());
        assert!(
            shell_action.is_none_or(|a| c.targets[0].action.partial_eq(a)),
            "{}: the first target runs the shell action",
            c.id
        );
    }
    let labels: BTreeSet<&str> = cmds.iter().map(|c| c.label).collect();
    assert_eq!(labels.len(), cmds.len(), "labels are unique");
}

#[test]
fn the_palette_and_the_app_menu_come_from_the_registry() {
    let cmds = registry();
    let listed: Vec<_> = cmds.iter().filter(|c| c.in_palette).collect();
    let items = palette_items();
    assert_eq!(items.len(), listed.len());
    for (e, c) in items.iter().zip(&listed) {
        // The mock toggle's palette row names what it will do; with the server off, start.
        let label = match c.id {
            "collection.toggle_mock" => "Start mock server",
            _ => c.label,
        };
        // Its key keeps off text fields; the row looks the key up in the shell.
        let context = match c.id {
            "request.delete" => {
                assert_eq!(c.targets[0].context, "Shell && !Input");
                "Shell"
            }
            _ => c.targets[0].context,
        };
        assert_eq!((e.label, e.group, e.context), (label, c.group, context));
        assert!(
            e.action.partial_eq(c.targets[0].action.as_ref()),
            "{}",
            c.id
        );
    }
    let hidden: BTreeSet<&str> = cmds
        .iter()
        .filter(|c| !c.in_palette)
        .map(|c| c.id)
        .collect();
    let mut expected: BTreeSet<&str> = IDS
        .iter()
        .copied()
        .filter(|id| id.starts_with("tabs.go_to_"))
        .collect();
    expected.insert("view.command_palette");
    expected.insert("request.move_row_up");
    expected.insert("request.move_row_down");
    expected.insert("view.find_in_response");
    expected.insert("view.find_next_in_response");
    expected.insert("view.find_previous_in_response");
    expected.insert("view.find_regex_in_response");
    expected.insert("view.find_whole_word_in_response");
    expected.insert("view.focus_next_control");
    expected.insert("view.focus_previous_control");
    expected.insert("request.rename_in_sidebar");
    expected.insert("request.delete_in_sidebar");
    assert_eq!(hidden, expected);
    let menu = app_menu_items();
    assert_eq!(menu.len(), 31);
    for (label, action) in menu {
        let c = cmds.iter().find(|c| c.label == label).expect(label);
        assert!(action.partial_eq(c.targets[0].action.as_ref()), "{label}");
    }
}

#[test]
fn find_in_response_is_a_pane_command_on_secondary_f() {
    let cmds = registry();
    let c = cmds
        .iter()
        .find(|c| c.id == "view.find_in_response")
        .expect("registered");
    assert_eq!(c.scope, Scope::Pane("ResponseBody"));
    assert_eq!(c.label, "Find in response");
    assert_eq!(c.default_chords, ["secondary-f"]);
    assert!(!c.in_palette);
    let contexts: Vec<&str> = c.targets.iter().map(|t| t.context).collect();
    assert_eq!(contexts, ["ResponseBody", "ResponseBody > Input"]);
}

#[test]
fn undo_delete_is_a_sidebar_pane_command_on_secondary_z() {
    let cmds = registry();
    let c = cmds
        .iter()
        .find(|c| c.id == "request.undo_delete")
        .expect("registered");
    assert_eq!(c.scope, Scope::Pane("Sidebar"));
    assert_eq!(c.label, "Undo in sidebar");
    assert_eq!(c.default_chords, ["secondary-z"]);
    assert!(c.in_palette);
    let contexts: Vec<&str> = c.targets.iter().map(|t| t.context).collect();
    assert_eq!(contexts, ["Sidebar"]);
}

#[test]
fn environment_and_example_labels_read_as_elsewhere() {
    let cmds = registry();
    let label = |id: &str| cmds.iter().find(|c| c.id == id).expect(id).label;
    assert_eq!(label("environment.open"), "Manage environments");
    assert_eq!(label("environment.import"), "Import environment…");
    assert_eq!(
        label("request.save_as_example"),
        "Save response as example…"
    );
    assert_eq!(label("request.compare_response"), "Compare response");
    assert_eq!(apinata_app::env_picker::NO_ENVIRONMENT, "No environment");
    assert_eq!(
        apinata_app::env_picker::option_id(apinata_app::env_picker::NO_ENVIRONMENT),
        "env-none"
    );
}

#[test]
fn the_dialog_commands_end_in_an_ellipsis() {
    let cmds = registry();
    let label = |id: &str| cmds.iter().find(|c| c.id == id).expect(id).label;
    assert_eq!(label("collection.open"), "Open collection…");
    assert_eq!(label("collection.new"), "New collection…");
    assert_eq!(label("collection.import"), "Import collection…");
    assert_eq!(label("collection.import_curl"), "Import curl…");
    assert_eq!(
        label("environment.export"),
        "Export current environment to Postman…"
    );
    assert_eq!(
        label("environment.export_all"),
        "Export all environments to Postman…"
    );
}

// A label ends in "…" exactly when the command opens a dialog or asks for input first. About
// is the platforms' one exception: an informational window named without one.
#[test]
fn a_label_ends_in_an_ellipsis_exactly_when_the_command_asks_first() {
    let wrong: Vec<String> = registry()
        .into_iter()
        .filter(|c| c.label.ends_with('…') != (c.opens_dialog && c.id != "view.about"))
        .map(|c| {
            format!(
                "{} {:?} (opens a dialog: {})",
                c.id, c.label, c.opens_dialog
            )
        })
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

// One spelling for curl and one ellipsis character, so like commands read alike in the palette.
#[test]
fn labels_spell_curl_and_the_ellipsis_one_way() {
    for c in registry() {
        assert!(!c.label.contains("..."), "{} uses three dots", c.label);
        assert!(!c.label.contains("cURL"), "{} spells cURL", c.label);
    }
}

#[test]
fn the_two_variables_commands_say_what_each_does() {
    let cmds = registry();
    let label = |id: &str| cmds.iter().find(|c| c.id == id).expect(id).label;
    assert_eq!(label("environment.variables_overview"), "Show variables");
    assert_eq!(label("environment.runtime_variables"), "Runtime variables…");
}

#[test]
fn the_layout_command_names_both_layouts() {
    let cmds = registry();
    let label = |id: &str| cmds.iter().find(|c| c.id == id).expect(id).label;
    assert_eq!(
        label("view.toggle_layout"),
        "Toggle layout: stacked or side by side"
    );
}

#[test]
fn the_git_commands_keep_their_names_and_clone_is_in_the_app_menu() {
    let cmds = registry();
    let label = |id: &str| cmds.iter().find(|c| c.id == id).expect(id).label;
    let menu: Vec<&str> = app_menu_items().iter().map(|(l, _)| *l).collect();
    for (id, want) in [
        ("collection.clone", "Clone repository…"),
        ("collection.switch_branch", "Switch branch…"),
        ("collection.show_changes", "Show changes…"),
    ] {
        assert_eq!(label(id), want);
        // Switch branch and Show changes are on the title bar's git label instead.
        assert_eq!(menu.contains(&want), id == "collection.clone", "{want}");
    }
}

#[test]
fn every_scope_context_has_a_place_and_nests_only_in_places() {
    let named: BTreeSet<&str> = places().iter().map(|p| p.context).collect();
    for c in registry() {
        if let Scope::Editor(ctx) | Scope::Pane(ctx) = c.scope {
            assert!(named.contains(ctx), "{}: {ctx} has a place", c.id);
        }
    }
    for p in places() {
        assert!(p.place.starts_with("in "), "{}: {}", p.context, p.place);
        for w in p.within {
            assert!(named.contains(w), "{} sits within the place {w}", p.context);
        }
    }
}

#[test]
fn a_shell_target_is_the_shell_or_a_narrowed_shell() {
    assert!(binds_in_shell("Shell"));
    assert!(binds_in_shell("Shell && !(LiveSession > Input)"));
    assert!(!binds_in_shell("Shell > Select"));
    assert!(!binds_in_shell("RunningRequest"));
    assert!(!binds_in_shell("ShellLike"));
}

// Cancel's Escape predicates are literals; each name in them must be a context the editor sets,
// so renaming a context constant fails here rather than silently unbinding Escape.
#[test]
fn cancel_predicates_name_the_editor_contexts() {
    use apinata_app::request_editor::{LIVE_CONTEXT, RUNNING_CONTEXT, URL_KEY_CONTEXT};
    let known = [
        "Shell",
        "Input",
        RUNNING_CONTEXT,
        LIVE_CONTEXT,
        URL_KEY_CONTEXT,
    ];
    let cancel = (registry().into_iter())
        .find(|c| c.id == "request.cancel")
        .expect("request.cancel");
    let names: BTreeSet<&str> = (cancel.targets.iter())
        .flat_map(|t| t.context.split(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty())
        .collect();
    for name in &names {
        assert!(known.contains(name), "unknown context {name}");
    }
    for name in [RUNNING_CONTEXT, LIVE_CONTEXT, URL_KEY_CONTEXT] {
        assert!(names.contains(name), "no cancel target mentions {name}");
    }
}
