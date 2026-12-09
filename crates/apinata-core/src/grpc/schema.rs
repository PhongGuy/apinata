//! A gRPC schema: the services and messages a call is checked and encoded against.

use std::collections::HashMap;
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};

use prost::Message as _;
use prost_reflect::prost_types::{
    DescriptorProto, EnumDescriptorProto, FieldDescriptorProto, FileDescriptorProto,
    FileDescriptorSet, UninterpretedOption,
};
use prost_reflect::{DescriptorPool, FieldDescriptor, Kind, MessageDescriptor, MethodDescriptor};
use serde_json::{Map, Value};

use crate::connect_hint::ReachFailure;
use crate::execute::ExecError;
use crate::grpc_edit::GrpcMethodType;
use crate::hidden_char::is_hidden_char;

/// The most files one schema may hold.
pub(crate) const MAX_FILES: usize = 1000;
/// The longest chain of imports, counting the importing file, one schema may hold.
pub(crate) const MAX_DEPTH: usize = 64;
/// The deepest an example nests, its innermost message written as `{}`.
const MAX_EXAMPLE_DEPTH: usize = 32;
/// The most bytes of pretty-printed JSON an example may hold.
const EXAMPLE_BUDGET: usize = 128 * 1024;
/// The most characters of descriptor- or server-supplied text an error keeps.
const MAX_SERVER_TEXT: usize = 300;
/// The deepest an option's text-format value may nest; prost-reflect parses it recursively.
const MAX_OPTION_DEPTH: usize = 32;

/// Descriptor- or server-supplied `text` made safe to show: at most 300 characters, then an
/// ellipsis, with every hidden or control character turned into a space.
pub(crate) fn server_text(text: &str) -> String {
    cut(text, MAX_SERVER_TEXT)
}

/// `text` as [`server_text`] makes it, kept to `max` characters.
pub(crate) fn cut(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let mut kept: String = chars
        .by_ref()
        .take(max)
        .map(|c| if is_hidden_char(c) { ' ' } else { c })
        .collect();
    if chars.next().is_some() {
        kept.push('\u{2026}');
    }
    kept
}

/// One service of a schema and its methods.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct GrpcService {
    /// The service's full name, such as `echo.Echo`.
    pub name: String,
    /// Its methods in declared order.
    pub methods: Vec<GrpcMethodInfo>,
}

/// One method of a [`GrpcService`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct GrpcMethodInfo {
    /// The method's own name, such as `Unary`.
    pub name: String,
    /// The call path, `/echo.Echo/Unary`.
    pub path: String,
    /// Its streaming shape.
    pub kind: GrpcMethodType,
}

/// The services and message types of one or more `.proto` files, as a descriptor pool.
#[derive(Clone)]
#[non_exhaustive]
pub struct GrpcSchema {
    pool: DescriptorPool,
}

/// Why a schema could not be built.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum GrpcSchemaError {
    /// The bytes were not a valid encoded `FileDescriptorSet`.
    #[error("the descriptor set could not be read: {message}")]
    Descriptor {
        /// The decoder's reason.
        message: String,
    },
    /// A file declares protobuf editions.
    #[error("`{file}` uses protobuf editions, which aren't supported yet")]
    Editions {
        /// The file's name.
        file: String,
    },
    /// A file declares a syntax other than proto2 or proto3.
    #[error("`{file}` has a protobuf syntax that isn't supported")]
    UnknownSyntax {
        /// The file's name.
        file: String,
    },
    /// Two files share a name but differ.
    #[error("two different files are {}", shared_name(file))]
    Duplicate {
        /// The shared name, empty when both have none.
        file: String,
    },
    /// The schema holds more files than allowed.
    #[error("the schema has more than {max} files")]
    TooManyFiles {
        /// The cap.
        max: usize,
    },
    /// The schema's files are larger in total than allowed.
    #[error("the schema's files are larger than {} MiB in total", max >> 20)]
    TooLarge {
        /// The cap in bytes.
        max: u64,
    },
    /// The server lists more services than allowed.
    #[error("the server lists more than {max} services")]
    TooManyServices {
        /// The cap.
        max: usize,
    },
    /// A file imports a file the schema does not hold.
    #[error("the schema has no file `{file}`")]
    MissingFile {
        /// The import's name.
        file: String,
    },
    /// A file imports itself, directly or through other files.
    #[error("`{file}` imports itself through its imports")]
    Cycle {
        /// A file on the cycle.
        file: String,
    },
    /// A chain of imports is longer than allowed.
    #[error("the schema's imports nest more than {max} files deep")]
    TooDeep {
        /// The cap.
        max: usize,
    },
    /// The server offers neither reflection version.
    #[error("the server doesn't offer reflection; add the .proto files in collection settings")]
    NoReflection,
    /// Reflection failed for a reason other than the server not offering it.
    #[error("reflection failed: {message}")]
    Reflection {
        /// The status message or the server's reason.
        message: String,
        /// The short line when the server could not be reached at all.
        reach: Option<ReachFailure>,
    },
    /// The executor refused to send the reflection request; nothing was sent.
    #[error("{0}")]
    Refused(ExecError),
    /// The server did not answer a reflection request within the timeout.
    #[error("the server did not answer a reflection request in time")]
    ReflectionTimeout,
    /// A proto file or import path names a place outside the collection.
    #[error("`{key}` names a file outside the collection")]
    Outside {
        /// The key that names it, such as `grpc.protoFilePath`.
        key: String,
    },
    /// The proto file is under none of the import roots.
    #[error("`{file}` was not found")]
    ProtoMissing {
        /// The file's collection-relative path.
        file: String,
    },
    /// A proto file is larger than one file may be.
    #[error("`{file}` is larger than {} MiB", max >> 20)]
    FileTooLarge {
        /// The file's collection-relative path.
        file: String,
        /// The cap in bytes.
        max: u64,
    },
    /// A proto file could not be read or compiled.
    #[error("`{file}`{}: {reason}", line.map(|n| format!(" line {n}")).unwrap_or_default())]
    ProtoFile {
        /// The file's collection-relative path.
        file: String,
        /// The line the problem was found on, when known.
        line: Option<u32>,
        /// A fixed reason, never text taken from a file.
        reason: String,
    },
}

