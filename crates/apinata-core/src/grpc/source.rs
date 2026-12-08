//! Where a gRPC schema comes from, how long reflection may take to build it, and the
//! collection's `config.protobuf` that names its proto files.

use std::path::Path;
use std::time::Duration;

use yaml_serde::{Mapping, Value};

use crate::document::Document;
use crate::file_access::FileScope;
use crate::grpc::schema::GrpcSchemaError;
use crate::network::CONFIG;
use crate::{Collection, RequestFile, VarContext, js};

/// The key an item's proto file is named under.
const PROTO_KEY: &str = "grpc.protoFilePath";

/// The collection's `config.protobuf` block.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProtobufConfig {
    /// Each `protoFiles` entry's `path` in file order; an entry without one reads as empty.
    pub proto_files: Vec<String>,
    /// The `importPaths` entries in file order.
    pub import_paths: Vec<ImportPath>,
}

/// One `config.protobuf.importPaths` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ImportPath {
    /// The directory, relative to the collection root; empty when absent.
    pub path: String,
    /// False only when the entry's `disabled` is `true`.
    pub enabled: bool,
}

impl ProtobufConfig {
    /// A `config.protobuf` with these proto files and import paths, in order.
    pub fn new(proto_files: Vec<String>, import_paths: Vec<ImportPath>) -> ProtobufConfig {
        ProtobufConfig {
            proto_files,
            import_paths,
        }
    }
}

impl ImportPath {
    /// An import path relative to the collection root, searched only when `enabled`.
    pub fn new(path: impl Into<String>, enabled: bool) -> ImportPath {
        ImportPath {
            path: path.into(),
            enabled,
        }
    }
}

/// Reads `config.protobuf` from a root document; anything not a list reads as no entries.
pub(crate) fn read_protobuf(doc: &Document) -> ProtobufConfig {
    let block = doc.get(&["config", "protobuf"]);
    let list = |key: &str| {
        block
            .and_then(|b| b.get(key))
            .and_then(Value::as_sequence)
            .map(Vec::as_slice)
            .unwrap_or_default()
    };
    let path = |entry: &Value| {
        entry
            .get("path")
            .and_then(js::yaml_to_string)
            .unwrap_or_default()
    };
    ProtobufConfig {
        proto_files: list("protoFiles").iter().map(path).collect(),
        import_paths: list("importPaths")
            .iter()
            .map(|entry| ImportPath {
                path: path(entry),
                enabled: !js::is_disabled(entry),
            })
            .collect(),
    }
}

/// Writes `config.protobuf` as the reference does; an unchanged value writes nothing.
pub(crate) fn write_protobuf(doc: &mut Document, top: &[&str], config: &ProtobufConfig) {
    // Compare against the parsed value first, so spellings the reference would rewrite stay
    // untouched until something actually changes.
    if read_protobuf(doc) == *config {
        return;
    }
    let entry = |pairs: Vec<(&str, Value)>| {
        Value::Mapping(
            pairs
                .into_iter()
                .map(|(k, v)| (Value::from(k), v))
                .collect::<Mapping>(),
        )
    };
    let files = config
        .proto_files
        .iter()
        .map(|path| {
            entry(vec![
                ("type", Value::from("file")),
                ("path", Value::from(path.as_str())),
            ])
        })
        .collect();
    let imports = config
        .import_paths
        .iter()
        .map(|import| {
            let mut pairs = vec![("path", Value::from(import.path.as_str()))];
            if !import.enabled {
                pairs.push(("disabled", Value::Bool(true)));
            }
            entry(pairs)
        })
        .collect();
    let order: &[&[&str]] = &[top, CONFIG, &["protoFiles", "importPaths"]];
    doc.set_list(&["config", "protobuf", "protoFiles"], files, order);
    doc.set_list(&["config", "protobuf", "importPaths"], imports, order);
    doc.remove_if_empty(&["config", "protobuf"]);
    doc.remove_if_empty(&["config"]);
}

/// How long one reflection request may wait for its answer by default.
const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a whole reflection walk may take by default.
const WALK_DEADLINE: Duration = Duration::from_secs(60);

