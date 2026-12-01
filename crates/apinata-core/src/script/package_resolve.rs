//! Package lookup confined to a collection's `node_modules`.

#![allow(dead_code)] // wired up by the packages require layer

use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use super::modules::normalise;

/// Most link hops one walk follows before the path reads as missing, as Linux's `ELOOP` limit.
const MAX_HOPS: usize = 40;

/// The collection's `node_modules`, both paths canonical; `dir` is beneath `root`.
pub(crate) struct NodeModules {
    root: PathBuf,
    dir: PathBuf,
}

/// Where a path lands once every link on it is followed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Landing {
    /// Beneath `node_modules`, at this link-free path.
    Inside(PathBuf),
    /// Nothing there, a link loop, or a non-folder used as a folder.
    Missing,
    /// A hop left the root.
    Escapes,
    /// Inside the root but outside `node_modules`.
    Workspace,
}

impl NodeModules {
    /// `None` when `<root>/node_modules` is missing, not a folder, or resolves outside the root.
    pub(crate) fn open(root: &Path) -> Option<NodeModules> {
        let root = fs::canonicalize(root).ok()?;
        // Walk with `dir` set to the root itself, so `Inside` means anywhere beneath the root.
        let provisional = NodeModules {
            root: root.clone(),
            dir: root.clone(),
        };
        let Landing::Inside(dir) = provisional.land(&root.join("node_modules")) else {
            return None;
        };
        (dir != root && dir.is_dir()).then_some(NodeModules { root, dir })
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    /// Walks absolute `path` (lexically beneath the canonical root) one component and one link hop at a time.
    pub(crate) fn land(&self, path: &Path) -> Landing {
        let Ok(rest) = path.strip_prefix(&self.root) else {
            return Landing::Escapes;
        };
        // Components still to walk, next one last, so a link's target goes in front of the rest.
        let mut todo = Vec::new();
        if push_components(&mut todo, rest).is_err() {
            return Landing::Escapes;
        }
        let mut cur = self.root.clone();
        let mut hops = 0;
        while let Some(name) = todo.pop() {
            // `cur` never holds a link, so `..` can be taken lexically.
            if name == ".." {
                if !cur.pop() || !cur.starts_with(&self.root) {
                    return Landing::Escapes;
                }
                continue;
            }
            let next = cur.join(&name);
            let Ok(meta) = fs::symlink_metadata(&next) else {
                return Landing::Missing;
            };
            if !meta.file_type().is_symlink() {
                if !meta.is_dir() && !todo.is_empty() {
                    return Landing::Missing;
                }
                cur = next;
                continue;
            }
            hops += 1;
            let Ok(target) = fs::read_link(&next) else {
                return Landing::Missing;
            };
            if hops > MAX_HOPS {
                return Landing::Missing;
            }
            // An absolute target restarts the walk at the root; a relative one continues from `cur`.
            let pushed = if target.is_absolute() {
                match target.strip_prefix(&self.root) {
                    Ok(inner) => {
                        cur = self.root.clone();
                        push_components(&mut todo, inner)
                    }
                    Err(_) => return Landing::Escapes,
                }
            } else {
                push_components(&mut todo, &target)
            };
            if pushed.is_err() {
                return Landing::Escapes;
            }
        }
        if cur.starts_with(&self.dir) {
            Landing::Inside(cur)
        } else {
            Landing::Workspace
        }
    }
}

/// Largest `package.json` read, in bytes.
pub(crate) const MAX_PACKAGE_JSON_BYTES: u64 = 1024 * 1024;

/// How a resolved package file is loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModuleKind {
    Script,
    Json,
}

/// A package file found for a `require`, at its link-free path beneath `node_modules`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Resolved {
    pub(crate) path: PathBuf,
    pub(crate) kind: ModuleKind,
}

/// Why a `require` name found no loadable package file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ResolveError {
    InvalidName,
    NotFound,
    WorkspaceLink,
    EsModule,
    NativeAddon,
    /// A `package.json` over the cap, by its path relative to the root.
    TooLarge(String),
}

/// One probed path: a regular file, nothing usable there, or a link out that ends the probe.
enum Probe {
    Found(PathBuf),
    Absent,
    Stop,
}

