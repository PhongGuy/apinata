//! Importing Thunder Client collection and environment exports, and the single collection and
//! environment files its git sync writes.

use super::load::Loaded;
use super::{CollectionOptions, DocumentError, ImportBundle, ImportedEnvironment};
use serde_json::Value;

/// Parse a Thunder Client collection export or git-sync collection file.
pub(crate) fn parse_thunder(
    loaded: Loaded,
    _options: &CollectionOptions,
) -> Result<Vec<ImportBundle>, DocumentError> {
    match loaded.value {
        Value::Array(_) => Err(database("collection")),
        _ => Err(DocumentError::Unsupported {
            found: "Thunder Client collection; it is not imported yet".to_owned(),
        }),
    }
}

/// Parse a Thunder Client environment export or git-sync environment file.
pub(crate) fn parse_thunder_environments(
    loaded: Loaded,
) -> Result<Vec<ImportedEnvironment>, DocumentError> {
    match loaded.value {
        Value::Array(_) => Err(database("environment")),
        _ => Err(DocumentError::Unsupported {
            found: "Thunder Client environment; it is not imported yet".to_owned(),
        }),
    }
}

/// The refusal for a file of the old workspace database, which spreads one collection over
/// several files.
fn database(kind: &str) -> DocumentError {
    DocumentError::Unsupported {
        found: format!("workspace database file; export the {kind} from Thunder Client instead"),
    }
}
