//! Error types returned by the public API.

use crate::document::rebase;
use crate::hidden_at::{hidden_name, url_hidden_note, without_json_hidden_suffix};
use crate::hidden_char::display_safe;
use crate::item_path::ItemPath;
use crate::not_found::{env_text, not_found_text};
use crate::outside_env::EnvFileKind;
use crate::request::RequestKind;
use crate::secret_renames::SecretName;
use crate::secrets::SecretError;
use crate::shell_word::shell_word;
use crate::variable_set::VarScope;
use std::path::{Path, PathBuf};

/// Why a stored secret may not move to its renamed key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RenameRefusal {
    /// The old name is still declared, so its value is in use.
    #[error("the old name is still in use")]
    NotOrphaned,
    /// The new name is not declared secret by its environment's file.
    #[error("the new name is not a secret of its environment")]
    NotDeclared,
    /// The store holds nothing under the old name.
    #[error("nothing is stored under the old name")]
    NothingStored,
    /// The store holds a different value under the new name.
    #[error("a different value is already stored")]
    Taken,
}

/// Why a collection directory could not be opened at all.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum OpenError {
    /// The directory has no `opencollection.yml`.
    #[error("{} is not a collection: no opencollection.yml", root.display())]
    NotACollection {
        /// The directory that was tried.
        root: PathBuf,
    },
    /// The directory holds a collection in the legacy `.bru` format, which must be converted.
    #[error("{} is in the legacy .bru format; convert it to open it", root.display())]
    LegacyFormat {
        /// The legacy collection's root.
        root: PathBuf,
    },
    /// `opencollection.yml` exists but cannot be used.
    #[error("{}: {message}", path.display())]
    InvalidRoot {
        /// The root file.
        path: PathBuf,
        /// Why it was rejected.
        message: String,
    },
    /// The directory could not be read.
    #[error("{}: {source}", path.display())]
    Io {
        /// The path that failed.
        path: PathBuf,
        /// The underlying error.
        source: std::io::Error,
    },
}

/// A single file that could not be loaded, with the reason.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{}: {message}", path.display())]
#[non_exhaustive]
pub struct FileError {
    path: PathBuf,
    message: String,
}

impl FileError {
    pub(crate) fn new(path: &Path, message: impl Into<String>) -> Self {
        Self {
            path: path.to_path_buf(),
            message: message.into(),
        }
    }

    /// Follow a rename on disk: a path under `from` moves under `to`.
    pub(crate) fn relocate(&mut self, from: &Path, to: &Path) {
        self.path = rebase(&self.path, from, to);
    }

    /// The file that failed to load.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Why the file failed to load.
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// Why a request file could not be saved.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SaveError {
    /// The file changed on disk since it was loaded or last saved.
    #[error("{} changed on disk since it was loaded", path.display())]
    Conflict {
        /// The file that changed.
        path: PathBuf,
    },
    /// Reading or writing the file failed.
    #[error("{}: {source}", path.display())]
    Io {
        /// The path that failed.
        path: PathBuf,
        /// The underlying error.
        source: std::io::Error,
    },
    /// A folder on the way to the file is a file now, so nothing was written.
    #[error(
        "`{}` is a file now, so `{}` cannot be saved. Move or rename that file, then save again.",
        folder.display(),
        path.display()
    )]
    FolderIsFile {
        /// The file that was to be saved.
        path: PathBuf,
        /// What stands where its folder was.
        folder: PathBuf,
    },
    /// An edit earlier refused for the request's kind left the draft unsaveable.
    #[error("{}: `{field}` cannot be set on {} requests", path.display(), kind.label())]
    Refused {
        /// The request file.
        path: PathBuf,
        /// The first field that was refused.
        field: &'static str,
        /// The request's kind.
        kind: RequestKind,
    },
}

impl SaveError {
    /// The same error for a file that is at `at` now.
    pub(crate) fn at(mut self, at: PathBuf) -> SaveError {
        match &mut self {
            SaveError::Conflict { path }
            | SaveError::Io { path, .. }
            | SaveError::FolderIsFile { path, .. }
            | SaveError::Refused { path, .. } => *path = at,
        }
        self
    }
}

/// A hidden character at the place a parser stopped, named by code point and position only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct HiddenAt {
    /// The character.
    pub code_point: char,
    /// Its line in the parsed text, from 1.
    pub line: usize,
    /// Its column in that line, from 1, counted in bytes as the parser's own message does.
    pub column: usize,
}

impl std::fmt::Display for HiddenAt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // A value built by hand may hold any character; it is still named by its code point.
        let name = hidden_name(self.code_point)
            .unwrap_or_else(|| format!("character U+{:04X}", u32::from(self.code_point)));
        write!(f, "{name} at line {} column {}", self.line, self.column)
    }
}

/// The invalid-URL sentence, before any note about a hidden character.
fn invalid_url_text(url: &str) -> String {
    format!("`{url}` is not a valid URL")
}

/// What follows "is not valid JSON" when the parser stopped at a hidden character.
fn hidden_tail(hidden: Option<&HiddenAt>) -> String {
    hidden.map(|h| format!(": {h}")).unwrap_or_default()
}

