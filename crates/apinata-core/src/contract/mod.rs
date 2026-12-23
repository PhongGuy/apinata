//! Checking HTTP responses against the collection's OpenAPI description.

mod checks;
#[cfg_attr(not(test), allow(dead_code))] // first called in Task 8
mod ecma;
#[cfg(test)]
mod ecma_oracle;
mod index;
mod matcher;
#[cfg(test)]
mod measure;
#[cfg_attr(not(test), allow(dead_code))] // first called in Task 8
mod pattern;
mod report;
mod setting;
mod validate;

pub use report::{
    ContractCheck, ContractCheckKind, ContractReport, ContractVerdict, MatchedBy, SchemaFailure,
};
pub use setting::ContractSetting;

use crate::collection::Collection;
use crate::context::VarContext;
use crate::file_access::{FileAccess, FileReadError, FileScope};
use crate::import::load::load;
use crate::import::openapi::version::Version;
use crate::import::{
    DocumentError, FetchError, SourceFetch, SpecBaseline, SpecLocation, fetch_source, read_reason,
    recorded_spec, spec_location,
};
use crate::interpolate::interpolate_lenient;
use crate::item_path::ItemPath;
use crate::request::RequestFile;
use crate::response::Response;
use index::OperationIndex;
use matcher::{Match, Sent, match_operation};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Whether the sent path keeps the written path's segments: a `{{variable}}` segment of the
/// written path that held a `/` spread over several sent segments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WrittenPathFit {
    /// Each variable segment held at most one sent segment.
    Exact,
    /// A variable segment held a `/`, so the sent path no longer lines up with the written one.
    VariableHeldSlash,
}

/// How `request`'s written path fits what `ctx` makes of it: each `{{variable}}` segment is
/// expanded leniently and only whether one held a `/` comes back, never a value. Read before
/// the send, since a post-response capture may rewrite the variable.
pub(crate) fn written_path_fit(request: &RequestFile, ctx: &VarContext) -> WrittenPathFit {
    let segments = matcher::path_variable_segments(request.url());
    if segments.is_empty() {
        return WrittenPathFit::Exact;
    }
    let (vars, _) = ctx.lookup_for(request);
    let tracker = ctx.tracker(BTreeSet::new());
    let generator = RefCell::new(ctx.generator());
    let expanded = |segment: &&str| interpolate_lenient(segment, &vars, &tracker, &generator);
    if segments
        .iter()
        .map(expanded)
        .any(|value| value.contains('/'))
    {
        WrittenPathFit::VariableHeldSlash
    } else {
        WrittenPathFit::Exact
    }
}

/// A parsed OpenAPI description, ready to check responses against. Cloning shares it.
#[derive(Clone)]
#[non_exhaustive]
pub struct Contract {
    inner: Arc<Inner>,
}

/// What a contract holds: the description, its version, its operations and the collection's
/// spec baselines as they were when it was parsed.
struct Inner {
    root: Value,
    version: Version,
    index: OperationIndex,
    baseline: Option<SpecBaseline>,
    folders: Vec<ItemPath>,
}

/// What a contract takes from its collection, copied out so a description can be read and
/// parsed on another thread. Two contexts are equal when the same description would give
/// the same contract.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContractContext {
    root: PathBuf,
    baseline: Option<SpecBaseline>,
    folders: Vec<ItemPath>,
}

impl ContractContext {
    /// The context of `c` as it stands now.
    pub fn of(c: &Collection) -> ContractContext {
        ContractContext {
            root: c.root().to_path_buf(),
            baseline: c.file().spec_baseline(),
            folders: c.file().spec_baseline_folders(),
        }
    }
}

impl Contract {
    /// Parse a description with the importer's loader and limits and index its operations.
    pub fn parse(c: &Collection, bytes: &[u8]) -> Result<Contract, ContractError> {
        Contract::parse_in(&ContractContext::of(c), bytes)
    }

