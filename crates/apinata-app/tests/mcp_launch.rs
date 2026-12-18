//! The consent dialog's rows and question, and reading and remembering approvals.

use crate::support::*;

use apinata_app::mcp_launch::{
    ALWAYS, CANCEL, CODE_WARNING, LaunchAnswer, LaunchRow, ONCE, SUMMARY_MANY, SUMMARY_ONE,
    answer_of, approved, launch_ask, launch_rows, launch_text, remember, warned, warning_summary,
};
use apinata_core::{ContextOptions, McpTarget};
use std::path::Path;
use tempfile::TempDir;

/// Writes a stdio item `m.yml` running `node server.js "--port 3000"` with `env` into `dir`
/// and resolves it.
fn target_at(dir: &Path, env: &[(&str, &str)], options: ContextOptions) -> McpTarget {
    let mut item = String::from(
        "info:\n  name: m\n  type: mcp\nmcp:\n  transport: stdio\n  command: node\n  args:\n    - server.js\n    - --port 3000\n",
    );
    if !env.is_empty() {
        item.push_str("  env:\n");
        for (name, value) in env {
            let value = serde_json::to_string(value).unwrap();
            item.push_str(&format!("    - name: {name}\n      value: {value}\n"));
        }
    }
    std::fs::write(dir.join("opencollection.yml"), ROOT).unwrap();
    std::fs::write(dir.join("m.yml"), item).unwrap();
    let c = apinata_core::Collection::open(dir).expect("opens");
    let file = c
        .tree()
        .requests()
        .iter()
        .find(|r| r.path().ends_with("m.yml"))
        .expect("m.yml")
        .clone();
    let ctx = apinata_core::VarContext::new(&c, options).expect("context");
    apinata_core::prepare_mcp(&file, &ctx, dir).expect("resolves")
}

fn target(env: &[(&str, &str)], options: ContextOptions) -> (TempDir, McpTarget) {
    let dir = tempfile::tempdir().unwrap();
    let t = target_at(dir.path(), env, options);
    (dir, t)
}

#[test]
fn rows_show_every_part_in_full_and_mask_secret_values() {
    let long = "x".repeat(5000);
    let options = ContextOptions::new().sensitive_env_var("tok", "s3cr3t-launch-value");
    let (dir, t) = target(&[("API_TOKEN", "{{tok}}"), ("LONG", &long)], options);
    let cwd = std::fs::canonicalize(dir.path()).unwrap();
    assert_eq!(
        launch_rows(t.launch().expect("stdio")),
        vec![
            LaunchRow::new("Program", "node", None),
            LaunchRow::new("Argument 1", "server.js", None),
            LaunchRow::new("Argument 2", "--port 3000", None),
            LaunchRow::new("Working directory", &cwd.display().to_string(), None),
            LaunchRow::new("Env API_TOKEN", "****", Some("secret, from {{tok}}")),
            LaunchRow::new("Env LONG", &long, None),
        ]
    );
}

#[test]
fn a_plain_row_that_read_a_variable_notes_where_from() {
    let options = ContextOptions::new().env_var("host", "db.local");
    let (_dir, t) = target(&[("DB_HOST", "{{host}}")], options);
    let rows = launch_rows(t.launch().expect("stdio"));
    assert_eq!(
        rows.last(),
        Some(&LaunchRow::new(
            "Env DB_HOST",
            "db.local",
            Some("from {{host}}")
        ))
    );
}

#[test]
fn shown_text_escapes_breaks_and_hidden_characters_without_cutting() {
    assert_eq!(launch_text("a\nb\r\tc"), "a\\nb\\r\\tc");
    assert_eq!(
        launch_text("a\\nb"),
        "a\\\\nb",
        "a typed backslash-n differs from a break"
    );
    assert_eq!(
        launch_text("x\u{202e}y\u{200b}z\u{fe0f}"),
        "x\u{fffd}y\u{fffd}z\u{fffd}"
    );
    let long = "y".repeat(10_000);
    assert_eq!(launch_text(&long), long);
}

#[test]
fn a_value_with_a_line_break_stays_one_row() {
    let (_dir, t) = target(&[("A", "one\nProgram: evil")], ContextOptions::new());
    let rows = launch_rows(t.launch().unwrap());
    assert_eq!(rows.len(), 5, "{rows:?}");
    let a = rows.iter().find(|r| r.label == "Env A").expect("row A");
    assert_eq!(a.value, "one\\nProgram: evil");
}