impl GrpcSchemaError {
    /// The short line for a reflection that could not reach the server; `None` otherwise.
    pub fn reach_failure(&self) -> Option<&ReachFailure> {
        match self {
            GrpcSchemaError::Reflection { reach, .. } => reach.as_ref(),
            _ => None,
        }
    }
}

/// How a duplicate's shared name reads: quoted, or `unnamed` when it is empty.
fn shared_name(file: &str) -> String {
    if file.is_empty() {
        "unnamed".to_owned()
    } else {
        format!("named `{file}`")
    }
}

impl GrpcSchema {
    /// Reads an encoded `FileDescriptorSet` (as `protoc --descriptor_set_out` writes).
    ///
    /// # Errors
    /// [`GrpcSchemaError::Descriptor`] when the bytes do not decode or the files do not link,
    /// and the other variants when the files fail the syntax, duplicate, count, import, cycle
    /// or depth checks.
    pub fn from_descriptor_set(bytes: &[u8]) -> Result<GrpcSchema, GrpcSchemaError> {
        let set = FileDescriptorSet::decode(bytes).map_err(|e| GrpcSchemaError::Descriptor {
            message: server_text(&e.to_string()),
        })?;
        Self::from_files(set.file)
    }

    /// Checks syntax, duplicates, count, missing imports, cycles and depth, then builds the
    /// pool with dependencies first.
    pub(crate) fn from_files(
        files: Vec<FileDescriptorProto>,
    ) -> Result<GrpcSchema, GrpcSchemaError> {
        // prost-reflect panics on a syntax it does not know, so syntax is refused first.
        for file in &files {
            match file.syntax.as_deref() {
                None | Some("proto2" | "proto3") => {}
                Some("editions") => {
                    return Err(GrpcSchemaError::Editions {
                        file: server_text(file.name()),
                    });
                }
                Some(_) => {
                    return Err(GrpcSchemaError::UnknownSyntax {
                        file: server_text(file.name()),
                    });
                }
            }
        }
        // An option value nested deeply enough overflows prost-reflect's stack, which no
        // catch_unwind can catch, so it is refused before the pool is built.
        if files.iter().any(option_too_deep) {
            return Err(GrpcSchemaError::Descriptor {
                message: OPTION_TOO_DEEP.to_owned(),
            });
        }
        // An identical repeat is harmless and dropped; the same name with other content is not.
        let mut order: Vec<String> = Vec::new();
        let mut by_name: HashMap<String, FileDescriptorProto> = HashMap::new();
        for file in files {
            match by_name.get(file.name()) {
                Some(seen) if *seen == file => {}
                Some(_) => {
                    return Err(GrpcSchemaError::Duplicate {
                        file: server_text(file.name()),
                    });
                }
                None => {
                    order.push(file.name().to_owned());
                    by_name.insert(file.name().to_owned(), file);
                }
            }
        }
        if by_name.len() > MAX_FILES {
            return Err(GrpcSchemaError::TooManyFiles { max: MAX_FILES });
        }
        for name in &order {
            if let Some(dep) = by_name[name]
                .dependency
                .iter()
                .find(|d| !by_name.contains_key(*d))
            {
                return Err(GrpcSchemaError::MissingFile {
                    file: server_text(dep),
                });
            }
        }
        let sorted = ImportWalk::new(&by_name).sort(&order)?;
        let set = FileDescriptorSet {
            file: sorted
                .into_iter()
                .filter_map(|name| by_name.remove(&name))
                .collect(),
        };
        // The checks above cover the panics known in prost-reflect; this net catches the rest.
        match catch_unwind(AssertUnwindSafe(|| {
            DescriptorPool::from_file_descriptor_set(set)
        })) {
            Ok(Ok(pool)) => {
                check_pool(&pool)?;
                Ok(GrpcSchema { pool })
            }
            Ok(Err(e)) => Err(GrpcSchemaError::Descriptor {
                message: server_text(&e.to_string()),
            }),
            Err(_) => Err(GrpcSchemaError::Descriptor {
                message: "the descriptors could not be read".to_owned(),
            }),
        }
    }