    /// `parse` without the collection: `parse(c, b)` is `parse_in(&ContractContext::of(c), b)`.
    pub fn parse_in(context: &ContractContext, bytes: &[u8]) -> Result<Contract, ContractError> {
        let loaded = load(bytes).map_err(ContractError::from)?;
        let version = Version::of(&loaded.value).map_err(ContractError::from)?;
        // Swagger 2 responses are never checked, so its operations are not indexed.
        let index = if version == Version::Swagger2 {
            OperationIndex::default()
        } else {
            OperationIndex::build(&loaded.value, version)
        };
        Ok(Contract {
            inner: Arc::new(Inner {
                root: loaded.value,
                version,
                index,
                baseline: context.baseline.clone(),
                folders: context.folders.clone(),
            }),
        })
    }

    /// Read the file `path` under `scope` on the calling thread, then `parse_in`. Errors as
    /// `load` gives them for a file.
    pub fn read_in(
        context: &ContractContext,
        path: &Path,
        scope: FileAccess,
    ) -> Result<Contract, ContractError> {
        // The same byte cap a default `load` puts on a file.
        let max = SourceFetch::default().max_bytes;
        let bytes = read_file(&context.root, path, max, scope)?;
        Contract::parse_in(context, &bytes)
    }

    /// The setting's source, else the collection's recorded import source.
    pub fn source(c: &Collection) -> Option<SpecLocation> {
        match c.file().contract().source {
            Some(source) => Some(spec_location(c, source)),
            None => recorded_spec(c).map(|spec| spec.location),
        }
    }

    /// Read the file (under `scope`) or fetch the link (with `fetch`), then `parse`. A link is
    /// fetched under `fetch`'s own host policy, so callers gate links themselves.
    pub async fn load(
        c: &Collection,
        location: &SpecLocation,
        fetch: &SourceFetch,
        scope: FileAccess,
    ) -> Result<Contract, ContractError> {
        let bytes = match location {
            SpecLocation::Link(url) => fetch_source(url, fetch).await.map_err(|e| match e {
                FetchError::TooLarge { .. } => ContractError::TooLarge {
                    limit: fetch.max_bytes,
                    unit: "bytes",
                },
                other => ContractError::Fetch(other.to_string()),
            })?,
            SpecLocation::File(path) => read_spec(c, path, fetch.max_bytes, scope).await?,
        };
        Contract::parse(c, &bytes)
    }

    /// Whether the description is Swagger 2.0, whose responses are never checked.
    pub fn is_swagger2(&self) -> bool {
        self.inner.version == Version::Swagger2
    }

    /// Check `response` against the operation the request at `request_path` matches: by its
    /// import record, by `raw_url` as the file writes it, or by the path of `sent_url`, the URL
    /// that went out. `fit` says whether a variable segment of the written path held a `/`, in
    /// which case the path template rule does not apply. Pure and synchronous.
    pub fn check(
        &self,
        request_path: &ItemPath,
        raw_url: &str,
        sent_url: &str,
        fit: WrittenPathFit,
        method: &str,
        response: &Response,
    ) -> ContractReport {
        let inner = &*self.inner;
        let unmatched = |reason: &str| ContractReport {
            operation: None,
            matched_by: None,
            checks: vec![checks::skipped(ContractCheckKind::Operation, reason, None)],
        };
        if self.is_swagger2() {
            return unmatched("Swagger 2 descriptions are not checked");
        }
        let found = match_operation(
            &inner.index,
            inner.baseline.as_ref(),
            &inner.folders,
            request_path,
            raw_url,
            Sent { url: sent_url, fit },
            method,
        );
        match found {
            Match::Skipped(reason) => unmatched(reason),
            Match::Found(i, by) => {
                let op = inner.index.get(i);
                ContractReport {
                    operation: Some(op.key.clone()),
                    matched_by: Some(by),
                    checks: checks::run(&inner.root, inner.version, &op.pointer, method, response),
                }
            }
        }
    }
}

