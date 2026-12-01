//! Package lookup confined to a collection's `node_modules`.

#![allow(dead_code)] // wired up by the packages require layer

use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};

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
    let bad = |segment: &str| matches!(segment, "" | "." | "..");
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
}