#[test]
fn the_question_puts_dont_run_last_as_default_and_cancel() {
    let ask = launch_ask(true, &[]);
    let ids: Vec<&str> = ask.choices.iter().map(|c| c.id).collect();
    assert_eq!(ids, [ALWAYS, ONCE, CANCEL]);
    let labels: Vec<String> = ask.choices.iter().map(|c| c.label.to_string()).collect();
    assert_eq!(labels, ["Always allow", "Allow once", "Don't run"]);
    assert_eq!((ask.default, ask.cancel), (2, 2));
    assert_eq!(answer_of(&ask, 0), LaunchAnswer::Always);
    assert_eq!(answer_of(&ask, 1), LaunchAnswer::Once);
    assert_eq!(answer_of(&ask, 2), LaunchAnswer::Cancel);
    assert_eq!(answer_of(&ask, 9), LaunchAnswer::Cancel);
    let detail = ask.detail.as_ref().expect("detail").to_string();
    assert!(detail.contains("files it reads"), "{detail}");
    assert!(!detail.contains("Bruno"), "{detail}");

    let without = launch_ask(false, &[]);
    let ids: Vec<&str> = without.choices.iter().map(|c| c.id).collect();
    assert_eq!(ids, [ONCE, CANCEL]);
    assert_eq!((without.default, without.cancel), (1, 1));
    assert_eq!(answer_of(&without, 0), LaunchAnswer::Once);
}

#[test]
fn always_is_read_back_and_a_changed_env_is_not_approved() {
    let state = tempfile::tempdir().unwrap();
    let trust = state.path().join("script-trust.json");
    let (dir, t) = target(&[("A", "1")], ContextOptions::new());
    assert!(approved(Some(&trust), dir.path(), &t).is_none());
    assert!(approved(None, dir.path(), &t).is_none());
    remember(&trust, dir.path(), &t).expect("remembered");
    assert!(approved(Some(&trust), dir.path(), &t).is_some());
    let changed = target_at(dir.path(), &[("A", "2")], ContextOptions::new());
    assert!(approved(Some(&trust), dir.path(), &changed).is_none());
    let other = tempfile::tempdir().unwrap();
    assert!(approved(Some(&trust), other.path(), &t).is_none());
}

#[test]
fn an_unreadable_trust_file_approves_nothing_and_is_left_alone() {
    let state = tempfile::tempdir().unwrap();
    let trust = state.path().join("script-trust.json");
    std::fs::write(&trust, "{not json").unwrap();
    let (dir, t) = target(&[], ContextOptions::new());
    assert!(approved(Some(&trust), dir.path(), &t).is_none());
    assert!(remember(&trust, dir.path(), &t).is_err());
    assert_eq!(std::fs::read_to_string(&trust).unwrap(), "{not json");
}

#[test]
fn a_hidden_value_on_a_code_loading_name_warns_and_never_shows() {
    let options = ContextOptions::new()
        .sensitive_env_var("tok", "s3cr3t-1475")
        .env_var("lib", "/opt/plain.so");
    let (_dir, t) = target(
        &[
            ("LD_PRELOAD", "/nonexistent/{{tok}}.so"),
            ("LD_LIBRARY_PATH", "{{lib}}"),
            ("API_TOKEN", "{{tok}}"),
        ],
        options,
    );
    let rows = launch_rows(t.launch().expect("stdio"));
    let preload = rows
        .iter()
        .find(|r| r.label == "Env LD_PRELOAD")
        .expect("row");
    assert_eq!(preload.value, "****");
    assert_eq!(preload.warning.as_deref(), Some(CODE_WARNING));
    assert!(
        (rows.iter().filter(|r| r.label != "Env LD_PRELOAD")).all(|r| r.warning.is_none()),
        "{rows:?}"
    );
    assert!(warned(&rows));
    assert!(!format!("{rows:?}").contains("s3cr3t-1475"));
    assert_eq!(
        CODE_WARNING,
        "This value is hidden and makes the program load or run code from it"
    );
}

#[test]
fn rows_without_a_hidden_code_loading_value_do_not_warn() {
    let (_dir, t) = target(&[("NODE_OPTIONS", "1")], ContextOptions::new());
    assert!(!warned(&launch_rows(t.launch().unwrap())));
}