    /// Services sorted by full name, methods in declared order, `grpc.reflection.*` left out.
    pub fn services(&self) -> Vec<GrpcService> {
        let mut services: Vec<GrpcService> = self
            .pool
            .services()
            .filter(|s| !s.full_name().starts_with("grpc.reflection."))
            .map(|s| GrpcService {
                name: s.full_name().to_owned(),
                methods: s
                    .methods()
                    .map(|m| GrpcMethodInfo {
                        path: format!("/{}/{}", s.full_name(), m.name()),
                        name: m.name().to_owned(),
                        kind: kind_of(&m),
                    })
                    .collect(),
            })
            .collect();
        services.sort_by(|a, b| a.name.cmp(&b.name));
        services
    }

    /// The shape of `rpc` (`/package.Service/Method`, leading `/` optional); None when absent.
    pub fn method_type(&self, rpc: &str) -> Option<GrpcMethodType> {
        self.method(rpc).map(|m| kind_of(&m))
    }

    /// The descriptor of `rpc`: the service's full name, a `/`, then the method's name.
    pub(crate) fn method(&self, rpc: &str) -> Option<MethodDescriptor> {
        let path = rpc.strip_prefix('/').unwrap_or(rpc);
        let (service, method) = path.split_once('/')?;
        self.pool
            .get_service_by_name(service)?
            .methods()
            .find(|m| m.name() == method)
    }

    /// Pretty-printed JSON for `rpc`'s input type that `message_from_json` accepts: an object,
    /// or the string, bare value or array a well-known type such as `Timestamp` is written as.
    /// None when the schema lacks `rpc` or the input is `Any`, whose payload cannot be guessed.
    pub fn example_json(&self, rpc: &str) -> Option<String> {
        let input = self.method(rpc)?.input();
        // The outer object's `{`, newline and `}` are the only bytes no field is charged for.
        let mut walk = Walk {
            path: Vec::new(),
            levels: 0,
            left: EXAMPLE_BUDGET - 3,
        };
        match kind_example(&Kind::Message(input), &mut walk) {
            Example::Value(value) => serde_json::to_string_pretty(&value).ok(),
            _ => None,
        }
    }
}

/// The longest one part of a service, method or package name may be, and a JSON name.
const MAX_NAME: usize = 128;

/// Refuses a built pool that prost-reflect would accept but then panic on, or whose names
/// would reach the user unchecked. prost-reflect does not validate map entries and `expect`s
/// their key and value fields; it does not validate identifiers either.
fn check_pool(pool: &DescriptorPool) -> Result<(), GrpcSchemaError> {
    let refuse = |message: String| Err(GrpcSchemaError::Descriptor { message });
    for message in pool.all_messages() {
        if message.is_map_entry() && !usable_map_entry(&message) {
            return refuse(format!(
                "map entry `{}` has no usable key or value field",
                server_text(message.full_name())
            ));
        }
        for field in message.fields() {
            let json = field.json_name();
            if json.chars().count() > MAX_NAME || json.chars().any(is_hidden_char) {
                return refuse(format!(
                    "field `{}` has an unusable JSON name",
                    server_text(field.full_name())
                ));
            }
        }
    }
    // An extension's JSON name is its full name in brackets, so each part must be a name.
    for extension in pool.all_extensions() {
        if !extension.full_name().split('.').all(is_identifier) {
            return refuse(format!(
                "extension `{}` has an unusable JSON name",
                server_text(extension.full_name())
            ));
        }
    }
    // Enum value names are written into examples, so they are held to the same rule.
    let enum_values = pool
        .all_enums()
        .flat_map(|e| e.values().collect::<Vec<_>>());
    let names = pool
        .services()
        .flat_map(|s| {
            let methods: Vec<String> = s.methods().map(|m| m.name().to_owned()).collect();
            std::iter::once(s.full_name().to_owned()).chain(methods)
        })
        .chain(enum_values.map(|v| v.name().to_owned()));
    for name in names {
        if !name.split('.').all(is_identifier) {
            return refuse(format!(
                "`{}` is not a valid protobuf name",
                server_text(&name)
            ));
        }
    }
    Ok(())
}

