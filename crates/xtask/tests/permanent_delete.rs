//! Which sources name a permanent delete of an item. This reads text only: that the command line
//! and the MCP server keep a refused item is proved by their own tests.

use crate::foreign_patterns::{files_with, source_files};

const CORE: &str = "crates/apinata-core/src/collection/tree.rs";
const APP: &str = "crates/apinata-app/";

#[test]
fn outside_the_app_only_its_definition_names_delete_for_good() {
    let named = files_with(&["delete_for_good", "DeleteForGood"]);
    let outside: Vec<&String> = named.iter().filter(|f| !f.starts_with(APP)).collect();
    assert_eq!(outside, [CORE]);
}

#[test]
fn in_the_app_only_the_question_and_the_actor_name_the_command() {
    let named: Vec<String> = files_with(&["DeleteForGood"]).into_iter().collect();
    let expected = ["actor.rs", "command.rs", "sidebar/for_good.rs"];
    assert_eq!(named, expected.map(|f| format!("{APP}src/{f}")));
}

#[test]
fn in_the_app_only_the_actor_calls_cores_permanent_delete() {
    let calls = files_with(&[".delete_for_good(", "Collection::delete_for_good"]);
    let app: Vec<&String> = calls.iter().filter(|f| f.starts_with(APP)).collect();
    assert_eq!(app, ["crates/apinata-app/src/actor.rs"]);
}

// In a team clash only the dialog's question gives this answer; the other lines define or match it.
#[test]
fn only_the_team_sync_question_answers_a_clash_with_a_delete_without_a_trash() {
    let mut files = source_files();
    files.sort();
    let named: Vec<(String, &str)> = (files.iter())
        .flat_map(|(file, text)| text.lines().map(move |line| (file.clone(), line.trim())))
        .filter(|(_, line)| line.contains("DeleteWithoutTrash") && !line.starts_with("//"))
        .collect();
    let expected = [
        ("team_sync_dialog.rs", "ClashAnswer::DeleteWithoutTrash"),
        (
            "team_text.rs",
            "ClashAnswer::DeleteAgain | ClashAnswer::DeleteWithoutTrash",
        ),
        ("workspace.rs", "DeleteWithoutTrash,"),
        (
            "workspace.rs",
            "use ClashAnswer::{DeleteAgain, DeleteWithoutTrash, KeepTheirs, UseMine};",
        ),
        (
            "workspace.rs",
            "(ClashKind::Copy, DeleteAgain | DeleteWithoutTrash) => {",
        ),
        (
            "workspace.rs",
            "(ClashKind::DeletedLocally, DeleteWithoutTrash) => delete(None),",
        ),
    ];
    let expected = expected.map(|(file, line)| (format!("{APP}src/{file}"), line));
    assert_eq!(named, expected);
}

// So neither the command line nor the MCP server can settle a clash with a delete.
#[test]
fn only_the_apps_workspace_calls_cores_delete_of_a_clash() {
    let calls: Vec<String> = files_with(&[".delete_again("]).into_iter().collect();
    assert_eq!(calls, [format!("{APP}src/workspace.rs")]);
}

// A finished cut may only remove what its copy holds, so the paste never names another delete.
#[test]
fn a_finished_cut_only_removes_what_was_copied() {
    let named: Vec<String> = files_with(&["TreeOp::RemoveCopied"]).into_iter().collect();
    let expected = ["actor.rs", "sidebar/paste.rs"];
    assert_eq!(named, expected.map(|f| format!("{APP}src/{f}")));
    let calls: Vec<String> = files_with(&[".remove_copied("]).into_iter().collect();
    assert_eq!(calls, [format!("{APP}src/actor.rs")]);
    let paste = format!("{APP}src/sidebar/paste.rs");
    // Only a paste for a cut waits for the disk.
    let synced: Vec<String> = (files_with(&[".for_cut("]).into_iter())
        .filter(|f| f.starts_with(APP))
        .collect();
    assert_eq!(synced, std::slice::from_ref(&paste));
    let other = [
        "TreeOp::Delete",
        "TreeOp::Trash",
        "Verb::Delete",
        "remove_file",
        "remove_dir",
    ];
    for needle in other {
        assert!(!files_with(&[needle]).contains(&paste), "{needle}");
    }
}

