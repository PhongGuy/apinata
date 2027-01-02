//! Importing collections from other tools. A parser turns foreign input into a neutral tree of
//! the core edit types, with a note for everything that could not be carried over unchanged;
//! the tree is then written through the same API every shell uses.

mod budget;
pub(crate) mod curl;
mod environment;
mod fetch;
mod format;
pub(crate) mod har;
mod hoppscotch;
mod insomnia;
pub(crate) mod load;
mod note_place;
pub(crate) mod openapi;
mod place;
mod postman;
mod postman_export;
mod protect;
mod read;
pub(crate) use postman::pm_chain_at;
pub(crate) use update::spec_location;
mod request;
mod source;
mod thunder;
mod unstored;
mod update;
mod write;
pub(crate) mod yaml_prepass;

pub use curl::{CurlError, CurlSyntax, ParsedCurl, parse_curl};
pub use environment::{add_environment, add_global_environment};
pub use fetch::{FetchError, SourceFetch, default_import_name, fetch_source};
pub use format::{
    CollectionFormat, CollectionOptions, EnvironmentFormat, FormatError, GroupBy, ImportBundle,
    ParsedRequest, RequestFormat, parse_collection, parse_collections, parse_environment,
    parse_environments, parse_request,
};
pub use place::{PlaceError, Placed, ensure_folder, place_bundles, place_in_folder, place_items};
pub use postman::{parse_postman, parse_postman_environment};
pub use postman_export::{
    ExportError, PostmanExport, looks_like_postman_export, parse_postman_export,
};
pub use protect::{auth_secret_fields, replace_auth_secret, secret_name_base};
pub use read::read_reason;
pub use request::{
    add_request, claim_secret_names, claim_secret_names_besides, secret_environment,
    store_request_secrets,
};
pub use source::{ImportSource, SourceError, classify_source};
pub use update::{
    ChangedField, FieldHashes, PrunedRequest, RecordedSpec, RequestChange, SpecBaseline,
    SpecLocation, TakeSpec, UpdateOptions, UpdateSummary, apply_update, can_update,
    file_field_hashes, operation_key, plan_update, recorded_spec, spec_field_hashes,
};
pub use write::{record_spec_baseline, write_collection};

use crate::edit::{AuthSpec, BodySpec, KeyValue, Param, RequestSettings, Variable};
use crate::env_file::EnvVariable;
use crate::error::{CreateError, EditError, EnvError, SaveError, TreeError};
use crate::item_path::ItemPath;
use crate::request::RequestKind;
use crate::script::ScriptPhase;
use std::path::PathBuf;

/// What happened to a piece of input that was not carried over as is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum NoteKind {
    /// The input has no counterpart and was left out.
    Dropped,
    /// The input was carried over in a different form.
    Converted,
    /// An item was written under a different name than its source.
    Renamed,
    /// The input was carried over but needs a value from the user, such as a secret.
    NeedsInput,
    /// Nothing was done, and the detail says why, such as an update with no baseline.
    Skipped,
}

/// One entry of an import report.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ImportNote {
    /// Where in the input the note comes from: item names joined by ` / ` and then the member
    /// path, such as `Users / Get user / request.auth`, `collection / variable[0].key`, or
    /// `values[3]` in an environment.
    pub source: String,
    /// What happened.
    pub kind: NoteKind,
    /// A human-readable explanation.
    pub detail: String,
    /// The written file the note concerns, `/`-separated and relative to the collection root;
    /// `None` until the writer places it.
    pub file: Option<String>,
    /// The variables this note already asks a value for, so no later note repeats them.
    pub(crate) asks_for: Vec<String>,
    /// The secrets this note says a failing store left without a value; folded into one note.
    pub(crate) unstored: Option<unstored::Unstored>,
    /// The secrets this note says were stored, so a later store failure can take them back.
    pub(crate) claims_stored: Vec<String>,
}