/// The source [`Executor::grpc_schema`](crate::Executor::grpc_schema) builds a schema from.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SchemaSource {
    kind: Kind,
    timeout: Duration,
    deadline: Duration,
}

#[derive(Debug, Clone)]
pub(crate) enum Kind {
    Reflection,
    /// A proto file and the import roots it compiles against, each kept with the key that
    /// named it so a read-time refusal can point back at the setting.
    Protos {
        scope: FileScope,
        file: Named,
        import_paths: Vec<Named>,
    },
}

/// A collection-relative path and the key it was read from.
#[derive(Debug, Clone)]
pub(crate) struct Named {
    pub(crate) key: String,
    pub(crate) path: String,
}

impl SchemaSource {
    /// Asks the target's server by reflection, waiting 10 s per answer and 60 s in all.
    pub fn reflection() -> SchemaSource {
        SchemaSource {
            kind: Kind::Reflection,
            timeout: EXCHANGE_TIMEOUT,
            deadline: WALK_DEADLINE,
        }
    }

    /// Reflection when the item has no `grpc.protoFilePath`; otherwise that file with the
    /// collection's enabled import paths, read under `vars`' file access.
    ///
    /// # Errors
    /// [`GrpcSchemaError::Outside`] when, under [`FileAccess::Collection`](crate::FileAccess::Collection), the proto file or
    /// an enabled import path is absolute or climbs above the collection root.
    pub fn for_item(
        file: &RequestFile,
        collection: &Collection,
        vars: &VarContext,
    ) -> Result<SchemaSource, GrpcSchemaError> {
        SchemaSource::for_item_with(file, &collection.file().protobuf(), vars)
    }

    /// [`for_item`](Self::for_item) with `protobuf` in place of the collection file's
    /// `config.protobuf`.
    ///
    /// # Errors
    /// As [`for_item`](Self::for_item).
    pub fn for_item_with(
        file: &RequestFile,
        protobuf: &ProtobufConfig,
        vars: &VarContext,
    ) -> Result<SchemaSource, GrpcSchemaError> {
        let Some(proto) = file.grpc_proto_path() else {
            return Ok(SchemaSource::reflection());
        };
        let scope = vars.file_scope();
        // Only the lexical escape is caught here; a link leaving the root is refused when
        // the file is read.
        let checked = |key: String, path: String| {
            if !scope.admits(Path::new(&path)) {
                Err(GrpcSchemaError::Outside { key })
            } else {
                Ok(Named { key, path })
            }
        };
        let file = checked(PROTO_KEY.to_owned(), proto)?;
        // The key's index counts every entry, so it matches the line a user would look at.
        let import_paths = (protobuf.import_paths.iter())
            .enumerate()
            .filter(|(_, p)| p.enabled && !js::js_trim(&p.path).is_empty())
            .map(|(i, p)| {
                checked(
                    format!("config.protobuf.importPaths[{i}].path"),
                    p.path.clone(),
                )
            })
            .collect::<Result<_, _>>()?;
        Ok(SchemaSource {
            kind: Kind::Protos {
                scope,
                file,
                import_paths,
            },
            timeout: EXCHANGE_TIMEOUT,
            deadline: WALK_DEADLINE,
        })
    }

    /// Bounds the wait for each reflection answer.
    pub fn timeout(mut self, per_exchange: Duration) -> SchemaSource {
        self.timeout = per_exchange;
        self
    }

    /// Bounds the whole reflection walk, both versions included.
    pub fn deadline(mut self, whole_walk: Duration) -> SchemaSource {
        self.deadline = whole_walk;
        self
    }

    /// Whether the schema comes from server reflection.
    pub fn is_reflection(&self) -> bool {
        matches!(self.kind, Kind::Reflection)
    }

    pub(crate) fn kind(&self) -> &Kind {
        &self.kind
    }

    pub(crate) fn per_exchange(&self) -> Duration {
        self.timeout
    }

    pub(crate) fn whole_walk(&self) -> Duration {
        self.deadline
    }
}
