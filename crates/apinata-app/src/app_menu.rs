//! The title bar's app menu: one dropdown over the window-level actions the shell handles.

use crate::ui::SolidRing as _;
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::{ElementExt as _, Placement};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::{
    Action, Anchor, App, Bounds, FocusHandle, IntoElement, SharedString, TestSupportExt as _, div,
};

use crate::commands::registry;
use crate::palette::{ClearRecentCollections, OpenRecent, OpenRecentCollection};
use crate::stand_in::StandIn;

const MENU_GROUPS: [&[&str]; 5] = [
    &[
        "collection.open",
        "collection.open_recent",
        "collection.close",
        "collection.new",
        "collection.import",
        "collection.import_curl",
        "collection.export",
        "collection.export_keep_scripts",
        "collection.export_openapi",
        "collection.export_html",
        "collection.run",
        "collection.settings",
    ],
    &[
        "collection.clone",
        "collection.switch_branch",
        "collection.show_changes",
    ],
    &[
        "collection.new_request",
        "collection.new_graphql_request",
        "collection.new_mcp_request",
        "collection.new_grpc_request",
        "collection.new_websocket_request",
        "collection.new_socketio_request",
        "request.save",
        "request.save_all",
        "request.generate_code",
    ],
    &[
        "environment.open",
        "environment.manage_globals",
        "environment.import",
        "environment.cookies",
        "environment.runtime_variables",
        "view.history",
    ],
    &[
        "view.preferences",
        "view.check_for_updates",
        "view.command_palette",
        "view.open_logs_folder",
        "view.copy_diagnostic_info",
        "view.about",
    ],
];

/// The menu's groups, in order: registry commands looked up by id, each as its label and
/// first target's action.
// Menu ids and their targets are fixed registry entries, so a missing one is a bug every launch hits.
#[allow(clippy::expect_used)]
pub fn app_menu_groups() -> Vec<Vec<(&'static str, Box<dyn Action>)>> {
    let mut commands = registry();
    MENU_GROUPS
        .iter()
        .map(|ids| {
            ids.iter()
                .map(|id| {
                    let ix = commands.iter().position(|c| c.id == *id).expect(id);
                    let c = commands.swap_remove(ix);
                    (
                        c.label,
                        c.targets
                            .into_iter()
                            .next()
                            .expect("every menu command has a target")
                            .action,
                    )
                })
                .collect()
        })
        .collect()
}

/// The label of the submenu that holds the exports, in this menu and a collection's row menu.
pub const EXPORT_MENU: &str = "Export collection";

/// Command ids of the exports the Export submenu holds, in order.
pub const EXPORT_COMMANDS: [&str; 4] = [
    "collection.export",
    "collection.export_keep_scripts",
    "collection.export_openapi",
    "collection.export_html",
];