/// Extensions tried after a name as written, in Node's order.
const FILE_EXTENSIONS: [&str; 4] = [".js", ".cjs", ".json", ".node"];

impl NodeModules {
    /// Resolves `name` required from the resolved folder `from` (a package file's folder), or
    /// from a script or collection module when `None`. Names starting `./` or `../`, `.`, `..`
    /// and absolute paths need `from` and stay inside `node_modules`.
    pub(crate) fn resolve(
        &self,
        name: &str,
        from: Option<&Path>,
    ) -> Result<Resolved, ResolveError> {
        let relative =
            matches!(name, "." | "..") || name.starts_with("./") || name.starts_with("../");
        if relative || Path::new(name).is_absolute() {
            let from = from.ok_or(ResolveError::InvalidName)?;
            let target = normalise(&from.join(name));
            if target == self.dir || !target.starts_with(&self.dir) {
                return Err(ResolveError::NotFound);
            }
            return self.load_path(&target);
        }
        let (package, sub) = split_specifier(name).ok_or(ResolveError::InvalidName)?;
        for folder in self.lookup_folders(from) {
            let dir = match self.land(&folder.join(package)) {
                Landing::Inside(dir) if dir.is_dir() => dir,
                Landing::Inside(_) | Landing::Missing => continue,
                Landing::Escapes => return Err(ResolveError::NotFound),
                Landing::Workspace => return Err(ResolveError::WorkspaceLink),
            };
            match self.load_path(&normalise(&dir.join(&sub))) {
                Err(ResolveError::NotFound) => continue,
                other => return other,
            }
        }
        Err(ResolveError::NotFound)
    }

    /// Node's walk up from `from`: each ancestor's own `node_modules`, then the collection's.
    fn lookup_folders(&self, from: Option<&Path>) -> Vec<PathBuf> {
        let mut folders: Vec<PathBuf> = from
            .into_iter()
            .flat_map(Path::ancestors)
            .filter(|a| *a != self.dir && a.starts_with(&self.dir))
            .filter(|a| a.file_name().is_some_and(|n| n != "node_modules"))
            .map(|a| a.join("node_modules"))
            .collect();
        folders.push(self.dir.clone());
        folders
    }

    /// `x` as a file, then as a folder.
    fn load_path(&self, x: &Path) -> Result<Resolved, ResolveError> {
        if let Some(found) = self.load_file(x)? {
            return Ok(found);
        }
        if let Some(found) = self.load_folder(x)? {
            return Ok(found);
        }
        Err(ResolveError::NotFound)
    }

    /// `x` as written, then with each extension; a stopped probe is `NotFound`.
    fn load_file(&self, x: &Path) -> Result<Option<Resolved>, ResolveError> {
        for ext in std::iter::once("").chain(FILE_EXTENSIONS) {
            let mut candidate = x.as_os_str().to_owned();
            candidate.push(ext);
            match self.probe(Path::new(&candidate)) {
                Probe::Found(real) => return self.classify(real).map(Some),
                Probe::Absent => {}
                Probe::Stop => return Err(ResolveError::NotFound),
            }
        }
        Ok(None)
    }

    /// The folder's `main` (as a file, then as a folder index), then its own index.
    fn load_folder(&self, x: &Path) -> Result<Option<Resolved>, ResolveError> {
        let manifest = self.manifest(&x.join("package.json"))?;
        if let Some(main) = manifest.get("main").and_then(|m| m.as_str()) {
            let target = normalise(&x.join(main));
            if !main.is_empty() && target != self.dir && target.starts_with(&self.dir) {
                if let Some(found) = self.load_file(&target)? {
                    return Ok(Some(found));
                }
                if let Some(found) = self.load_index(&target)? {
                    return Ok(Some(found));
                }
            }
        }
        self.load_index(x)
    }

    fn load_index(&self, x: &Path) -> Result<Option<Resolved>, ResolveError> {
        for ext in FILE_EXTENSIONS {
            match self.probe(&x.join(format!("index{ext}"))) {
                Probe::Found(real) => return self.classify(real).map(Some),
                Probe::Absent => {}
                Probe::Stop => return Err(ResolveError::NotFound),
            }
        }
        Ok(None)
    }

