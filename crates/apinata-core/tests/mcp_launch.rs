//! Resolving a stdio MCP item: its command line, working directory and env, and where a
//! secret may go.

use crate::common::ROOT;
use crate::common::mcp::{McpItem, mcp_item};
use apinata_core::{ContextOptions, ResolveError, prepare_mcp};
use std::fs;

fn stdio(under: &str, options: ContextOptions) -> McpItem {
    mcp_item(ROOT, "stdio", under, "", options)
}

fn prepare(it: &McpItem) -> Result<apinata_core::McpTarget, ResolveError> {
    prepare_mcp(&it.file, &it.ctx, it.dir.path())
}

#[test]
fn command_args_cwd_and_env_resolve_with_variables() {
    let under = "  command: \"{{bin}}\"\n  args: [\"{{script}}\", --port, 7]\n  cwd: tools\n  env:\n    - name: MODE\n      value: \"{{mode}}\"\n    - name: OFF\n      value: x\n      disabled: true\n";
    let options = ContextOptions::new()
        .env_var("bin", "node")
        .env_var("script", "server.js")
        .env_var("mode", "dev");
    let it = stdio(under, options);
    fs::create_dir(it.dir.path().join("tools")).unwrap();
    let t = prepare(&it).expect("resolves");
    assert!(t.url().is_none() && t.request().is_none());
    let l = t.launch().expect("a stdio target");
    assert_eq!(l.program(), "node");
    assert_eq!(l.args(), ["server.js", "--port", "7"]);
    assert_eq!(
        l.cwd(),
        fs::canonicalize(it.dir.path().join("tools")).unwrap()
    );
    let env: Vec<_> = l
        .env()
        .iter()
        .map(|e| (e.name.as_str(), e.value.as_str(), e.secret))
        .collect();
    assert_eq!(env, [("MODE", "dev", false)]);
    assert_eq!(l.env()[0].variables, ["mode"]);
    assert!(t.hidden_values().is_empty());
}

#[test]
fn the_working_directory_defaults_to_the_canonical_root() {
    let it = stdio("  command: node\n", ContextOptions::new());
    let t = prepare(&it).expect("resolves");
    let root = fs::canonicalize(it.dir.path()).unwrap();
    assert_eq!(t.launch().unwrap().cwd(), root);
}

#[test]
fn a_later_env_row_replaces_an_earlier_one_of_the_same_name() {
    let under = "  command: node\n  env:\n    - name: A\n      value: one\n    - name: B\n      value: b\n    - name: A\n      value: two\n";
    let it = stdio(under, ContextOptions::new());
    let t = prepare(&it).expect("resolves");
    let env: Vec<_> = t
        .launch()
        .unwrap()
        .env()
        .iter()
        .map(|e| (e.name.clone(), e.value.clone()))
        .collect();
    assert_eq!(
        env,
        [
            ("A".to_owned(), "two".to_owned()),
            ("B".to_owned(), "b".to_owned())
        ]
    );
}

#[test]
fn a_secret_may_feed_env_but_not_the_command_args_or_cwd() {
    let secret = || ContextOptions::new().sensitive_env_var("tok", "s3cr3t-launch-value");
    let it = stdio(
        "  command: node\n  env:\n    - name: API_TOKEN\n      value: \"{{tok}}\"\n",
        secret(),
    );
    let t = prepare(&it).expect("env may read a secret");
    let row = &t.launch().unwrap().env()[0];
    assert_eq!(
        (row.value.as_str(), row.secret),
        ("s3cr3t-launch-value", true)
    );
    assert_eq!(t.hidden_values(), ["s3cr3t-launch-value"]);
    assert!(!format!("{t:?}").contains("s3cr3t-launch-value"));

    for (under, field) in [
        ("  command: \"{{tok}}\"\n", "command"),
        (
            "  command: node\n  args: [a, \"--key={{tok}}\"]\n",
            "argument 2",
        ),
        ("  command: node\n  cwd: \"{{tok}}\"\n", "working directory"),
    ] {
        let err = prepare(&stdio(under, secret())).expect_err(field);
        assert_eq!(
            err,
            ResolveError::McpSecretInLaunch {
                field: field.to_owned()
            }
        );
        assert!(err.to_string().contains(field), "{err}");
        assert!(!err.to_string().contains("s3cr3t"), "{err}");
    }
}

#[test]
fn a_secret_inside_a_longer_env_value_is_hidden_on_its_own_too() {
    let options = ContextOptions::new().sensitive_env_var("tok", "s3cr3t-bare-value");
    let it = stdio(
        "  command: node\n  env:\n    - name: AUTH\n      value: \"Bearer {{tok}}\"\n",
        options,
    );
    let t = prepare(&it).expect("resolves");
    let hidden = t.hidden_values();
    assert!(
        hidden.iter().any(|v| v == "s3cr3t-bare-value"),
        "{hidden:?}"
    );
    assert!(
        hidden.iter().any(|v| v == "Bearer s3cr3t-bare-value"),
        "{hidden:?}"
    );
    assert!(!format!("{t:?}").contains("s3cr3t-bare-value"));
}

#[test]
fn a_process_env_value_counts_as_a_secret_outside_env() {
    let options = ContextOptions::new().process_env([("APINATA_T_HOME", "/somewhere")]);
    let it = stdio(
        "  command: node\n  args: [\"{{process.env.APINATA_T_HOME}}\"]\n",
        options,
    );
    assert_eq!(
        prepare(&it).expect_err("refused"),
        ResolveError::McpSecretInLaunch {
            field: "argument 1".to_owned()
        }
    );
}