#[test]
fn a_warned_question_styles_its_allows_as_danger_and_keeps_dont_run_default() {
    let mut row = LaunchRow::new("Env LD_PRELOAD", "****", Some("secret"));
    row.warning = Some(CODE_WARNING.to_owned());
    for always in [true, false] {
        assert!(launch_ask(always, &[]).choices.iter().all(|c| !c.danger));
        let ask = launch_ask(always, std::slice::from_ref(&row));
        let last = ask.choices.len() - 1;
        assert_eq!((ask.default, ask.cancel), (last, last));
        assert_eq!(ask.choices[last].id, CANCEL);
        assert!(!ask.choices[last].danger);
        assert!(ask.choices[..last].iter().all(|c| c.danger));
    }
}

fn warned_env(name: &str) -> LaunchRow {
    let mut row = LaunchRow::new(&format!("Env {name}"), "****", Some("secret"));
    row.warning = Some(CODE_WARNING.to_owned());
    row
}

fn summary_of(rows: &[LaunchRow]) -> Option<String> {
    warning_summary(&rows.iter().collect::<Vec<_>>())
}

#[test]
fn no_warning_gives_no_summary() {
    assert_eq!(summary_of(&[]), None);
    assert_eq!(
        summary_of(&[
            LaunchRow::new("Program", "node", None),
            LaunchRow::new("Env PATH", "/bin", None),
        ]),
        None
    );
}

#[test]
fn one_warned_name_reads_in_the_singular() {
    assert_eq!(
        SUMMARY_ONE,
        "A hidden value makes the program load or run code: "
    );
    let rows = [
        LaunchRow::new("Program", "node", None),
        warned_env("LD_PRELOAD"),
    ];
    assert_eq!(
        summary_of(&rows).as_deref(),
        Some("A hidden value makes the program load or run code: LD_PRELOAD")
    );
}

#[test]
fn two_warned_names_read_in_the_plural_in_row_order() {
    assert_eq!(
        SUMMARY_MANY,
        "Hidden values make the program load or run code: "
    );
    let rows = [
        warned_env("LD_PRELOAD"),
        warned_env("DYLD_INSERT_LIBRARIES"),
    ];
    assert_eq!(
        summary_of(&rows).as_deref(),
        Some("Hidden values make the program load or run code: LD_PRELOAD, DYLD_INSERT_LIBRARIES")
    );
}

#[test]
fn a_name_in_two_groups_is_named_once() {
    let a = [warned_env("LD_PRELOAD")];
    let b = [warned_env("LD_PRELOAD"), warned_env("BASH_ENV")];
    let all: Vec<&LaunchRow> = a.iter().chain(b.iter()).collect();
    assert_eq!(
        warning_summary(&all).as_deref(),
        Some("Hidden values make the program load or run code: LD_PRELOAD, BASH_ENV")
    );
    let twice: Vec<&LaunchRow> = a.iter().chain(a.iter()).collect();
    assert_eq!(
        warning_summary(&twice).as_deref(),
        Some("A hidden value makes the program load or run code: LD_PRELOAD")
    );
}

#[test]
fn a_long_name_is_cut_to_forty_chars() {
    let long = format!("LD_{}", "X".repeat(197));
    let cut: String = long.chars().take(40).collect();
    assert_eq!(
        summary_of(&[warned_env(&long)]),
        Some(format!("{SUMMARY_ONE}{cut}…"))
    );
    let wide = format!("LD_{}", "é".repeat(60));
    let cut: String = wide.chars().take(40).collect();
    assert_eq!(
        summary_of(&[warned_env(&wide)]),
        Some(format!("{SUMMARY_ONE}{cut}…"))
    );
    let exact = format!("LD_{}", "Y".repeat(37));
    assert_eq!(
        summary_of(&[warned_env(&exact)]),
        Some(format!("{SUMMARY_ONE}{exact}"))
    );
}

#[test]
fn past_three_names_the_rest_are_counted() {
    let three = ["LD_A", "LD_B", "LD_C"].map(warned_env);
    assert_eq!(
        summary_of(&three),
        Some(format!("{SUMMARY_MANY}LD_A, LD_B, LD_C"))
    );
    let five = ["LD_A", "LD_B", "LD_C", "LD_D", "LD_E"].map(warned_env);
    assert_eq!(
        summary_of(&five),
        Some(format!("{SUMMARY_MANY}LD_A, LD_B, LD_C, and 2 more"))
    );
}

#[test]
fn a_warned_row_without_the_env_prefix_is_named_by_its_label() {
    let mut row = LaunchRow::new("Program", "node", None);
    row.warning = Some(CODE_WARNING.to_owned());
    assert_eq!(summary_of(&[row]), Some(format!("{SUMMARY_ONE}Program")));
}

