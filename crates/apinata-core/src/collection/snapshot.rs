//! Request snapshots: a request's mapping carried as JSON, with literal credentials blanked.

use super::Collection;
use super::tree::new_request_root;
use crate::document::Document;
use crate::edit::auth::{CREDENTIAL_PATHS, PARAM_ROWS};
use crate::edit::{AuthSpec, KeyValue};
use crate::error::EditError;
use crate::item_path::ItemPath;
use crate::request::{RequestFile, RequestKind};
use crate::url_password::{is_lone_placeholder, url_without_password};
use std::fmt;
use yaml_serde::{Mapping, Value};

/// A request's mapping as it stood at one moment. One taken from a request through
/// [`RequestFile::snapshot`] has its literal credentials blanked and is safe to store; one built
/// by [`DraftSnapshot::http_get`] holds its auth as given, and only a snapshot of the draft it
/// starts, taken the same way, is stored.
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct DraftSnapshot {
    root: Mapping,
}

impl fmt::Debug for DraftSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DraftSnapshot(..)")
    }
}

/// A snapshot that could not be read back.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SnapshotError {
    /// The text is not a JSON object.
    #[error("unreadable request snapshot: {0}")]
    Parse(String),
}

impl DraftSnapshot {
    /// The snapshot as JSON; `"null"` (which [`DraftSnapshot::from_json`] refuses) when the
    /// mapping has a key JSON cannot hold.
    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.root).unwrap_or_else(|_| "null".to_owned())
    }

    /// Read a snapshot written by [`DraftSnapshot::to_json`]; `Parse` unless it is a JSON object
    /// holding the `http`, `graphql` or `websocket` mapping its `info.type` names (absent means
    /// `http`).
    pub fn from_json(json: &str) -> Result<DraftSnapshot, SnapshotError> {
        let root: Mapping =
            serde_json::from_str(json).map_err(|e| SnapshotError::Parse(e.to_string()))?;
        let key = match root.get("info").and_then(|i| i.get("type")) {
            None => "http",
            Some(Value::String(k)) if matches!(k.as_str(), "http" | "graphql" | "websocket") => {
                k.as_str()
            }
            Some(_) => {
                return Err(SnapshotError::Parse(
                    "not an http, graphql or websocket request".into(),
                ));
            }
        };
        if !root.get(key).is_some_and(Value::is_mapping) {
            return Err(SnapshotError::Parse(format!("no `{key}` mapping")));
        }
        Ok(DraftSnapshot { root })
    }

    /// An unnamed HTTP GET of `url` with `headers` and `auth` kept as given, credentials
    /// included, so a draft made from it takes a free name and sends what the source would. It
    /// is for starting a draft, not for storing; [`EditError::InvalidHeaderName`] for a name
    /// with a line break.
    pub fn http_get(
        url: &str,
        headers: Vec<KeyValue>,
        auth: AuthSpec,
    ) -> Result<DraftSnapshot, EditError> {
        // The request setters write each field as an edit would, the URL's params included.
        let root = new_request_root("", 1, RequestKind::Http);
        let mut file = RequestFile::from_document(Document::draft("get.yml".into(), root));
        file.set_url(url);
        file.set_headers(headers)?;
        file.set_auth(auth);
        let mut root = file.document().mapping().clone();
        if let Some(Value::Mapping(info)) = root.get_mut("info") {
            info.remove("name");
        }
        Ok(DraftSnapshot { root })
    }

    /// Rewrites every string value in place, never mapping keys and never the format tokens held
    /// under a `type` or `method` key (used for secret scrubbing).
    pub fn map_strings(&mut self, mut f: impl FnMut(&str) -> String) {
        for (_, value) in self.root.iter_mut() {
            visit_strings(value, &mut |s| *s = f(s));
        }
    }

    pub(super) fn mapping(&self) -> &Mapping {
        &self.root
    }

    pub(crate) fn root_mut(&mut self) -> &mut Mapping {
        &mut self.root
    }

    /// The key of the request mapping: `graphql`, `websocket`, `socketio`, `mcp` or `grpc` when
    /// `info.type` names one and its mapping is present, else `http`, as the request is dispatched.
    pub(crate) fn request_key(&self) -> &'static str {
        let key = match self.root.get("info").and_then(|i| i.get("type")) {
            Some(Value::String(k)) if k == "graphql" => "graphql",
            Some(Value::String(k)) if k == "websocket" => "websocket",
            Some(Value::String(k)) if k == "socketio" => "socketio",
            Some(Value::String(k)) if k == "mcp" => "mcp",
            Some(Value::String(k)) if k == "grpc" => "grpc",
            _ => return "http",
        };
        match self.root.get(key).is_some_and(Value::is_mapping) {
            true => key,
            false => "http",
        }
    }
}