/// Why a request could not be resolved against its variables.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ResolveError {
    /// A key file the request names lies outside the collection, so it was not read.
    #[error("{}: outside the collection", path.display())]
    #[non_exhaustive]
    FileOutsideCollection {
        /// The path as the request file wrote it, never interpolated.
        path: std::path::PathBuf,
    },
    /// Prompt variables `{{?label}}` the request needs have no answer.
    #[error("no value for prompt variables: {}", labels.join(", "))]
    PromptRequired {
        /// The unanswered labels, in scan order.
        labels: Vec<String>,
    },
    /// A placeholder names a variable that has no value.
    #[error("variable `{name}` is not defined")]
    UndefinedVariable {
        /// The placeholder text exactly as written between the braces.
        name: String,
        /// Why it is undefined, filled by a caller that knows the context.
        hint: Option<UndefinedHint>,
    },
    /// Expanding a variable led back to itself.
    #[error("variable `{name}` refers to itself")]
    CyclicVariable {
        /// The placeholder that was entered a second time.
        name: String,
    },
    /// The request is of a kind that is not sent over HTTP.
    #[error("{} requests cannot be sent as HTTP requests", kind.label())]
    UnsupportedKind {
        /// The request's kind.
        kind: RequestKind,
    },
    /// The request is not a WebSocket item, so it has no connection to open.
    #[error("{} requests cannot be opened as WebSocket connections", kind.label())]
    NotWebsocket {
        /// The request's kind.
        kind: RequestKind,
    },
    /// The request is not a Socket.IO item, so it has no connection to open.
    #[error("{} requests cannot be opened as Socket.IO connections", kind.label())]
    NotSocketIo {
        /// The request's kind.
        kind: RequestKind,
    },
    /// The Socket.IO path does not start with `/`.
    #[error("the Socket.IO path {path:?} must start with `/`")]
    InvalidSioPath {
        /// The path as the file writes it.
        path: String,
    },
    /// The namespace does not start with `/` or contains a `,`.
    #[error("the namespace {namespace:?} must start with `/` and contain no `,`")]
    InvalidNamespace {
        /// The namespace as the file writes it.
        namespace: String,
    },
    /// The connect auth is not a JSON object.
    #[error("connectAuth must be a JSON object: {reason}")]
    InvalidConnectAuth {
        /// What is wrong with it, never quoting its values.
        reason: String,
    },
    /// An event cannot be emitted.
    #[error("cannot emit {event:?}: {reason}")]
    InvalidEmit {
        /// The event name as written.
        event: String,
        /// What is wrong, never quoting the arguments' values.
        reason: String,
    },
    /// The request is not an MCP item, so it has no session to open.
    #[error("{} requests cannot be opened as MCP sessions", kind.label())]
    NotMcp {
        /// The request's kind.
        kind: RequestKind,
    },
    /// The MCP item's transport is missing or neither `stdio` nor `http`.
    #[error("the MCP request names no transport; set `transport` to `stdio` or `http`")]
    McpNoTransport,
    /// The stdio MCP item's command is empty once resolved.
    #[error("the MCP request names no command to run")]
    McpNoCommand,
    /// The stdio MCP item's command holds whitespace and names no file, so it reads as a whole
    /// command line; nothing splits it, since the program and each argument are approved apart.
    #[error(
        "the command `{program}` contains spaces and names no file; set the command to the program alone and list each argument under args"
    )]
    McpCommandLine {
        /// The command as resolved.
        program: String,
    },
    /// A stdio MCP item's command, an argument or the working directory reads a secret, which
    /// would show on the process's command line; secrets may only reach the child through env.
    #[error("the MCP {field} reads a secret variable; secrets may only feed env values")]
    McpSecretInLaunch {
        /// `command`, `argument N` (1-based) or `working directory`.
        field: String,
    },
    /// A stdio MCP item's env row has a name no process environment can hold.
    #[error("the MCP env name {name:?} is empty or contains `=` or a NUL character")]
    McpEnvName {
        /// The name as written.
        name: String,
    },
    /// The stdio MCP item's working directory does not exist or cannot be resolved.
    #[error("the MCP working directory {path} cannot be used: {message}")]
    McpCwd {
        /// The directory as resolved, before joining it to the collection root.
        path: String,
        /// Why it cannot be used.
        message: String,
    },
    /// No saved WebSocket message sits at this index.
    #[error("there is no message at index {index}")]
    NoMessage {
        /// The zero-based index asked for.
        index: usize,
    },
    /// The request is not a gRPC item, so it has no call to prepare.
    #[error("{} requests cannot be called as gRPC requests", kind.label())]
    NotGrpc {
        /// The request's kind.
        kind: RequestKind,
    },
    /// The gRPC item names no method to call.
    #[error("the gRPC request has no method")]
    GrpcNoMethod,
    /// The gRPC method is not a `/package.Service/Method` path.
    #[error("`{method}` is not a gRPC method; it reads /package.Service/Method")]
    GrpcInvalidMethod {
        /// The method as written.
        method: String,
    },
    /// The gRPC URL names a unix socket or a named pipe, which calls cannot reach yet.
    #[error("unix socket and named pipe addresses aren't supported on gRPC requests yet")]
    GrpcLocalSocket,
    /// The auth that applies to a gRPC item is a mode or placement a call cannot carry.
    #[error("{mode} auth isn't supported on gRPC requests")]
    GrpcUnsupportedAuth {
        /// The auth type as written, with ` (query)` for a query placement.
        mode: String,
    },
    /// The gRPC item sets metadata the transport owns.
    #[error("`{name}` is reserved and cannot be set as gRPC metadata")]
    GrpcReservedMetadata {
        /// The metadata name, lowercased.
        name: String,
    },
    /// A `-bin` metadata value is not base64.
    #[error("`{name}` ends in -bin, so its value must be base64")]
    GrpcBinaryMetadata {
        /// The metadata name, lowercased.
        name: String,
    },
    /// A saved gRPC message, once expanded, is not JSON; the text names no value from it.
    #[error("message `{title}` is not valid JSON{}", hidden_tail(hidden.as_ref()))]
    GrpcMessageJson {
        /// The zero-based index of the message.
        index: usize,
        /// The message title.
        title: String,
        /// The hidden character the JSON parser stopped at, when that is what it met.
        hidden: Option<HiddenAt>,
    },
    /// A saved or typed gRPC message, once expanded, is JSON but not an object, and the method's
    /// input type is written in JSON as an object.
    #[error("message `{title}` must be a JSON object")]
    GrpcMessageNotObject {
        /// The zero-based index of the message; 0 for a typed one.
        index: usize,
        /// The message title; `typed` for a typed one.
        title: String,
    },
    /// A saved or typed MCP call's arguments, once expanded, are not JSON; the text names no
    /// value from them.
    #[error(
        "the arguments of call `{title}` are not valid JSON{}",
        hidden_tail(hidden.as_ref())
    )]
    McpArgsJson {
        /// The zero-based index of the call; 0 for a typed one.
        index: usize,
        /// The call title; the tool name for a typed one.
        title: String,
        /// The hidden character the JSON parser stopped at, when that is what it met.
        hidden: Option<HiddenAt>,
    },
    /// A saved or typed MCP call's arguments, once expanded, are JSON but not an object.
    #[error("the arguments of call `{title}` must be a JSON object")]
    McpArgsNotObject {
        /// The zero-based index of the call; 0 for a typed one.
        index: usize,
        /// The call title; the tool name for a typed one.
        title: String,
    },
    /// The request body uses a mode Apinata cannot send.
    #[error("body type `{kind}` is not supported")]
    UnsupportedBody {
        /// The body type as written in the request file.
        kind: String,
    },
    /// A GraphQL request's variables, once expanded, are not valid JSON.
    #[error("Failed to parse GraphQL variables: {message}")]
    GraphqlVariables {
        /// The JSON parser's description of the problem.
        message: String,
    },
    /// The request auth uses a mode Apinata cannot apply.
    #[error("auth type `{kind}` is not supported")]
    UnsupportedAuth {
        /// The auth type as written in the request file.
        kind: String,
    },
    /// The request's oauth2 auth has no cached token to send.
    #[error(
        "OAuth 2.0 token \"{credentials_id}\": no token yet; send the request or get a token first"
    )]
    OAuth2NoToken {
        /// The `tokenConfig.id` of the credentials, `credentials` when unset.
        credentials_id: String,
    },
    /// A setting the oauth2 token placement needs is empty.
    #[error("{} is empty", crate::oauth2::oauth2_field_label(field))]
    OAuth2MissingField {
        /// The file key that is empty.
        field: &'static str,
    },
    /// The OAuth 1.0 auth cannot sign; `reason` never quotes a credential.
    #[error("OAuth 1.0: {reason}")]
    OAuth1 {
        /// What is wrong: the method, the placement or the private key.
        reason: String,
    },
    /// The EdgeGrid auth cannot sign; `reason` names the field, never its value.
    #[error("EdgeGrid: {reason}")]
    EdgeGrid {
        /// What is wrong: a missing credential or a baseURL that does not parse.
        reason: String,
    },
    /// The Hawk auth cannot sign; `reason` names the field, never the key.
    #[error("Hawk: {reason}")]
    Hawk {
        /// What is wrong: a missing id or key, the algorithm, the timestamp or an attribute.
        reason: String,
    },
    /// The ASAP auth cannot sign; `reason` names the field, never the key or claims.
    #[error("ASAP: {reason}")]
    Asap {
        /// What is wrong: a missing field, the algorithm, the expiry, the claims or the key.
        reason: String,
    },
    /// The JWT auth cannot sign; `reason` never quotes the payload, key or secret.
    #[error("JWT: {reason}")]
    Jwt {
        /// What is wrong: the algorithm, the key, the payload, the expiry or the placement.
        reason: String,
    },
    /// The interpolated URL cannot be parsed as a WHATWG URL.
    #[error("{}{}", invalid_url_text(url), url_hidden_note(url))]
    InvalidUrl {
        /// The URL as parsed (interpolated, `http://` prepended when it had no scheme, encoded
        /// when `encodeUrl` is on), with userinfo and query values redacted. When a sensitive
        /// value was substituted into it, the URL as templated instead.
        url: String,
    },
    /// The URL is empty or only whitespace once its variables are filled.
    #[error("the URL is empty")]
    EmptyUrl,
    /// A host override row has a bad host or address.
    #[error("invalid host override `{host}` -> `{address}`: {reason}")]
    InvalidHostOverride {
        /// The host as written in the row.
        host: String,
        /// The address as written in the row.
        address: String,
        /// What is wrong and, once resolved for a request, where the row is set.
        reason: String,
    },
    /// Two enabled host override rows name the same host.
    #[error("host `{host}` is overridden twice: `{first}` and `{second}`")]
    DuplicateHostOverride {
        /// The host, normalised.
        host: String,
        /// The first row's address as written.
        first: String,
        /// The second row's address as written.
        second: String,
    },
    /// The collection's proxy has an unsupported protocol, or a bad host or port.
    #[error("invalid proxy: {reason}")]
    InvalidProxy {
        /// What is wrong, never quoting a field's value; for the collection's proxy, also
        /// where it is set.
        reason: String,
    },
    /// A limit ended the match of a certificate's domain, so which certificate the send needs is
    /// unknown. The text names no domain, which can hold a secret.
    #[error(
        "a client certificate's domain needs more work to match this URL than the limit allows"
    )]
    CertificateDomainTooCostly,
}

