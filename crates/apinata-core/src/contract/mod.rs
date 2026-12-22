//! Checking HTTP responses against the collection's OpenAPI description.

mod checks;
mod index;
mod matcher;
#[cfg(test)]
mod measure;
mod report;
mod setting;
mod validate;

pub use report::{
    ContractCheck, ContractCheckKind, ContractReport, ContractVerdict, MatchedBy, SchemaFailure,
};
pub use setting::ContractSetting;

use crate::collection::Collection;
use crate::file_access::{FileAccess, FileReadError, FileScope};
use crate::import::load::load;
use crate::import::openapi::version::Version;
use crate::import::{
    DocumentError, FetchError, SourceFetch, SpecBaseline, SpecLocation, fetch_source, read_reason,
    recorded_spec, spec_location,
};
use crate::item_path::ItemPath;
use crate::response::Response;
use index::OperationIndex;
use matcher::{Match, match_operation};
use serde_json::Value;
use std::fmt;
use std::sync::Arc;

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

impl Contract {
    /// Parse a description with the importer's loader and limits and index its operations.
    pub fn parse(c: &Collection, bytes: &[u8]) -> Result<Contract, ContractError> {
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
                baseline: c.file().spec_baseline(),
                folders: c.file().spec_baseline_folders(),
            }),
        })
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
    /// that went out. Pure and synchronous.
    pub fn check(
        &self,
        request_path: &ItemPath,
        raw_url: &str,
        sent_url: &str,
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
            sent_url,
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

// The description file under `access`, on a blocking thread. One byte past `max` tells a file
// over the cap from one exactly at it.
async fn read_spec(
    c: &Collection,
    path: &std::path::Path,
    max: u64,
    access: FileAccess,
) -> Result<Vec<u8>, ContractError> {
    let scope = FileScope::new(c.root(), access);
    let given = match scope.relative(path) {
        Some(given) => given.to_path_buf(),
        None if access == FileAccess::Anywhere => path.to_path_buf(),
        None => return Err(ContractError::Outside),
    };
    let read =
        tokio::task::spawn_blocking(move || scope.read_limited(&given, max.saturating_add(1)))
            .await
            .map_err(|_| ContractError::Read("the read stopped before it finished".to_owned()))?;
    let bytes = read.map_err(|e| match e {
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
