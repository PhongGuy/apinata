//! The parts of a Thunder Client export the importer reads. Bookkeeping members (ids, dates,
//! the integrity `ref`) are declared and ignored; each struct's `rest` keeps the members it
//! does not name, so they are reported.

use crate::js;
use serde::Deserialize;
use serde::de::{self, Deserializer, IgnoredAny, Unexpected};
use serde_json::{Map, Value};

/// A text member: a string as is, a number or boolean as JavaScript prints it.
pub(super) struct Text(pub(super) String);

impl<'de> Deserialize<'de> for Text {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Text, D::Error> {
        match Value::deserialize(deserializer)? {
            Value::Null => Ok(Text(String::new())),
            Value::Array(_) => Err(de::Error::invalid_type(Unexpected::Seq, &"text")),
            Value::Object(_) => Err(de::Error::invalid_type(Unexpected::Map, &"text")),
            scalar => Ok(Text(js::to_text(&scalar))),
        }
    }
}

/// Text written as one string or, since Thunder Client 2.39, as a list of lines.
pub(super) struct Lines(pub(super) String);

impl<'de> Deserialize<'de> for Lines {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Lines, D::Error> {
        match Value::deserialize(deserializer)? {
            Value::Array(items) => {
                let mut lines = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        Value::Object(_) | Value::Array(_) => {
                            return Err(de::Error::invalid_type(Unexpected::Seq, &"text lines"));
                        }
                        Value::Null => lines.push(String::new()),
                        scalar => lines.push(js::to_text(&scalar)),
                    }
                }
                Ok(Lines(lines.join("\n")))
            }
            Value::Object(_) => Err(de::Error::invalid_type(Unexpected::Map, &"text")),
            Value::Null => Ok(Lines(String::new())),
            scalar => Ok(Lines(js::to_text(&scalar))),
        }
    }
}

/// The text of an optional member; missing or `null` is empty.
pub(super) fn text(member: Option<Text>) -> String {
    member.map(|t| t.0).unwrap_or_default()
}

/// The text of an optional multi-line member.
pub(super) fn lines(member: Option<Lines>) -> String {
    member.map(|t| t.0).unwrap_or_default()
}

/// A collection export, or the git-sync file that holds one collection without the envelope.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Root {
    pub(super) collection_name: Option<Text>,
    pub(super) col_name: Option<Text>,
    pub(super) version: Option<Text>,
    pub(super) folders: Option<Vec<Value>>,
    pub(super) requests: Option<Vec<Value>>,
    pub(super) settings: Option<Settings>,
    #[serde(rename = "clientName")]
    _client_name: Option<IgnoredAny>,
    #[serde(rename = "client")]
    _client: Option<IgnoredAny>,
    #[serde(rename = "collectionId")]
    _collection_id: Option<IgnoredAny>,
    #[serde(rename = "_id")]
    _id: Option<IgnoredAny>,
    #[serde(rename = "dateExported")]
    _date_exported: Option<IgnoredAny>,
    #[serde(rename = "ref")]
    _ref: Option<IgnoredAny>,
    #[serde(rename = "created")]
    _created: Option<IgnoredAny>,
    #[serde(rename = "modified")]
    _modified: Option<IgnoredAny>,
    #[serde(rename = "sortNum")]
    _sort_num: Option<IgnoredAny>,
    #[serde(flatten)]
    pub(super) rest: Map<String, Value>,
}

/// A folder of the flat folder list; `container_id` names its parent folder, empty for the
/// collection.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Folder {
    #[serde(rename = "_id")]
    pub(super) id: Option<Text>,
    pub(super) name: Option<Text>,
    pub(super) container_id: Option<Text>,
    pub(super) sort_num: Option<f64>,
    pub(super) settings: Option<Settings>,
    #[serde(rename = "colId")]
    _col_id: Option<IgnoredAny>,
    #[serde(rename = "created")]
    _created: Option<IgnoredAny>,
    #[serde(rename = "modified")]
    _modified: Option<IgnoredAny>,
    #[serde(flatten)]
    pub(super) rest: Map<String, Value>,
}

