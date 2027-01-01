//! The apinata-app integration suite (headless GPUI).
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

#[path = "grpc_common/mod.rs"]
mod common;
#[path = "../../apinata-core/tests/git_support/mod.rs"]
mod git_support;
#[path = "changes_helpers/mod.rs"]
mod h;
mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    // Const-initialised and destructor-free, so the allocator touching them never allocates.
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
    static BYTES: Cell<u64> = const { Cell::new(0) };
}

/// Forwards to the system allocator and, inside a [`counting`] window, tallies this thread's
/// allocations and requested bytes, so tests running in parallel never see each other's.
struct Counting;

impl Counting {
    fn tally(bytes: usize) {
        if ARMED.with(Cell::get) {
            ALLOCS.with(|c| c.set(c.get() + 1));
            BYTES.with(|c| c.set(c.get() + bytes as u64));
        }
    }
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        Self::tally(layout.size());
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        Self::tally(new_size);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// What this thread allocated during a [`counting`] window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allocated {
    pub count: u64,
    pub bytes: u64,
}

/// Runs `f` with this thread's allocations counted, and returns its result with the tally.
pub fn counting<R>(f: impl FnOnce() -> R) -> (R, Allocated) {
    ALLOCS.with(|c| c.set(0));
    BYTES.with(|c| c.set(0));
    // Disarms on the way out, so a panic in `f` does not leave later allocations counted.
    struct Disarm;
    impl Drop for Disarm {
        fn drop(&mut self) {
            ARMED.with(|a| a.set(false));
        }
    }
    ARMED.with(|a| a.set(true));
    let out = {
        let _disarm = Disarm;
        f()
    };
    let tally = Allocated {
        count: ALLOCS.with(Cell::get),
        bytes: BYTES.with(Cell::get),
    };
    (out, tally)
}

