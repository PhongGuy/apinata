//! A gRPC schema compiled from the collection's `.proto` files with protox, every file read
//! through the collection's file scope.

use std::cell::RefCell;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use miette::Diagnostic as _;
use protox::Compiler;
use protox::file::{File, FileResolver, GoogleFileResolver};

use crate::file_access::{FileReadError, FileScope};
use crate::grpc::schema::{GrpcSchema, GrpcSchemaError, server_text};
use crate::grpc::source::Named;

/// The largest proto file read.
pub(crate) const MAX_FILE: u64 = 4 << 20;
/// The most proto bytes one compile reads in all.
pub(crate) const MAX_TOTAL: u64 = 16 << 20;

/// Compiles `file` and its imports, looked up under `import_paths` then the file's own
/// directory and read only through `scope`; runs on the blocking pool.
pub(crate) async fn compile(
    scope: FileScope,
    file: Named,
    import_paths: Vec<Named>,
) -> Result<GrpcSchema, GrpcSchemaError> {
    tokio::task::spawn_blocking(move || compile_blocking(scope, &file, &import_paths))
        .await
        .unwrap_or_else(|_| Err(compile_failed()))
}

fn compile_failed() -> GrpcSchemaError {
    GrpcSchemaError::Descriptor {
        message: "the proto files could not be compiled".to_owned(),
    }
}

/// One directory imports are looked up under, kept with the key that named it.
struct Root {
    dir: PathBuf,
    key: String,
}

/// What the resolver learns while protox drives it; read back once the compile ends.
#[derive(Default)]
struct Seen {
    total: u64,
    /// Each opened name's collection-relative path and text.
    files: HashMap<String, (String, String)>,
    /// The first file refused by our own checks, which outranks protox's error.
    refusal: Option<GrpcSchemaError>,
    main_opened: bool,
}

struct Resolver {
    scope: FileScope,
    roots: Vec<Root>,
    main_shown: String,
    google: GoogleFileResolver,
    seen: Rc<RefCell<Seen>>,
}

fn compile_blocking(
    scope: FileScope,
    file: &Named,
    import_paths: &[Named],
) -> Result<GrpcSchema, GrpcSchemaError> {
    let main = normalize(Path::new(&file.path));
    // Enabled import paths come first, then the proto file's own directory.
    let mut roots: Vec<Root> = import_paths
        .iter()
        .map(|p| Root {
            dir: normalize(Path::new(&p.path)),
            key: p.key.clone(),
        })
        .collect();
    roots.push(Root {
        dir: main.parent().map(Path::to_path_buf).unwrap_or_default(),
        key: file.key.clone(),
    });
    let seen = Rc::new(RefCell::new(Seen::default()));
    let resolver = Resolver {
        scope,
        roots,
        main_shown: server_text(&slashed(&main)),
        google: GoogleFileResolver::new(),
        seen: Rc::clone(&seen),
    };
    // protox builds a prost-reflect pool as it goes, so its panics are caught as the schema's are.
    let compiled = catch_unwind(AssertUnwindSafe(move || {
        let mut compiler = Compiler::with_file_resolver(resolver);
        compiler.include_imports(true);
        compiler.open_file(&main).map(|c| c.file_descriptor_set())
    }))
    .map_err(|_| compile_failed())?;
    let mut seen = seen.take();
    match compiled {
        Ok(set) => GrpcSchema::from_files(set.file),
        Err(e) => Err(seen
            .refusal
            .take()
            .unwrap_or_else(|| protox_error(&e, &seen))),
    }
}

/// protox's error as a fixed reason, the file it names and the line its first label points at.
fn protox_error(e: &protox::Error, seen: &Seen) -> GrpcSchemaError {
    let reason = if e.is_parse() {
        "it is not valid protobuf"
    } else if e.is_file_not_found() {
        "an import was not found"
    } else if e.is_io() {
        "it could not be read"
    } else {
        "it could not be compiled"
    };
    let opened = e.file().and_then(|name| seen.files.get(name));
    let line = opened.and_then(|(_, text)| {
        let offset = e.labels()?.next()?.offset();
        let before = text.as_bytes().get(..offset).unwrap_or(text.as_bytes());
        u32::try_from(before.iter().filter(|&&b| b == b'\n').count() + 1).ok()
    });
    let file = match (opened, e.file()) {
        (Some((shown, _)), _) => shown.clone(),
        (None, Some(name)) => server_text(name),
        (None, None) => String::new(),
    };
    GrpcSchemaError::ProtoFile {
        file,
        line,
        reason: reason.to_owned(),
    }
}