// One top-level row of the open menu: a command, the Export submenu with its commands, or the
// submenu of recent collections, standing for the recent picker's command.
enum Row {
    Command(&'static str, Box<dyn Action>),
    Exports(Vec<(&'static str, Box<dyn Action>)>),
    Recent(Box<dyn Action>),
}

impl Row {
    fn label(&self) -> &'static str {
        match self {
            Row::Command(label, _) => label,
            Row::Exports(_) => EXPORT_MENU,
            Row::Recent(_) => RECENT_MENU,
        }
    }
}

fn is_export(label: &str) -> bool {
    EXPORT_COMMANDS
        .iter()
        .any(|id| crate::commands::label(id) == label)
}

// The groups as the menu draws them: the exports fold into one Export row where the first of
// them stood, and the recent picker's command becomes the Open recent submenu.
fn rows() -> Vec<Vec<Row>> {
    app_menu_groups()
        .into_iter()
        .map(|group| {
            let mut rows: Vec<Row> = Vec::new();
            for (label, action) in group {
                if label == crate::commands::label("collection.open_recent") {
                    rows.push(Row::Recent(action));
                } else if !is_export(label) {
                    rows.push(Row::Command(label, action));
                } else if let Some(Row::Exports(exports)) =
                    rows.iter_mut().find(|r| matches!(r, Row::Exports(_)))
                {
                    exports.push((label, action));
                } else {
                    rows.push(Row::Exports(vec![(label, action)]));
                }
            }
            rows
        })
        .collect()
}

/// The labels of the open menu's top-level rows by group, the exports folded into
/// [`EXPORT_MENU`].
pub fn app_menu_rows() -> Vec<Vec<&'static str>> {
    rows()
        .iter()
        .map(|g| g.iter().map(Row::label).collect())
        .collect()
}

/// Every menu entry in order, without the separators between groups.
pub fn app_menu_items() -> Vec<(&'static str, Box<dyn Action>)> {
    app_menu_groups().into_iter().flatten().collect()
}

/// The popup row that dispatches `action`, or the Export row for an export, counting one
/// separator row between groups.
pub fn app_menu_index(action: &dyn Action) -> Option<usize> {
    let mut row = 0;
    for (i, group) in rows().iter().enumerate() {
        if i > 0 {
            row += 1;
        }
        for r in group {
            let holds = match r {
                Row::Command(_, a) | Row::Recent(a) => a.partial_eq(action),
                Row::Exports(exports) => exports.iter().any(|(_, a)| a.partial_eq(action)),
            };
            if holds {
                return Some(row);
            }
            row += 1;
        }
    }
    None
}

/// `#app-menu`: a ghost Menu-icon button whose dropdown lists `app_menu_groups`, split by
/// separators, and dispatches from `shell` (the PopupMenu's action_context). `stand_in` keeps
/// what held focus before the menu opened while it is open, and `open` follows the popup.
/// `code_target` is false on a tab with no code to generate. `recent` lists the recent
/// collections not open, by root, name and the folder hint that tells each from a namesake, for
/// the Open recent submenu.
// Each input is a plain fact the shell already holds; bundling them would only rename them.
#[allow(clippy::too_many_arguments)]
pub fn app_menu(
    shell: FocusHandle,
    stand_in: Rc<StandIn>,
    open: Rc<Cell<bool>>,
    scratch_only: bool,
    in_repo: bool,
    updates: bool,
    code_target: bool,
    recent: &[(PathBuf, SharedString, Option<String>)],
    cx: &App,
) -> impl IntoElement {
    // The open popup holds focus, so entries dispatch from the shell's handle to reach
    // the same handlers as the shell's key bindings.
    let disabled = app_menu_disabled_reasons(
        scratch_only,
        in_repo,
        updates,
        !recent.is_empty(),
        code_target,
    );
    let recent = recent_entries(recent);
    Button::new("app-menu")
        .solid_ring(cx)
        .ghost()
        .compact()
        .icon(IconName::Menu)
        .accessibility_label("Application menu")
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
            // The menu opens under the title bar and may take the rest of the window.
            let top = crate::style::resolve(crate::style::TITLE_BAR_HEIGHT, window);
            let mut menu = menu
                .action_context(shell.clone())
                .max_h(crate::ui::menu_room(window, top));
            for (i, group) in rows().into_iter().enumerate() {
                if i > 0 {
                    menu = menu.separator();
                }
                for row in group {
                    let label = row.label();
                    menu = match (row, disabled.iter().find(|(l, _)| *l == label)) {
                        (_, Some(&(_, reason))) => menu.item(greyed_entry(label, reason)),
                        (Row::Command(_, action), None) => menu.menu(label, action),
                        // The submenu inherits the shell as its action context from this menu.
                        (Row::Exports(exports), None) => {
                            menu.submenu(label, window, cx, move |sub, _, _| {
                                exports.iter().fold(sub, |sub, (label, action)| {
                                    sub.menu(*label, action.boxed_clone())
                                })
                            })
                        }
                        (Row::Recent(_), None) => {
                            let recent = recent.clone();
                            // The recents come first; the full picker, where rows can be
                            // removed, and clearing follow a separator.
                            menu.submenu(label, window, cx, move |sub, _, _| {
                                (recent.iter())
                                    .fold(sub, |sub, (label, root)| {
                                        let root = root.clone();
                                        sub.menu(
                                            label.clone(),
                                            Box::new(OpenRecentCollection { root }),
                                        )
                                    })
                                    .separator()
                                    .menu(MORE_RECENTS, Box::new(OpenRecent))
                                    .menu(
                                        crate::commands::label("collection.clear_recent"),
                                        Box::new(ClearRecentCollections),
                                    )
                            })
                        }
                    };
                }
            }
            menu
        })
        .on_open_change(move |now, window, _| {
            stand_in.freeze(*now);
            // The shell draws the slot's tooltip from this, so it redraws on each change.
            open.set(*now);
            window.refresh();
        })
}