/// Why an undefined variable has no value, from environment names only and never a value.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum UndefinedHint {
    /// The variable is a secret of the selected environment with no stored or supplied value.
    SecretWithoutValue {
        /// The selected environment that declares it.
        environment: String,
    },
    /// The variable is a secret of an environment file from outside the collection, with no
    /// value in the file or from an override; the secret store is never asked for one.
    SecretWithoutValueInFile {
        /// The file's environment name.
        environment: String,
        /// The file's kind, which decides whether the file itself can hold the value.
        kind: EnvFileKind,
    },
    /// The variable is a secret of the selected environment whose stored value could not be read.
    SecretUnreadable {
        /// The selected environment that declares it.
        environment: String,
        /// What the secret store reported, which never holds a secret value.
        reason: String,
    },
    /// Other environments define it while the selected one, if any, does not.
    DefinedElsewhere {
        /// Those environments, sorted.
        environments: Vec<String>,
    },
    /// Another request's post-response variable sets it, so that request must run first.
    CapturedElsewhere {
        /// Those requests' item paths, in collection order.
        requests: Vec<String>,
    },
    /// The placeholder holds a character that does not show, so it names no variable anyone
    /// wrote on purpose.
    HiddenCharacter {
        /// The first such character of the name.
        code_point: char,
        /// How many more follow it.
        more: usize,
    },
    /// A scope defines a name that reads the same once its hidden characters are taken out, so
    /// the defined name is the one to retype.
    LookAlikeDefined {
        /// The layer that defines the look-alike name.
        scope: VarScope,
        /// The environment that defines it, when the layer is an environment.
        environment: Option<String>,
        /// The first hidden character of the defined name.
        code_point: char,
        /// How many more follow it.
        more: usize,
    },
    /// No environment and no variable of the collection, its folders or the request defines it.
    Undeclared,
}