/// A map entry as protoc writes one: exactly a singular key numbered 1 of an integer, bool or
/// string type, and a singular value numbered 2.
fn usable_map_entry(entry: &MessageDescriptor) -> bool {
    let singular = |f: &FieldDescriptor| !f.is_list() && !f.is_map();
    let key_ok = entry.get_field(1).is_some_and(|key| {
        singular(&key)
            && !matches!(
                key.kind(),
                Kind::Double | Kind::Float | Kind::Bytes | Kind::Enum(_) | Kind::Message(_)
            )
    });
    let value_ok = entry.get_field(2).is_some_and(|value| singular(&value));
    key_ok && value_ok && entry.fields().len() == 2
}

/// One part of a protobuf name: a letter or `_`, then letters, digits or `_`, at most
/// [`MAX_NAME`] characters.
fn is_identifier(part: &str) -> bool {
    let mut chars = part.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && part.len() <= MAX_NAME
}

/// What a single (non-repeated) value of some type looks like in an example.
enum Example {
    Value(Value),
    /// A message type already being expanded higher up, written as an empty container.
    Recursive,
    /// A type left out of the example (`Any`, whose payload type cannot be guessed).
    Omit,
}

/// The state of one example walk: the message types being expanded, how many JSON objects and
/// arrays enclose the line being written, and how many more bytes of output the example may
/// grow by. Shared message types can fan out exponentially within a tiny descriptor, so the
/// depth cap alone does not bound the size.
struct Walk {
    path: Vec<String>,
    levels: usize,
    left: usize,
}

impl Walk {
    /// Charges `field`'s own lines: its name with a scalar value, or with the open and close of
    /// a container, each indented two spaces per enclosing level. False once the budget is spent.
    fn spend(&mut self, field: &FieldDescriptor) -> bool {
        let enum_name = match field.kind() {
            Kind::Enum(e) => e.values().next().map_or(0, |v| v.name().len()),
            _ => 0,
        };
        self.take(64 + field.json_name().len() + enum_name + 4 * self.levels)
    }

    /// Charges one list or map element, a level deeper than its field: a scalar with a map's
    /// key, or the open and close of a message. False once the budget is spent.
    fn spend_element(&mut self) -> bool {
        self.take(64 + 4 * (self.levels + 1))
    }

    fn take(&mut self, cost: usize) -> bool {
        match self.left.checked_sub(cost) {
            Some(left) => {
                self.left = left;
                true
            }
            None => {
                self.left = 0;
                false
            }
        }
    }
}

/// A message's fields in declared order under their JSON names, each with its zero example.
/// Only the first member of a real oneof appears, since setting two would be refused. Fields
/// past the size budget are left out, which keeps the example valid input.
fn message_example(message: &MessageDescriptor, walk: &mut Walk) -> Value {
    let mut object = Map::new();
    if walk.path.len() + 1 >= MAX_EXAMPLE_DEPTH {
        return Value::Object(object);
    }
    walk.path.push(message.full_name().to_owned());
    walk.levels += 1;
    for field in message.fields() {
        let later_oneof_member = field.containing_oneof().is_some_and(|oneof| {
            !oneof.is_synthetic() && oneof.fields().next().is_some_and(|first| first != field)
        });
        if later_oneof_member || !walk.spend(&field) {
            continue;
        }
        if let Some(value) = field_example(&field, walk) {
            object.insert(field.json_name().to_owned(), value);
        }
    }
    walk.levels -= 1;
    walk.path.pop();
    Value::Object(object)
}

/// A field's example: a map is one zero-keyed entry, a list one element, and a type already on
/// the path an empty container so recursive messages stay finite. A list or map whose element
/// no longer fits the budget is written empty.
fn field_example(field: &FieldDescriptor, walk: &mut Walk) -> Option<Value> {
    if field.is_map() {
        let Kind::Message(entry) = field.kind() else {
            return None;
        };
        if !walk.spend_element() {
            return Some(Value::Object(Map::new()));
        }
        let key = map_key_example(&entry.map_entry_key_field().kind());
        walk.levels += 1;
        let value = kind_example(&entry.map_entry_value_field().kind(), walk);
        walk.levels -= 1;
        return match value {
            Example::Value(value) => Some(Value::Object(Map::from_iter([(key, value)]))),
            Example::Recursive => Some(Value::Object(Map::new())),
            Example::Omit => None,
        };
    }
    if field.is_list() {
        if !walk.spend_element() {
            return Some(Value::Array(Vec::new()));
        }
        walk.levels += 1;
        let element = kind_example(&field.kind(), walk);
        walk.levels -= 1;
        return match element {
            Example::Value(value) => Some(Value::Array(vec![value])),
            Example::Recursive => Some(Value::Array(Vec::new())),
            Example::Omit => None,
        };
    }
    match kind_example(&field.kind(), walk) {
        Example::Value(value) => Some(value),
        Example::Recursive => Some(Value::Object(Map::new())),
        Example::Omit => None,
    }
}