/// Collection or folder settings, applied to the requests below.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct Settings {
    pub(super) headers: Option<Vec<Pair>>,
    pub(super) auth: Option<Value>,
    pub(super) tests: Option<Vec<Value>>,
    pub(super) options: Option<Options>,
    pub(super) docs: Option<Lines>,
    pub(super) pre_req: Option<PreReq>,
    pub(super) post_req: Option<PostReq>,
    #[serde(flatten)]
    pub(super) rest: Map<String, Value>,
}

/// Collection options; only the base URL is known.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Options {
    pub(super) base_url: Option<Text>,
    #[serde(flatten)]
    pub(super) rest: Map<String, Value>,
}

/// A request of the flat request list.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Request {
    /// Read from the raw value to place the request before it deserialises.
    #[serde(rename = "containerId")]
    _container_id: Option<IgnoredAny>,
    /// Typed so a wrong-typed name fails the request; the tree reads it from the raw value.
    #[expect(dead_code, reason = "the name is read before the request deserialises")]
    pub(super) name: Option<Text>,
    pub(super) url: Option<Text>,
    pub(super) method: Option<Text>,
    #[serde(rename = "sortNum")]
    _sort_num: Option<IgnoredAny>,
    pub(super) headers: Option<Vec<Pair>>,
    pub(super) params: Option<Vec<Param>>,
    pub(super) body: Option<Body>,
    pub(super) auth: Option<Value>,
    pub(super) tests: Option<Vec<Value>>,
    pub(super) pre_req: Option<PreReq>,
    pub(super) post_req: Option<PostReq>,
    pub(super) docs: Option<Lines>,
    pub(super) req_type: Option<Text>,
    #[serde(rename = "_id")]
    _id: Option<IgnoredAny>,
    #[serde(rename = "colId")]
    _col_id: Option<IgnoredAny>,
    #[serde(rename = "created")]
    _created: Option<IgnoredAny>,
    #[serde(rename = "modified")]
    _modified: Option<IgnoredAny>,
    #[serde(flatten)]
    pub(super) rest: Map<String, Value>,
}

/// A header, form field or file field.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Pair {
    pub(super) name: Option<Text>,
    pub(super) value: Option<Text>,
    pub(super) is_disabled: Option<bool>,
    #[serde(flatten)]
    pub(super) rest: Map<String, Value>,
}

/// A query param, or a path variable when `is_path`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Param {
    pub(super) name: Option<Text>,
    pub(super) value: Option<Text>,
    pub(super) is_path: Option<bool>,
    pub(super) is_disabled: Option<bool>,
    #[serde(flatten)]
    pub(super) rest: Map<String, Value>,
}

/// A body: its `type` says which of the other members is sent.
#[derive(Deserialize)]
pub(super) struct Body {
    #[serde(rename = "type")]
    pub(super) kind: Option<Text>,
    pub(super) raw: Option<Lines>,
    pub(super) form: Option<Vec<Pair>>,
    pub(super) files: Option<Vec<Pair>>,
    pub(super) graphql: Option<Graphql>,
    pub(super) binary: Option<Text>,
    #[serde(flatten)]
    pub(super) rest: Map<String, Value>,
}

/// A GraphQL body; the variables are JSON text.
#[derive(Deserialize)]
pub(super) struct Graphql {
    pub(super) query: Option<Lines>,
    pub(super) variables: Option<Lines>,
    #[serde(flatten)]
    pub(super) rest: Map<String, Value>,
}

/// What runs before a request: other requests, and scripts.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PreReq {
    pub(super) run_requests: Option<Value>,
    pub(super) inline_scripts: Option<Value>,
    #[serde(flatten)]
    pub(super) rest: Map<String, Value>,
}

/// What runs after a response: scripts.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PostReq {
    pub(super) inline_scripts: Option<Value>,
    #[serde(flatten)]
    pub(super) rest: Map<String, Value>,
}

/// A declarative test row; all four members are text.
#[derive(Deserialize)]
pub(super) struct TestRow {
    #[serde(rename = "type")]
    pub(super) kind: Option<Text>,
    pub(super) custom: Option<Text>,
    pub(super) action: Option<Text>,
    pub(super) value: Option<Text>,
    #[serde(flatten)]
    pub(super) rest: Map<String, Value>,
}

/// Whether a member holds nothing: `null`, or an empty string, list or object.
pub(super) fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        _ => false,
    }
}
