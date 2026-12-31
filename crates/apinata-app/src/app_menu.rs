//! The title bar's app menu: one dropdown over the window-level actions the shell handles.

use crate::ui::SolidRing as _;
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::{ElementExt as _, Placement};
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::*;
use gpui_kit::{
    Action, Anchor, App, Bounds, FocusHandle, IntoElement, SharedString, TestSupportExt as _,
    Window, div,
};

use crate::commands::registry;
use crate::palette::{ClearRecentCollections, OpenRecent, OpenRecentCollection};
use crate::stand_in::StandIn;

/// The label of the submenu that holds the exports, in this menu and a collection's row menu.
pub const EXPORT_MENU: &str = "Export collection";

/// Command ids of the exports the Export submenu holds, in order.
pub const EXPORT_COMMANDS: [&str; 4] = [
    "collection.export",
    "collection.export_keep_scripts",
    "collection.export_openapi",
    "collection.export_html",
];

/// The label of the submenu that holds the new requests, in this menu and the sidebar's
/// collection and folder menus.
pub const NEW_REQUEST_MENU: &str = "New request";

/// Command ids of the requests the New request submenu creates, in order.
pub const NEW_REQUEST_COMMANDS: [&str; 6] = [
    "collection.new_request",
    "collection.new_graphql_request",
    "collection.new_websocket_request",
    "collection.new_socketio_request",
    "collection.new_grpc_request",
    "collection.new_mcp_request",
];

/// The label of the submenu that holds the imports.
pub const IMPORT_MENU: &str = "Import";

/// Command ids of the imports the Import submenu holds, in order.
pub const IMPORT_COMMANDS: [&str; 3] = [
    "collection.import",
    "collection.import_curl",
    "environment.import",
];

/// The label of the submenu that holds updates, logs, diagnostics and About.
pub const HELP_MENU: &str = "Help";

const HELP_COMMANDS: [&str; 4] = [
    "view.check_for_updates",
    "view.open_logs_folder",
    "view.copy_diagnostic_info",
    "view.about",
];