/// Which front end a hint is worded for, since each offers different remedies.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum HintShell {
    /// The command line, where a value comes from `--env-var` and an environment from `--env`.
    #[default]
    Cli,
    /// The MCP server, whose requests take an `environment` argument and read the keychain.
    Mcp,
}

impl UndefinedHint {
    /// The hint as one sentence for the command line, naming `name`.
    pub fn cli_text(&self, name: &str) -> String {
        self.text(name, HintShell::Cli)
    }

    /// The hint as one sentence for the MCP server, naming `name`.
    pub fn mcp_text(&self, name: &str) -> String {
        self.text(name, HintShell::Mcp)
    }

    /// The hint as one sentence worded for `shell`, offering only remedies that shell has.
    pub fn text(&self, name: &str, shell: HintShell) -> String {
        match (self, shell) {
            (UndefinedHint::SecretWithoutValue { environment }, HintShell::Cli) => format!(
                "{name} is a secret in environment {environment} with no value; pass --env-var {} or set it in the app's environment editor",
                shell_word(&format!("{name}=VALUE"))
            ),
            (UndefinedHint::SecretWithoutValue { environment }, HintShell::Mcp) => format!(
                "{name} is a secret in environment {environment} with no value; set it in the app's environment editor"
            ),
            // A Postman secret may carry its value; an OpenCollection secret's value is never read.
            (UndefinedHint::SecretWithoutValueInFile { environment, kind }, shell) => {
                let flag = format!("pass --env-var {}", shell_word(&format!("{name}=VALUE")));
                let remedy = match (kind, shell) {
                    (EnvFileKind::Postman, HintShell::Cli) => {
                        format!("; {flag} or give it a value in the file")
                    }
                    (EnvFileKind::Postman, _) => "; give it a value in the file".to_owned(),
                    (_, HintShell::Cli) => format!("; {flag}"),
                    _ => String::new(),
                };
                format!(
                    "{name} is a secret in environment file {environment} with no value{remedy}"
                )
            }
            (
                UndefinedHint::SecretUnreadable {
                    environment,
                    reason,
                },
                HintShell::Cli,
            ) => format!(
                "{name} is a secret in environment {environment}; its stored value could not be read ({reason}); pass --env-var {} or set it in the app's environment editor",
                shell_word(&format!("{name}=VALUE"))
            ),
            (
                UndefinedHint::SecretUnreadable {
                    environment,
                    reason,
                },
                HintShell::Mcp,
            ) => format!(
                "{name} is a secret in environment {environment}; its stored value could not be read ({reason}); set it in the app's environment editor"
            ),
            (UndefinedHint::DefinedElsewhere { environments }, HintShell::Cli) => {
                match environments.as_slice() {
                    [one] => format!(
                        "{name} is defined in environment {one}; pass --env {}",
                        shell_word(one)
                    ),
                    many => format!(
                        "{name} is defined in environments {}; pass --env with one of them",
                        many.join(", ")
                    ),
                }
            }
            (UndefinedHint::CapturedElsewhere { requests }, shell) => {
                let (which, run) = match requests.as_slice() {
                    [one] => (format!("request {one}"), "run that request first"),
                    many => (
                        format!("requests {}", many.join(", ")),
                        "run one of them first",
                    ),
                };
                match shell {
                    HintShell::Cli => format!(
                        "{name} is captured from the response of {which}; {run}, or pass --env-var {}",
                        shell_word(&format!("{name}=VALUE"))
                    ),
                    _ => format!("{name} is captured from the response of {which}; {run}"),
                }
            }
            // Worded alike for every shell: the remedy is in the request, not in a flag.
            (UndefinedHint::HiddenCharacter { code_point, more }, _) => {
                let rest = match more {
                    0 => String::new(),
                    more => format!(" and {more} more"),
                };
                format!(
                    "{} holds hidden character U+{:04X}{rest}; retype the placeholder",
                    display_safe(name),
                    u32::from(*code_point)
                )
            }
            // Worded alike for every shell: the remedy is in the defining file, not in a flag.
            (
                UndefinedHint::LookAlikeDefined {
                    scope,
                    environment,
                    code_point,
                    more,
                },
                _,
            ) => {
                let place = match (scope, environment) {
                    (VarScope::Environment, Some(environment)) => {
                        format!("environment {} defines", display_safe(environment))
                    }
                    (VarScope::GlobalEnvironment, _) => "the global environment defines".to_owned(),
                    (VarScope::Collection, _) => "the collection's variables define".to_owned(),
                    (VarScope::Folder, _) => "a folder's variables define".to_owned(),
                    (VarScope::Request, _) => "the request's variables define".to_owned(),
                    (VarScope::IterationData, _) => "the data file defines".to_owned(),
                    (VarScope::Runtime, _) => "the runtime variables define".to_owned(),
                    (VarScope::ProcessEnv, _) => "the collection's .env file defines".to_owned(),
                    _ => "another variable defines".to_owned(),
                };
                let rest = match more {
                    0 => String::new(),
                    more => format!(" and {more} more"),
                };
                format!(
                    "{place} a name that looks like {} but holds hidden character U+{:04X}{rest}; retype that name",
                    display_safe(name),
                    u32::from(*code_point)
                )
            }
            (UndefinedHint::Undeclared, HintShell::Cli) => format!(
                "no environment or collection variable defines {name}; add it to the collection's variables or pass --env-var {}",
                shell_word(&format!("{name}=VALUE"))
            ),
            (UndefinedHint::Undeclared, HintShell::Mcp) => format!(
                "no environment or collection variable defines {name}; add it to the collection's variables"
            ),
            (UndefinedHint::DefinedElsewhere { environments }, HintShell::Mcp) => {
                match environments.as_slice() {
                    [one] => {
                        format!("{name} is defined in environment {one}; select that environment")
                    }
                    many => format!(
                        "{name} is defined in environments {}; select one of them",
                        many.join(", ")
                    ),
                }
            }
        }
    }
}

impl ResolveError {
    /// Why an undefined variable has no value, when a caller filled it in.
    pub fn hint(&self) -> Option<&UndefinedHint> {
        match self {
            ResolveError::UndefinedVariable { hint, .. } => hint.as_ref(),
            _ => None,
        }
    }