    /// A probe lands through links; only a regular file inside `node_modules` counts.
    fn probe(&self, path: &Path) -> Probe {
        match self.land(path) {
            Landing::Inside(real) => match fs::symlink_metadata(&real) {
                Ok(meta) if meta.is_file() => Probe::Found(real),
                _ => Probe::Absent,
            },
            Landing::Missing => Probe::Absent,
            Landing::Escapes | Landing::Workspace => Probe::Stop,
        }
    }

    /// The kind by extension; `.js` and extensionless files follow the nearest `package.json` type.
    fn classify(&self, path: PathBuf) -> Result<Resolved, ResolveError> {
        let kind = match path.extension().and_then(|e| e.to_str()) {
            Some("json") => ModuleKind::Json,
            Some("cjs") => ModuleKind::Script,
            Some("mjs") => return Err(ResolveError::EsModule),
            Some("js") | None => {
                if self.in_module_scope(&path)? {
                    return Err(ResolveError::EsModule);
                }
                ModuleKind::Script
            }
            Some(_) => return Err(ResolveError::NativeAddon),
        };
        Ok(Resolved { path, kind })
    }

    /// Whether the nearest `package.json` above `file`, short of a `node_modules` folder, says `"type": "module"`.
    fn in_module_scope(&self, file: &Path) -> Result<bool, ResolveError> {
        for folder in file.ancestors().skip(1) {
            if !folder.starts_with(&self.dir)
                || folder.file_name().is_some_and(|n| n == "node_modules")
            {
                break;
            }
            if let Probe::Found(real) = self.probe(&folder.join("package.json")) {
                let manifest = self.read_manifest(&real)?;
                return Ok(manifest.get("type").and_then(|t| t.as_str()) == Some("module"));
            }
        }
        Ok(false)
    }

    /// The `package.json` at `path` when one is there, else an empty object.
    fn manifest(&self, path: &Path) -> Result<serde_json::Value, ResolveError> {
        match self.probe(path) {
            Probe::Found(real) => self.read_manifest(&real),
            Probe::Absent | Probe::Stop => Ok(serde_json::Value::Object(Default::default())),
        }
    }

    /// Reads a landed `package.json` under the cap; unreadable or unparseable text reads as `{}`.
    fn read_manifest(&self, real: &Path) -> Result<serde_json::Value, ResolveError> {
        let empty = || serde_json::Value::Object(Default::default());
        let Ok(file) = open_regular(real) else {
            return Ok(empty());
        };
        let too_large = || {
            let rel = real.strip_prefix(&self.root).unwrap_or(real);
            ResolveError::TooLarge(rel.to_string_lossy().replace('\\', "/"))
        };
        if file
            .metadata()
            .is_ok_and(|m| m.len() > MAX_PACKAGE_JSON_BYTES)
        {
            return Err(too_large());
        }
        // Reading one byte past the cap tells a file over it apart from one exactly at it.
        let mut bytes = Vec::new();
        if file
            .take(MAX_PACKAGE_JSON_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
        {
            return Ok(empty());
        }
        if bytes.len() as u64 > MAX_PACKAGE_JSON_BYTES {
            return Err(too_large());
        }
        Ok(serde_json::from_slice(&bytes).unwrap_or_else(|_| empty()))
    }
}

/// Opens a landed package file without following a link on its last component and without
/// waiting on a pipe, then refuses anything the handle shows is not a regular file.
pub(crate) fn open_regular(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY,
    );
    // Opens a reparse point itself rather than its target, the Windows counterpart of `O_NOFOLLOW`.
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(&mut options, 0x0020_0000);
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(file)
}

/// Pushes `path`'s components so the first is popped first; `.` drops, a root or drive refuses.
fn push_components(todo: &mut Vec<OsString>, path: &Path) -> Result<(), ()> {
    let mut names = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => names.push(OsString::from("..")),
            Component::Normal(name) => names.push(name.to_owned()),
            Component::RootDir | Component::Prefix(_) => return Err(()),
        }
    }
    todo.extend(names.into_iter().rev());
    Ok(())
}

