//! The MCP edit API writes in the fixed key order and never adds a key whose value equals what
//! the file already reads as.

use crate::websocket_corpus::staged;

use apinata_core::{
    EditError, KeyValue, McpCall, McpSettings, McpTransport, RequestFile, RequestKind,
};
use std::fs;

const BASE: &str =
    "info:\n  name: Tools\n  type: mcp\n  seq: 1\n\nmcp:\n  transport: stdio\n  command: node\n";
const HTTP: &str =
    "info:\n  name: r\n  type: http\n  seq: 1\n\nhttp:\n  method: GET\n  url: http://x.test/\n";

/// The bytes saved after `edit` on a copy of `text`.
fn edited(text: &str, edit: impl FnOnce(&mut RequestFile)) -> String {
    let (_dir, path) = staged(text);
    let mut r = RequestFile::load(&path).expect("loads");
    edit(&mut r);
    r.save().expect("saves");
    fs::read_to_string(&path).expect("read back")
}

fn loaded(text: &str) -> (tempfile::TempDir, RequestFile) {
    let (dir, path) = staged(text);
    (dir, RequestFile::load(&path).expect("loads"))
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn an_item_without_the_keys_reads_the_defaults() {
    let (_d, r) = loaded(BASE);
    assert_eq!(r.mcp_transport(), Some(McpTransport::Stdio));
    assert_eq!(r.mcp_command(), "node");
    assert!(r.mcp_args().is_empty());
    assert_eq!(r.mcp_cwd(), None);
    assert!(r.mcp_env().is_empty());
    assert_eq!(r.mcp_settings(), McpSettings::new(10000, 30000));
    assert!(r.mcp_calls().is_empty());
}

#[test]
fn an_absent_or_unknown_transport_reads_as_none() {
    let (_d, r) = loaded(&BASE.replace("  transport: stdio\n", ""));
    assert_eq!(r.mcp_transport(), None);
    let (_d, r) = loaded(&BASE.replace("transport: stdio", "transport: sse"));
    assert_eq!(r.mcp_transport(), None);
    let (_d, r) = loaded(&BASE.replace("transport: stdio", "transport: http"));
    assert_eq!(r.mcp_transport(), Some(McpTransport::Http));
}

#[test]
fn writing_the_current_values_adds_nothing_and_leaves_the_file_clean() {
    let (_d, mut r) = loaded(BASE);
    r.set_mcp_transport(McpTransport::Stdio).expect("transport");
    r.set_mcp_command("node").expect("command");
    r.set_mcp_args(&[]).expect("args");
    r.set_mcp_cwd(None).expect("cwd");
    r.set_mcp_env(Vec::new()).expect("env");
    r.set_mcp_settings(McpSettings::new(10000, 30000))
        .expect("settings");
    r.set_mcp_calls(&[]).expect("calls");
    assert!(!r.is_dirty());
}

#[test]
fn launch_fields_land_after_the_command_in_order() {
    let out = edited(BASE, |r| {
        r.set_mcp_env(vec![KeyValue::new("API_TOKEN", "{{token}}")])
            .expect("env");
        r.set_mcp_cwd(Some("tools")).expect("cwd");
        r.set_mcp_args(&strings(&["server.js", "--stdio"]))
            .expect("args");
    });
    assert_eq!(
        out,
        BASE.to_owned()
            + "  args:\n    - server.js\n    - --stdio\n  cwd: tools\n  env:\n    - name: API_TOKEN\n      value: \"{{token}}\"\n"
    );
    let (_d, r) = loaded(&out);
    assert_eq!(r.mcp_args(), strings(&["server.js", "--stdio"]));
    assert_eq!(r.mcp_cwd().as_deref(), Some("tools"));
    assert_eq!(r.mcp_env(), vec![KeyValue::new("API_TOKEN", "{{token}}")]);
}

#[test]
fn transport_and_command_are_rewritten_in_place() {
    let out = edited(BASE, |r| {
        r.set_mcp_transport(McpTransport::Http).expect("transport");
        r.set_mcp_command("npx").expect("command");
    });
    assert_eq!(out, BASE.replace("stdio", "http").replace("node", "npx"));
}

#[test]
fn numeric_args_read_as_text_and_an_equal_list_keeps_their_scalars() {
    let text = BASE.to_owned() + "  args:\n    - --port\n    - 3000\n";
    let (_d, mut r) = loaded(&text);
    assert_eq!(r.mcp_args(), strings(&["--port", "3000"]));
    r.set_mcp_args(&strings(&["--port", "3000"])).expect("args");
    assert!(!r.is_dirty());
}

#[test]
fn none_and_empty_remove_cwd_args_and_env() {
    let full =
        BASE.to_owned() + "  args:\n    - a\n  cwd: tools\n  env:\n    - name: K\n      value: v\n";
    let out = edited(&full, |r| {
        r.set_mcp_args(&[]).expect("args");
        r.set_mcp_cwd(None).expect("cwd");
        r.set_mcp_env(Vec::new()).expect("env");
    });
    assert_eq!(out, BASE);
}

// Pins the Decision: env rows are header rows, `disabled` when off, unknown keys kept per row.
#[test]
fn env_rows_keep_the_header_shape_and_unknown_keys() {
    let text = BASE.to_owned()
        + "  env:\n    - name: A\n      value: \"1\"\n      note: kept\n    - name: B\n      value: \"2\"\n";
    let (_d, r) = loaded(&text);
    let mut env = r.mcp_env();
    env[1].enabled = false;
    let out = edited(&text, |r| r.set_mcp_env(env).expect("env"));
    assert_eq!(
        out,
        BASE.to_owned()
            + "  env:\n    - name: A\n      value: \"1\"\n      note: kept\n    - name: B\n      value: \"2\"\n      disabled: true\n"
    );
}

#[test]
fn settings_write_both_keys_and_keep_unknown_ones() {
    let out = edited(BASE, |r| {
        r.set_mcp_settings(McpSettings::new(5000, 2000))
            .expect("settings")
    });
    assert_eq!(
        out,
        BASE.to_owned() + "\nsettings:\n  timeout: 5000\n  callTimeout: 2000\n"
    );
    let with_extra =
        BASE.to_owned() + "\nsettings:\n  timeout: 1\n  callTimeout: 2\n  future: kept\n";
    let out = edited(&with_extra, |r| {
        r.set_mcp_settings(McpSettings::new(3, 4))
            .expect("settings")
    });
    assert_eq!(
        out,
        BASE.to_owned() + "\nsettings:\n  timeout: 3\n  callTimeout: 4\n  future: kept\n"
    );
    let (_d, r) = loaded(&out);
    assert_eq!(r.mcp_settings(), McpSettings::new(3, 4));
    let (_d, r) = loaded(&(BASE.to_owned() + "\nsettings:\n  timeout: soon\n  callTimeout: -1\n"));
    assert_eq!(r.mcp_settings(), McpSettings::new(10000, 30000));
}

#[test]
fn calls_are_a_list_in_the_fixed_entry_order_and_none_removes_it() {
    let mut add = McpCall::new("add", "add", "{\"a\": 1}");
    add.selected = true;
    let list = McpCall::new("list", "list_files", "{}");
    let both = [add.clone(), list.clone()];
    let out = edited(BASE, |r| r.set_mcp_calls(&both).expect("calls"));
    let want = BASE.to_owned()
        + "  calls:\n    - title: add\n      selected: true\n      tool: add\n      arguments: '{\"a\": 1}'\n    - title: list\n      selected: false\n      tool: list_files\n      arguments: \"{}\"\n";
    assert_eq!(out, want);
    let (_d, r) = loaded(&out);
    assert_eq!(r.mcp_calls(), both);
    assert_eq!(edited(&out, |r| r.set_mcp_calls(&[]).expect("none")), BASE);
}

// Unknown keys inside a call survive a calls edit, as keys beside the list do.
#[test]
fn a_calls_edit_keeps_unknown_keys_inside_and_beside_entries() {
    let text = BASE.to_owned()
        + "  calls:\n    - title: a\n      selected: false\n      tool: t\n      arguments: \"{}\"\n      extra: inside\n  extra: kept\n";
    let (_d, r) = loaded(&text);
    let mut calls = r.mcp_calls();
    calls.push(McpCall::new("b", "u", "{}"));
    let out = edited(&text, |r| r.set_mcp_calls(&calls).expect("calls"));
    assert!(out.contains("      extra: inside\n"), "{out}");
    assert!(out.contains("  extra: kept\n"), "{out}");
    assert!(out.contains("    - title: b\n"), "{out}");
}

/// Two saved calls, each with a key the app does not model.
fn two() -> String {
    BASE.to_owned()
        + "  calls:\n    - title: a\n      selected: true\n      tool: add\n      arguments: '{\"a\": 1}'\n      extra: kept\n    - title: b\n      selected: false\n      tool: list\n      arguments: \"{}\"\n      note: x\n"
}

#[test]
fn renaming_one_call_keeps_the_others_byte_for_byte_and_unknown_keys_everywhere() {
    let text = two();
    let (_d, r) = loaded(&text);
    let mut calls = r.mcp_calls();
    calls[0].title = "sum".into();
    let out = edited(&text, |r| r.set_mcp_calls(&calls).expect("calls"));
    assert_eq!(out, text.replace("    - title: a\n", "    - title: sum\n"));
}

#[test]
fn a_selection_change_touches_only_the_selected_flags() {
    let text = two();
    let (_d, r) = loaded(&text);
    let mut calls = r.mcp_calls();
    calls[0].selected = false;
    calls[1].selected = true;
    let out = edited(&text, |r| r.set_mcp_calls(&calls).expect("calls"));
    let want = text
        .replace(
            "      selected: true\n      tool: add",
            "      selected: false\n      tool: add",
        )
        .replace(
            "      selected: false\n      tool: list",
            "      selected: true\n      tool: list",
        );
    assert_eq!(out, want);
}

#[test]
fn deleting_and_adding_keep_the_other_entries_as_read() {
    let text = two();
    let (_d, r) = loaded(&text);
    let mut calls = vec![r.mcp_calls()[1].clone()];
    calls.push(McpCall::new("c", "echo", "{}"));
    let out = edited(&text, |r| r.set_mcp_calls(&calls).expect("calls"));
    let want = BASE.to_owned()
        + "  calls:\n    - title: b\n      selected: false\n      tool: list\n      arguments: \"{}\"\n      note: x\n    - title: c\n      selected: false\n      tool: echo\n      arguments: \"{}\"\n";
    assert_eq!(out, want);
}

#[test]
fn a_changed_sparse_call_gains_the_missing_keys_before_its_unknown_ones() {
    let text = BASE.to_owned() + "  calls:\n    - title: b\n      tool: list\n      note: x\n";
    let (_d, r) = loaded(&text);
    let mut calls = r.mcp_calls();
    calls[0].selected = true;
    let out = edited(&text, |r| r.set_mcp_calls(&calls).expect("calls"));
    let want = BASE.to_owned()
        + "  calls:\n    - title: b\n      selected: true\n      tool: list\n      arguments: \"\"\n      note: x\n";
    assert_eq!(out, want);
}

// A hand-written mapping `arguments` and a non-bool `selected` read as defaults; an edit to
// another field of the same entry, or to a sibling, keeps both nodes as written.
#[test]
fn an_edit_keeps_fields_it_did_not_change_as_written() {
    let text = BASE.to_owned()
        + "  calls:\n    - title: a\n      selected: yes\n      tool: add\n      arguments:\n        a: 1\n    - title: b\n      selected: 1\n      tool: list\n      arguments:\n        - x\n";
    let (_d, r) = loaded(&text);
    let mut calls = r.mcp_calls();
    calls[0].title = "sum".into();
    calls[1].selected = true;
    let out = edited(&text, |r| r.set_mcp_calls(&calls).expect("calls"));
    let want = BASE.to_owned()
        + "  calls:\n    - title: sum\n      selected: yes\n      tool: add\n      arguments:\n        a: 1\n    - title: b\n      selected: true\n      tool: list\n      arguments:\n        - x\n";
    assert_eq!(out, want);
}

#[test]
fn an_equal_list_leaves_the_file_clean() {
    let (_d, mut r) = loaded(&two());
    let calls = r.mcp_calls();
    r.set_mcp_calls(&calls).expect("calls");
    assert!(!r.is_dirty());
}

#[test]
fn a_read_call_compares_and_prints_like_a_built_one() {
    let (_d, r) = loaded(&two());
    let read = r.mcp_calls()[1].clone();
    let built = McpCall::new("b", "list", "{}");
    assert_eq!(read, built);
    assert_eq!(format!("{read:?}"), format!("{built:?}"));
}

#[test]
fn a_sparse_call_reads_with_defaults() {
    let (_d, r) = loaded(&(BASE.to_owned() + "  calls:\n    - tool: add\n"));
    let c = &r.mcp_calls()[0];
    assert_eq!(
        (
            c.title.as_str(),
            c.selected,
            c.tool.as_str(),
            c.arguments.as_str()
        ),
        ("", false, "add", "")
    );
}

#[test]
fn every_setter_refuses_other_kinds_and_writes_nothing() {
    let (_d, mut r) = loaded(HTTP);
    let results = [
        ("transport", r.set_mcp_transport(McpTransport::Http)),
        ("command", r.set_mcp_command("node")),
        ("args", r.set_mcp_args(&strings(&["a"]))),
        ("cwd", r.set_mcp_cwd(Some("x"))),
        ("env", r.set_mcp_env(vec![KeyValue::new("K", "v")])),
        ("mcp settings", r.set_mcp_settings(McpSettings::new(1, 1))),
        ("calls", r.set_mcp_calls(&[McpCall::new("a", "t", "{}")])),
    ];
    for (field, result) in results {
        let e = result.expect_err(field);
        assert!(
            matches!(
                e,
                EditError::WrongKind {
                    kind: RequestKind::Http,
                    ..
                }
            ),
            "{e:?}"
        );
        assert_eq!(
            e.to_string(),
            format!("`{field}` cannot be set on HTTP requests")
        );
    }
    assert!(!r.is_dirty());
    assert_eq!((r.mcp_transport(), r.mcp_command()), (None, String::new()));
    assert!(r.mcp_calls().is_empty() && r.mcp_env().is_empty());
}
