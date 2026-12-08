//! A gRPC schema compiled from the collection's `.proto` files with protox, every file read
//! through the collection's file scope.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Component, Path, PathBuf};

use miette::Diagnostic as _;
use prost_reflect::prost_types::FileDescriptorProto;
use protox::Compiler;
use protox::file::{File, FileResolver, GoogleFileResolver};

use crate::file_access::{FileReadError, FileScope};
use crate::grpc::schema::{
    GrpcSchema, GrpcSchemaError, MAX_DEPTH, MAX_FILES, OPTION_TOO_DEEP, option_text_too_deep,
    option_too_deep, server_text,
};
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

/// Each name read from disk mapped to its collection-relative path and text, for error lines.
type Texts = HashMap<String, (String, String)>;

/// Reads the proto file and walks its imports in protox's own order, so every read, cap and
/// refusal happens here and protox later sees only files that fit the depth and count caps.
struct Loader<'a> {
    scope: FileScope,
    roots: &'a [Root],
    google: GoogleFileResolver,
    total: u64,
    texts: Texts,
}

/// Serves the loaded files to protox; it never reads anything itself.
struct Served {
    main_name: String,
    files: HashMap<String, File>,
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
    // A file's name is its remainder under the first root holding it.
    let main_name = roots
        .iter()
        .find_map(|root| {
            let rest = main.strip_prefix(&root.dir).ok()?;
            (!rest.as_os_str().is_empty()).then(|| slashed(rest))
        })
        .unwrap_or_else(|| slashed(&main));
    let mut loader = Loader {
        scope,
        roots: &roots,
        google: GoogleFileResolver::new(),
        total: 0,
        texts: Texts::new(),
    };
    let files = loader.load(&main, &main_name, &file.key)?;
    let texts = loader.texts;
    let served = Served {
        main_name: main_name.clone(),
        files,
    };
    // protox builds a prost-reflect pool as it goes, so its panics are caught as the schema's are.
    let compiled = catch_unwind(AssertUnwindSafe(move || {
        let mut compiler = Compiler::with_file_resolver(served);
        compiler.include_imports(true);
        compiler
            .open_file(Path::new(&main_name))
            .map(|c| c.file_descriptor_set())
    }))
    .map_err(|_| compile_failed())?;
    match compiled {
        Ok(set) => GrpcSchema::from_files(set.file),
        Err(e) => Err(protox_error(&e, &texts)),
    }
}