/// Splits a bare specifier into package name and subpath (`"."` or `"./rest"`); `None` when invalid.
pub(crate) fn split_specifier(spec: &str) -> Option<(&str, String)> {
    if spec.is_empty() || spec.contains(['\\', ':']) || spec.starts_with(['/', '.', '#']) {
        return None;
    }
    let bad = |segment: &str| matches!(segment, "" | "." | "..") || windows_alias(segment);
    // A scoped name spans two segments, and the scope must name something past its `@`.
    let name_len = if spec.starts_with('@') {
        let (scope, after) = spec.split_once('/')?;
        if scope.len() < 2 {
            return None;
        }
        let package = after.split('/').next().unwrap_or("");
        if bad(package) {
            return None;
        }
        scope.len() + 1 + package.len()
    } else {
        spec.split('/').next().unwrap_or("").len()
    };
    let (name, rest) = spec.split_at(name_len);
    if name.split('/').any(bad) {
        return None;
    }
    match rest {
        "" | "/" => Some((name, ".".to_owned())),
        _ => {
            let sub = &rest[1..];
            if sub.split('/').any(bad) {
                return None;
            }
            Some((name, format!("./{sub}")))
        }
    }
}

/// Whether Windows would trim `segment` or open a device for it, so it names something else there.
/// Refused on every platform, so a collection resolves the same everywhere.
fn windows_alias(segment: &str) -> bool {
    if segment.ends_with(['.', ' ']) {
        return true;
    }
    let stem = segment
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ');
    let stem = stem.to_ascii_lowercase();
    match stem.as_str() {
        "con" | "nul" | "aux" | "prn" => true,
        _ => {
            let numbered = stem
                .strip_prefix("com")
                .or_else(|| stem.strip_prefix("lpt"));
            numbered
                .is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    /// A collection `col` inside its own temp folder, so tests can place files beside it.
    fn collection() -> (TempDir, PathBuf) {
        let outer = TempDir::new().unwrap();
        let root = outer.path().join("col");
        fs::create_dir_all(&root).unwrap();
        (outer, root)
    }

    fn put(base: &Path, rel: &str, text: &str) {
        let path = base.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn canon(path: &Path) -> PathBuf {
        fs::canonicalize(path).unwrap()
    }

    #[cfg(unix)]
    fn link(target: impl AsRef<Path>, at: &Path) {
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, at).unwrap();
    }

    #[test]
    fn splits_valid_specifiers() {
        let ok = |s: &str, name: &str, sub: &str| {
            assert_eq!(split_specifier(s), Some((name, sub.to_owned())), "{s}");
        };
        ok("lodash", "lodash", ".");
        ok("lodash/fp", "lodash", "./fp");
        ok("lodash/fp/map.js", "lodash", "./fp/map.js");
        ok("@s/p", "@s/p", ".");
        ok("@s/p/a/b", "@s/p", "./a/b");
        ok("punycode/", "punycode", ".");
        ok("@s/p/", "@s/p", ".");
    }

    #[test]
    fn refuses_invalid_specifiers() {
        for bad in [
            "",
            "/abs",
            "./x",
            "../x",
            ".",
            "..",
            "a/../b",
            "a/./b",
            "a/..",
            "a\\b",
            "c:x",
            "node:events",
            "a//b",
            "a/b/",
            "@s",
            "@s/",
            "@/p",
            "@s/..",
            "#internal",
            ".bin",
        ] {
            assert_eq!(split_specifier(bad), None, "{bad}");
        }
    }

    #[test]
    fn opens_only_a_node_modules_folder() {
        let (_outer, root) = collection();
        assert!(NodeModules::open(&root).is_none());
        put(&root, "node_modules", "a file");
        assert!(NodeModules::open(&root).is_none());
        fs::remove_file(root.join("node_modules")).unwrap();
        fs::create_dir_all(root.join("node_modules")).unwrap();
        let nm = NodeModules::open(&root).unwrap();
        assert_eq!(nm.root(), canon(&root));
        assert_eq!(nm.dir(), canon(&root.join("node_modules")));
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_node_modules_must_stay_inside_the_root() {
        let (outer, root) = collection();
        fs::create_dir_all(root.join("vendor/nm")).unwrap();
        fs::create_dir_all(outer.path().join("elsewhere")).unwrap();
        link("../elsewhere", &root.join("node_modules"));
        assert!(NodeModules::open(&root).is_none());
        fs::remove_file(root.join("node_modules")).unwrap();
        link(".", &root.join("node_modules"));
        assert!(
            NodeModules::open(&root).is_none(),
            "the root itself is not node_modules"
        );
        fs::remove_file(root.join("node_modules")).unwrap();
        link("vendor/nm", &root.join("node_modules"));
        let nm = NodeModules::open(&root).unwrap();
        assert_eq!(nm.dir(), canon(&root.join("vendor/nm")));
    }

    #[cfg(unix)]
    #[test]
    fn land_follows_links_beneath_the_root_only() {
        let (outer, root) = collection();
        put(
            &root,
            "node_modules/.pnpm/foo@1/node_modules/foo/index.js",
            "",
        );
        put(&root, "node_modules/plain/index.js", "");
        put(&root, "packages/ws/index.js", "");
        put(outer.path(), "outside/index.js", "");
        link(
            ".pnpm/foo@1/node_modules/foo",
            &root.join("node_modules/foo"),
        );
        link("../packages/ws", &root.join("node_modules/ws"));
        link(
            outer.path().join("outside"),
            &root.join("node_modules/evil"),
        );
        link("../../outside", &root.join("node_modules/rel-evil"));
        link("loop", &root.join("node_modules/loop"));
        // Out of the root and straight back in: refused at the first hop.
        link(root.join("node_modules/plain"), &outer.path().join("back"));
        link("../../back", &root.join("node_modules/hop"));
        let nm = NodeModules::open(&root).unwrap();
        let at = |rel: &str| nm.land(&nm.root().join(rel));
        assert_eq!(
            at("node_modules/plain/index.js"),
            Landing::Inside(canon(&root.join("node_modules/plain/index.js")))
        );
        assert_eq!(
            at("node_modules/foo/index.js"),
            Landing::Inside(canon(
                &root.join("node_modules/.pnpm/foo@1/node_modules/foo/index.js")
            ))
        );
        assert_eq!(at("node_modules/none/index.js"), Landing::Missing);
        assert_eq!(at("node_modules/plain/index.js/x"), Landing::Missing);
        assert_eq!(at("node_modules/loop/index.js"), Landing::Missing);
        assert_eq!(at("node_modules/ws/index.js"), Landing::Workspace);
        assert_eq!(at("node_modules/evil/index.js"), Landing::Escapes);
        assert_eq!(at("node_modules/rel-evil/index.js"), Landing::Escapes);
        assert_eq!(at("node_modules/hop/index.js"), Landing::Escapes);
        assert_eq!(nm.land(outer.path()), Landing::Escapes);
        assert_eq!(at("node_modules/../../x"), Landing::Escapes);
    }

    fn modules(root: &Path) -> NodeModules {
        NodeModules::open(root).unwrap()
    }

    fn rel(nm: &NodeModules, path: &Path) -> String {
        path.strip_prefix(nm.root())
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/")
    }

    fn found(nm: &NodeModules, name: &str, from: Option<&Path>) -> (String, ModuleKind) {
        let r = nm
            .resolve(name, from)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        (rel(nm, &r.path), r.kind)
    }

    fn script(rel: &str) -> (String, ModuleKind) {
        (rel.to_owned(), ModuleKind::Script)
    }

    fn json(rel: &str) -> (String, ModuleKind) {
        (rel.to_owned(), ModuleKind::Json)
    }

    #[test]
    fn a_package_resolves_by_main_then_index() {
        let (_outer, root) = collection();
        put(
            &root,
            "node_modules/m/package.json",
            r#"{"main": "lib/main"}"#,
        );
        put(&root, "node_modules/m/lib/main.js", "");
        put(&root, "node_modules/d/package.json", r#"{"main": "lib"}"#);
        put(&root, "node_modules/d/lib/index.cjs", "");
        put(&root, "node_modules/i/index.js", "");
        put(&root, "node_modules/j/index.json", "{}");
        put(
            &root,
            "node_modules/gone/package.json",
            r#"{"main": "gone.js"}"#,
        );
        put(&root, "node_modules/gone/index.js", "");
        put(&root, "node_modules/broken/package.json", "{ not json");
        put(&root, "node_modules/broken/index.js", "");
        put(&root, "node_modules/@s/p/index.js", "");
        let nm = modules(&root);
        assert_eq!(found(&nm, "m", None), script("node_modules/m/lib/main.js"));
        assert_eq!(
            found(&nm, "d", None),
            script("node_modules/d/lib/index.cjs")
        );
        assert_eq!(found(&nm, "i", None), script("node_modules/i/index.js"));
        assert_eq!(found(&nm, "j", None), json("node_modules/j/index.json"));
        assert_eq!(
            found(&nm, "gone", None),
            script("node_modules/gone/index.js")
        );
        assert_eq!(
            found(&nm, "broken", None),
            script("node_modules/broken/index.js")
        );
        assert_eq!(
            found(&nm, "@s/p", None),
            script("node_modules/@s/p/index.js")
        );
        assert_eq!(found(&nm, "i/", None), script("node_modules/i/index.js"));
        assert_eq!(nm.resolve("nope", None), Err(ResolveError::NotFound));
        assert_eq!(nm.resolve("a/../b", None), Err(ResolveError::InvalidName));
    }

    #[test]
    fn a_subpath_probes_extensions_then_a_folder() {
        let (_outer, root) = collection();
        for f in ["util.js", "both.js", "x.cjs", "conf/index.js", "index.js"] {
            put(&root, &format!("node_modules/p/{f}"), "");
        }
        put(&root, "node_modules/p/data.json", "{}");
        put(&root, "node_modules/p/both.json", "{}");
        let nm = modules(&root);
        assert_eq!(found(&nm, "p/util", None), script("node_modules/p/util.js"));
        assert_eq!(
            found(&nm, "p/util.js", None),
            script("node_modules/p/util.js")
        );
        assert_eq!(found(&nm, "p/both", None), script("node_modules/p/both.js"));
        assert_eq!(found(&nm, "p/x", None), script("node_modules/p/x.cjs"));
        assert_eq!(found(&nm, "p/data", None), json("node_modules/p/data.json"));
        assert_eq!(
            found(&nm, "p/conf", None),
            script("node_modules/p/conf/index.js")
        );
        assert_eq!(nm.resolve("p/none", None), Err(ResolveError::NotFound));
    }

    #[test]
    fn a_package_sees_its_own_nested_copy_first() {
        let (_outer, root) = collection();
        put(&root, "node_modules/a/index.js", "");
        put(&root, "node_modules/a/node_modules/b/index.js", "");
        put(&root, "node_modules/b/index.js", "");
        let nm = modules(&root);
        let a = nm.resolve("a", None).unwrap();
        let from = a.path.parent().unwrap();
        assert_eq!(
            found(&nm, "b", Some(from)),
            script("node_modules/a/node_modules/b/index.js")
        );
        assert_eq!(found(&nm, "b", None), script("node_modules/b/index.js"));
    }

    #[test]
    fn lookups_never_leave_the_collection_node_modules() {
        let (outer, root) = collection();
        put(outer.path(), "node_modules/x/index.js", "");
        put(&root, "node_modules/.keep", "");
        put(&root, "sub/node_modules/y/index.js", "");
        let nm = modules(&root);
        assert_eq!(nm.resolve("x", None), Err(ResolveError::NotFound));
        assert_eq!(nm.resolve("y", None), Err(ResolveError::NotFound));
    }

    #[test]
    fn relative_names_resolve_from_the_requiring_folder() {
        let (_outer, root) = collection();
        put(&root, "node_modules/p/index.js", "");
        put(&root, "node_modules/p/lib/a.js", "");
        put(&root, "node_modules/p/lib/b.json", "{}");
        put(&root, "secret.js", "");
        let nm = modules(&root);
        let from = canon(&root.join("node_modules/p/lib"));
        assert_eq!(
            found(&nm, "./a", Some(&from)),
            script("node_modules/p/lib/a.js")
        );
        assert_eq!(
            found(&nm, "../index", Some(&from)),
            script("node_modules/p/index.js")
        );
        assert_eq!(
            found(&nm, "..", Some(&from)),
            script("node_modules/p/index.js")
        );
        assert_eq!(
            found(&nm, "./b.json", Some(&from)),
            json("node_modules/p/lib/b.json")
        );
        let absolute = from.join("a.js").to_string_lossy().into_owned();
        assert_eq!(
            found(&nm, &absolute, Some(&from)),
            script("node_modules/p/lib/a.js")
        );
        assert_eq!(
            nm.resolve("../../../secret", Some(&from)),
            Err(ResolveError::NotFound)
        );
        assert_eq!(nm.resolve("./a", None), Err(ResolveError::InvalidName));
    }

    #[test]
    fn module_kinds_follow_the_extension_and_the_package_type() {
        let (_outer, root) = collection();
        put(
            &root,
            "node_modules/esm/package.json",
            r#"{"type": "module", "main": "index.js"}"#,
        );
        put(&root, "node_modules/esm/index.js", "");
        put(&root, "node_modules/esm/legacy.cjs", "");
        put(
            &root,
            "node_modules/mjs/package.json",
            r#"{"main": "index.mjs"}"#,
        );
        put(&root, "node_modules/mjs/index.mjs", "");
        put(
            &root,
            "node_modules/dual/package.json",
            r#"{"type": "module", "main": "index.cjs"}"#,
        );
        put(&root, "node_modules/dual/index.cjs", "");
        put(
            &root,
            "node_modules/dual/cjs/package.json",
            r#"{"type": "commonjs"}"#,
        );
        put(&root, "node_modules/dual/cjs/x.js", "");
        put(
            &root,
            "node_modules/addon/package.json",
            r#"{"main": "build/addon.node"}"#,
        );
        put(&root, "node_modules/addon/build/addon.node", "");
        put(&root, "node_modules/probe/index.js", "");
        put(&root, "node_modules/probe/native.node", "");
        put(
            &root,
            "node_modules/wasm/package.json",
            r#"{"main": "m.wasm"}"#,
        );
        put(&root, "node_modules/wasm/m.wasm", "");
        put(&root, "node_modules/bin/package.json", r#"{"main": "cli"}"#);
        put(&root, "node_modules/bin/cli", "");
        let nm = modules(&root);
        assert_eq!(nm.resolve("esm", None), Err(ResolveError::EsModule));
        assert_eq!(
            found(&nm, "esm/legacy.cjs", None),
            script("node_modules/esm/legacy.cjs")
        );
        assert_eq!(nm.resolve("mjs", None), Err(ResolveError::EsModule));
        assert_eq!(
            found(&nm, "dual", None),
            script("node_modules/dual/index.cjs")
        );
        assert_eq!(
            found(&nm, "dual/cjs/x", None),
            script("node_modules/dual/cjs/x.js")
        );
        assert_eq!(nm.resolve("addon", None), Err(ResolveError::NativeAddon));
        assert_eq!(
            nm.resolve("probe/native", None),
            Err(ResolveError::NativeAddon)
        );
        assert_eq!(nm.resolve("wasm", None), Err(ResolveError::NativeAddon));
        assert_eq!(found(&nm, "bin", None), script("node_modules/bin/cli"));
    }

    #[test]
    fn an_oversized_package_json_is_too_large() {
        let (_outer, root) = collection();
        let text = format!(
            r#"{{"main": "index.js", "pad": "{}"}}"#,
            "x".repeat(1024 * 1024)
        );
        put(&root, "node_modules/huge/package.json", &text);
        put(&root, "node_modules/huge/index.js", "");
        let nm = modules(&root);
        assert_eq!(
            nm.resolve("huge", None),
            Err(ResolveError::TooLarge(
                "node_modules/huge/package.json".to_owned()
            ))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_pnpm_layout_resolves_through_its_links() {
        let (_outer, root) = collection();
        put(
            &root,
            "node_modules/.pnpm/foo@1.0.0/node_modules/foo/index.js",
            "",
        );
        put(
            &root,
            "node_modules/.pnpm/bar@2.0.0/node_modules/bar/index.js",
            "",
        );
        link(
            ".pnpm/foo@1.0.0/node_modules/foo",
            &root.join("node_modules/foo"),
        );
        link(
            "../../bar@2.0.0/node_modules/bar",
            &root.join("node_modules/.pnpm/foo@1.0.0/node_modules/bar"),
        );
        let nm = modules(&root);
        let foo = nm.resolve("foo", None).unwrap();
        assert_eq!(
            rel(&nm, &foo.path),
            "node_modules/.pnpm/foo@1.0.0/node_modules/foo/index.js"
        );
        assert_eq!(
            found(&nm, "bar", Some(foo.path.parent().unwrap())),
            script("node_modules/.pnpm/bar@2.0.0/node_modules/bar/index.js")
        );
        assert_eq!(nm.resolve("bar", None), Err(ResolveError::NotFound));
    }

    #[cfg(unix)]
    #[test]
    fn links_out_of_node_modules_are_refused() {
        let (outer, root) = collection();
        put(&root, "packages/ws/index.js", "");
        put(outer.path(), "outside/index.js", "");
        put(&root, "node_modules/p/index.js", "");
        link("../packages/ws", &root.join("node_modules/ws"));
        link(
            outer.path().join("outside"),
            &root.join("node_modules/evil"),
        );
        link(
            outer.path().join("outside/index.js"),
            &root.join("node_modules/p/leak.js"),
        );
        let nm = modules(&root);
        assert_eq!(nm.resolve("ws", None), Err(ResolveError::WorkspaceLink));
        assert_eq!(nm.resolve("evil", None), Err(ResolveError::NotFound));
        assert_eq!(nm.resolve("p/leak", None), Err(ResolveError::NotFound));
    }

    #[test]
    fn refuses_names_windows_would_alias() {
        for bad in [
            "con",
            "NUL",
            "aux.js",
            "prn",
            "com1",
            "COM9.txt",
            "lpt1",
            "lpt9.json",
            "p/con",
            "p/nul.js",
            "@s/aux",
            "foo.",
            "foo ",
            "p/lib./x",
            "p/lib /x",
            "@s./p",
        ] {
            assert_eq!(split_specifier(bad), None, "{bad}");
        }
        for ok in [
            "console",
            "com10",
            "lpt0",
            "nully",
            "p/con-fig",
            "a.b",
            "@s/conf",
        ] {
            assert!(split_specifier(ok).is_some(), "{ok}");
        }
    }

    /// Opens `path` on a helper thread, so a read that would block fails the test instead of hanging it.
    #[cfg(unix)]
    fn opened_in_time(path: &Path) -> bool {
        let path = path.to_owned();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(open_regular(&path).is_ok()));
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("opening blocked")
    }

    #[cfg(unix)]
    #[test]
    fn a_package_file_opens_only_as_a_regular_file_without_links() {
        let (_outer, root) = collection();
        put(&root, "node_modules/p/package.json", "{}");
        link("package.json", &root.join("node_modules/p/linked.json"));
        let fifo = root.join("node_modules/p/fifo.json");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success());
        assert!(opened_in_time(&root.join("node_modules/p/package.json")));
        assert!(!opened_in_time(&root.join("node_modules/p/linked.json")));
        assert!(!opened_in_time(&fifo));
        assert!(!opened_in_time(&root.join("node_modules/p")));
    }

    #[cfg(unix)]
    #[test]
    fn a_package_json_that_is_not_a_regular_file_reads_as_empty() {
        let (_outer, root) = collection();
        put(&root, "node_modules/f/index.js", "");
        let made = std::process::Command::new("mkfifo")
            .arg(root.join("node_modules/f/package.json"))
            .status()
            .unwrap();
        assert!(made.success());
        let nm = modules(&root);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(nm.resolve("f", None).map(|r| r.kind)));
        let got = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("resolve blocked");
        assert_eq!(got, Ok(ModuleKind::Script));
    }
}