mod a11y_cached_views;
mod about;
mod actor;
mod actor_case_names;
mod actor_context;
mod actor_drafts;
mod actor_env;
mod actor_examples;
mod actor_failed_change;
mod actor_import;
mod actor_orphans;
mod actor_plan_items;
mod actor_reload;
mod actor_secret_cleanup;
mod actor_secret_renames;
mod actor_secret_values;
mod actor_secrets;
mod actor_stop;
mod actor_trash;
mod actor_tree;
mod actor_update;
mod actor_variables;
mod adaptive_split;
mod add_to_environment;
mod app_menu_regroup;
mod applog_install;
mod applog_writer;
mod approval_prompt;
mod approval_proxy;
mod approval_text;
mod approvals;
mod approvals_start;
mod assert_value;
mod assertions_move;
mod assertions_section;
mod auth_header_notice;
mod auth_inherit;
mod auth_secrets;
mod auth_section;
mod autosave;
mod banners;
mod bar_rings;
mod binary_first_rows;
mod binary_view_cap;
mod body_banner;
mod body_beautify;
mod body_binary;
mod body_binary_format;
mod body_binary_secrets;
mod body_copy;
mod body_details;
mod body_edit;
mod body_find_escape;
mod body_format;
mod body_gutter;
mod body_html_preview;
mod body_image_view;
mod body_json_marker;
mod body_node_copy;
mod body_overlay;
mod body_rows_keys;
mod body_section;
mod body_tables;
mod body_text;
mod body_typing;
mod body_value_actions;
mod body_view;
mod body_wrap;
mod branch_changes;
mod branch_dialog;
mod branch_picker;
mod branch_shell;
mod breadcrumb;
mod breadcrumb_rename;
mod bridge;
mod broken_morph;
mod broken_rows;
mod broken_tab;
mod busy;
mod button_focus_ring;
mod capture_approvals;
mod capture_import;
mod capture_model;
mod capture_prompt;
mod capture_view;
mod changes_dialog;
mod changes_dialog_commit;
mod changes_dialog_diff_edges;
mod changes_dialog_discard;
mod changes_dialog_dotenv;
mod changes_dialog_gone;
mod changes_dialog_identity;
mod changes_dialog_keys;
mod changes_dialog_layout;
mod changes_dialog_polish;
mod changes_dialog_qa;
mod changes_dialog_stage;
mod changes_dialog_states;
mod changes_draft;
mod check_dialog;
mod clone_dialog;
mod clone_entry;
mod clone_form;
mod clone_job;
mod closing;
mod closing_drafts;
mod closing_held;
mod closing_load;
mod closing_run;
mod closing_sessions;
mod closing_typing;
mod closing_unsent;
mod collection_label;
mod collection_overview;
mod collection_switcher;
mod command_labels;
mod commands;
mod compare_dialog;
mod compare_digests;
mod compare_keep;
mod compare_layout;
mod compare_live;
mod compare_pane;
mod compare_reveal;
mod compare_source;
mod compare_view;
mod config_edit_undo;
mod config_editor;
mod config_reload_keeps_typing;
mod config_scripts;
mod confirm;
mod console_dock;
mod console_dock_shell;
mod console_dock_short;
mod console_dock_tabs;
mod console_view;
mod content_type_notice;
mod contract_answers;
mod contract_answers_app;
mod contract_cache;
mod contract_consent;
mod contract_kept;
mod contract_load;
mod contract_remember;
mod contract_runner;
mod contract_section;
mod contract_send;
mod contract_status;
mod contract_unsaved;
mod contract_view;
mod convert_kind;
mod cookie_expiry_zone;
#[expect(
    clippy::disallowed_methods,
    reason = "sends requests it resolves itself"
)]
mod cookie_jar;
mod cookie_jar_confirm;
mod cookie_jar_form_focus;
mod cookie_jar_form_layout;
mod cookie_jar_search;
mod cookie_prefs;
mod cookie_views_shared;
mod copy_curl;
mod copy_path;
mod current_collection;
mod cut_body;
mod default_headers_section;
mod demo_offer;
mod density_lists;
mod density_tables;
mod density_tabs;
mod derived_credentials;
mod description_keep;
mod diagnostics;
mod diagnostics_commands;
mod dialog_close_x;
mod dialog_errors;
mod dialog_escape;
mod dialog_focus;
mod dialog_frame;
mod dialog_guard;
mod dialog_zoom;
mod diff_doc;
mod diff_tint_contrast;
mod disabled_cue;
mod discard_changes;
mod discard_drops_typing;
mod discard_shows_saved;
mod dotenv_open;
mod double_click;
mod download_model;
mod download_ui;
mod draft_file;
mod drafts_caps;
mod drafts_close;
mod drafts_discard;
mod drafts_keep;
mod drafts_open;
mod drafts_quit;
mod drafts_restore;
mod drafts_save;
mod drafts_shared_key;
mod edit_history;
mod editor_exit_keys;
mod editor_fill;
mod editor_focus_ring;
mod editor_keymaps;
mod editor_parity;
mod editor_text;
mod editor_vim;
mod editor_wrap;
mod empty_details;
mod empty_editors;
mod empty_folder;
mod empty_states;
mod env_active;
mod env_color;
mod env_duplicates;
mod env_edit_undo;
mod env_editor;
mod env_extends;
mod env_fileless;
mod env_gone_roots;
mod env_inherited;
mod env_move;
mod env_naming;
mod env_orphans;
mod env_picker;
mod env_picker_global;
mod env_picker_look;
mod env_rename;
mod env_reveal;
mod env_secret_retry;
mod env_table;
mod environment_selection;
mod error_block;
mod error_kinds;
mod escape_from_sidebar;
mod example_tab;
mod export_collection;
mod export_environment;
mod failed_send_timeline;
mod files;
mod find_cancel;
mod find_options;
mod focus_commands;
mod focus_layout;
mod focus_modality;
mod focus_not_filter;
mod focus_redraw;
mod focus_survives;
mod font_choice;
mod fonts;
mod form_label_align;
mod generate_code;
mod git_head;
mod git_init;
mod git_status_model;
#[cfg(unix)]
mod git_sync;
mod git_watch;
mod git_watch_window;
mod git_workspace;
mod git_write;
mod global_env_edit;
mod global_env_list;
mod global_env_rename;
mod global_env_workspace;
mod graphql_beautify;
mod graphql_builder;
mod graphql_builder_apply;
mod graphql_builder_rows;
mod graphql_check;
mod graphql_complete;
mod graphql_directive_docs;
mod graphql_directive_hover;
mod graphql_docs;
mod graphql_editor;
mod graphql_highlight;
mod graphql_hover;
mod graphql_hover_close;
mod graphql_hover_diagnostic;
mod graphql_jump;
mod graphql_live_check;
mod graphql_response_errors;
mod graphql_schema_store;
mod graphql_section;
mod graphql_variable_tools;
mod graphql_variables;
mod grpc_assertions;
mod grpc_call;
mod grpc_call_stream;
mod grpc_call_tab;
mod grpc_draft_save;
mod grpc_edits;
mod grpc_log;
mod grpc_log_view;
mod grpc_messages;
mod grpc_messages_pane;
mod grpc_messages_section;
mod grpc_metadata_mark;
mod grpc_method_section;
mod grpc_model;
mod grpc_open;
mod grpc_pick_undo;
mod grpc_script_section;
mod grpc_script_tab;
mod grpc_tab;
mod har_export;
mod harness;
mod header_complete;
mod header_hints;
mod held_boxes;
mod held_edits_save;
mod held_text_scan;
mod hidden_chars_display;
mod hidden_chars_editors;
mod hidden_chars_inputs;
mod hidden_chars_labels;
mod hidden_chars_notices;
#[expect(
    clippy::disallowed_methods,
    reason = "sends requests it resolves itself"
)]
mod hidden_chars_panels;
mod hidden_chars_spike;
mod hidden_chars_tables;
#[expect(
    clippy::disallowed_methods,
    reason = "sends or checks requests it resolves itself"
)]
mod hidden_chars_views;
mod hidden_chars_wiring;
mod history_drafts;
mod history_extras;
mod history_failures;
mod history_key;
mod history_migration;
mod history_palette;
mod history_palette_search;
mod history_palette_tags;
mod history_pane;
mod history_prefs;
mod history_reach;
mod history_reopen;
mod history_runner;
mod history_search;
mod history_store;
mod history_view;
mod http_version_display;
mod http_version_prefs;
mod icon_button_names;
mod icon_names;
mod icon_names_bars;
mod icon_names_escape;
mod icon_names_panes;
mod icon_names_window;
mod icon_strip;
mod image_guard;
mod ime_refresh;
mod import_bundles;
mod import_collection;
mod import_curl;
mod import_link;
mod import_link_layout;
mod import_update;
mod import_update_folder;
mod import_update_recorded;
mod import_update_reference;
mod import_update_source;
mod import_update_undo;
mod inherited_headers_editor;
mod inherited_headers_section;
mod input_focus_ring;
mod input_padding;
mod input_rest;
mod invalid_cue;
mod item_chords_scope;
mod jwt_editor;
mod kept_digests;
mod kept_digests_store;
mod kept_hidden_values;
mod key_hold;
mod keyboard_cancel;
mod keyboard_prefs;
mod keyboard_reach;
mod keyboard_record;
mod keymap;
mod keymap_live;
mod keystroke_burst;
mod kv_bulk;
mod kv_description;
mod kv_grid;
mod kv_rows;
mod kv_table;
mod kv_table_all;
mod kv_table_bulk;
mod kv_table_files;
mod kv_table_move;
mod kv_view;
mod large_body;
mod last_response_label;
mod last_response_moves;
mod last_response_send;
mod last_response_store;
mod last_response_stream;
mod last_response_sweep;
mod layout_direction;
mod legacy_convert;
mod legacy_open;
mod live_stream;
mod load_chart;
mod load_consent;
mod load_figures;
mod load_model;
mod load_profile;
mod load_runtime;
mod load_view;
mod local_time;
mod locked_eyes;
mod locked_hint;
mod log_feed;
mod mask_template;
mod masked_reference;
mod mcp_actions;
mod mcp_call;
mod mcp_calls;
mod mcp_calls_tab;
mod mcp_command_paste;
mod mcp_connect;
#[expect(
    clippy::disallowed_methods,
    reason = "resolves requests to check them against"
)]
mod mcp_launch;
mod mcp_launch_connect;
mod mcp_launch_lifetime;
mod mcp_lists;
mod mcp_lists_section;
mod mcp_log;
mod mcp_output_view;
mod mcp_pane;
mod mcp_prefs;
mod mcp_prompt_args;
mod mcp_reconnect;
mod mcp_script_section;
mod mcp_script_tab;
mod mcp_secret_args;
mod mcp_stdio_child;
#[expect(
    clippy::disallowed_methods,
    reason = "sends requests it resolves itself"
)]
mod mcp_stdio_fixture;
mod mcp_stdio_tab;
mod mcp_tab;
mod mcp_tab_checks;
mod mcp_tests_tab;
mod mcp_tools_section;
mod mcp_transport;
mod menu_focus;
mod menu_hints;
mod menu_room;
mod message_cards_vim;
mod mock_scenarios;
mod mock_toggle;
mod name_hints;
mod narrow_assertions;
mod narrow_body_strips;
mod narrow_env;
mod network_cert_focus;
mod network_certificates;
mod network_changed;
mod network_edits;
mod network_hosts;
#[expect(
    clippy::disallowed_methods,
    reason = "sends requests it resolves itself"
)]
mod network_live;
mod network_prefs;
mod network_secrets;
mod network_secrets_git_env;
mod network_section;
mod network_settings;
mod new_collection_and_env_import;
mod new_collection_dialog;
mod no_direct_notices;
mod no_eprintln;
mod notice_log;
mod notices_dialog;
mod oauth1_editor;
mod oauth2_editor;
mod oauth2_form;
mod oauth2_signin;
mod oauth2_tokens;
mod open_external;
mod open_in_place;
mod open_recent;
mod open_reveal;
mod open_url;
mod palette;
mod palette_availability;
mod palette_measure;
mod palette_menu_actions;
mod palette_registry;
mod palette_requests;
mod palette_row_names;
mod pane_insets;
mod path_display;
mod percent_codec;
mod persisted;
mod pin_tabs;
mod planning_close;
mod planning_redraws;
mod post_response_editor;
mod preferences_editor_font;
mod preferences_find;
mod preferences_form;
mod preferences_general;
mod preferences_list;
mod preferences_look;
mod preferences_narrow;
mod preferences_nav;
mod preferences_pages;
mod preferences_responses;
mod preferences_restack;
mod preferences_reveal;
mod preferences_scroll;
mod preferences_search;
mod preferences_zoom;
mod prefs_section;
mod presets;
mod preview_tabs;
mod profile;
mod prompt_dialog;
mod prompt_runner;
mod prompt_send;
mod protobuf_section;
mod proxy_password_async;
mod pull_renames;
mod px_literals;
mod query_mismatch_notice;
mod readable_saves;
mod redo_keys;
mod redraw_scope;
mod reference_workspace;
mod request_bar_buttons;
mod request_bar_wrap;
mod request_edit_keys;
mod request_edit_undo;
mod request_editor;
mod request_editor_sections;
mod request_scroll_cue;
mod request_sections;
mod request_sections_layout;
mod request_send;
mod request_split;
mod request_timeout;
mod request_tls_form;
mod response_address;
mod response_cards;
mod response_compact;
mod response_console;
mod response_cookies;
mod response_filter;
mod response_find;
mod response_find_keys;
mod response_find_options;
mod response_header;
mod response_header_row;
mod response_header_tools;
mod response_pane;
mod response_redaction;
mod response_redirects;
mod response_secret_redaction;
mod response_states;
mod response_tab_keys;
mod response_tests;
mod response_tests_layout;
mod response_timing;
mod response_unsent_warnings;
mod restore_disk;
mod ring_gap;
mod ring_room;
mod row_move;
mod row_move_edit;
#[expect(
    clippy::disallowed_methods,
    reason = "resolves requests to check them against"
)]
mod run_launch;
mod runner_checkboxes;
mod runner_data_preview;
mod runner_export;
mod runner_fail_on_status;
mod runner_grpc;
mod runner_isolation;
mod runner_layout;
mod runner_mcp;
mod runner_mcp_consent;
#[expect(
    clippy::disallowed_methods,
    reason = "resolves requests to check them against"
)]
mod runner_mcp_mid_ask;
mod runner_model;
mod runner_parallel;
mod runner_rerun_failed;
mod runner_retry;
mod runner_saved_options;
mod runner_script_trust;
mod runner_scrollbar;
mod runner_selection;
mod runner_stop;
mod runner_stream;
mod runner_tab;
mod runtime_vars;
mod runtime_vars_dialog;
mod same_name_collections;
mod save_ends_typing;
#[expect(
    clippy::disallowed_methods,
    reason = "resolves requests to check them against"
)]
mod save_example;
mod schema_cache;
mod schema_test_button;
mod schema_test_edit;
mod scratch;
mod scratch_curl;
mod scratch_gaps;
mod scratch_guards;
mod scratch_hidden;
mod scratch_polish;
mod scratch_restart;
mod scratch_save;
mod scratch_send;
mod scratch_shell;
mod scratch_tidy;
mod script_approvals;
mod script_approve;
mod script_capabilities;
mod script_complete;
mod script_errors;
mod script_grant_dialog;
mod script_grant_record;
mod script_grant_save;
mod script_grants;
mod script_section;
mod script_settings;
mod script_snippets;
mod script_switch;
mod script_timeout;
mod script_trust_prompt;
mod script_vars;
mod scripts_tab;
mod scroll_follow;
mod scrollbar_thumb;
mod scrollbars;
mod scrub;
mod search_dialog;
mod secret_field;
mod secret_forms;
mod secret_host_redaction;
mod secret_in_errors;
mod secret_lock;
mod secret_references;
mod secret_url_parts;
mod section_counts;
mod section_snapshots;
mod segment_keys;
mod select_open_fill;
mod select_rows;
mod select_space;
mod send_anywhere;
mod send_model;
mod send_secret_replaced;
mod send_stream;
mod sensitive_runtime_values;
mod sent_json_note;
mod session_unknown_kinds;
mod session_unsent_warnings;
mod session_warnings;
mod set_variable;
mod settings_docs;
mod settings_tabs;
mod shell;
mod shell_env;
mod short_dialogs;
mod short_room;
mod short_tabs;
mod shortcuts;
mod sidebar;
mod sidebar_autohide;
mod sidebar_batch;
mod sidebar_cap;
mod sidebar_clicks;
mod sidebar_collapse_all;
mod sidebar_cut_keeps_files;
mod sidebar_delete_for_good;
mod sidebar_density;
mod sidebar_draft_folder;
mod sidebar_drafts;
mod sidebar_drag_label;
mod sidebar_drag_open;
mod sidebar_drag_scroll;
mod sidebar_drop;
mod sidebar_drop_marks;
mod sidebar_drop_multi;
mod sidebar_drop_space;
mod sidebar_duplicate;
mod sidebar_duplicate_names;
mod sidebar_examples;
mod sidebar_expanded_session;
mod sidebar_filter;
mod sidebar_filter_hint;
mod sidebar_filter_style;
mod sidebar_filter_terms;
mod sidebar_follow;
mod sidebar_git;
mod sidebar_guides;
mod sidebar_header;
#[cfg(unix)]
mod sidebar_held_steps;
mod sidebar_keys;
mod sidebar_lost_edits;
mod sidebar_menu;
mod sidebar_menu_keys;
mod sidebar_model;
mod sidebar_move_selection;
mod sidebar_move_undo;
mod sidebar_multi;
mod sidebar_multi_clicks;
mod sidebar_multi_delete;
mod sidebar_multi_drag;
mod sidebar_multi_drag_rules;
mod sidebar_multi_keys;
mod sidebar_multi_menu;
mod sidebar_multi_move;
mod sidebar_multi_render;
mod sidebar_multi_run;
mod sidebar_narrow;
mod sidebar_new_import;
mod sidebar_paste;
mod sidebar_paste_ui;
mod sidebar_pending;
#[cfg(unix)]
mod sidebar_refused_restore;
mod sidebar_rename;
mod sidebar_row_style;
mod sidebar_rows;
mod sidebar_run_buttons;
mod sidebar_sort;
mod sidebar_trash;
mod sidebar_trash_tabs;
mod sidebar_tree_details;
mod sidebar_tree_undo;
#[cfg(unix)]
mod sidebar_undo_again;
mod sidebar_unsupported;
mod sio_connect;
mod sio_draft_save;
mod sio_edits;
mod sio_emit;
mod sio_log;
mod sio_messages_section;
mod sio_open;
mod sio_pane;
mod sio_phase;
mod sio_settings_section;
mod sio_tab;
mod snapshot;
mod snapshot_cost;
mod split_adaptive;
mod split_ratio;
mod stale;
mod start;
mod start_section;
mod status_bar;
mod status_row_age;
mod status_version;
mod stream_events;
mod stream_events_empty;
mod stream_events_layout;
mod stream_large_fast;
mod stream_pane;
mod stream_stable;
mod stream_status;
mod stream_stop;
mod stream_timeline;
mod strip_names;
mod strip_overflow;
mod style_icons;
mod subscription_errors;
mod subscription_send;
mod subscription_stop;
mod subtab_focus;
mod sync_failure_text;
mod tab_area;
mod tab_close_focus;
mod tab_close_right;
mod tab_drag;
mod tab_git;
mod tab_keys;
mod tab_menu_more;
mod tab_overflow;
mod tab_run_selection;
mod tab_run_selection_extra;
mod tab_strip;
mod tab_strip_left_edge;
mod tab_strip_right_edge;
mod tab_strip_wheel_edges;
mod tab_visits;
mod tabs;
mod tag_chips;
mod tags_edit;
mod tags_section;
mod team_admin;
mod team_api;
mod team_clash_dialog;
mod team_join;
mod team_join_sso;
mod team_paths;
mod team_renames;
mod team_resume;
mod team_server_update;
mod team_sign_in_again;
mod team_state;
mod team_status_bar;
mod team_sync;
#[expect(
    clippy::disallowed_methods,
    reason = "resolves requests to check them against"
)]
mod team_sync_dialog;
mod team_text;
mod team_workspaces;
mod text_editors_vim;
mod theme_contrast;
mod theme_install;
mod theme_json;
mod theme_named;
mod theme_prefs;
mod theme_select;
mod theme_settings;
mod theme_user;
mod timeline_redaction;
mod timing_bar;
mod title_bar;
mod title_bar_menu;
mod title_bar_setting;
mod title_count;
mod title_priority;
mod toast_announce;
mod token_panel;
mod tooltip_dismiss;
mod trusted_hosts;
mod typing_drafts;
mod typing_keys;
mod typing_menu;
mod typing_preview;
mod typing_read_only;
mod typing_shown;
mod typing_waits;
mod ui_checkbox;
mod ui_primitives;
mod unavailable_entries;
mod undefined_badge;
mod unsaved_marks;
mod unsaved_state;
mod update_notice;
mod update_prepare;
mod update_restart;
mod updates;
mod url_paste;
mod url_paste_kinds;
mod url_row;
mod var_body;
mod var_complete;
mod var_complete_fields;
mod var_complete_list;
mod var_fields;
mod var_prompt;
mod var_tokens;
mod var_url;
mod variables_dock;
mod variables_overview;
mod version;
mod vim_read_only;
mod vim_state;
mod visualize_tab;
mod watch_dirs;
mod watch_events;
mod watch_requests;
mod watch_rules;
mod watch_set;
mod watch_shell;
mod watch_workspace;
mod window_drop;
mod window_identity;
mod workspace;
mod workspace_tabs;
#[expect(
    clippy::disallowed_methods,
    reason = "sends requests it resolves itself"
)]
mod ws_connect;
mod ws_draft_save;
mod ws_log;
mod ws_log_view;
mod ws_messages;
mod ws_pane;
#[expect(
    clippy::disallowed_methods,
    reason = "resolves requests to check them against"
)]
mod ws_prepare;
mod ws_send;
mod ws_tab;
mod zoom;
mod zoom_keys;
mod zoom_layout;