impl ImportNote {
    /// A note not yet tied to a written file.
    pub(crate) fn new(
        source: impl Into<String>,
        kind: NoteKind,
        detail: impl Into<String>,
    ) -> ImportNote {
        ImportNote {
            source: source.into(),
            kind,
            detail: detail.into(),
            file: None,
            asks_for: Vec::new(),
            unstored: None,
            claims_stored: Vec::new(),
        }
    }
}

/// What an import wrote and what it could not carry over.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct ImportReport {
    /// Every note: the collection's, then each written item's depth first, then those for input
    /// that produced no file, then per environment its notes and its secrets needing a value.
    pub notes: Vec<ImportNote>,
    /// The requests and folders written.
    pub items: Vec<ItemPath>,
    /// How many of `items` are requests, at any depth; the rest are folders.
    pub requests: usize,
    /// The environments written, by name.
    pub environments: Vec<String>,
    /// Secret variables left without a value, as `(environment, variable)`.
    pub secrets_to_enter: Vec<(String, String)>,
}

impl ImportReport {
    /// Append `other`'s notes, items and their request count, environments and secrets to enter to this report, keeping
    /// one note for every secret a failing store left without a value.
    pub fn merge(&mut self, other: ImportReport) {
        self.notes.extend(other.notes);
        unstored::fold(&mut self.notes);
        self.items.extend(other.items);
        self.requests += other.requests;
        self.environments.extend(other.environments);
        self.secrets_to_enter.extend(other.secrets_to_enter);
    }
}

/// Scripts carried by a request, folder or collection root; blank code means none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ImportedScripts {
    /// Code run before the request is sent.
    pub pre_request: String,
    /// Code run after the response arrives.
    pub post_response: String,
}

impl ImportedScripts {
    /// Write the non-blank scripts through `set`; a blank one leaves the file's own.
    pub(crate) fn write_with(&self, mut set: impl FnMut(ScriptPhase, &str)) {
        for (phase, code) in [
            (ScriptPhase::PreRequest, &self.pre_request),
            (ScriptPhase::PostResponse, &self.post_response),
        ] {
            if !code.trim().is_empty() {
                set(phase, code);
            }
        }
    }
}

/// A request ready to be written into a request file.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ImportedRequest {
    /// The kind of request file it is written as.
    pub kind: RequestKind,
    /// The HTTP method.
    pub method: String,
    /// The URL, written verbatim.
    pub url: String,
    /// Query and path params, written verbatim and in order.
    pub params: Vec<Param>,
    /// The headers.
    pub headers: Vec<KeyValue>,
    /// The body.
    pub body: BodySpec,
    /// The authentication.
    pub auth: AuthSpec,
    /// The documentation; empty means none.
    pub docs: String,
    /// The settings, or `None` to leave the file's own.
    pub settings: Option<RequestSettings>,
    /// Default headers the request omits; empty leaves the file's own.
    pub omitted_headers: Vec<String>,
    /// Request variables; empty leaves the file's own.
    pub vars: Vec<Variable>,
    /// Variables set from the response after it arrives; empty leaves the file's own.
    pub post_response_vars: Vec<crate::PostResponseVar>,
    /// Declarative assertions on the response; empty leaves the file's own.
    pub assertions: Vec<crate::Assertion>,
    /// Tags, in order; empty leaves the file's own.
    pub tags: Vec<String>,
    /// Scripts; blank ones leave the file's own.
    pub scripts: ImportedScripts,
    /// Secret values the request refers to by variable name. They are never written to the
    /// request file; [`store_request_secrets`] keeps them in an environment and the secret store.
    pub secrets: Vec<ImportedSecret>,
    /// Saved example responses; each one's request half is taken from the request as written.
    /// Empty leaves the file's own on [`ImportedRequest::apply_to`], but an update that
    /// refreshes the examples field removes the file's `examples`.
    pub examples: Vec<crate::Example>,
}

