//! The in-process harness itself: handshake, tool listing, and the two failure shapes.

use crate::common;

use common::{ROOT, TestServer};
use serde_json::json;

#[tokio::test]
async fn lists_get_collection_as_a_read_only_tool_with_an_output_schema() {
    let server = TestServer::start(&[("opencollection.yml", ROOT)]).await;
    let tools = server.tools().await;
    let tool = tools
        .iter()
        .find(|t| t.name == "get_collection")
        .expect("listed");
    let annotations = tool.annotations.as_ref().expect("annotations");
    assert_eq!(annotations.read_only_hint, Some(true));
    assert!(tool.output_schema.is_some());
}

#[tokio::test]
async fn get_collection_answers_over_the_wire() {
    let server = TestServer::start_with(&[("opencollection.yml", ROOT)], |o| o.env("dev")).await;
    let info = server.ok("get_collection", json!({})).await;
    assert_eq!(info["name"], "shop");
    assert_eq!(info["default_environment"], "dev");
    assert_eq!(info["environments"], json!([]));
}

#[tokio::test]
async fn an_unknown_tool_is_a_protocol_error_not_a_tool_result() {
    let server = TestServer::start(&[("opencollection.yml", ROOT)]).await;
    let outcome = server.try_call("no_such_tool", json!({})).await;
    assert!(outcome.is_err(), "{outcome:?}");
}

#[tokio::test]
async fn the_server_lists_the_read_and_write_tools_of_the_spec() {
    let server = TestServer::start(&[("opencollection.yml", ROOT)]).await;
    let mut names: Vec<String> = server
        .tools()
        .await
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "add_example",
            "capture_import",
            "capture_read",
            "capture_start",
            "capture_stop",
            "check_collection",
            "clear_cookies",
            "clear_runtime_variables",
            "clone_folder",
            "clone_request",
            "create_environment",
            "create_folder",
            "create_global_environment",
            "create_request",
            "delete_cookie",
            "delete_environment",
            "delete_example",
            "delete_item",
            "duplicate_environment",
            "duplicate_global_environment",
            "export_har",
            "export_openapi",
            "export_postman",
            "generate_code",
            "get_collection",
            "git_branches",
            "git_commit",
            "git_diff",
            "git_pull",
            "git_push",
            "git_status",
            "git_switch_branch",
            "graphql_format",
            "graphql_schema",
            "graphql_validate",
            "grpc_call",
            "grpc_methods",
            "import_collection",
            "import_request",
            "list_cookies",
            "list_global_environments",
            "list_items",
            "list_runtime_variables",
            "list_secret_renames",
            "list_trusted_hosts",
            "mcp_call",
            "mock_hits",
            "mock_start",
            "mock_stop",
            "move_item",
            "oauth2_token",
            "read_environment",
            "read_folder",
            "read_global_environment",
            "read_request",
            "rename_environment",
            "rename_example",
            "rename_global_environment",
            "rename_item",
            "replace",
            "restore_item",
            "restore_pruned",
            "run_folder",
            "run_load",
            "save_example",
            "scrub_example_userinfo",
            "search",
            "send_request",
            "set_cookie",
            "set_runtime_variable",
            "update_environment",
            "update_folder",
            "update_global_environment",
            "update_request",
            "ws_exchange",
        ]
    );
}

#[tokio::test]
async fn send_and_run_are_open_world_and_the_listings_read_only() {
    let server = TestServer::start(&[("opencollection.yml", ROOT)]).await;
    let tools = server.tools().await;
    let hints = |name: &str| {
        let tool = tools.iter().find(|t| t.name == name).expect("listed");
        let a = tool.annotations.as_ref().expect("annotations");
        (a.read_only_hint, a.open_world_hint)
    };
    assert_eq!(hints("send_request"), (Some(false), Some(true)));
    assert_eq!(hints("run_folder"), (Some(false), Some(true)));
    assert_eq!(hints("run_load"), (Some(false), Some(true)));
    assert_eq!(hints("mcp_call"), (Some(false), Some(true)));
    assert_eq!(hints("list_trusted_hosts").0, Some(true));
    assert_eq!(hints("list_cookies").0, Some(true));
    assert_eq!(hints("mock_hits").0, Some(true));
    assert_eq!(hints("capture_read").0, Some(true));
    assert_eq!(hints("generate_code"), (Some(true), Some(false)));
    assert_eq!(hints("graphql_schema"), (Some(false), Some(true)));
    assert_eq!(hints("graphql_format"), (Some(false), Some(false)));
    assert_eq!(hints("graphql_validate"), (Some(true), Some(false)));
    assert_eq!(hints("clear_cookies"), (None, Some(false)));
    assert_eq!(hints("set_cookie"), (None, Some(false)));
    assert_eq!(hints("delete_cookie"), (None, Some(false)));
}

#[tokio::test]
async fn the_guide_names_every_tool() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../GUIDE.md");
    let guide = std::fs::read_to_string(path).expect("GUIDE.md");
    let server = TestServer::start(&[("opencollection.yml", ROOT)]).await;
    let missing: Vec<String> = server
        .tools()
        .await
        .iter()
        .map(|t| t.name.to_string())
        .filter(|name| !guide.contains(&format!("`{name}`")))
        .collect();
    assert!(missing.is_empty(), "GUIDE.md does not name: {missing:?}");
}

#[test]
fn the_guide_states_add_example_limits() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../GUIDE.md");
    let guide = std::fs::read_to_string(path).expect("GUIDE.md");
    let at = guide
        .find("`add_example` writes")
        .expect("the add_example paragraph");
    let paragraph = guide[at..].split("\n\n").next().unwrap_or_default();
    for fact in [
        "100 headers",
        "under 2 MiB",
        "binary",
        "placeholder",
        "4096 bytes",
        "was not changed",
    ] {
        assert!(
            paragraph.contains(fact),
            "{fact} missing from:\n{paragraph}"
        );
    }
}