impl fmt::Debug for Contract {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Contract")
            .field("version", &self.inner.version)
            .field("operations", &self.inner.index.len())
            .finish_non_exhaustive()
    }
}

/// Why a contract could not be loaded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ContractError {
    /// The collection names no description and none was given.
    #[error("no OpenAPI description is recorded or set")]
    NoSource,
    /// The description's URL could not be fetched.
    #[error("the OpenAPI description could not be fetched: {0}")]
    Fetch(String),
    /// The description's file could not be read.
    #[error("the OpenAPI description could not be read: {0}")]
    Read(String),
    /// The description's file lies outside the collection and the scope forbids that.
    #[error("the OpenAPI description file is outside the collection")]
    Outside,
    /// The description is not valid JSON or YAML.
    #[error("the OpenAPI description does not parse: {0}")]
    Parse(String),
    /// The description parses but is not a supported OpenAPI or Swagger document.
    #[error("not an OpenAPI description: {0}")]
    NotOpenApi(String),
    /// The description exceeds the loader's size limits.
    #[error("the OpenAPI description is larger than {limit} {unit}")]
    TooLarge {
        /// The limit exceeded.
        limit: u64,
        /// What the limit counts, such as `bytes` or `values`.
        unit: &'static str,
    },
}

impl From<DocumentError> for ContractError {
    fn from(error: DocumentError) -> ContractError {
        let text = error.to_string();
        match error {
            DocumentError::Parse { .. } => ContractError::Parse(text),
            DocumentError::TooLarge { limit, unit } => ContractError::TooLarge { limit, unit },
            DocumentError::Unsupported { .. } | DocumentError::Invalid { .. } => {
                ContractError::NotOpenApi(text)
            }
        }
    }
}

/// Append one RFC 6901 segment to `pointer`, escaping `~` and `/`.
pub(crate) fn push_segment(pointer: &mut String, segment: &str) {
    pointer.push('/');
    for c in segment.chars() {
        match c {
            '~' => pointer.push_str("~0"),
            '/' => pointer.push_str("~1"),
            c => pointer.push(c),
        }
    }
}

/// `pointer` with each key passed through `redact`, then the whole. A key is unescaped first,
/// so a hidden value holding `/` or `~` is still found.
pub fn redact_pointer(pointer: &str, redact: impl Fn(&str) -> String) -> String {
    let mut out = String::new();
    for segment in pointer.split('/').skip(1) {
        // `~1` is read before `~0`, so an escaped `~` followed by `1` stays a `~1` in the key.
        let key = segment.replace("~1", "/").replace("~0", "~");
        push_segment(&mut out, &redact(&key));
    }
    redact(&out)
}

// The description file under `access`, on a blocking thread.
async fn read_spec(
    c: &Collection,
    path: &Path,
    max: u64,
    access: FileAccess,
) -> Result<Vec<u8>, ContractError> {
    let (root, path) = (c.root().to_path_buf(), path.to_path_buf());
    tokio::task::spawn_blocking(move || read_file(&root, &path, max, access))
        .await
        .map_err(|_| ContractError::Read("the read stopped before it finished".to_owned()))?
}

// The description file under `access`, read on the calling thread. One byte past `max` tells a
// file over the cap from one exactly at it.
fn read_file(
    root: &Path,
    path: &Path,
    max: u64,
    access: FileAccess,
) -> Result<Vec<u8>, ContractError> {
    let scope = FileScope::new(root, access);
    let given = match scope.relative(path) {
        Some(given) => given,
        None if access == FileAccess::Anywhere => path,
        None => return Err(ContractError::Outside),
    };
    let bytes = scope
        .read_limited(given, max.saturating_add(1))
        .map_err(|e| match e {
            FileReadError::Outside => ContractError::Outside,
            FileReadError::Io(e) => ContractError::Read(read_reason(&e)),
        })?;
    if bytes.len() as u64 > max {
        return Err(ContractError::TooLarge {
            limit: max,
            unit: "bytes",
        });
    }
    Ok(bytes)
}