/// A secret value an imported request refers to as `{{name}}`. Its `Debug` hides the value.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ImportedSecret {
    /// The variable the request refers to.
    pub name: String,
    /// The secret value.
    pub value: String,
    /// The `source` of the note that asks the user to supply the value.
    pub source: String,
}

impl ImportedSecret {
    /// The secret `value` a request refers to as `{{name}}`, noted under `source`.
    pub fn new(
        name: impl Into<String>,
        value: impl Into<String>,
        source: impl Into<String>,
    ) -> ImportedSecret {
        ImportedSecret {
            name: name.into(),
            value: value.into(),
            source: source.into(),
        }
    }
}

impl std::fmt::Debug for ImportedSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportedSecret")
            .field("name", &self.name)
            .field("value", &format_args!("<{} bytes>", self.value.len()))
            .field("source", &self.source)
            .finish()
    }
}

/// A request and where it goes among its siblings.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ImportedRequestItem {
    /// The request's name.
    pub name: String,
    /// Its sequence number among its siblings.
    pub seq: u64,
    /// The request itself.
    pub request: ImportedRequest,
    /// Notes about this request.
    pub notes: Vec<ImportNote>,
    /// The OpenAPI operationId it was made from; `None` for other formats or when the
    /// operation has none.
    pub operation_id: Option<String>,
}

/// A folder with its own settings and children.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ImportedFolder {
    /// The folder's name.
    pub name: String,
    /// Its sequence number among its siblings.
    pub seq: u64,
    /// The documentation; empty means none.
    pub docs: String,
    /// The folder's authentication.
    pub auth: AuthSpec,
    /// Headers sent with every request in the folder.
    pub headers: Vec<KeyValue>,
    /// Folder variables.
    pub vars: Vec<Variable>,
    /// Scripts run for every request in the folder.
    pub scripts: ImportedScripts,
    /// The children, in order.
    pub items: Vec<ImportedItem>,
    /// Notes about the folder itself.
    pub notes: Vec<ImportNote>,
}

/// One node of an imported tree.
// A tree is built once per import and walked by reference, so a boxed request saves nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum ImportedItem {
    /// A folder.
    Folder(ImportedFolder),
    /// A request.
    Request(ImportedRequestItem),
}

/// A whole collection ready to be written.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ImportedCollection {
    /// The collection's name.
    pub name: String,
    /// The documentation; empty means none.
    pub docs: String,
    /// The collection's authentication.
    pub auth: AuthSpec,
    /// Headers sent with every request in the collection.
    pub headers: Vec<KeyValue>,
    /// Collection variables.
    pub vars: Vec<Variable>,
    /// Scripts run for every request in the collection.
    pub scripts: ImportedScripts,
    /// The top-level items, in order.
    pub items: Vec<ImportedItem>,
    /// Notes about the collection itself, which concern `opencollection.yml`.
    pub notes: Vec<ImportNote>,
    /// Notes about input that produced no file, such as a skipped item.
    pub unwritten: Vec<ImportNote>,
    /// Whether the collection came from an OpenAPI description, so a later update can find its requests.
    pub spec_source: bool,
    /// Where an OpenAPI input was read from and how it was grouped, recorded on write.
    pub(crate) spec_from: Option<RecordedSpec>,
}

/// An environment ready to be written.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ImportedEnvironment {
    /// The environment's name.
    pub name: String,
    /// Its variables, in order.
    pub variables: Vec<EnvVariable>,
    /// Notes about the environment.
    pub notes: Vec<ImportNote>,
    /// `sources[j]` is where `variables[j]` came from in the input, such as `values[3]`; a
    /// variable without an entry falls back to `variables[j]`.
    pub(crate) sources: Vec<String>,
}

