//! Apinata core: reads and writes OpenCollection YAML collections and resolves their
//! requests against collection, environment, folder and process variables, then sends them.
//! All logic lives here; the CLI, MCP server and app are thin shells over it.

// The Windows git stop needs Win32 calls; that one module is the only unsafe code here.
#![cfg_attr(not(windows), forbid(unsafe_code))]
#![cfg_attr(windows, deny(unsafe_code))]
#![deny(missing_docs)]

mod approval;
mod assertion;
mod aws_profile;
mod body_filter;
mod cancel;
pub mod capture;
pub mod check;
mod codegen;
mod collection;
mod compare;
mod config_file;
mod connect_hint;
mod connection;
mod content_type_conflict;
mod context;
pub mod contract;
mod cookies;
mod credential_names;
mod curl_export;
mod decomment;
mod default_headers;
mod description_origin;
mod digest;
mod digest_key;
mod document;
mod dotenv;
mod dotenv_names;
mod dynamic;
mod dynamic_data;
mod edgegrid;
mod edit;
mod encode_url;
mod env_file;
mod env_ops;
mod env_overlay;
mod environment;
mod error;
mod escapes;
mod example;
mod execute;
pub mod export;
mod file_access;
mod file_replace;
mod folder_key;
mod git;
mod global_env;
mod graphql_query;
mod graphql_response;
mod graphql_schema;
mod graphql_variables;
mod grpc;
mod grpc_edit;
#[cfg(test)]
mod hang_guard;
mod hawk;
mod header_check;
mod header_hints;
mod hidden_at;
mod hidden_char;
mod hidden_place;
mod host_guard;
mod http_version;
pub mod import;
mod in_place;
mod info_text;
mod interpolate;
pub mod item_ops;
mod item_path;
mod iteration_data;
mod js;
mod js_scan;
mod json_filter;
mod json_node;
mod json_syntax;
pub mod json_text;
mod jwt;
mod jwt_auth;
#[cfg(feature = "keychain")]
mod keychain;
mod kind_convert;
#[cfg(feature = "keychain")]
mod lazy_keychain;
pub mod legacy;
mod list_items;
mod load;
mod loopback;
mod mcp;
mod mcp_edit;
mod method;
mod mime_table;
pub mod mock;
mod move_order;
mod multipart;
mod naming;
mod network;
mod not_found;
mod ntlm;
mod oauth1;
mod oauth2;
mod opaque;
mod order;
mod outside_env;
mod paging;
mod percent_text;
mod pkce;
mod post_response;
mod presets;
mod prompt;
mod punycode_labels;
pub mod regex;
mod replace;
mod request;
mod request_edit;
mod resolve;
mod response;
pub mod response_view;
mod results_report;
mod retry;
mod runner;
mod runtime_vars;
mod schema_test;
mod script;
mod script_snippets;
mod script_trust;
mod sealed;
mod search;
mod secret_forms;
mod secret_names;
mod secret_renames;
mod secret_scrub;
mod secrets;
mod sequence;
mod session_log;
mod shell_word;
mod shown;
mod sigv4;
mod sio;
mod sio_edit;
pub mod sse;
mod stream;
mod subscription;
mod system_trash;
mod tags;
pub mod team;
mod timing;
mod trash;
mod trash_log;
mod trust;
#[cfg(feature = "update")]
pub mod update;
mod url_mask;
mod url_params;
mod url_password;
mod utc;
mod variable_set;
pub mod watch;
mod workspace_file;
mod ws;
mod ws_edit;
mod wsse;
mod xml_filter;
mod yaml;