    /// The hint rendered by [`UndefinedHint::cli_text`] for this error's variable.
    pub fn cli_hint(&self) -> Option<String> {
        match self {
            ResolveError::UndefinedVariable {
                name,
                hint: Some(hint),
            } => Some(hint.cli_text(name)),
            _ => None,
        }
    }

    /// The hint rendered by [`UndefinedHint::mcp_text`] for this error's variable.
    pub fn mcp_hint(&self) -> Option<String> {
        match self {
            ResolveError::UndefinedVariable {
                name,
                hint: Some(hint),
            } => Some(hint.mcp_text(name)),
            _ => None,
        }
    }

    /// The error as a script may read it. A hidden-character finding stays on the host, so
    /// every kind that names one comes without it.
    pub(crate) fn script_text(&self) -> String {
        let plain = |named: &str| without_json_hidden_suffix(named).to_owned();
        let unnamed = match self {
            ResolveError::InvalidUrl { url } => return invalid_url_text(url),
            ResolveError::GrpcMessageJson { index, title, .. } => ResolveError::GrpcMessageJson {
                index: *index,
                title: title.clone(),
                hidden: None,
            },
            ResolveError::McpArgsJson { index, title, .. } => ResolveError::McpArgsJson {
                index: *index,
                title: title.clone(),
                hidden: None,
            },
            ResolveError::GraphqlVariables { message } => ResolveError::GraphqlVariables {
                message: plain(message),
            },
            ResolveError::InvalidConnectAuth { reason } => ResolveError::InvalidConnectAuth {
                reason: plain(reason),
            },
            ResolveError::InvalidEmit { event, reason } => ResolveError::InvalidEmit {
                event: event.clone(),
                reason: plain(reason),
            },
            other => return other.to_string(),
        };
        unnamed.to_string()
    }

    /// The error as a session event says it. Every shell reads the same event, so it carries
    /// the hint only when they all word it alike.
    pub(crate) fn event_text(&self) -> String {
        match (self.cli_hint(), self.mcp_hint()) {
            (Some(cli), Some(mcp)) if cli == mcp => format!("{self}; {cli}"),
            _ => self.to_string(),
        }
    }

    /// Fills the hint from the variable's name when this is an undefined
    /// variable without one; any other error, or an existing hint, is kept.
    #[must_use]
    pub fn with_hint(self, f: impl FnOnce(&str) -> Option<UndefinedHint>) -> Self {
        match self {
            ResolveError::UndefinedVariable { name, hint: None } => {
                let hint = f(&name);
                ResolveError::UndefinedVariable { name, hint }
            }
            other => other,
        }
    }
}

/// Why a variable context could not be built.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ContextError {
    /// No loadable environment file has the selected name.
    #[error(
        "{}",
        not_found_text("environment", "this collection has no environments", name, available)
    )]
    EnvironmentNotFound {
        /// The environment name that was asked for.
        name: String,
        /// The environments the collection does have, by name.
        available: Vec<String>,
    },
    /// The selected environment's file exists but failed to load.
    #[error("environment `{name}` failed to load: {message}")]
    EnvironmentFailedToLoad {
        /// The environment name that was asked for.
        name: String,
        /// The load error reported for its file.
        message: String,
    },
    /// The collection's `.env` exists but cannot be read, or is not UTF-8.
    #[error("{}: {message}", path.display())]
    DotEnv {
        /// The `.env` file.
        path: PathBuf,
        /// Why it could not be read.
        message: String,
    },
    /// The secret store failed to read a secret, under [`ContextOptions::strict_secrets`](crate::ContextOptions::strict_secrets).
    #[error("secret `{name}` of environment `{environment}` could not be read: {message}")]
    SecretUnavailable {
        /// The environment that declares the secret.
        environment: String,
        /// The secret variable's name.
        name: String,
        /// The store's error.
        message: String,
    },
    /// No loadable global environment file has the selected name.
    #[error(
        "{}",
        not_found_text("global environment", "no global environments", name, available)
    )]
    GlobalEnvironmentNotFound {
        /// The global environment name that was asked for.
        name: String,
        /// The global environments that do exist, by name.
        available: Vec<String>,
    },
    /// The selected global environment's file exists but failed to load.
    #[error("global environment `{name}` failed to load: {message}")]
    GlobalEnvironmentFailedToLoad {
        /// The global environment name that was asked for.
        name: String,
        /// The load error reported for its file.
        message: String,
    },
    /// The secret store failed to read a global secret, under
    /// [`ContextOptions::strict_secrets`](crate::ContextOptions::strict_secrets).
    #[error("secret `{name}` of global environment `{environment}` could not be read: {message}")]
    GlobalSecretUnavailable {
        /// The global environment that declares the secret.
        environment: String,
        /// The secret variable's name.
        name: String,
        /// The store's error.
        message: String,
    },
}

/// Why an edit was refused; the file is left unchanged.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum EditError {
    /// A value the format cannot hold in some other field. Header names use `InvalidHeaderName`.
    #[error("`{field}` cannot be written")]
    Invalid {
        /// The field that cannot be written.
        field: String,
    },
    /// The name of header `row` has a line break, which no header can carry.
    #[error("`headers[{row}].name` cannot be written")]
    InvalidHeaderName {
        /// The zero-based index of the refused header in the list that was set.
        row: usize,
    },
    /// The field does not exist on requests of this kind.
    #[error("`{field}` cannot be set on {} requests", kind.label())]
    WrongKind {
        /// The field asked for.
        field: String,
        /// The request's kind.
        kind: RequestKind,
    },
    /// The path is absolute or climbs above the collection root.
    #[error("`{field}` must be a relative path inside the collection")]
    OutsideCollection {
        /// The field asked for.
        field: String,
    },
    /// No WebSocket message sits at this index.
    #[error("there is no message at index {index}")]
    NoMessage {
        /// The zero-based index asked for.
        index: usize,
    },
}