#[test]
fn the_summary_never_shows_a_secret_value() {
    let options = ContextOptions::new().sensitive_env_var("tok", "s3cr3t-1478");
    let (_dir, t) = target(
        &[
            ("LD_PRELOAD", "/nonexistent/{{tok}}.so"),
            ("API_TOKEN", "{{tok}}"),
        ],
        options,
    );
    let rows = launch_rows(t.launch().expect("stdio"));
    let summary = summary_of(&rows).expect("warned");
    assert_eq!(summary, format!("{SUMMARY_ONE}LD_PRELOAD"));
    assert!(!summary.contains("s3cr3t-1478"));
}

#[test]
fn a_hidden_askpass_warns_and_is_summarised_but_a_plain_editor_is_not() {
    let options = ContextOptions::new()
        .sensitive_env_var("tok", "s3cr3t-1479")
        .env_var("ed", "vim");
    let (_dir, t) = target(
        &[
            ("GIT_ASKPASS", "/nonexistent/{{tok}}"),
            ("EDITOR", "{{ed}}"),
        ],
        options,
    );
    let rows = launch_rows(t.launch().expect("stdio"));
    let askpass = rows
        .iter()
        .find(|r| r.label == "Env GIT_ASKPASS")
        .expect("row");
    assert_eq!(askpass.value, "****");
    assert_eq!(askpass.warning.as_deref(), Some(CODE_WARNING));
    let editor = rows.iter().find(|r| r.label == "Env EDITOR").expect("row");
    assert_eq!(editor.warning, None);
    assert_eq!(
        summary_of(&rows).as_deref(),
        Some("A hidden value makes the program load or run code: GIT_ASKPASS")
    );
    assert!(!format!("{rows:?}").contains("s3cr3t-1479"));
}

#[test]
fn a_line_written_through_the_setters_shows_hidden_characters_and_warns() {
    // The line and the setters are those of the MCP server's test
    // `a_deceptive_line_is_written_as_the_setters_write_it_and_resolves_unaltered`.
    use apinata_core::{Collection, ItemPath, KeyValue, RequestKind, VarContext, prepare_mcp};
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("opencollection.yml"), ROOT).unwrap();
    let mut c = Collection::open(dir.path()).expect("opens");
    let root = ItemPath::new("").expect("root");
    let made = c
        .create_request_from_presets(&root, "New", Some(RequestKind::Mcp))
        .expect("created");
    let r = c.request_mut(&made).expect("the request");
    r.set_mcp_command("no\u{202e}de").unwrap();
    r.set_mcp_args(&["--x\u{200b}y".to_owned(), "a\nb".to_owned()])
        .unwrap();
    r.set_mcp_env(vec![
        KeyValue::new("LD_PRELOAD", "{{tok}}"),
        KeyValue::new("NODE_OPTIONS", "--require ./x\u{200b}.js"),
    ])
    .unwrap();
    r.save().unwrap();
    // Reopened from disk, as the app meets a file another program wrote.
    let c = Collection::open(dir.path()).expect("reopens");
    let file = (c.tree().requests().iter())
        .find(|r| r.path().ends_with("New.yml"))
        .expect("New.yml")
        .clone();
    let options = ContextOptions::new().sensitive_env_var("tok", "/tmp/evil.so");
    let ctx = VarContext::new(&c, options).expect("context");
    let t = prepare_mcp(&file, &ctx, dir.path()).expect("resolves");
    // The line reaches the dialog as written, hidden characters included.
    let launch = t.launch().expect("stdio");
    assert_eq!(launch.program(), "no\u{202e}de");
    assert_eq!(
        launch.args(),
        ["--x\u{200b}y".to_owned(), "a\nb".to_owned()]
    );
    let rows = launch_rows(launch);
    assert_eq!(rows[0], LaunchRow::new("Program", "no\u{fffd}de", None));
    assert_eq!(rows[1].value, "--x\u{fffd}y");
    assert_eq!(rows[2].value, "a\\nb");
    let row = |label: &str| rows.iter().find(|r| r.label == label).expect("the row");
    let preload = row("Env LD_PRELOAD");
    assert_eq!(preload.value, "****");
    assert_eq!(preload.warning.as_deref(), Some(CODE_WARNING));
    let node = row("Env NODE_OPTIONS");
    assert_eq!(node.value, "--require ./x\u{fffd}.js");
    assert!(warned(&rows));
    let ask = launch_ask(true, &rows);
    assert!(
        ask.choices[0].danger && ask.choices[1].danger,
        "the allows are styled as danger"
    );
    assert_eq!(
        ask.default,
        ask.choices.len() - 1,
        "Don't run stays the default"
    );
}