#[test]
fn a_missing_command_an_unknown_variable_or_a_bad_cwd_is_refused() {
    let it = stdio("  args: [x]\n", ContextOptions::new());
    assert_eq!(
        prepare(&it).expect_err("refused"),
        ResolveError::McpNoCommand
    );

    let it = stdio(
        "  command: node\n  args: [\"{{nope}}\"]\n",
        ContextOptions::new(),
    );
    assert!(matches!(
        prepare(&it).expect_err("refused"),
        ResolveError::UndefinedVariable { ref name, .. } if name == "nope"
    ));

    let it = stdio(
        "  command: node\n  cwd: no-such-dir\n",
        ContextOptions::new(),
    );
    let err = prepare(&it).expect_err("refused");
    assert!(matches!(err, ResolveError::McpCwd { .. }), "{err:?}");
    assert!(err.to_string().contains("no-such-dir"), "{err}");
}

#[test]
fn a_whitespace_only_command_is_no_command() {
    let it = stdio("  command: \"   \"\n", ContextOptions::new());
    assert_eq!(
        prepare(&it).expect_err("refused"),
        ResolveError::McpNoCommand
    );
}

#[test]
fn an_env_name_that_is_empty_or_holds_equals_or_nul_is_refused() {
    for name in ["\"\"", "\"A=B\"", "\"A\\0B\""] {
        let under = format!("  command: node\n  env:\n    - name: {name}\n      value: x\n");
        let it = stdio(&under, ContextOptions::new());
        let err = prepare(&it).expect_err("refused");
        assert!(
            matches!(err, ResolveError::McpEnvName { .. }),
            "{name}: {err:?}"
        );
    }
}

#[test]
fn a_secret_composed_into_a_code_loading_value_still_hides_code() {
    let under = "  command: node\n  env:\n    - name: LD_PRELOAD\n      value: \"/opt/{{tok}}.so\"\n    - name: NODE_OPTIONS\n      value: \"--require {{plain}}\"\n    - name: TOKEN\n      value: \"{{tok}}\"\n";
    let options = ContextOptions::new()
        .sensitive_env_var("tok", "s3cr3t-1475")
        .env_var("plain", "./x.js");
    let it = stdio(under, options);
    let t = prepare(&it).expect("resolves");
    let rows: Vec<_> = (t.launch().unwrap().env().iter())
        .map(|e| (e.name.as_str(), e.secret, e.hides_code()))
        .collect();
    assert_eq!(
        rows,
        [
            ("LD_PRELOAD", true, true),
            ("NODE_OPTIONS", false, false),
            ("TOKEN", true, false)
        ]
    );
}

#[test]
fn a_process_env_value_feeding_a_code_loading_name_hides_code() {
    let options =
        ContextOptions::new().process_env([("APINATA_T_PRELOAD", "/nonexistent/apinata-1475.so")]);
    let it = stdio(
        "  command: node\n  env:\n    - name: LD_PRELOAD\n      value: \"{{process.env.APINATA_T_PRELOAD}}\"\n",
        options,
    );
    let t = prepare(&it).expect("resolves");
    let row = &t.launch().unwrap().env()[0];
    assert!(row.secret && row.hides_code(), "{row:?}");
}

#[test]
fn a_pasted_command_line_splits_through_the_public_api() {
    assert_eq!(
        apinata_core::split_command_line("npx -y '@scope/my server'"),
        Ok(vec![
            "npx".to_owned(),
            "-y".to_owned(),
            "@scope/my server".to_owned()
        ])
    );
    assert_eq!(
        apinata_core::split_command_line("npx server | tee log"),
        Err(apinata_core::CommandLineError::ShellSyntax)
    );
}

#[test]
fn a_command_holding_a_whole_command_line_is_refused() {
    let it = stdio("  command: npx -y @scope/server\n", ContextOptions::new());
    let err = prepare(&it).expect_err("refused");
    assert_eq!(
        err.to_string(),
        "the command `npx -y @scope/server` contains spaces and names no file; set the command to the program alone and list each argument under args"
    );
    assert!(
        matches!(err, ResolveError::McpCommandLine { ref program, .. } if program == "npx -y @scope/server"),
        "{err:?}"
    );
}

#[test]
fn a_command_that_resolves_to_a_command_line_is_refused() {
    let options = ContextOptions::new().env_var("cmd", "uvx server --stdio");
    let it = stdio("  command: \"{{cmd}}\"\n", options);
    let err = prepare(&it).expect_err("refused");
    assert!(
        matches!(err, ResolveError::McpCommandLine { ref program, .. } if program == "uvx server --stdio"),
        "{err:?}"
    );
}

#[test]
fn a_program_file_with_a_space_in_its_name_is_a_command() {
    let it = stdio(
        "  command: my server\n  cwd: tools\n",
        ContextOptions::new(),
    );
    fs::create_dir(it.dir.path().join("tools")).unwrap();
    fs::write(it.dir.path().join("tools/my server"), "").unwrap();
    let t = prepare(&it).expect("a file in the working directory");
    assert_eq!(t.launch().unwrap().program(), "my server");

    // The same file by its full path, from a collection that does not hold it.
    let full = it.dir.path().join("tools/my server");
    let under = format!("  command: \"{}\"\n", full.display());
    let other = stdio(&under, ContextOptions::new());
    let t = prepare(&other).expect("a file by its full path");
    assert_eq!(t.launch().unwrap().program(), full.display().to_string());

    // A directory of that name is no program.
    let it = stdio("  command: my server\n", ContextOptions::new());
    fs::create_dir(it.dir.path().join("my server")).unwrap();
    assert_eq!(
        prepare(&it).expect_err("a directory"),
        ResolveError::McpCommandLine {
            program: "my server".to_owned()
        }
    );
}
