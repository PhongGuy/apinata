//! The collection's contract switch and description source, under `extensions.apinata.contract`.

use crate::document::Document;
use yaml_serde::Value;

const PATH: [&str; 3] = ["extensions", "apinata", "contract"];
const ENABLED: [&str; 4] = ["extensions", "apinata", "contract", "enabled"];
const SOURCE: [&str; 4] = ["extensions", "apinata", "contract", "source"];
const ORDER: &[&str] = &["enabled", "source"];

/// The collection's contract switch and optional description source.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContractSetting {
    /// Whether responses are checked against the description.
    pub enabled: bool,
    /// A link or collection-relative path; none means the recorded import source.
    pub source: Option<String>,
}

impl ContractSetting {
    /// A setting with `enabled` and `source`.
    pub fn new(enabled: bool, source: Option<String>) -> ContractSetting {
        ContractSetting { enabled, source }
    }

    // Only the boolean `true` turns checks on, so a quoted or misspelt value stays off.
    pub(crate) fn read(doc: &Document) -> ContractSetting {
        let enabled = doc.get(&ENABLED).and_then(Value::as_bool) == Some(true);
        let source = doc
            .get(&SOURCE)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        ContractSetting { enabled, source }
    }

    // Off with no source says nothing, so the block and the sections it empties go.
    pub(crate) fn write(&self, doc: &mut Document, top: &[&str]) {
        if !self.enabled && self.source.is_none() {
            if doc.remove(&PATH) {
                doc.remove_if_empty(&PATH[..2]);
                doc.remove_if_empty(&PATH[..1]);
            }
            return;
        }
        let order: &[&[&str]] = &[top, &[], &[], ORDER];
        doc.set(&ENABLED, Value::Bool(self.enabled), order);
        match &self.source {
            Some(source) => doc.set(&SOURCE, Value::from(source.as_str()), order),
            None => {
                doc.remove(&SOURCE);
            }
        }
    }
}
