//! Importing Thunder Client collection and environment exports, and the single collection and
//! environment files its git sync writes.

mod auth;
mod body;
mod env;
mod model;
mod template;
mod tests;
mod tree;

use super::budget::{Budget, ENTRIES, NOTE_BYTES};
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
        root @ Value::Object(_) => Ok(vec![ImportBundle {
            collection: tree::root(root, &mut Budget::new(NOTE_BYTES, ENTRIES))?,
            environments: Vec::new(),
            globals: Vec::new(),
        }]),
        _ => Err(DocumentError::Invalid {
            message: "not a Thunder Client collection export".to_owned(),
        }),
    }
}

/// Parse a Thunder Client environment export or git-sync environment file.
pub(crate) fn parse_thunder_environments(
    loaded: Loaded,
) -> Result<Vec<ImportedEnvironment>, DocumentError> {
    match loaded.value {
        Value::Array(_) => Err(database("environment")),
        env @ Value::Object(_) => Ok(vec![env::environment(
            env,
            &mut Budget::new(NOTE_BYTES, ENTRIES),
        )?]),
        _ => Err(DocumentError::Invalid {
            message: "not a Thunder Client environment export".to_owned(),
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