/// The names `text` takes from core's `item_ops`, by path or by import, and `*` or `as` for an
/// import that would hide them.
fn item_ops_names(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    for (at, found) in text.match_indices("item_ops") {
        let rest = text[at + found.len()..].trim_start();
        if rest.starts_with("as ") {
            names.push("as".to_owned());
        } else if let Some(rest) = rest.strip_prefix("::") {
            let group = rest.strip_prefix('{').and_then(|r| r.split('}').next());
            let one = rest.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '*');
            match group {
                Some(group) => names.extend(group.split(',').map(|n| {
                    let renamed = n.trim().starts_with("self as ");
                    if renamed { "as" } else { n.trim() }.to_owned()
                })),
                None => names.extend(one.take(1).map(str::to_owned)),
            }
        }
    }
    names
}

#[test]
fn the_command_line_and_the_mcp_server_never_name_cores_permanent_item_delete() {
    let mut seen = Vec::new();
    for (file, text) in source_files() {
        if !file.starts_with("crates/apinata-cli/") && !file.starts_with("crates/apinata-mcp/") {
            continue;
        }
        for name in item_ops_names(&text) {
            let hidden = name == "*" || name == "as" || name.starts_with("delete_item");
            assert!(!hidden, "{file} takes `{name}` from item_ops");
            seen.push(name);
        }
        for method in [".delete_empty_folder(", "Collection::delete"] {
            assert!(!text.contains(method), "{file} names `{method}`");
        }
    }
    let trashes = seen.iter().filter(|n| *n == "trash_item_logged").count();
    assert_eq!(trashes, 2, "the scan sees both callers of the trash");
}

/// Each line of the command line's and the MCP server's sources with a `.delete(` call. Text cannot
/// tell a collection's permanent delete from another type's.
fn delete_calls(files: &[(String, String)]) -> Vec<(&str, &str)> {
    let shells = ["crates/apinata-cli/", "crates/apinata-mcp/"];
    (files.iter())
        .filter(|(file, _)| shells.iter().any(|s| file.starts_with(s)))
        .flat_map(|(file, text)| text.lines().map(move |line| (file.as_str(), line.trim())))
        .filter(|(_, line)| line.contains(".delete("))
        .collect()
}

#[test]
fn the_command_line_and_the_mcp_server_delete_only_cookies_and_secrets() {
    let mut files = source_files();
    files.sort();
    assert_eq!(
        delete_calls(&files),
        [
            ("crates/apinata-cli/src/env_cmd.rs", "self.inner.delete(k)"),
            ("crates/apinata-cli/src/import.rs", "self.inner.delete(key)"),
            (
                "crates/apinata-mcp/src/cookies.rs",
                "removed: jar.delete(domain, &args.path, &args.name),"
            ),
        ]
    );
}

#[test]
fn the_scan_sees_a_collections_own_delete() {
    let text = "fn f() {\n    c.delete(&item)?;\n}";
    let file = |name: &str| (name.to_owned(), text.to_owned());
    let files = [
        file("crates/apinata-app/src/a.rs"),
        file("crates/apinata-cli/src/b.rs"),
        file("crates/apinata-mcp/src/c.rs"),
    ];
    let found = delete_calls(&files);
    assert_eq!(
        found,
        [
            ("crates/apinata-cli/src/b.rs", "c.delete(&item)?;"),
            ("crates/apinata-mcp/src/c.rs", "c.delete(&item)?;"),
        ]
    );
}

#[test]
fn the_scan_reads_paths_groups_globs_and_renames() {
    for (text, names) in [
        ("item_ops::delete_item(c, p)", vec!["delete_item"]),
        (
            "use core::item_ops::{self, delete_item as d};",
            vec!["self", "delete_item as d"],
        ),
        ("use core::item_ops::*;", vec!["*"]),
        ("use core::item_ops as ops;", vec!["as"]),
        ("use core::item_ops::{self as ops};", vec!["as"]),
        ("use core::{Collection, item_ops};", vec![]),
    ] {
        assert_eq!(item_ops_names(text), names, "{text}");
    }
}
