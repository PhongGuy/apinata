//! The apinata-mcp integration suite.
//!
//! Each file beside this one is a module of this single binary, so the
//! suite links once. A new test file must be declared below, or it never runs.

// Test helpers panic by design, each assert is named by its test, and fixtures are shared
// by plain `.clone()`; the stricter forms only matter in shipped code.
#![allow(
    clippy::clone_on_ref_ptr,
    clippy::expect_used,
    clippy::missing_assert_message,
    clippy::unwrap_used
)]

mod common;
#[path = "../../apinata-core/tests/git_support/mod.rs"]
mod git_support;
#[path = "../../apinata-core/tests/network_support/mod.rs"]
mod network_support;
#[path = "../../apinata-core/tests/ntlm_support/mod.rs"]
mod ntlm_support;

mod add_example;
mod argument_errors;
mod argument_limits;
mod argument_text_limits;
mod asap_auth;
mod assertion_checks;
mod bodies;
mod body_filter;
mod capture_tools;
mod check;
mod contract_run;
mod contract_send;
mod cookies;
mod create_session_kinds;
mod default_env;
mod derived_credentials;
mod empty_url;
mod env_extends;
mod env_not_found;
mod env_ops;
mod example_edit;
mod export_har;
mod export_tools;
mod generate_code;
#[cfg(unix)]
mod git_sync_tools;
mod git_tools;
mod global_env;
mod global_env_ops;
mod graphql_query;
mod graphql_requests;
mod graphql_schema;
mod grpc_call;
mod grpc_call_args;
mod grpc_call_caps;
mod grpc_call_policy;
mod grpc_item_guards;
mod grpc_methods;
mod harness;
mod hawk_auth;
mod hidden_at;
mod hidden_places;
mod hidden_script_sends;
mod hidden_unsent;
mod host_overrides;
mod http_version;
mod import_collection;
mod import_collection_reference;
mod import_request;
mod jwt_auth;
mod leak;
mod list_items;
mod mask_markers;
mod mcp_call;
mod mcp_call_guards;
mod mcp_item_guards;
mod mcp_stdio_gate;
mod mock_scenarios;
mod mock_tools;
mod network;
mod oauth2;
mod oauth2_token;
mod output_schemas;
mod outside_files;
mod post_response_vars;
mod prompt_vars;
mod prompts;
mod read_config;
mod read_request;
mod readable_saves;
mod refusals;
mod remote_addr;
mod replace;
mod repo_lock;
mod resource_notify;
mod resource_safety;
mod resources;
mod restore_item;
mod row_defaults;
mod run_fail_on_status;
mod run_folder;
mod run_folder_grpc;
mod run_folder_mcp;
mod run_load;
mod run_parallel;
mod run_retry;
mod run_timeout;
mod runtime_set;
mod save_example;
mod script_capabilities;
mod scripts;
mod scripts_run;
mod scrub_userinfo;
mod search;
mod secret_in_errors;
mod secret_renames;
mod secret_url_parts;
mod send_graphql;
mod send_request;
mod send_set_cookies;
mod send_stream;
mod send_url_headers;
mod serde_defaults;
mod server_info;
mod session_echo;
mod session_leak;
mod session_warnings;
mod socketio_guards;
mod subscription;
mod tree_tools;
mod trusted_hosts;
mod undefined_hint;
#[cfg(unix)]
mod unix_socket;
mod update_environment;
mod update_folder;
mod update_grpc;
mod update_mcp;
mod update_request;
mod update_socketio;
mod update_websocket;
mod ws_exchange;
mod ws_exchange_args;
mod ws_exchange_caps;
mod ws_exchange_policy;