// One top-level row of the menu's shape: a command, or a submenu of commands under a label.
enum Shape {
    Command(&'static str),
    Submenu(&'static str, &'static [&'static str]),
}

// The menu as drawn, group by group. Families of three or more fold into a submenu, so the
// whole menu fits a short window without scrolling.
const MENU: [&[Shape]; 4] = [
    &[
        Shape::Command("collection.open"),
        Shape::Command("collection.open_recent"),
        Shape::Command("collection.clone"),
        Shape::Command("collection.new"),
        Shape::Submenu(IMPORT_MENU, &IMPORT_COMMANDS),
        Shape::Submenu(EXPORT_MENU, &EXPORT_COMMANDS),
        Shape::Command("collection.run"),
        Shape::Command("collection.settings"),
        Shape::Command("collection.close"),
    ],
    &[
        Shape::Submenu(NEW_REQUEST_MENU, &NEW_REQUEST_COMMANDS),
        Shape::Command("request.save"),
        Shape::Command("request.save_all"),
    ],
    &[
        Shape::Command("environment.cookies"),
        Shape::Command("environment.runtime_variables"),
        Shape::Command("view.history"),
    ],
    &[
        Shape::Command("view.preferences"),
        Shape::Command("view.command_palette"),
        Shape::Submenu(HELP_MENU, &HELP_COMMANDS),
    ],
];

/// Why a row that acts on a collection is greyed out with none open.
pub const NO_COLLECTION_TIP: &str = "Open a collection to use this";

/// Appends a row for each command of `ids` to `menu`, labelled as in a submenu. A command in
/// `off` is greyed out and says it needs a collection.
pub fn command_rows(menu: PopupMenu, ids: &[&'static str], off: &[&str]) -> PopupMenu {
    let mut commands = registry();
    ids.iter().fold(menu, |menu, id| {
        let label = submenu_row_label(id);
        if off.contains(id) {
            return menu.item(greyed_entry(label, NO_COLLECTION_TIP, Placement::Right));
        }
        let found = commands.iter().position(|c| c.id == *id);
        let target = found.and_then(|ix| commands.swap_remove(ix).targets.into_iter().next());
        match target {
            Some(target) => menu.menu(label, target.action),
            None => menu,
        }
    })
}

/// The label of command `id`'s row inside a submenu: short where the submenu's own label says
/// the rest, the command's name otherwise.
pub fn submenu_row_label(id: &str) -> &'static str {
    match id {
        "collection.new_request" => "HTTP",
        "collection.new_graphql_request" => "GraphQL",
        "collection.new_websocket_request" => "WebSocket",
        "collection.new_socketio_request" => "Socket.IO",
        "collection.new_grpc_request" => "gRPC",
        "collection.new_mcp_request" => "MCP",
        "collection.new_folder" => "Folder",
        "collection.new" | "collection.import" => "Collection…",
        "collection.import_curl" => "curl command…",
        "environment.import" => "Environment…",
        _ => crate::commands::label(id),
    }
}

// A command of the menu: its id, its registry name and its first target's action.
struct Entry {
    id: &'static str,
    name: &'static str,
    action: Box<dyn Action>,
}

// One top-level row of the open menu: a command, a submenu with its commands, or the submenu
// of recent collections, standing for the recent picker's command.
enum Row {
    Command(Entry),
    Submenu(&'static str, &'static [&'static str], Vec<Entry>),
    Recent(Entry),
}

impl Row {
    fn label(&self) -> &'static str {
        match self {
            Row::Command(entry) => entry.name,
            Row::Submenu(label, ..) => label,
            Row::Recent(_) => RECENT_MENU,
        }
    }

    fn entries(&self) -> &[Entry] {
        match self {
            Row::Command(entry) | Row::Recent(entry) => std::slice::from_ref(entry),
            Row::Submenu(_, _, entries) => entries,
        }
    }
}

// The menu's rows by group, each command looked up in the registry by id.
// Menu ids and their targets are fixed registry entries, so a missing one is a bug every launch hits.
#[allow(clippy::expect_used)]
fn rows() -> Vec<Vec<Row>> {
    let mut commands = registry();
    let mut entry = |id: &'static str| {
        let ix = commands.iter().position(|c| c.id == id).expect(id);
        let c = commands.swap_remove(ix);
        let target = c.targets.into_iter().next();
        Entry {
            id,
            name: c.label,
            action: target.expect("every menu command has a target").action,
        }
    };
    MENU.iter()
        .map(|group| {
            group
                .iter()
                .map(|shape| match shape {
                    Shape::Command("collection.open_recent") => {
                        Row::Recent(entry("collection.open_recent"))
                    }
                    Shape::Command(id) => Row::Command(entry(id)),
                    Shape::Submenu(label, ids) => {
                        Row::Submenu(label, ids, ids.iter().map(|id| entry(id)).collect())
                    }
                })
                .collect()
        })
        .collect()
}

/// The menu's commands by group, in order, those inside a submenu included: each as its
/// registry name and first target's action.
pub fn app_menu_groups() -> Vec<Vec<(&'static str, Box<dyn Action>)>> {
    rows()
        .into_iter()
        .map(|group| {
            group
                .into_iter()
                .flat_map(|row| match row {
                    Row::Command(entry) | Row::Recent(entry) => vec![entry],
                    Row::Submenu(_, _, entries) => entries,
                })
                .map(|entry| (entry.name, entry.action))
                .collect()
        })
        .collect()
}

/// The labels of the open menu's top-level rows by group, a submenu as its own label.
pub fn app_menu_rows() -> Vec<Vec<&'static str>> {
    rows()
        .iter()
        .map(|g| g.iter().map(Row::label).collect())
        .collect()
}

/// Every menu command in order, those inside a submenu included, without the separators.
pub fn app_menu_items() -> Vec<(&'static str, Box<dyn Action>)> {
    app_menu_groups().into_iter().flatten().collect()
}

/// The top-level popup row that dispatches `action`, or the submenu row that holds it, counting
/// one separator row between groups.
pub fn app_menu_index(action: &dyn Action) -> Option<usize> {
    let mut at = 0;
    for (i, group) in rows().iter().enumerate() {
        at += usize::from(i > 0);
        for row in group {
            if row.entries().iter().any(|e| e.action.partial_eq(action)) {
                return Some(at);
            }
            at += 1;
        }
    }
    None
}

/// The row of `action` inside the submenu its top-level row opens; `None` for a top-level
/// command and for the recent picker, whose submenu lists collections.
pub fn app_menu_submenu_index(action: &dyn Action) -> Option<usize> {
    rows().iter().flatten().find_map(|row| match row {
        Row::Submenu(_, _, entries) => entries.iter().position(|e| e.action.partial_eq(action)),
        _ => None,
    })
}

/// A submenu row labelled `label` over the commands `ids`, in order: `add` appends each
/// command's row, given its id and its label inside the submenu. The app menu and the sidebar's
/// row menus build New request through this, so the kinds and their order cannot drift apart.
pub fn command_submenu(
    label: &'static str,
    ids: &'static [&'static str],
    window: &mut Window,
    cx: &mut App,
    add: impl Fn(PopupMenu, &'static str, &'static str, &mut App) -> PopupMenu + 'static,
) -> PopupMenuItem {
    let sub = PopupMenu::build(window, cx, move |sub, _, cx| {
        (ids.iter()).fold(sub, |sub, id| add(sub, id, submenu_row_label(id), cx))
    });
    PopupMenuItem::submenu(label, sub)
}

/// `#app-menu`: a ghost Menu-icon button whose dropdown lists the menu's rows, split by
/// separators, and dispatches from `shell` (the PopupMenu's action_context). `stand_in` keeps
/// what held focus before the menu opened while it is open, and `open` follows the popup.
/// `recent` lists the recent collections not open, by root, name and the folder hint that
/// tells each from a namesake, for the Open recent submenu.
pub fn app_menu(
    shell: FocusHandle,
    stand_in: Rc<StandIn>,
    open: Rc<Cell<bool>>,
    scratch_only: bool,
    updates: bool,
    recent: &[(PathBuf, SharedString, Option<String>)],
    cx: &App,
) -> impl IntoElement {
    // The open popup holds focus, so entries dispatch from the shell's handle to reach
    // the same handlers as the shell's key bindings.
    let disabled = disabled_commands(scratch_only, updates);
    let no_recents = recent.is_empty();
    let recent = recent_entries(recent);
    crate::ui::IconButton::new("app-menu")
        .solid_ring(cx)
        .ghost()
        .compact()
        .icon(IconName::Menu)
        .accessibility_label("Application menu")
        .named(crate::shell::APP_MENU_TIP)
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
            // The menu opens under the title bar and may take the rest of the window.
            let top = crate::style::resolve(crate::style::TITLE_BAR_HEIGHT, window);
            let mut menu = menu
                .action_context(shell.clone())
                .max_h(crate::ui::menu_room(window, top));
            let reason = |id: &str| disabled.iter().find(|(d, _)| *d == id).map(|(_, r)| *r);
            for (i, group) in rows().into_iter().enumerate() {
                if i > 0 {
                    menu = menu.separator();
                }
                for row in group {
                    let label = row.label();
                    menu = match row {
                        Row::Command(entry) => match reason(entry.id) {
                            Some(reason) => {
                                menu.item(greyed_entry(label, reason, Placement::Right))
                            }
                            None => menu.menu(label, entry.action),
                        },
                        Row::Recent(_) if no_recents => {
                            menu.item(greyed_entry(label, NO_RECENTS, Placement::Right))
                        }
                        Row::Recent(_) => {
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
                        // A submenu greys out whole, with no submenu to open, when every
                        // command in it is off; otherwise each greyed row inside says why.
                        Row::Submenu(_, ids, entries) => match whole_reason(&entries, &disabled) {
                            Some(reason) => {
                                menu.item(greyed_entry(label, reason, Placement::Right))
                            }
                            None => {
                                let entries: Vec<_> = (entries.into_iter())
                                    .map(|e| (e.id, e.action, reason(e.id)))
                                    .collect();
                                // The submenu inherits the shell as its action context.
                                let add = move |sub: PopupMenu, id, label, _: &mut App| {
                                    match entries.iter().find(|(e, ..)| *e == id) {
                                        // The tooltip opens on the far side from this menu.
                                        Some((_, _, Some(reason))) => {
                                            sub.item(greyed_entry(label, reason, Placement::Left))
                                        }
                                        Some((_, action, None)) => {
                                            sub.menu(label, action.boxed_clone())
                                        }
                                        None => sub,
                                    }
                                };
                                menu.item(command_submenu(label, ids, window, cx, add))
                            }
                        },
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

// The menu's commands that are off, by id, each with the reason its tooltip gives.
fn disabled_commands(scratch_only: bool, updates: bool) -> Vec<(&'static str, &'static str)> {
    (rows().iter().flatten())
        .flat_map(Row::entries)
        .filter_map(|e| {
            let reason = if scratch_only && COLLECTION_ONLY.contains(&e.id) {
                NO_COLLECTION_TIP
            } else if !updates && e.id == "view.check_for_updates" {
                crate::updates::NOT_CONFIGURED
            } else {
                return None;
            };
            Some((e.id, reason))
        })
        .collect()
}

// The reason a submenu row greys out whole: the first command's, when every command is off.
fn whole_reason(entries: &[Entry], disabled: &[(&str, &'static str)]) -> Option<&'static str> {
    let off = |e: &Entry| disabled.iter().find(|(id, _)| *id == e.id).map(|(_, r)| *r);
    let first = off(entries.first()?)?;
    entries.iter().all(|e| off(e).is_some()).then_some(first)
}

/// The labels of the rows to grey out: those that act on a collection while only the scratch
/// pad is open, Check for updates on a build without an update source and Open recent with no
/// `recents`. A command inside a submenu is named by its registry name.
pub fn app_menu_disabled(scratch_only: bool, updates: bool, recents: bool) -> Vec<&'static str> {
    app_menu_disabled_reasons(scratch_only, updates, recents)
        .into_iter()
        .map(|(label, _)| label)
        .collect()
}

/// The rows `app_menu_disabled` greys out, each with the reason its tooltip gives; a submenu
/// whose commands are all off is listed by its own label too, since it greys out whole.
pub fn app_menu_disabled_reasons(
    scratch_only: bool,
    updates: bool,
    recents: bool,
) -> Vec<(&'static str, &'static str)> {
    let disabled = disabled_commands(scratch_only, updates);
    let mut off = Vec::new();
    for row in rows().iter().flatten() {
        let named = (row.entries().iter())
            .filter_map(|e| Some((e.name, disabled.iter().find(|(id, _)| *id == e.id)?.1)));
        off.extend(named);
        if let Row::Submenu(label, _, entries) = row
            && let Some(reason) = whole_reason(entries, &disabled)
        {
            off.push((*label, reason));
        }
    }
    if !recents {
        off.push((RECENT_MENU, NO_RECENTS));
    }
    off
}

// A greyed entry drawn as an element, since the kit's plain items take no tooltip; it fills the
// row so a hover anywhere on it shows the reason, which opens beside the menu so it never hides
// the entries below.
fn greyed_entry(label: &'static str, reason: &'static str, side: Placement) -> PopupMenuItem {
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
                side,
            ))
            .child(label)
            .on_prepaint(move |bounds, _, _| painted.set(bounds))
    })
    .disabled(true)
}