/// Why a document in one of the loader-based formats could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DocumentError {
    /// The input is not valid JSON or YAML.
    #[error("{message} (line {line}, column {column})")]
    Parse {
        /// The byte offset of the error in the input as given, a byte order mark included.
        offset: usize,
        /// The 1-based line of the error.
        line: usize,
        /// The 1-based column of the error, in characters.
        column: usize,
        /// What is wrong, in plain words.
        message: String,
    },
    /// The input is a version or variant of the format that cannot be imported.
    #[error("unsupported {found}")]
    Unsupported {
        /// What was found, such as a version.
        found: String,
    },
    /// The input parses but is not a document of the expected shape.
    #[error("{message}")]
    Invalid {
        /// What is wrong.
        message: String,
    },
    /// The input exceeds a size limit.
    #[error("larger than {limit} {unit}")]
    TooLarge {
        /// The limit exceeded.
        limit: u64,
        /// What the limit counts: `bytes`, `values`, `events` or `imported entries`.
        unit: &'static str,
    },
}

/// Why a Postman file could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PostmanError {
    /// The input is not valid JSON.
    #[error("{message} (line {line}, column {column})")]
    Parse {
        /// The byte offset of the error.
        offset: usize,
        /// The 1-based line of the error.
        line: usize,
        /// The 1-based column of the error, in characters.
        column: usize,
        /// What is wrong, in plain words.
        message: String,
    },
    /// The input names a Postman schema other than v2.0 or v2.1, or none at all.
    #[error("{}", schema_words(schema))]
    UnsupportedSchema {
        /// The schema URL found.
        schema: String,
    },
    /// The input is JSON but not a Postman collection or environment.
    #[error("not a Postman file: {message}")]
    Invalid {
        /// What is wrong.
        message: String,
    },
}

// A file with no schema is most often a v1 export, which carries none.
fn schema_words(schema: &str) -> String {
    const ONLY: &str = "only v2.0 and v2.1 collections can be imported; export it again as v2.1";
    if schema.is_empty() {
        format!("the file has no schema, so it is likely an older Postman format; {ONLY}")
    } else {
        format!("unsupported Postman schema `{schema}`; {ONLY}")
    }
}

/// Why an import could not be written; nothing is left at the target.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ImportError {
    /// The target directory already exists.
    #[error("{} already exists", path.display())]
    Exists {
        /// The directory the collection would be written to.
        path: PathBuf,
    },
    /// The collection folder could not be made in its parent, which is missing, read-only
    /// or on a full disk.
    #[error("cannot create {}: {}", path.display(), crate::export::save_reason(*kind, path))]
    CannotCreate {
        /// The collection folder that was not created.
        path: PathBuf,
        /// What kind of failure stopped it.
        kind: std::io::ErrorKind,
    },
    /// A file system call failed.
    #[error("{}: {source}", path.display())]
    Io {
        /// The path that failed.
        path: PathBuf,
        /// The underlying error.
        source: std::io::Error,
    },
    /// The collection could not be created.
    #[error(transparent)]
    Create(#[from] CreateError),
    /// A folder or request could not be created.
    #[error(transparent)]
    Tree(#[from] TreeError),
    /// An environment could not be written.
    #[error(transparent)]
    Env(#[from] EnvError),
    /// A value cannot be written to a file.
    #[error(transparent)]
    Edit(#[from] EditError),
    /// A file could not be saved.
    #[error(transparent)]
    Save(#[from] SaveError),
    /// A folder path cannot be used as an import target.
    #[error("folder path {problem}")]
    Folder {
        /// What is wrong, phrased to follow the words `folder path`.
        problem: String,
    },
    /// An update would prune, and there is no trash to move the files to.
    #[error("pruning moves files to the trash and none is available, so nothing was changed")]
    TrashUnavailable,
    /// A request named to take the spec is not one the update matched to an operation.
    #[error(
        "{path} is not a request this update matches to a spec operation, so nothing was changed"
    )]
    NotMatched {
        /// The request path as given.
        path: crate::item_path::ItemPath,
    },
}
