//! Settings whose names are spelled in another case. Opening looks a fixed name up, so where
//! names ignore case it reads `Folder.yml` as `folder.yml`, and that entry is then no item.

use super::{ENVIRONMENTS_DIR, FOLDER_FILE, Ignore, ROOT_FILE, WORKSPACE_FILE};
use crate::document::read_regular_text;
use crate::in_place::lists;
use crate::item_path::ItemPath;
use crate::workspace_file::is_workspace_text;
use std::fs::{self, Metadata};
use std::io::{self, ErrorKind};
use std::path::Path;

#[cfg(test)]
mod tests;

/// Whether an item named `name` in the folder `parent` would be read as settings, or be left out
/// for having such a name. Files and folders alike, and in any case, so that a collection made on
/// one system opens the same on another.
pub(crate) fn is_reserved(parent: &ItemPath, name: &str) -> bool {
    let is = |fixed: &&str| name.eq_ignore_ascii_case(fixed);
    is_reserved_anywhere(name)
        || (parent.is_root() && [WORKSPACE_FILE, ENVIRONMENTS_DIR, ".env"].iter().any(is))
}

/// Whether [`is_reserved`] holds for `name` in every folder and not only in the root.
pub(crate) fn is_reserved_anywhere(name: &str) -> bool {
    let is = |fixed: &&str| name.eq_ignore_ascii_case(fixed);
    [FOLDER_FILE, ROOT_FILE].iter().any(is)
}

/// A part of an item path that is a fixed name in another case.
struct Respelled {
    /// The path up to that name, itself included.
    part: ItemPath,
    /// The same path with the name as it is fixed.
    fixed: ItemPath,
}

/// The parts of `item` that would be settings if their names had the fixed case. There can be
/// two: `Environments/Folder.yml` is an environment, or a folder's settings if the collection
/// ignores `environments`.
fn respelled(item: &ItemPath) -> Vec<Respelled> {
    let segments: Vec<&str> = item.segments().collect();
    let names: &[(usize, &str)] = match segments.as_slice() {
        [] => &[],
        [_] => &[(1, ROOT_FILE), (1, WORKSPACE_FILE), (1, ENVIRONMENTS_DIR)],
        // `environments/Folder.yml` is an environment called `Folder`, never a folder's settings.
        [ENVIRONMENTS_DIR, _] => &[],
        all => &[(1, ENVIRONMENTS_DIR), (all.len(), FOLDER_FILE)],
    };
    let path = |segments: &[&str]| ItemPath::new(&segments.join("/"));
    let is_respelled = |name: &str, fixed: &str| name != fixed && name.eq_ignore_ascii_case(fixed);
    (names.iter())
        .filter(|(len, fixed)| is_respelled(segments[len - 1], fixed))
        .filter_map(|(len, fixed)| {
            let part = &segments[..*len];
            let fixed = [&part[..len - 1], &[*fixed]].concat();
            Some(Respelled {
                part: path(part)?,
                fixed: path(&fixed)?,
            })
        })
        .collect()
}

/// `item` with each part that is a fixed name in another case put in the fixed one, one path for
/// each. It asks nothing of the disk, which can't say what a name was once the entry is gone.
pub(super) fn fixed_paths(item: &ItemPath) -> Vec<ItemPath> {
    let below = |r: &Respelled| {
        let rest = &item.as_str()[r.part.as_str().len()..];
        ItemPath::new(&format!("{}{rest}", r.fixed))
    };
    respelled(item).iter().filter_map(below).collect()
}

/// Whether an entry of this kind is read as the settings `fixed`. A link counts, since reading
/// follows it.
pub(crate) fn has_kind(fixed: &str, meta: &Metadata) -> bool {
    match fixed {
        ENVIRONMENTS_DIR => !meta.is_file(),
        _ => !meta.is_dir(),
    }
}

/// The part of `item` that is settings under another spelling, read as such by the collection
/// `ignore` belongs to or, for `workspace.yml`, by its workspace. It is `None` for the fixed
/// spelling and for what is missing, and an error when the disk doesn't answer.
pub(crate) fn settings_part(ignore: &Ignore, item: &ItemPath) -> io::Result<Option<ItemPath>> {
    for Respelled { part, fixed } in respelled(item) {
        let name = fixed.file_name();
        // The root file and a workspace are read whatever the collection ignores.
        let always = matches!(name, ROOT_FILE | WORKSPACE_FILE);
        if !always && ignore.hides(fixed.as_str()) {
            continue;
        }
        let at = fixed.to_path(ignore.root());
        let meta = match fs::symlink_metadata(&at) {
            Ok(meta) => meta,
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                continue;
            }
            Err(e) => return Err(e),
        };
        // Listed under its fixed name, the settings are another entry than `part`.
        if !has_kind(name, &meta) || lists(&at)? {
            continue;
        }
        if name != WORKSPACE_FILE || is_workspace(&at)? {
            return Ok(Some(part));
        }
    }
    Ok(None)
}

/// Whether the file at `path` says it is a workspace; a request may be called so too.
fn is_workspace(path: &Path) -> io::Result<bool> {
    match read_regular_text(path) {
        Ok(text) => Ok(is_workspace_text(&text)),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::InvalidData) => Ok(false),
        Err(e) => Err(e),
    }
}