/// Why a new collection could not be created; nothing is left on disk.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CreateError {
    /// The target already exists and is not a directory.
    #[error("{} already exists", path.display())]
    Exists {
        /// The path asked for.
        path: PathBuf,
    },
    /// The target directory exists and has entries, hidden ones such as `.git` included.
    #[error("{} is not empty", path.display())]
    NotEmpty {
        /// The directory asked for.
        path: PathBuf,
    },
    /// The name cannot be a directory name, even after sanitising.
    #[error("`{name}` is not a valid collection name")]
    InvalidName {
        /// The name asked for.
        name: String,
    },
    /// A file system call failed.
    #[error("{}: {source}", path.display())]
    Io {
        /// The path that failed.
        path: PathBuf,
        /// The underlying error.
        source: std::io::Error,
    },
}

/// Why an environment operation was refused or failed before any secret was moved.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum EnvError {
    /// No loaded environment has this name.
    #[error("{}", env_text(*global, name, available))]
    NotFound {
        /// The name asked for.
        name: String,
        /// The environments that do exist, by name.
        available: Vec<String>,
        /// Whether the name was looked up among the global environments.
        global: bool,
    },
    /// The target name is taken by another environment file.
    #[error("environment `{name}` already exists")]
    Exists {
        /// The name asked for.
        name: String,
    },
    /// The name cannot be a file name, even after sanitising for a create.
    #[error("`{name}` is not a valid environment name")]
    InvalidName {
        /// The name asked for.
        name: String,
    },
    /// The environment has no variable of this name.
    #[error("environment `{environment}` has no variable `{variable}`")]
    VariableNotFound {
        /// The environment.
        environment: String,
        /// The variable asked for.
        variable: String,
    },
    /// The variable is secret, and the edit would write its value to the file or drop its
    /// stored value.
    #[error("variable `{variable}` of environment `{environment}` is secret")]
    SecretVariable {
        /// The environment.
        environment: String,
        /// The variable.
        variable: String,
    },
    /// The store refused a read or write that must succeed before the file changes; nothing
    /// was changed on disk.
    #[error("secret `{variable}` of environment `{environment}`: {error}")]
    SecretStore {
        /// The environment.
        environment: String,
        /// The variable.
        variable: String,
        /// What the store reported.
        error: SecretError,
    },
    /// Other environments extend this one, so deleting it would leave them extending nothing.
    #[error("{}", extended_text(*global, name, by))]
    ExtendedBy {
        /// The environment asked for.
        name: String,
        /// The environments whose `extends` names it, by name.
        by: Vec<String>,
        /// Whether these are global environments.
        global: bool,
    },
    /// The environment was asked to extend itself.
    #[error("environment `{name}` cannot extend itself")]
    ExtendsItself {
        /// The environment.
        name: String,
    },
    /// The proposed parent has no environment file.
    #[error("{}", crate::environment::missing_text(name, parent))]
    ExtendsMissing {
        /// The environment.
        name: String,
        /// The parent asked for.
        parent: String,
    },
    /// The proposed parent's own chain leads back to the environment.
    #[error("{}", crate::environment::cycle_text(path))]
    ExtendsCycle {
        /// The chain from the environment back to itself.
        path: Vec<String>,
    },
    /// The environment's file could not be read, so what it declares is unknown.
    #[error("cannot read environment `{environment}`: {message}")]
    Unreadable {
        /// The environment.
        environment: String,
        /// Why the file gave no answer.
        message: String,
    },
    /// The secret store could not list the environment's entries.
    #[error("cannot list the stored secrets of environment `{environment}`: {error}")]
    SecretList {
        /// The environment.
        environment: String,
        /// What the store reported.
        error: SecretError,
    },
    /// The secret store could not list what is stored under a collection or global directory.
    #[error("cannot list the stored secrets under {}: {error}", root.display())]
    SecretListRoot {
        /// The path the entries are stored under.
        root: PathBuf,
        /// What the store reported.
        error: SecretError,
    },
    /// A removal named something that is not an orphan now.
    #[error("not orphaned secrets of environment `{environment}`: {}", variables.join(", "))]
    NotOrphaned {
        /// The environment.
        environment: String,
        /// The names that are not orphans, in the order asked for.
        variables: Vec<String>,
    },
    /// A removal named a stored value that a secret not saved yet has too.
    #[error(
        "an unsaved secret uses the value stored for {} in environment `{environment}`; save or \
         discard that change first",
        variables.iter().map(|v| format!("`{v}`")).collect::<Vec<_>>().join(", ")
    )]
    UsedByUnsaved {
        /// The environment the value is stored under.
        environment: String,
        /// The names whose value is in use, in the order asked for.
        variables: Vec<String>,
    },
    /// A call for secrets with no file named an environment that has one.
    #[error("environment `{environment}` has a file, so its stored secrets may be in use")]
    HasFile {
        /// The environment.
        environment: String,
    },
    /// Which environments have a file could not be told, because a path on the way to them
    /// leads nowhere; nothing can be called fileless then.
    #[error("cannot tell which environments have a file: `{}` cannot be reached", path.display())]
    FilesUnknown {
        /// The dangling link or the gone root.
        path: PathBuf,
    },
    /// An old collection root was given as a relative path, which names nothing once it is gone.
    #[error("the old collection root `{}` is not an absolute path", path.display())]
    OldRootRelative {
        /// The path, without trailing slashes or `.`.
        path: PathBuf,
    },
    /// Something exists at an old collection root, so it has not gone.
    #[error("`{}` exists, so it is not a root that has gone", path.display())]
    OldRootExists {
        /// The path, without trailing slashes or `.`.
        path: PathBuf,
    },
    /// Whether anything exists at an old collection root could not be told.
    #[error("cannot tell whether `{}` still exists: {message}", path.display())]
    OldRootUnknown {
        /// The path, without trailing slashes or `.`.
        path: PathBuf,
        /// What the file system reported.
        message: String,
    },
    /// Git could not say what a pull changed, so whether a secret was left behind is unknown.
    #[error("cannot read the pulled changes: {message}")]
    RenameScan {
        /// What git reported.
        message: String,
    },
    /// A stored secret was not moved to its renamed key because a precondition failed;
    /// nothing in the store changed.
    #[error("cannot move secret `{from}` to `{to}`: {reason}")]
    RenameRefused {
        /// The name the value is stored under.
        from: SecretName,
        /// The name it was to move to.
        to: SecretName,
        /// Which precondition failed.
        reason: RenameRefusal,
    },
    /// The store failed part way through a move; the value is still under the old name.
    #[error("secret `{from}` was not moved to `{to}`: {error}")]
    RenameNotMoved {
        /// The name the value is stored under.
        from: SecretName,
        /// The name it was to move to.
        to: SecretName,
        /// What the store reported, boxed to keep every `EnvError` small.
        error: Box<SecretError>,
    },
    /// The file, or the folder it is in, is no longer what was loaded, or the file has its name in
    /// another case now, so nothing was done to it.
    #[error("environment `{name}` changed on disk, so nothing was {action}")]
    ChangedOnDisk {
        /// The environment that was left alone.
        name: String,
        /// What did not happen to it.
        action: DiskAction,
    },
    /// Writing, renaming or removing a file failed.
    #[error(transparent)]
    Save(#[from] SaveError),
}