/// protox's error as a fixed reason, the file it names and the line its first label points at.
fn protox_error(e: &protox::Error, texts: &Texts) -> GrpcSchemaError {
    let reason = if e.is_parse() {
        "it is not valid protobuf"
    } else if e.is_file_not_found() {
        "an import was not found"
    } else if e.is_io() {
        "it could not be read"
    } else {
        "it could not be compiled"
    };
    let opened = e.file().and_then(|name| texts.get(name));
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

impl Loader<'_> {
    /// The main file, read from its own path, and every file it imports by name.
    fn load(
        &mut self,
        main: &Path,
        main_name: &str,
        main_key: &str,
    ) -> Result<HashMap<String, File>, GrpcSchemaError> {
        let shown = server_text(&slashed(main));
        let Some(first) = self.read(main, main_name, main_key)? else {
            return Err(GrpcSchemaError::ProtoMissing { file: shown });
        };
        let mut done: HashMap<String, File> = HashMap::new();
        // Each frame is a file and the index of its next import, as protox's recursion holds
        // them, so the stack's height is protox's recursion depth.
        let mut stack: Vec<(String, File, usize)> = vec![(main_name.to_owned(), first, 0)];
        while let Some((_, file, next)) = stack.last_mut() {
            let Some(dep) = file.file_descriptor_proto().dependency.get(*next).cloned() else {
                if let Some((name, file, _)) = stack.pop() {
                    done.insert(name, file);
                }
                continue;
            };
            *next += 1;
            // A name on the stack is a cycle protox reports.
            if done.contains_key(&dep) || stack.iter().any(|(name, ..)| *name == dep) {
                continue;
            }
            if stack.len() >= MAX_DEPTH {
                return Err(GrpcSchemaError::TooDeep { max: MAX_DEPTH });
            }
            if done.len() + stack.len() >= MAX_FILES {
                return Err(GrpcSchemaError::TooManyFiles { max: MAX_FILES });
            }
            // protox walks in this same order, so it reaches this import first and names it at
            // its line; nothing past it needs reading.
            let Some(file) = self.import(&dep)? else {
                break;
            };
            stack.push((dep, file, 0));
        }
        done.extend(stack.into_iter().map(|(name, file, _)| (name, file)));
        Ok(done)
    }

    /// An import from the first root holding it, else a well-known file, else `None`.
    fn import(&mut self, name: &str) -> Result<Option<File>, GrpcSchemaError> {
        for root in self.roots {
            let path = normalize(&root.dir.join(name));
            if let Some(file) = self.read(&path, name, &root.key)? {
                return Ok(Some(file));
            }
        }
        let Ok(file) = self.google.open_file(name) else {
            return Ok(None);
        };
        if option_too_deep(file.file_descriptor_proto()) {
            return Err(GrpcSchemaError::Descriptor {
                message: OPTION_TOO_DEEP.to_owned(),
            });
        }
        Ok(Some(file))
    }

    /// The file at `path` parsed as `name`, or `None` when nothing is there; a link out is
    /// `Outside` under `key`.
    fn read(
        &mut self,
        path: &Path,
        name: &str,
        key: &str,
    ) -> Result<Option<File>, GrpcSchemaError> {
        let shown = server_text(&slashed(path));
        let refused = |reason: &str| GrpcSchemaError::ProtoFile {
            file: shown.clone(),
            line: None,
            reason: reason.to_owned(),
        };
        let bytes = match self.scope.read_limited(path, MAX_FILE + 1) {
            Ok(bytes) => bytes,
            Err(FileReadError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(None);
            }
            Err(FileReadError::Outside) => {
                return Err(GrpcSchemaError::Outside {
                    key: key.to_owned(),
                });
            }
            Err(FileReadError::Io(_)) => return Err(refused("it could not be read")),
        };
        let len = bytes.len() as u64;
        if len > MAX_FILE {
            return Err(GrpcSchemaError::FileTooLarge {
                file: shown,
                max: MAX_FILE,
            });
        }
        self.total += len;
        if self.total > MAX_TOTAL {
            return Err(GrpcSchemaError::TooLarge { max: MAX_TOTAL });
        }
        let Ok(text) = String::from_utf8(bytes) else {
            return Err(refused("it is not UTF-8 text"));
        };
        // protox cannot parse editions, and naming them beats a parse error.
        if declares_edition(&text) {
            return Err(GrpcSchemaError::Editions { file: shown });
        }
        let parsed = File::from_source(name, &text);
        self.texts.insert(name.to_owned(), (shown.clone(), text));
        let file = parsed.map_err(|e| protox_error(&e, &self.texts))?;
        if option_too_deep(file.file_descriptor_proto()) {
            let line = self
                .texts
                .get(name)
                .and_then(|(_, text)| deep_option_line(file.file_descriptor_proto(), text));
            return Err(GrpcSchemaError::ProtoFile {
                file: shown,
                line,
                reason: OPTION_TOO_DEEP.to_owned(),
            });
        }
        Ok(Some(file))
    }
}

impl FileResolver for Served {
    /// protox is only ever handed the main file's path.
    fn resolve_path(&self, _path: &Path) -> Option<String> {
        Some(self.main_name.clone())
    }

    fn open_file(&self, name: &str) -> Result<File, protox::Error> {
        self.files
            .get(name)
            .cloned()
            .ok_or_else(|| protox::Error::file_not_found(name))
    }
}

/// The 1-based line of the first option statement in `file` whose own source text nests too
/// deeply, found through the parser's source locations; None when it recorded none.
fn deep_option_line(file: &FileDescriptorProto, text: &str) -> Option<u32> {
    // A location's span is a 0-based line and byte column, then an end line when it differs,
    // then the end column.
    let starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let offset = |line: i32, col: i32| -> Option<usize> {
        let start = *starts.get(usize::try_from(line).ok()?)?;
        start.checked_add(usize::try_from(col).ok()?)
    };
    file.source_code_info
        .as_ref()?
        .location
        .iter()
        .find_map(|loc| {
            let [.., UNINTERPRETED_OPTION, _] = loc.path[..] else {
                return None;
            };
            let (line, start, end) = match loc.span[..] {
                [line, col, end_col] => (line, offset(line, col)?, offset(line, end_col)?),
                [line, col, end_line, end_col] => {
                    (line, offset(line, col)?, offset(end_line, end_col)?)
                }
                _ => return None,
            };
            let statement = text.get(start..end)?;
            option_text_too_deep(statement)
                .then(|| u32::try_from(line).ok()?.checked_add(1))
                .flatten()
        })
}

/// The field number of `uninterpreted_option` in every options message.
const UNINTERPRETED_OPTION: i32 = 999;

/// Whether the first statement, past whitespace and comments, is `edition`.
fn declares_edition(text: &str) -> bool {
    let mut rest = text.strip_prefix('\u{feff}').unwrap_or(text);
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
