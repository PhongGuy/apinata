//! Checking HTTP responses against the collection's OpenAPI description.

mod checks;
mod index;
mod matcher;
#[cfg(test)]
mod measure;
mod report;
mod validate;

pub use report::{
    ContractCheck, ContractCheckKind, ContractReport, ContractVerdict, SchemaFailure,
};

use crate::collection::Collection;
use crate::import::load::load;
use crate::import::openapi::version::Version;
use crate::import::{DocumentError, SpecBaseline};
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

    /// Whether the description is Swagger 2.0, whose responses are never checked.
    pub fn is_swagger2(&self) -> bool {
        self.inner.version == Version::Swagger2
    }

    /// Check `response` against the operation the request at `request_path` (its raw URL and
    /// method) matches. Pure and synchronous.
    pub fn check(
        &self,
        request_path: &ItemPath,
        raw_url: &str,
        method: &str,
        response: &Response,
    ) -> ContractReport {
        let inner = &*self.inner;
        let unmatched = |reason: &str| ContractReport {
            operation: None,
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
            method,
        );
        match found {
            Match::Skipped(reason) => unmatched(reason),
            Match::Found(i) => {
                let op = inner.index.get(i);
                ContractReport {
                    operation: Some(op.key.clone()),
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