/// JSON object keys are strings, so a map's zero key is written as text.
fn map_key_example(kind: &Kind) -> String {
    match kind {
        Kind::Bool => "false".to_owned(),
        Kind::String => String::new(),
        _ => "0".to_owned(),
    }
}

/// The zero example of one value of `kind`, with 64-bit integers as strings as proto3 JSON
/// writes them. Well-known types are matched by name before any expansion.
fn kind_example(kind: &Kind, walk: &mut Walk) -> Example {
    let value = match kind {
        Kind::Double | Kind::Float => Value::from(0.0_f64),
        Kind::Int32 | Kind::Uint32 | Kind::Sint32 | Kind::Fixed32 | Kind::Sfixed32 => {
            Value::from(0)
        }
        Kind::Int64 | Kind::Uint64 | Kind::Sint64 | Kind::Fixed64 | Kind::Sfixed64 => {
            Value::from("0")
        }
        Kind::Bool => Value::Bool(false),
        Kind::String | Kind::Bytes => Value::from(""),
        Kind::Enum(e) if e.full_name() == "google.protobuf.NullValue" => Value::Null,
        Kind::Enum(e) => e
            .values()
            .next()
            .map_or(Value::from(0), |v| Value::from(v.name())),
        Kind::Message(m) => {
            if let Some(known) = well_known_example(m.full_name()) {
                return known;
            }
            if walk.path.iter().any(|name| name == m.full_name()) {
                return Example::Recursive;
            }
            message_example(m, walk)
        }
    };
    Example::Value(value)
}

/// The JSON forms of the well-known types that do not read as plain messages.
fn well_known_example(full_name: &str) -> Option<Example> {
    let value = match full_name {
        "google.protobuf.Any" => return Some(Example::Omit),
        "google.protobuf.Timestamp" => Value::from("1970-01-01T00:00:00Z"),
        "google.protobuf.Duration" => Value::from("0s"),
        "google.protobuf.Struct" | "google.protobuf.Empty" => Value::Object(Map::new()),
        "google.protobuf.Value" => Value::Null,
        "google.protobuf.ListValue" => Value::Array(Vec::new()),
        "google.protobuf.FieldMask"
        | "google.protobuf.StringValue"
        | "google.protobuf.BytesValue" => Value::from(""),
        "google.protobuf.DoubleValue" | "google.protobuf.FloatValue" => Value::from(0.0_f64),
        "google.protobuf.Int32Value" | "google.protobuf.UInt32Value" => Value::from(0),
        "google.protobuf.Int64Value" | "google.protobuf.UInt64Value" => Value::from("0"),
        "google.protobuf.BoolValue" => Value::Bool(false),
        _ => return None,
    };
    Some(Example::Value(value))
}

/// A method's streaming shape from its two streaming flags.
fn kind_of(method: &MethodDescriptor) -> GrpcMethodType {
    match (method.is_client_streaming(), method.is_server_streaming()) {
        (false, false) => GrpcMethodType::Unary,
        (false, true) => GrpcMethodType::ServerStreaming,
        (true, false) => GrpcMethodType::ClientStreaming,
        (true, true) => GrpcMethodType::BidiStreaming,
    }
}

/// Where a file stands in the import walk: on the current path, or finished with its depth.
#[derive(Clone, Copy)]
enum Mark {
    OnPath,
    Done(usize),
}

/// One depth-first walk over the imports that finds cycles, measures depth and yields the files
/// with every import before its importer. It gives up once a path passes [`MAX_DEPTH`], so the
/// recursion never goes deeper than that however long a chain is.
struct ImportWalk<'a> {
    files: &'a HashMap<String, FileDescriptorProto>,
    marks: HashMap<&'a str, Mark>,
    sorted: Vec<String>,
}

impl<'a> ImportWalk<'a> {
    fn new(files: &'a HashMap<String, FileDescriptorProto>) -> Self {
        Self {
            files,
            marks: HashMap::new(),
            sorted: Vec::new(),
        }
    }

    fn sort(mut self, order: &'a [String]) -> Result<Vec<String>, GrpcSchemaError> {
        for name in order {
            self.visit(name, 1)?;
        }
        Ok(self.sorted)
    }