/// The label of the submenu that lists the recent collections not open.
pub const RECENT_MENU: &str = "Open recent";

/// The Open recent submenu's row that opens the full recent picker.
pub const MORE_RECENTS: &str = "More…";

/// Why the Open recent row is greyed out.
pub const NO_RECENTS: &str = "No recent collections";

// The Open recent submenu's rows: each name with its folder hint, if any, in parentheses.
fn recent_entries(
    recent: &[(PathBuf, SharedString, Option<String>)],
) -> Vec<(SharedString, PathBuf)> {
    recent
        .iter()
        .map(|(root, name, hint)| {
            let label = match hint {
                Some(hint) => format!("{name} ({hint})").into(),
                None => name.clone(),
            };
            (label, root.clone())
        })
        .collect()
}

/// The id of the tooltip that says why a greyed entry cannot be used.
pub const APP_MENU_REASON_TIP: &str = "app-menu-reason-tooltip";

/// Command ids of the entries that act on a collection, which need a real one open.
pub(crate) const COLLECTION_ONLY: [&str; 7] = [
    "collection.close",
    "collection.export",
    "collection.export_keep_scripts",
    "collection.export_openapi",
    "collection.export_html",
    "collection.run",
    "collection.settings",
];

/// Why Generate code is greyed out while a WebSocket or MCP tab is active.
pub const NO_CODE: &str = "WebSocket and MCP requests have no code to generate";

/// Command ids of the entries that act on the current collection's git repository.
const REPOSITORY_ONLY: [&str; 2] = ["collection.switch_branch", "collection.show_changes"];

/// The labels of the entries to grey out: those that act on a collection while only the
/// scratch pad is open, those that act on a repository while the collection is in none,
/// Check for updates on a build without an update source and Open recent with no `recents`;
/// the active tab is taken to have code to generate.
pub fn app_menu_disabled(
    scratch_only: bool,
    in_repo: bool,
    updates: bool,
    recents: bool,
) -> Vec<&'static str> {
    app_menu_disabled_reasons(scratch_only, in_repo, updates, recents, true)
        .into_iter()
        .map(|(label, _)| label)
        .collect()
}

/// The entries `app_menu_disabled` greys out, each with the reason its tooltip gives; without a
/// `code_target` (a WebSocket tab is active) Generate code greys out too.
pub fn app_menu_disabled_reasons(
    scratch_only: bool,
    in_repo: bool,
    updates: bool,
    recents: bool,
    code_target: bool,
) -> Vec<(&'static str, &'static str)> {
    let mut off = registry()
        .into_iter()
        .filter_map(|c| {
            let reason = if scratch_only && COLLECTION_ONLY.contains(&c.id) {
                "Open a collection to use this"
            } else if !in_repo && REPOSITORY_ONLY.contains(&c.id) {
                "Open a collection in a git repository"
            } else if !updates && c.id == "view.check_for_updates" {
                crate::updates::NOT_CONFIGURED
            } else if !code_target && c.id == "request.generate_code" {
                NO_CODE
            } else {
                return None;
            };
            Some((c.label, reason))
        })
        .collect::<Vec<_>>();
    // The Export row greys out, for the same reason, when every export in it does.
    let exports: Vec<_> = (off.iter())
        .filter(|(label, _)| is_export(label))
        .copied()
        .collect();
    if let Some(&(_, reason)) = exports.first()
        && exports.len() == EXPORT_COMMANDS.len()
    {
        off.push((EXPORT_MENU, reason));
    }
    if !recents {
        off.push((RECENT_MENU, NO_RECENTS));
    }
    off
}

// A greyed entry drawn as an element, since the kit's plain items take no tooltip; it fills the
// row so a hover anywhere on it shows the reason, which opens beside the menu so it never hides
// the entries below.
fn greyed_entry(label: &'static str, reason: &'static str) -> PopupMenuItem {
    PopupMenuItem::element(move |_, cx| {
        let row = Rc::new(Cell::new(Bounds::default()));
        let painted = Rc::clone(&row);
        crate::ui::menu_label_cue(div(), cx)
            .id(label)
            .test_support()
            .w_full()
            .aria_label(label)
            .aria_description(reason)
            .tooltip(crate::ui::text_tooltip_beside(
                APP_MENU_REASON_TIP,
                reason,
                row,
                Placement::Right,
            ))
            .child(label)
            .on_prepaint(move |bounds, _, _| painted.set(bounds))
    })
    .disabled(true)
}