impl RequestFile {
    /// The request's current mapping, edits included, with literal credentials blanked: the auth
    /// fields, and a password in the url's userinfo. A lone `{{var}}` placeholder is kept.
    pub fn snapshot(&self) -> DraftSnapshot {
        self.snapshot_and_blanks().0
    }

    /// [`Self::snapshot`] and whether it blanked any credential, from one clone of the request.
    pub fn snapshot_and_blanks(&self) -> (DraftSnapshot, bool) {
        let mut root = self.document().mapping().clone();
        if let Some(Value::Mapping(auth)) = root
            .get_mut(self.root_key())
            .and_then(|r| r.get_mut("auth"))
        {
            blank_credentials(auth);
        }
        if let Some(Value::String(url)) =
            root.get_mut(self.root_key()).and_then(|r| r.get_mut("url"))
        {
            *url = url_without_password(url);
        }
        let blanked = root != *self.document().mapping();
        (DraftSnapshot { root }, blanked)
    }

    /// Whether [`Self::snapshot`] blanked any credential.
    pub fn blanks_credentials(&self) -> bool {
        self.snapshot_and_blanks().1
    }
}

impl Collection {
    /// A snapshot of the request at `item`, a draft included; `None` when it is not a request.
    pub fn request_snapshot(&self, item: &ItemPath) -> Option<DraftSnapshot> {
        self.request(item).map(RequestFile::snapshot)
    }
}

/// Calls `f` on each string under `value`, never mapping keys and never the format tokens
/// held under a `type` or `method` key.
pub(crate) fn visit_strings(value: &mut Value, f: &mut impl FnMut(&mut String)) {
    match value {
        Value::String(s) => f(s),
        Value::Sequence(items) => items.iter_mut().for_each(|v| visit_strings(v, f)),
        Value::Mapping(map) => {
            for (key, v) in map.iter_mut() {
                // `type` and `method` hold format tokens (request type, body mode, HTTP method),
                // not user text; rewriting one would make the snapshot unreadable.
                let token = matches!(key.as_str(), Some("type" | "method")) && v.is_string();
                if !token {
                    visit_strings(v, f);
                }
            }
        }
        Value::Tagged(tagged) => visit_strings(&mut tagged.value, f),
        _ => {}
    }
}

// Blank each credential scalar, and each OAuth 2 extra parameter row's value, unless it is a
// single `{{var}}` placeholder: a template names a secret without holding it.
fn blank_credentials(auth: &mut Mapping) {
    for path in CREDENTIAL_PATHS {
        if let Some(value) = value_at(auth, path) {
            blank(value);
        }
    }
    if let Some(Value::Mapping(stages)) = auth.get_mut(PARAM_ROWS) {
        for (_, rows) in stages.iter_mut() {
            let Value::Sequence(rows) = rows else {
                continue;
            };
            for row in rows {
                if let Some(value) = row.get_mut("value") {
                    blank(value);
                }
            }
        }
    }
}

fn value_at<'a>(map: &'a mut Mapping, path: &[&str]) -> Option<&'a mut Value> {
    let (first, rest) = path.split_first()?;
    rest.iter()
        .try_fold(map.get_mut(*first)?, |v, k| v.get_mut(*k))
}

// Only scalars are credentials; a null holds nothing, and mappings and sequences are left alone.
fn blank(value: &mut Value) {
    let keep = match value {
        Value::String(s) => is_lone_placeholder(s),
        Value::Bool(_) | Value::Number(_) => false,
        _ => true,
    };
    if !keep {
        *value = Value::String(String::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A type the request is not dispatched on, such as a top-level key's name, is sent as http,
    // so the http mapping is the one masked.
    #[test]
    fn an_unknown_type_still_masks_the_http_mapping() {
        for kind in ["info", "runtime"] {
            let json = format!(
                r#"{{"info":{{"type":"{kind}"}},"runtime":{{}},"http":{{"url":"http://user:secret@127.0.0.1/x","headers":[{{"name":"Authorization","value":"Bearer abc"}}]}}}}"#
            );
            let mut snap = DraftSnapshot {
                root: serde_json::from_str(&json).expect("json"),
            };
            snap.drop_url_passwords();
            snap.mask_credentials_by_name();
            let out = snap.to_json();
            assert!(!out.contains("secret"), "{kind}: {out}");
            assert!(!out.contains("abc"), "{kind}: {out}");
        }
    }
}