    /// Visits `name` reached by a path of `path_len` files (itself included); returns its depth.
    fn visit(&mut self, name: &'a str, path_len: usize) -> Result<usize, GrpcSchemaError> {
        match self.marks.get(name) {
            Some(Mark::OnPath) => {
                return Err(GrpcSchemaError::Cycle {
                    file: server_text(name),
                });
            }
            Some(Mark::Done(depth)) => return Ok(*depth),
            None => {}
        }
        if path_len > MAX_DEPTH {
            return Err(GrpcSchemaError::TooDeep { max: MAX_DEPTH });
        }
        self.marks.insert(name, Mark::OnPath);
        let mut depth = 1;
        let files = self.files;
        for dep in &files[name].dependency {
            depth = depth.max(1 + self.visit(dep, path_len + 1)?);
        }
        if depth > MAX_DEPTH {
            return Err(GrpcSchemaError::TooDeep { max: MAX_DEPTH });
        }
        self.marks.insert(name, Mark::Done(depth));
        self.sorted.push(name.to_owned());
        Ok(depth)
    }
}

impl fmt::Debug for GrpcSchema {
    // The file names identify a schema; its full descriptors would flood any log.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let files: Vec<String> = self
            .pool
            .files()
            .map(|file| file.name().to_owned())
            .collect();
        f.debug_struct("GrpcSchema").field("files", &files).finish()
    }
}

/// Why a file with an over-deep option value is refused.
pub(crate) const OPTION_TOO_DEEP: &str = "an option value is nested too deeply";

/// Whether any text-format option value in `file`, at every place prost-reflect reads one,
/// nests more than [`MAX_OPTION_DEPTH`] brackets.
pub(crate) fn option_too_deep(file: &FileDescriptorProto) -> bool {
    option_lists(file)
        .into_iter()
        .flatten()
        .filter_map(|o| o.aggregate_value.as_deref())
        .any(|value| nests_deeper(value, MAX_OPTION_DEPTH))
}

/// Whether one option's source `text` nests more than [`MAX_OPTION_DEPTH`] brackets.
pub(crate) fn option_text_too_deep(text: &str) -> bool {
    nests_deeper(text, MAX_OPTION_DEPTH)
}

/// Every `uninterpreted_option` list in `file`; nested messages are walked with a work list.
fn option_lists(file: &FileDescriptorProto) -> Vec<&[UninterpretedOption]> {
    macro_rules! opts {
        ($owner:expr) => {
            $owner
                .options
                .as_ref()
                .map(|o| o.uninterpreted_option.as_slice())
        };
    }
    fn fields<'a>(lists: &mut Vec<&'a [UninterpretedOption]>, fields: &'a [FieldDescriptorProto]) {
        lists.extend(fields.iter().filter_map(|f| opts!(f)));
    }
    fn enums<'a>(lists: &mut Vec<&'a [UninterpretedOption]>, enums: &'a [EnumDescriptorProto]) {
        for e in enums {
            lists.extend(opts!(e));
            lists.extend(e.value.iter().filter_map(|v| opts!(v)));
        }
    }
    let mut lists = Vec::new();
    lists.extend(opts!(file));
    fields(&mut lists, &file.extension);
    enums(&mut lists, &file.enum_type);
    for service in &file.service {
        lists.extend(opts!(service));
        lists.extend(service.method.iter().filter_map(|m| opts!(m)));
    }
    let mut messages: Vec<&DescriptorProto> = file.message_type.iter().collect();
    while let Some(message) = messages.pop() {
        lists.extend(opts!(message));
        fields(&mut lists, &message.field);
        fields(&mut lists, &message.extension);
        enums(&mut lists, &message.enum_type);
        lists.extend(message.extension_range.iter().filter_map(|r| opts!(r)));
        lists.extend(message.oneof_decl.iter().filter_map(|o| opts!(o)));
        messages.extend(&message.nested_type);
    }
    lists
}