/// What an operation was to do to something on disk. Displays as the lower-case word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DiskAction {
    /// Removed, or put in a trash.
    Deleted,
    /// Given another name in its folder.
    Renamed,
    /// Put in another folder.
    Moved,
    /// Brought back from a trash.
    Restored,
    /// Written to its file or, as a secret's value, to the store.
    Saved,
}

impl std::fmt::Display for DiskAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            DiskAction::Deleted => "deleted",
            DiskAction::Renamed => "renamed",
            DiskAction::Moved => "moved",
            DiskAction::Restored => "restored",
            DiskAction::Saved => "saved",
        })
    }
}

/// What a refused item name is kept for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum KeptName {
    /// A settings file has this name, so no request is called so.
    Settings,
    /// A folder in the root has `environments` in its name.
    Environments,
}

/// Why `name` is refused, and a way out where the name is `kept` for something.
fn invalid_name(name: &str, kept: Option<KeptName>) -> String {
    match kept {
        None => format!("`{name}` is not a valid name"),
        Some(KeptName::Settings) => format!(
            "a request cannot be called `{name}`, because that file name is kept for settings. \
             Choose another name, such as `{name} 1`"
        ),
        Some(KeptName::Environments) => "a folder here cannot have `environments` in its name, \
             because that is kept for the collection's environments. Choose another name, or \
             create it inside another folder"
            .to_owned(),
    }
}

/// Why a tree operation was refused or failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TreeError {
    /// No such item, or one the operation does not apply to.
    #[error("no such item: `{item}`")]
    NotFound {
        /// The path asked for.
        item: ItemPath,
    },
    /// The name cannot be a file or directory name.
    #[error("{}", invalid_name(name, *kept))]
    InvalidName {
        /// The name asked for.
        name: String,
        /// What the name is kept for, when that is why.
        kept: Option<KeptName>,
    },
    /// The request already has an example by that name.
    #[error("{item} already has an example named `{name}`")]
    ExampleNameTaken {
        /// The request.
        item: ItemPath,
        /// The name asked for, trimmed.
        name: String,
    },
    /// The root, or a move into itself or a non-folder.
    #[error("cannot move, rename or delete `{item}` that way")]
    InvalidMove {
        /// The item the operation was refused for.
        item: ItemPath,
    },
    /// The item, the sibling it was to go beside, or a row between the item and its place takes
    /// no number, so nothing was moved.
    #[error(
        "`{item}` cannot be put in order or moved past: its file is broken, missing or of an \
         unknown type, so nothing was moved"
    )]
    Unorderable {
        /// The item that has no place in the order.
        item: ItemPath,
    },
    /// A folder pasted into itself or one of its own subfolders.
    #[error("A folder cannot be pasted into itself or one of its subfolders")]
    IntoItself {
        /// The folder that was copied.
        item: ItemPath,
    },
    /// A file changed on disk since it was loaded.
    #[error("{} changed on disk since it was loaded", path.display())]
    Conflict {
        /// The file that changed.
        path: PathBuf,
    },
    /// The item, or a folder above it, is no longer what it was, so nothing was done to it.
    #[error("it changed on disk, so nothing was {action}")]
    ChangedOnDisk {
        /// The item that was left alone.
        item: ItemPath,
        /// What did not happen to it.
        action: DiskAction,
    },
    /// The folder an item was to go to, or one above that, is no longer a real folder.
    #[error("the folder it was to go to changed on disk, so nothing was moved")]
    TargetChangedOnDisk {
        /// The folder the item was to go to.
        folder: ItemPath,
    },
    /// Windows reads the item's path as another one, so nothing was done to it.
    #[error(
        "a name in its path ends in a dot or a space, which Windows reads as another name, \
         so nothing was {action}"
    )]
    UnsafeName {
        /// The item that was left alone.
        item: ItemPath,
        /// What did not happen to it.
        action: DiskAction,
    },
    /// A file system call failed.
    #[error("{}: {source}", path.display())]
    Io {
        /// The path that failed.
        path: PathBuf,
        /// The underlying error.
        source: std::io::Error,
    },
    /// A folder's delete stopped after some of its files were gone.
    #[error("only part of it was deleted: {source}")]
    PartlyDeleted {
        /// The folder.
        path: PathBuf,
        /// Why the delete stopped.
        source: std::io::Error,
    },
    /// The original of a cut holds something its copy lacks, so nothing was deleted.
    #[error("{} not copied", in_it(left, "was", "were"))]
    NotCopied {
        /// The original.
        item: ItemPath,
        /// What was not copied, sorted, each by its path from the item.
        left: Vec<String>,
    },
    /// The original of a cut is a link, or holds one where something was copied, so nothing was
    /// deleted.
    #[error("{}", linked_text(links))]
    Linked {
        /// The original.
        item: ItemPath,
        /// The links in it, sorted, each by its path from the item; empty when it is one itself.
        links: Vec<String>,
    },
    /// The original of a cut says more than its copy, since loading, the writer or the paste
    /// itself does not keep all of it, so nothing was deleted.
    #[error("{} settings that were not copied", partly_copied_text(files))]
    PartlyCopied {
        /// The original.
        item: ItemPath,
        /// The files that have such settings, sorted, each by its path from the item; empty when
        /// the item is one itself.
        files: Vec<String>,
    },
    /// The original of a cut has comments that the writer left out of the copy, so nothing was
    /// deleted.
    #[error("{} comments that were not copied", partly_copied_text(files))]
    CommentsNotCopied {
        /// The original.
        item: ItemPath,
        /// The files that have such comments, sorted, each by its path from the item; empty when
        /// the item is one itself.
        files: Vec<String>,
    },
    /// The original of a cut is no longer what was copied, so nothing was deleted.
    #[error("it changed after it was copied")]
    CopyChanged {
        /// The original.
        item: ItemPath,
    },
    /// The original of a cut has edits or drafts that were not saved, so nothing was deleted.
    #[error("it has unsaved edits")]
    UnsavedEdits {
        /// The original.
        item: ItemPath,
    },
    /// A move succeeded, but a sibling's sequence number could not be rewritten afterwards.
    #[error("moved, but could not renumber the siblings: {source}")]
    Renumber {
        /// Where the item is now.
        moved: ItemPath,
        /// Why the renumbering stopped.
        source: Box<TreeError>,
    },
    /// A rename gave the file or folder its new name, but the name inside could not be written,
    /// and the old file name could not be put back.
    #[error(
        "the {} is now `{moved}`, but the name inside it is still the old one: {source}",
        if *folder { "folder" } else { "file" }
    )]
    NameNotWritten {
        /// Where the item is now.
        moved: ItemPath,
        /// Whether it is a folder.
        folder: bool,
        /// Why the name was not written.
        source: Box<TreeError>,
    },
    /// A move within one folder stopped while its numbers were written, so some may be new.
    #[error("the new order could not be saved in full: {source}")]
    OrderNotSaved {
        /// Why the writing stopped.
        source: Box<TreeError>,
    },
    /// The trash refused the item, which is still where it was.
    #[error("could not move it to the trash: {message}")]
    Trash {
        /// Why, for display.
        message: String,
    },
    /// The trash can never hold the item, which is still where it was.
    #[error(
        "could not move it to the trash: {why}, so nothing was deleted; \
         to delete it for good, use your file manager"
    )]
    TrashCannotHold {
        /// Why, for display.
        why: String,
    },
    /// The item to restore is no longer in the bin, so nothing was restored.
    #[error("it is no longer in the trash")]
    NotInTrash,
    /// The item is in the system trash, but this platform cannot give it back.
    #[error(
        "it is in the system trash, but cannot be restored from here; \
         put it back from the file manager"
    )]
    RestoreUnsupported,
    /// Restoring would overwrite a file that is there now, so nothing was restored.
    #[error("{} already exists, so the restored copy was left in the trash", path.display())]
    RestoreClash {
        /// The path both the file and the trashed item want.
        path: PathBuf,
    },
    /// Putting an item back would overwrite what is at its old path now, so nothing moved.
    #[error("{} already exists", path.display())]
    Taken {
        /// The path the item would go back to.
        path: PathBuf,
    },
    /// A delete succeeded, but a sibling's sequence number could not be rewritten afterwards.
    #[error("deleted, but could not renumber the siblings: {source}")]
    DeletedRenumber {
        /// Why the renumbering stopped.
        source: Box<TreeError>,
    },
    /// A folder on the way to the file is a file now, so nothing was written.
    #[error(
        "`{}` is a file now, so `{}` cannot be saved. Move or rename that file, then save again.",
        folder.display(),
        path.display()
    )]
    FolderIsFile {
        /// The file that was to be saved.
        path: PathBuf,
        /// What stands where its folder was.
        folder: PathBuf,
    },
    /// A request's draft holds an edit refused for its kind, so its file was not written.
    #[error("{}: `{field}` cannot be set on {} requests", path.display(), kind.label())]
    Refused {
        /// The request file.
        path: PathBuf,
        /// The first field that was refused.
        field: &'static str,
        /// The request's kind.
        kind: RequestKind,
    },
}