impl Resolver {
    /// Records `refusal` unless an earlier one stands, and fails protox's walk.
    fn refuse(&self, refusal: GrpcSchemaError) -> protox::Error {
        self.seen.borrow_mut().refusal.get_or_insert(refusal);
        protox::Error::new("refused")
    }
}

impl FileResolver for Resolver {
    /// A path's name is its remainder under the first root holding it.
    fn resolve_path(&self, path: &Path) -> Option<String> {
        self.roots.iter().find_map(|root| {
            let rest = path.strip_prefix(&root.dir).ok()?;
            (!rest.as_os_str().is_empty()).then(|| slashed(rest))
        })
    }

    fn open_file(&self, name: &str) -> Result<File, protox::Error> {
        let main = !std::mem::replace(&mut self.seen.borrow_mut().main_opened, true);
        for root in &self.roots {
            let path = normalize(&root.dir.join(name));
            let shown = server_text(&slashed(&path));
            let bytes = match self.scope.read_limited(&path, MAX_FILE + 1) {
                Ok(bytes) => bytes,
                Err(FileReadError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(FileReadError::Outside) => {
                    return Err(self.refuse(GrpcSchemaError::Outside {
                        key: root.key.clone(),
                    }));
                }
                Err(FileReadError::Io(_)) => {
                    return Err(self.refuse(GrpcSchemaError::ProtoFile {
                        file: shown,
                        line: None,
                        reason: "it could not be read".to_owned(),
                    }));
                }
            };
            let len = bytes.len() as u64;
            if len > MAX_FILE {
                return Err(self.refuse(GrpcSchemaError::FileTooLarge {
                    file: shown,
                    max: MAX_FILE,
                }));
            }
            let total = {
                let mut seen = self.seen.borrow_mut();
                seen.total += len;
                seen.total
            };
            if total > MAX_TOTAL {
                return Err(self.refuse(GrpcSchemaError::TooLarge { max: MAX_TOTAL }));
            }
            let Ok(text) = String::from_utf8(bytes) else {
                return Err(self.refuse(GrpcSchemaError::ProtoFile {
                    file: shown,
                    line: None,
                    reason: "it is not UTF-8 text".to_owned(),
                }));
            };
            // protox cannot parse editions, and naming them beats a parse error.
            if declares_edition(&text) {
                return Err(self.refuse(GrpcSchemaError::Editions { file: shown }));
            }
            let parsed = File::from_source(name, &text);
            self.seen
                .borrow_mut()
                .files
                .insert(name.to_owned(), (shown, text));
            return parsed;
        }
        if main {
            return Err(self.refuse(GrpcSchemaError::ProtoMissing {
                file: self.main_shown.clone(),
            }));
        }
        self.google.open_file(name)
    }
}

/// Whether the first statement, past whitespace and comments, is `edition`.
fn declares_edition(text: &str) -> bool {
    let mut rest = text;
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix("//") {
            rest = after.split_once('\n').map_or("", |(_, next)| next);
        } else if let Some(after) = rest.strip_prefix("/*") {
            rest = after.split_once("*/").map_or("", |(_, next)| next);
        } else {
            break;
        }
    }
    rest.strip_prefix("edition")
        .is_some_and(|after| !after.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
}

/// `path` with `.` dropped and `..` folded into the part before it where there is one.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir
                if matches!(out.components().next_back(), Some(Component::Normal(_))) =>
            {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// `path` with `/` between its parts, as protobuf names and the user's settings write it.
fn slashed(path: &Path) -> String {
    path.components()
        .map(|part| match part {
            Component::RootDir => "".into(),
            other => other.as_os_str().to_string_lossy(),
        })
        .collect::<Vec<_>>()
        .join("/")
}