pub use approval::{
    Approval, ApprovalInbox, CAPTURE_GRANT_TTL, CAPTURE_REQUEST_TTL, CaptureApproval,
    CaptureRequest, DISPLAY_MAX_CHARS, Filing, ScriptApproval,
};
pub use assertion::{
    Assertion, AssertionOutcome, Verdict, assertion_operators, assertion_sensitive_values,
    evaluate, lacks_expression,
};
pub use aws_profile::AwsSharedFiles;
pub use body_filter::{BodyFilterError, filter_body, validate_filter};
pub use cancel::CancelHandle;
pub use check::{
    CheckError, CheckOptions, CheckReport, Finding, FindingKind, Severity, check_collection,
    undefined_variables,
};
pub use codegen::{Target, UnknownTarget, generate, generate_masked};
pub use collection::{
    AdoptError, Change, ChangeKind, Collection, CopyReceipt, DotenvBackup, DraftSnapshot,
    DropTarget, Environment, EnvironmentChoice, FileTexts, Folder, IgnorePolicy, ItemKind,
    OpenOptions, PasteSource, RestoredItem, SeqRecord, Sibling, SnapshotError, Trashed,
    check_request_name, collection_name, dotenv_quotable,
};
pub use compare::{
    BodyComparison, BodyState, COMPARE_BODY_LIMIT, Comparison, HeaderChange, HeaderChangeKind,
    JsonChange, JsonChangeKind, ResponseSnapshot, Side, StatusChange, StatusLine,
    UnavailableReason, compare,
};
pub use config_file::{CollectionFile, FolderFile};
pub use connect_hint::{ConnectHint, ReachFailure};
pub use context::{ContextOptions, SecretReadFailure, VarContext};
pub use cookies::{
    CookieError, CookieInfo, CookieJar, CookieOutcome, CookieRejection, SameSite, SetCookie,
    dropped_cookies_notice,
};
pub use credential_names::{
    is_credential_name, mask_credential_query, mask_credential_shape, mask_credential_value,
};
pub use curl_export::to_curl;
pub use default_headers::{DefaultHeader, default_headers};
pub use description_origin::DescriptionOrigin;
pub use digest_key::DigestKey;
pub use document::DiskState;
pub use dotenv_names::{
    DotenvMoves, OAUTH2_CLIENT_SECRET_DOTENV, OAUTH2_PASSWORD_DOTENV, PROXY_PASSWORD_DOTENV,
    dotenv_reference_name, dotenv_references, dotenv_tracked_by_git, free_dotenv_name, is_template,
    passphrase_dotenv_base,
};
pub use dynamic::dynamic_variables;
pub use edit::{
    ApiKeyPlacement, AsapSpec, AuthJsonError, AuthJsonPosition, AuthSpec, BodySpec, ClientAuth,
    EdgeGridSpec, FileEntry, HawkSpec, JwtAlgorithm, JwtPlacement, JwtSpec, KeyValue,
    MultipartField, MultipartValue, OAuth1KeyKind, OAuth1Placement, OAuth1PrivateKey,
    OAuth1SignatureMethod, OAuth1Spec, OAuth2Flow, OAuth2Param, OAuth2ParamPlacement, OAuth2Spec,
    OAuth2Stage, Param, ParamKind, RequestSettings, Timeout, TlsVerify, TokenPlacement,
    TokenSource, VarValue, Variable, collection_relative, parse_auth_json,
};
pub use file_access::{FileAccess, FileReadError};
pub use file_replace::replace_file;
// The auth JSON parser's two paths, for the test that holds them equal.
pub use connection::{TlsDetails, TlsVersion, status_description};
pub use content_type_conflict::{ContentTypeConflict, body_content_type, content_type_conflict};
#[doc(hidden)]
pub use edit::auth_json_paths;
pub use env_file::EnvVariable;
pub use env_ops::{
    MovedRoot, OrphanReport, OrphanedSecret, VariableRefusal, check_environment_name,
    without_variable,
};
pub use env_overlay::{EnvOverlay, OverlayLayer, OverlayVar};
pub use environment::{Inheritance, InheritedState, InheritedVariable};
pub use error::{
    ContextError, CreateError, DiskAction, EditError, EnvError, FileError, HiddenAt, HintShell,
    KeptName, OpenError, RenameRefusal, ResolveError, SaveError, TreeError, UndefinedHint,
};
pub use example::{
    AuthoredError, Example, ExampleBody, ExampleBodyKind, ExampleRequest, ExampleResponse,
    ScrubReport, Scrubbed, ScrubbedExample, scrub_example_userinfo,
};
pub use execute::{ConnectCause, CutBody, ExecError, ExecOptions, Executor, NtlmCause};
pub use git::{
    Advice, Branch, CancelFlag, CloneError, CloneProgress, CloneRequest, CloneUrlKind, CommitError,
    CommitOutcome, ConflictKind, ConflictPath, DeleteError, Deleted, DiffLine, DiscardError,
    Discarded, DotenvGit, FetchError, FileDiff, FileStatus, GIT_FILE_CAP, GIT_TIMEOUT, GitError,
    GitOptions, GitState, Hunk, IdentityScope, InitCheck, InitError, Initialized, LineKind, Pulled,
    Pushed, REPO_LOCK_WAIT, RebasePulled, RemoteBranch, RemoteHost, RepoBusy, RepoLock, RepoStatus,
    Section, StageState, Staged, SubmoduleNotes, SwitchError, Switched, SyncDirection, SyncError,
    SyncTargets, Upstream, WayOut, advised, branches, clone_repo, collection_status,
    collection_status_with, commit, commit_all, conflict_refusal, conflicts_under, create_branch,
    default_folder_name, delete_branch, discard, discard_changes, exclude_dotenv, failure_advice,
    fetch, file_diff, file_diff_with, ignore_dotenv, init_check, init_repo, is_dirty,
    own_repositories_text, proxy_host, pull, pull_reporting, push, rebase_pull, redact_url,
    redact_url_userinfo, remote_branches, remote_host, remote_tip, remotes, repo_lock,
    restore_branch, set_identity, settle_move, squash_unpushed, stage, switch_branch, switch_files,
    switch_to_remote, sync_targets, text_hunks, tracking_tip, undo_discard, unpushed, unstage,
    validate_clone_url, validate_folder_name,
};
pub use global_env::GlobalEnvironments;
pub use graphql_query::{
    CompiledSchema, FieldPath, Lock, MAX_FORMAT_OUTPUT_BYTES, QUERY_DIAGNOSTIC_LIMIT,
    QUERY_FORMAT_LIMIT, QUERY_VALIDATE_LIMIT, QueryCheck, QueryDiagnostic, QueryEdit, QueryOutline,
    QuerySeverity, QuerySyntaxError, SCHEMA_SKIP_NOTE, SchemaUse, check_query, format_query,
    query_outline, toggle_field, validate_query,
};
pub use graphql_response::{GraphqlErrors, graphql_errors};
pub use graphql_schema::{
    Completion, CompletionKind, Directive, EnumValue, Field, INTROSPECTION_QUERY, InputValue,
    IntrospectError, IntrospectGuard, IntrospectOptions, Introspection, SCHEMA_BODY_LIMIT,
    SCHEMA_TIMEOUT, Schema, SchemaError, SchemaSymbol, SchemaType, SymbolAt, TypeKind, TypeRef,
    fetch_introspection, fetch_schema, introspect, introspection_request,
};
pub use graphql_variables::{
    VariableCompletion, VariableCompletionKind, VariableDefinition, VariableHover,
    variable_completions, variable_definitions, variable_hover,
};
pub use grpc::event::{GrpcBatch, GrpcEvent, GrpcEventKind, grpc_status_name};
pub use grpc::schema::{GrpcMethodInfo, GrpcSchema, GrpcSchemaError, GrpcService};
pub use grpc::session::{
    GrpcError, GrpcOptions, GrpcSession, GrpcState, grpc_metadata_value_refusal,
};
pub use grpc::source::{ImportPath, ProtobufConfig, SchemaSource};
pub use grpc::target::{
    GrpcMetadata, GrpcMetadataValue, GrpcOutgoing, GrpcTarget, grpc_message, prepare_grpc,
    prepare_grpc_connection,
};
pub use grpc_edit::{GrpcMessage, GrpcMethodType, default_grpc_messages};
pub use header_check::{HeaderNameProblem, invalid_header_name};
pub use header_hints::{header_description, header_names, header_values};
pub use hidden_char::{
    HiddenChar, display_safe, is_direction_control, is_hidden_char, is_variation_selector,
    standalone_hidden,
};
pub use hidden_place::{HiddenFinding, HiddenPlace};
pub use http_version::{HttpVersion, HttpVersionPolicy};
pub use in_place::{BlockedBy, RestoreBlocker, restore_blocker};
pub use interpolate::{placeholders, unclosed_placeholder};
pub use item_ops::{
    FolderPatch, FolderSections, FolderUpdate, ItemError, MovedItem, NewRequest, Restored,
    RestoredAll,
};
pub use item_path::ItemPath;
pub use iteration_data::{DataFileError, IterationData, iteration_total};
pub use js::script_code;
pub use json_filter::{FilterError, JsonFilter, ParsedJson, filter_json};
pub use json_node::{JsonNode, json_node_at};
pub use json_syntax::{JsonSyntaxError, json_syntax_error};
pub use jwt::{DecodedJwt, Expiry, JwtError, decode_jwt};
#[cfg(feature = "keychain")]
pub use keychain::KeychainStore;
pub use kind_convert::{ConversionPreview, ConvertError, KindConversion};
#[cfg(feature = "keychain")]
pub use lazy_keychain::{
    KEYCHAIN_TIMEOUT, KeychainUnavailable, LazyKeychain, TimeoutStore, open_keychain,
};
pub use list_items::{ItemList, ItemPage, ListItemsError, ListOptions, ListedItem, ListedKind};
pub use load::{
    ErrorTally, LimitVerdict, LoadCounts, LoadError, LoadErrorKind, LoadEvent, LoadLimits,
    LoadMetric, LoadOptions, LoadPoint, LoadProfile, LoadReport, LoadShape, LoadSnapshot,
    LoadStage, LoadStop, LoadSummary, LoadTimeline, MAX_USERS, Percentiles, PlannedPoint,
    ProfileKind, RequestStats, StageStats, load_hosts, load_secs, network_hosts, request_hosts,
    run_load,
};
pub use mcp::command_line::{CommandLineError, split_command_line};
pub use mcp::event::{McpBatch, McpDirection, McpEvent, McpEventKind};
pub use mcp::launch::{LaunchConsent, McpEnvVar, McpLaunch};
pub use mcp::outgoing::{McpOutgoing, McpPromptCall, mcp_call, mcp_call_text, mcp_prompt};
pub use mcp::session::McpSession;
pub use mcp::target::{McpTarget, prepare_mcp};
pub use mcp::types::{
    McpCallResult, McpContent, McpError, McpOffers, McpOptions, McpPrompt, McpPromptArgument,
    McpPromptMessage, McpPromptResult, McpResource, McpRole, McpServerInfo, McpTool,
};
pub use mcp_edit::{McpCall, McpSettings, McpTransport};
pub use method::{InvalidMethod, normalize_method};
pub use multipart::{Part, PartValue, file_content_type};
pub use network::{
    AckState, CertPath, CertificateFiles, CertificateKind, ClientCertificate, CollectionNetwork,
    CollectionProxy, GlobalProxy, HostOverride, NetworkAck, NetworkAnswer, NetworkChange,
    NetworkCheck, NetworkQuestion, NetworkSettings, NetworkSnapshot, PacSource, PacSourceError,
    PacWarning, ProxyAuth, ProxyConfig, QuestionKind, RequestNetwork, RequestProxy,
    ResolvedCertificate, ResolvedHostOverride, ResolvedProxy, ShownNetwork, clear_pac_cache,
    saved_network,
};
pub use oauth2::{
    AuthorizationPrompt, AuthorizeCancelled, AuthorizeOptions, Authorizer, OAuth2Error,
    OAuth2Target, TokenCache, TokenStatus, check_redirect, clear_oauth2_token, is_oauth2,
    oauth2_access_token, oauth2_authorize_warnings, oauth2_field_label, oauth2_missing_fields,
    oauth2_name_hidden, oauth2_status, oauth2_token_warnings,
};
pub use opaque::OpaqueItem;
pub use outside_env::{EnvFileError, EnvFileKind, EnvironmentFile};
pub use paging::{MAX_PAGE_LIMIT, PageError};
pub use percent_text::{NotUtf8, percent_decode, percent_encode, widen_to_placeholders};
pub use post_response::{
    PostResponseVar, VarOutcome, VarResult, apply_post_response_vars, variable_name_problem,
};
pub use presets::CollectionPresets;
pub use prompt::{prompt_label, prompt_labels};
pub use punycode_labels::{punycode_label_spans, redact_punycode_labels};
pub use replace::{ReplaceReport, ReplaceScope};
pub use request::{RequestFile, RequestKind};
pub use request_edit::QueryMismatch;
pub use resolve::{
    AuthSource, Body, HeaderSource, InheritedAuth, InheritedHeader, PreparedRequest,
    ResolvedRequest, Warning, prepare, resolve, resolve_prepared, unsent_hidden_warnings,
};
pub use response::{CookieOrigin, HOP_BODY_LIMIT, Hop, Response, SentRequest};
pub use results_report::{ResponseDetail, ResultsReport};
pub use runner::{
    GrpcCallSummary, MAX_PARALLEL, McpAnswer, McpAnswered, McpAsk, McpCallSummary, McpOnce,
    McpOnceCall, McpPlan, McpSessionCall, McpSessionEvent, McpSessionListing, McpSessionRun,
    McpWhich, Outcome, ParallelBlocker, ParallelError, PlanOptions, RecheckRefused, RequestResult,
    RunError, RunEvent, RunOptions, RunPlan, RunReport, RunStop, SelectError, SkipCause,
    StatusRule, Summary, check_mcp_call, recheck_assertions, rerun_slots, run, run_mcp_once,
    run_mcp_session, send_one,
};
pub use runtime_vars::{RuntimeVar, RuntimeVars};
pub use schema_test::schema_test_script;
pub use script::{
    CapabilityRefusal, ConsoleEntry, ConsoleLevel, ExecutionMode, GrantReview, ModuleChange,
    ModuleChangeKind, ModuleGuard, RefusalReason, ScriptCapability, ScriptFs, ScriptOptions,
    ScriptPhase, ScriptText, ScriptTextKind, TestOutcome, WriteFolderError, accepted_record,
    check_write_folder, grant_review, mcp_script_members, module_changes, own_script_line,
    plan_script_texts, plan_script_texts_across, script_texts, script_texts_for,
};
pub use script_snippets::{Snippet, SnippetPhase, script_snippets};
pub use script_trust::{ContractAnswer, ModuleRecord, ScriptDecision, ScriptTrust, script_hash};
pub use sealed::Persistence;
pub use search::{
    SEARCH_HIT_CAP, SearchError, SearchField, SearchHit, SearchItem, SearchOptions, SearchPage,
    SearchResults,
};
pub use secret_forms::{FormKind, FormPolicy, WireForm, host_forms, replace_ascii_ci, wire_forms};
pub use secret_names::{
    NamedSecret, base64_fragment_forms, bytes_hold_secret, derived_secrets, encoded_forms,
    is_credential_header, known_secrets, mask_response_header, named_secrets, redact_base64_runs,
    replace_base64_fragment, replace_secrets, request_secrets,
};
pub use secret_renames::{
    PullRange, RenameStatus, SecretName, SecretRename, SecretRenames, TargetState,
};
pub use secret_scrub::{SCRUBBED, SecretScrubber, scrub_secret_values};
pub use secrets::{EnvWarning, MemoryStore, SecretError, SecretKey, SecretStore};
pub use session_log::{
    ConsoleLine, LogLimits, LogSlice, LoggedBody, LoggedHop, NetworkEntry, SecretMask, SendSource,
    SessionLog,
};
pub use shell_word::shell_word;
pub use shown::shown_text;
pub use sio::target::{EmitSource, SioOutgoing, SioTarget, prepare_sio, sio_emit};
pub use sio_edit::{SioMessage, SioSettings};
pub use stream::{HiddenValues, StreamBound, StreamEnd, StreamEvent, StreamLimits, StreamOptions};
pub use system_trash::SystemTrash;
pub use tags::{TagFilter, normalize_tags};
pub use timing::{ConnectKind, HopTiming};
pub use trash::{Trash, TrashError, TrashHandle};
pub use trash_log::TrashLog;
pub use trust::{
    TrustError, TrustStore, bare_host_refusal, display_host, is_loopback, normalize_bare_host,
    normalize_host, typed_host,
};
pub use url_password::{text_without_password, url_without_password};
pub use variable_set::{ScopedVariable, VarScope, VariableInfo, VariableSet};
pub use workspace_file::{
    WorkspaceCollection, WorkspaceError, WorkspaceFile, WorkspaceSpec, is_workspace_dir,
};
pub use ws::collect::{WsEnd, WsStops};
pub use ws::event::{ClosedBy, SioDisconnect, WsBatch, WsDirection, WsEvent, WsEventKind, WsState};
pub use ws::session::{WsError, WsOptions, WsSession};
pub use ws::target::{WsOutgoing, WsTarget, prepare_ws, ws_message};
pub use ws_edit::{WsMessage, WsSettings};
pub use xml_filter::{ParsedXml, XmlFilter, filter_xml};