impl TreeError {
    /// The same error after a rename on disk: a file it names under `from` is under `to` now.
    pub(crate) fn rebased(mut self, from: &Path, to: &Path) -> TreeError {
        if let TreeError::Conflict { path }
        | TreeError::Io { path, .. }
        | TreeError::Refused { path, .. } = &mut self
        {
            *path = rebase(path, from, to);
        }
        self
    }
}

impl From<SaveError> for TreeError {
    fn from(error: SaveError) -> TreeError {
        match error {
            SaveError::Conflict { path } => TreeError::Conflict { path },
            SaveError::Io { path, source } => TreeError::Io { path, source },
            SaveError::FolderIsFile { path, folder } => TreeError::FolderIsFile { path, folder },
            SaveError::Refused { path, field, kind } => TreeError::Refused { path, field, kind },
        }
    }
}

/// `"a", "b" and "c" in it were`: the first three of `names` and how many more there are.
fn in_it(names: &[String], one: &str, many: &str) -> String {
    let mut shown: Vec<String> = names.iter().take(3).map(|n| format!("\"{n}\"")).collect();
    if names.len() > shown.len() {
        shown.push(format!("{} more", names.len() - shown.len()));
    }
    let last = shown.pop().unwrap_or_default();
    let verb = if names.len() == 1 { one } else { many };
    if shown.is_empty() {
        format!("{last} in it {verb}")
    } else {
        format!("{} and {last} in it {verb}", shown.join(", "))
    }
}

/// The refusal to delete an original over the links in it, or because it is one.
fn linked_text(links: &[String]) -> String {
    if links.is_empty() {
        "it is a link".to_owned()
    } else {
        in_it(links, "is a link", "are links")
    }
}

/// Which files of an original have something its copy lacks, up to the verb.
fn partly_copied_text(files: &[String]) -> String {
    if files.is_empty() {
        "it has".to_owned()
    } else {
        in_it(files, "has", "have")
    }
}

/// The refusal to delete an environment others extend, naming each of them.
fn extended_text(global: bool, name: &str, by: &[String]) -> String {
    let kind = if global {
        "global environment"
    } else {
        "environment"
    };
    let by: Vec<String> = by.iter().map(|b| format!("`{b}`")).collect();
    format!(
        "{kind} `{name}` is extended by {}; change `extends` in each first",
        by.join(", ")
    )
}