/// Whether `text` opens more than `max` brackets at once, outside quoted strings (with
/// backslash escapes) and `#` comments, as prost-reflect's text-format lexer reads them.
fn nests_deeper(text: &str, max: usize) -> bool {
    let mut depth = 0usize;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '{' | '<' | '[' => {
                depth += 1;
                if depth > max {
                    return true;
                }
            }
            '}' | '>' | ']' => depth = depth.saturating_sub(1),
            '"' | '\'' => {
                while let Some(next) = chars.next() {
                    if next == '\\' {
                        chars.next();
                    } else if next == c {
                        break;
                    }
                }
            }
            '#' => {
                for next in chars.by_ref() {
                    if next == '\n' {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grpc::codec::message_from_json;
    use serde_json::{Value, json};

    const EX: &str = r#"syntax = "proto3";
package ex;
import "google/protobuf/timestamp.proto";
import "google/protobuf/duration.proto";
import "google/protobuf/struct.proto";
import "google/protobuf/wrappers.proto";
import "google/protobuf/any.proto";
enum Color { COLOR_UNSPECIFIED = 0; RED = 1; }
message Inner { string note = 1; }
message Tree { string name = 1; repeated Tree children = 2; Tree parent = 3; }
message Req {
  string user_id = 1; int32 n32 = 2; int64 n64 = 3; uint64 u64 = 4; bool flag = 5;
  double ratio = 6; bytes blob = 7; Color color = 8; Inner inner = 9;
  repeated string tags = 10; map<string, int32> counts = 11;
  oneof pick { string first = 12; int32 second = 13; }
  google.protobuf.Timestamp at = 14; google.protobuf.Duration wait = 15;
  google.protobuf.Struct extra = 16; google.protobuf.StringValue maybe = 17;
  google.protobuf.Any any = 18; Tree tree = 19; optional string opt = 20;
}
message Res {}
service Ex { rpc Do(Req) returns (Res); }
"#;

    fn schema_of(text: &str) -> GrpcSchema {
        let dir = tempfile::TempDir::new().expect("tempdir");
        std::fs::write(dir.path().join("ex.proto"), text).expect("write");
        let set = protox::compile(["ex.proto"], [dir.path()]).expect("compiles");
        GrpcSchema::from_descriptor_set(&set.encode_to_vec()).expect("schema")
    }

    fn ex() -> GrpcSchema {
        schema_of(EX)
    }

    /// The example for `rpc`, after checking the codec takes it as that method's input.
    fn accepted_example(schema: &GrpcSchema, rpc: &str) -> String {
        let text = schema.example_json(rpc).expect("example");
        let input = schema.method(rpc).expect("method").input();
        message_from_json(&input, &text).expect("accepted");
        text
    }

    /// How many objects or arrays deep `value` nests, a scalar being 0.
    fn nesting(value: &Value) -> usize {
        match value {
            Value::Object(map) => 1 + map.values().map(nesting).max().unwrap_or(0),
            Value::Array(items) => 1 + items.iter().map(nesting).max().unwrap_or(0),
            _ => 0,
        }
    }

    #[test]
    fn every_field_kind_gets_its_zero_example() {
        let text = ex().example_json("/ex.Ex/Do").expect("example");
        let got: Value = serde_json::from_str(&text).expect("json");
        let want = json!({
            "userId": "", "n32": 0, "n64": "0", "u64": "0", "flag": false, "ratio": 0.0,
            "blob": "", "color": "COLOR_UNSPECIFIED", "inner": {"note": ""}, "tags": [""],
            "counts": {"": 0}, "first": "", "at": "1970-01-01T00:00:00Z", "wait": "0s",
            "extra": {}, "maybe": "", "tree": {"name": "", "children": [], "parent": {}},
            "opt": ""
        });
        assert_eq!(got, want);
        assert!(
            text.starts_with("{\n  \"userId\": \"\",\n  \"n32\": 0,"),
            "{text}"
        );
    }

    #[test]
    fn the_example_is_accepted_as_the_methods_input() {
        let schema = ex();
        let text = schema.example_json("/ex.Ex/Do").expect("example");
        let input = schema.method("/ex.Ex/Do").expect("method").input();
        message_from_json(&input, &text).expect("accepted");
    }

    #[test]
    fn an_unknown_method_has_no_example() {
        assert_eq!(ex().example_json("/ex.Ex/Nope"), None);
    }

    #[test]
    fn a_fanning_schema_gives_a_bounded_example() {
        // Each level holds two fields of the next, so a full expansion would be 2^32 values.
        let mut text = String::from("syntax = \"proto3\";\npackage ex;\n");
        for i in 0..32 {
            let next = i + 1;
            text.push_str(&format!(
                "message M{i} {{ M{next} a = 1; M{next} b = 2; }}\n"
            ));
        }
        text.push_str("message M32 { string s = 1; }\nservice Ex { rpc Do(M0) returns (M32); }\n");
        let example = accepted_example(&schema_of(&text), "/ex.Ex/Do");
        assert!(example.len() < 256 * 1024, "{} bytes", example.len());
    }

    #[test]
    fn repeated_and_map_fields_keep_the_example_within_its_budget() {
        // Each level holds a list and a map of the next, so every element adds a nesting
        // level of indentation on top of its field's.
        let mut text = String::from("syntax = \"proto3\";\npackage ex;\n");
        for i in 0..32 {
            let next = i + 1;
            text.push_str(&format!(
                "message M{i} {{ repeated M{next} a = 1; map<string, M{next}> b = 2; }}\n"
            ));
        }
        text.push_str("message M32 { string s = 1; }\nservice Ex { rpc Do(M0) returns (M32); }\n");
        let example = accepted_example(&schema_of(&text), "/ex.Ex/Do");
        assert!(example.len() <= EXAMPLE_BUDGET, "{} bytes", example.len());
    }

    #[test]
    fn an_any_input_has_no_example() {
        let schema = schema_of(
            r#"syntax = "proto3";
package ex;
import "google/protobuf/any.proto";
message Res {}
service Ex { rpc Do(google.protobuf.Any) returns (Res); }
"#,
        );
        assert_eq!(schema.example_json("/ex.Ex/Do"), None);
    }

    /// A schema with one method per well-known input type, each named after its type.
    const WELL_KNOWN: &str = r#"syntax = "proto3";
package ex;
import "google/protobuf/timestamp.proto";
import "google/protobuf/duration.proto";
import "google/protobuf/wrappers.proto";
import "google/protobuf/struct.proto";
import "google/protobuf/field_mask.proto";
import "google/protobuf/empty.proto";
service Ex {
  rpc Timestamp(google.protobuf.Timestamp) returns (google.protobuf.Empty);
  rpc Duration(google.protobuf.Duration) returns (google.protobuf.Empty);
  rpc DoubleValue(google.protobuf.DoubleValue) returns (google.protobuf.Empty);
  rpc FloatValue(google.protobuf.FloatValue) returns (google.protobuf.Empty);
  rpc Int64Value(google.protobuf.Int64Value) returns (google.protobuf.Empty);
  rpc UInt64Value(google.protobuf.UInt64Value) returns (google.protobuf.Empty);
  rpc Int32Value(google.protobuf.Int32Value) returns (google.protobuf.Empty);
  rpc UInt32Value(google.protobuf.UInt32Value) returns (google.protobuf.Empty);
  rpc BoolValue(google.protobuf.BoolValue) returns (google.protobuf.Empty);
  rpc StringValue(google.protobuf.StringValue) returns (google.protobuf.Empty);
  rpc BytesValue(google.protobuf.BytesValue) returns (google.protobuf.Empty);
  rpc Value(google.protobuf.Value) returns (google.protobuf.Empty);
  rpc ListValue(google.protobuf.ListValue) returns (google.protobuf.Empty);
  rpc FieldMask(google.protobuf.FieldMask) returns (google.protobuf.Empty);
  rpc Struct(google.protobuf.Struct) returns (google.protobuf.Empty);
  rpc Empty(google.protobuf.Empty) returns (google.protobuf.Empty);
}
"#;

    fn well_known_example(method: &str) -> String {
        accepted_example(&schema_of(WELL_KNOWN), &format!("/ex.Ex/{method}"))
    }

    #[test]
    fn a_timestamp_or_duration_input_has_a_string_example() {
        assert_eq!(well_known_example("Timestamp"), "\"1970-01-01T00:00:00Z\"");
        assert_eq!(well_known_example("Duration"), "\"0s\"");
    }

    #[test]
    fn a_wrapper_input_has_a_bare_value_example() {
        for (method, example) in [
            ("DoubleValue", "0.0"),
            ("FloatValue", "0.0"),
            ("Int64Value", "\"0\""),
            ("UInt64Value", "\"0\""),
            ("Int32Value", "0"),
            ("UInt32Value", "0"),
            ("BoolValue", "false"),
            ("StringValue", "\"\""),
            ("BytesValue", "\"\""),
        ] {
            assert_eq!(well_known_example(method), example, "{method}");
        }
    }

    #[test]
    fn a_value_list_value_or_field_mask_input_has_an_example_in_its_json_form() {
        assert_eq!(well_known_example("Value"), "null");
        assert_eq!(well_known_example("ListValue"), "[]");
        assert_eq!(well_known_example("FieldMask"), "\"\"");
    }

    #[test]
    fn a_struct_or_empty_input_has_an_empty_object_example() {
        assert_eq!(well_known_example("Struct"), "{}");
        assert_eq!(well_known_example("Empty"), "{}");
    }

    #[test]
    fn a_long_chain_stops_expanding_at_the_depth_cap() {
        let mut text = String::from("syntax = \"proto3\";\npackage ex;\n");
        for i in 0..40 {
            text.push_str(&format!("message L{i} {{ L{} next = 1; }}\n", i + 1));
        }
        text.push_str("message L40 { string s = 1; }\nservice Ex { rpc Do(L0) returns (L40); }\n");
        let example = accepted_example(&schema_of(&text), "/ex.Ex/Do");
        let value: Value = serde_json::from_str(&example).expect("json");
        assert_eq!(nesting(&value), MAX_EXAMPLE_DEPTH);
    }

    #[test]
    fn null_value_is_null_and_a_map_of_its_own_type_is_empty() {
        let schema = schema_of(
            r#"syntax = "proto3";
package ex;
import "google/protobuf/struct.proto";
message N { google.protobuf.NullValue n = 1; map<string, N> kids = 2; }
service Ex { rpc Do(N) returns (N); }
"#,
        );
        let example = accepted_example(&schema, "/ex.Ex/Do");
        let value: Value = serde_json::from_str(&example).expect("json");
        assert_eq!(value, json!({"n": null, "kids": {}}));
    }
}
