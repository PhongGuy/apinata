//! The apinata CLI integration suite (runs the built binary).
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

mod acceptance_run;
mod cli_body_filter;
mod cli_capture;
mod cli_capture_roundtrip;
mod cli_chain;
mod cli_check;
mod cli_collection_forms;
mod cli_collection_naming;
mod cli_completions;
mod cli_connect_hint;
mod cli_convert;
mod cli_cookies;
mod cli_default_env;
mod cli_env;
mod cli_env_extends;
mod cli_env_file;
mod cli_env_global;
mod cli_env_manage;
mod cli_env_not_found;
mod cli_env_orphans;
mod cli_env_prompt;
mod cli_env_renames;
mod cli_env_var_from_env;
mod cli_example_edit;
mod cli_example_identity;
mod cli_exit_codes;
mod cli_export;
mod cli_fail_on_status;
mod cli_flag_interleave;
mod cli_gen;
mod cli_git;
mod cli_git_clone;
mod cli_git_delete_branch;
mod cli_git_init;
mod cli_git_sync;
mod cli_git_sync_errors;
mod cli_global_env;
mod cli_graphql;
mod cli_graphql_errors;
mod cli_graphql_fmt;
mod cli_graphql_schema;
mod cli_graphql_validate;
mod cli_grpc;
mod cli_grpc_calls;
mod cli_grpc_item_guards;
mod cli_grpc_json;
mod cli_grpc_stops;
mod cli_grpc_streams;
mod cli_har;
mod cli_hidden_unsent;
mod cli_http_version;
mod cli_import;
mod cli_import_bundles;
mod cli_import_curl_digest;
mod cli_import_flags;
mod cli_import_folder;
mod cli_import_globals;
mod cli_import_plain_words;
mod cli_import_postman_export;
mod cli_import_request;
mod cli_import_secrets;
mod cli_import_template_tags;
mod cli_import_update;
mod cli_import_update_recorded;
mod cli_import_update_reference;
mod cli_import_url;
mod cli_init;
mod cli_item;
mod cli_item_folder;
mod cli_item_pruned;
mod cli_item_request;
mod cli_item_restore;
mod cli_iteration_reports;
mod cli_jwt_auth;
mod cli_load;
mod cli_ls;
mod cli_mcp;
mod cli_mcp_add_example;
mod cli_mcp_call;
mod cli_mcp_call_checks;
mod cli_mcp_call_json;
mod cli_mcp_call_session;
mod cli_mcp_call_session_stdio;
mod cli_mcp_call_stdio;
mod cli_mcp_call_stops;
mod cli_mcp_item_guards;
mod cli_mcp_peer;
mod cli_mock;
mod cli_network;
mod cli_network_hosts;
mod cli_network_notice;
mod cli_network_proxy;
mod cli_oauth1;
mod cli_oauth2;
mod cli_oauth2_tokens;
mod cli_open;
mod cli_output_errors;
mod cli_output_large;
mod cli_outside_files;
mod cli_prompt;
mod cli_query_mismatch;
mod cli_replace;
mod cli_report;
mod cli_report_cookies;
mod cli_reporter_stdout;
mod cli_reports;
mod cli_run;
mod cli_run_grpc;
mod cli_run_mcp;
mod cli_run_mcp_stops;
mod cli_run_request;
mod cli_run_retry;
mod cli_run_timeout;
mod cli_runner_options;
mod cli_save_example;
mod cli_script_capabilities;
mod cli_script_web;
mod cli_scripts;
mod cli_search;
mod cli_secret_console;
mod cli_select;
mod cli_self_update;
mod cli_send;
mod cli_session_warnings;
mod cli_show_response;
mod cli_socketio;
mod cli_socketio_emits;
mod cli_socketio_guards;
mod cli_socketio_json;
mod cli_stream;
mod cli_subscription;
mod cli_team;
mod cli_trust;
mod cli_trust_scripts;
mod cli_undefined_hint;
mod cli_url_trim;
mod cli_usage;
mod cli_userinfo_auth;
mod cli_verbose;
mod cli_verbose_connection;
mod cli_verbose_cookies;
mod cli_version_verbose;
mod cli_watch;
mod cli_workspace_env;
mod cli_ws;
mod cli_ws_json;
mod cli_ws_messages;
mod cli_ws_stops;
mod readme;
mod spawn_guard;
