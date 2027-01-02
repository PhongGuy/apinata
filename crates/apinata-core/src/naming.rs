//! Ports of Bruno's `sanitizeName` and `validateName` (bruno-common `utils/naming.ts`), which
//! turn display names into file names and check them.

use crate::collection::settings_name;
use crate::in_place::is_free;
use crate::item_path::ItemPath;
use crate::js::is_js_whitespace;
use std::collections::HashSet;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

/// Characters no file name may hold: `<>:"/\|?*` and the C0 controls.
fn is_invalid(c: char) -> bool {
    matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c <= '\u{1f}'
}

/// Replace invalid characters with `-`, then strip leading whitespace and hyphens and trailing
/// dots and whitespace.
pub(crate) fn sanitize_name(name: &str) -> String {
    let replaced: String = name
        .chars()
        .map(|c| if is_invalid(c) { '-' } else { c })
        .collect();
    replaced
        .trim_start_matches(|c| is_js_whitespace(c) || c == '-')
        .trim_end_matches(|c| is_js_whitespace(c) || c == '.')
        .to_owned()
}

/// Whether `name` is usable as a file name on every platform Bruno supports.
pub(crate) fn validate_name(name: &str) -> bool {
    // JavaScript's `length` counts UTF-16 code units.
    if name.is_empty() || name.encode_utf16().count() > 255 || is_reserved(name) {
        return false;
    }
    let first = name
        .chars()
        .next()
        .is_some_and(|c| !is_js_whitespace(c) && c != '-');
    let last = name
        .chars()
        .last()
        .is_some_and(|c| !is_js_whitespace(c) && c != '.');
    first && last && !name.chars().any(is_invalid)
}

/// Windows device names, matched case-insensitively against the whole name.
fn is_reserved(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    match upper.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" => true,
        _ => {
            let bytes = upper.as_bytes();
            bytes.len() == 4
                && (upper.starts_with("COM") || upper.starts_with("LPT"))
                && bytes[3].is_ascii_digit()
        }
    }
}

/// Longest base that still fits a file name once `.ext` and Bruno's widest suffix (`" 199"`)
/// are added, measured in UTF-16 units like Bruno but cut at a character boundary.
pub(crate) fn truncate_for_suffix(base: &str, ext: Option<&str>) -> String {
    let reserved = 4 + ext.map_or(0, |e| e.encode_utf16().count() + 1);
    let limit = 255usize.saturating_sub(reserved);
    let mut units = 0;
    let mut out = String::new();
    for c in base.chars() {
        units += c.len_utf16();
        if units > limit {
            break;
        }
        out.push(c);
    }
    out
}

/// `base`, `base n`, with `.ext` appended; `n == 0` adds no suffix.
pub(crate) fn suffixed(base: &str, ext: Option<&str>, n: u32) -> String {
    let mut name = base.to_owned();
    if n > 0 {
        name.push_str(&format!(" {n}"));
    }
    if let Some(ext) = ext {
        name.push('.');
        name.push_str(ext);
    }
    name
}

/// `base n`, with `.ext` appended, for the first number that gives a name `taken` lacks. `taken`
/// holds lower-cased names, and gets this one, so no two names differ only in case.
pub(crate) fn numbered_apart(base: &str, ext: Option<&str>, taken: &mut HashSet<String>) -> String {
    let base = truncate_for_suffix(base, ext);
    let mut n = 1;
    loop {
        let name = suffixed(&base, ext, n);
        if taken.insert(name.to_lowercase()) {
            return name;
        }
        n += 1;
    }
}

/// The folder an item gets a new file name in. A name that is read as settings there counts as
/// taken, whether or not there are such settings.
#[derive(Debug, Clone, Copy)]
pub(crate) struct NewPlace<'a> {
    dir: &'a Path,
    parent: &'a ItemPath,
}

impl<'a> NewPlace<'a> {
    /// The folder `parent` of a collection, which is at `dir` on the disk.
    pub(crate) fn new(dir: &'a Path, parent: &'a ItemPath) -> NewPlace<'a> {
        NewPlace { dir, parent }
    }

    fn is_reserved(self, name: &str) -> bool {
        settings_name::is_reserved(self.parent, name)
    }

    /// Whether nothing has the name and it is not read as settings.
    pub(crate) fn is_open(self, name: &str) -> bool {
        !self.is_reserved(name) && !self.dir.join(name).exists()
    }

    /// `base`, `base 1` ... `base 199` (truncated first) that may be an item's, with the numbers.
    fn candidates(self, base: &str, ext: Option<&str>) -> impl Iterator<Item = (u32, PathBuf)> {
        let base = truncate_for_suffix(base, ext);
        let names = (0..=199).map(move |n| (n, suffixed(&base, ext, n)));
        names
            .filter(move |(_, name)| !self.is_reserved(name))
            .map(move |(n, name)| (n, self.dir.join(name)))
    }
}

/// A path that an item may be renamed to on the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Destination(ItemPath);

impl Destination {
    /// The exact path an item had before. It is never numbered, so an undo changes nothing.
    pub(crate) fn put_back(to: &ItemPath) -> Destination {
        Destination(to.clone())
    }

    pub(crate) fn path(&self) -> &ItemPath {
        &self.0
    }
}

/// The path [`create_unique`] would claim for `base` in `place` now, treating the paths
/// `claimed` accepts as taken too, so a preview of several writes names what they will write.
pub(crate) fn next_unique(
    place: NewPlace<'_>,
    base: &str,
    ext: Option<&str>,
    claimed: &dyn Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let mut paths = place.candidates(base, ext).map(|(_, path)| path);
    paths.find(|p| fs::symlink_metadata(p).is_err() && !claimed(p))
}

/// Claim the first of `place`'s names for `base`: `create` failing with `AlreadyExists` means
/// taken; any other error is returned at once.
pub(crate) fn create_unique<T>(
    place: NewPlace<'_>,
    base: &str,
    ext: Option<&str>,
    mut create: impl FnMut(&Path) -> io::Result<T>,
) -> io::Result<(PathBuf, T)> {
    create_unique_numbered(place, base, ext, |path, _| create(path))
}

/// [`create_unique`], telling `create` the suffix number it tries (0 for none), so what it
/// writes can carry the same number.
pub(crate) fn create_unique_numbered<T>(
    place: NewPlace<'_>,
    base: &str,
    ext: Option<&str>,
    mut create: impl FnMut(&Path, u32) -> io::Result<T>,
) -> io::Result<(PathBuf, T)> {
    for (n, path) in place.candidates(base, ext) {
        match create(&path, n) {
            Ok(made) => return Ok((path, made)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

/// Bruno's `getUniqueRenamePath`: `desired` in `place`, else the first free suffixed sibling. The
/// source itself counts as free, so renaming to the same name is not a collision, even where that
/// name is read as settings. Any other entry takes its name, also a link that leads to the source
/// or nowhere, and so does a path that `held` accepts, whatever the disk says.
pub(crate) fn unique_rename_target(
    source: &Path,
    place: NewPlace<'_>,
    desired: &str,
    held: &dyn Fn(&ItemPath) -> bool,
) -> io::Result<Destination> {
    let free = |name: &str| {
        let to = place.dir.join(name);
        let item = place.parent.join(name);
        let taken = || place.is_reserved(name) || item.as_ref().is_some_and(held);
        if to != source && (taken() || !is_free(source, &to)?) {
            return Ok(None);
        }
        let invalid = || io::Error::new(ErrorKind::InvalidData, "not an item's file name");
        item.map(|item| Some(Destination(item))).ok_or_else(invalid)
    };
    if let Some(found) = free(desired)? {
        return Ok(found);
    }
    let desired = Path::new(desired);
    // A directory has no extension, whatever dots its name holds.
    let ext = if source.is_dir() {
        None
    } else {
        desired.extension().and_then(|e| e.to_str())
    };
    let stem = if ext.is_some() {
        desired.file_stem()
    } else {
        desired.file_name()
    };
    let base = truncate_for_suffix(&stem.unwrap_or_default().to_string_lossy(), ext);
    for n in 1..=199 {
        if let Some(found) = free(&suffixed(&base, ext, n))? {
            return Ok(found);
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::ErrorKind;

    #[test]
    fn sanitize_matches_bruno() {
        let cases = [
            ("dev", "dev"),
            (" a/b?. ", "a-b-"),
            ("--x", "x"),
            ("-\u{a0} lead", "lead"),
            ("trail. . ", "trail"),
            ("a<b>c:d\"e|f*g\\h", "a-b-c-d-e-f-g-h"),
            ("tab\there", "tab-here"),
            ("in ner", "in ner"),
            ("...", ""),
        ];
        for (input, expected) in cases {
            assert_eq!(sanitize_name(input), expected, "{input:?}");
        }
    }

    #[test]
    fn validate_matches_bruno() {
        for good in ["dev", "a b", "x.y", "COM10", "con1", "é"] {
            assert!(validate_name(good), "{good:?}");
        }
        let long = "a".repeat(256);
        for bad in [
            "",
            " a",
            "-a",
            "a.",
            "a ",
            "a/b",
            "nul",
            "Com3",
            "LPT0",
            long.as_str(),
        ] {
            assert!(!validate_name(bad), "{bad:?}");
        }
        // 128 characters outside the BMP are 256 UTF-16 code units.
        assert!(!validate_name(&"😀".repeat(128)));
        assert!(validate_name(&"😀".repeat(127)));
    }

    #[test]
    fn names_match_brunos_sanitize_and_validate() {
        let table: serde_json::Value = serde_json::from_str(include_str!(
            "../tests/fixtures/reference/2026-10-09-tree-parity/names.json"
        ))
        .expect("json");
        let rows = table.as_array().expect("array");
        assert_eq!(rows.len(), 38);
        for row in rows {
            let input = row["input"].as_str().expect("input");
            let sanitized = row["sanitized"].as_str().expect("sanitized");
            assert_eq!(sanitize_name(input), sanitized, "sanitize {input:?}");
            let valid = row["valid"].as_bool().expect("valid");
            assert_eq!(validate_name(sanitized), valid, "validate {sanitized:?}");
        }
    }

    #[test]
    fn the_base_is_truncated_to_leave_room_for_a_suffix() {
        assert_eq!(
            truncate_for_suffix(&"x".repeat(250), Some("yml")).len(),
            247
        );
        assert_eq!(truncate_for_suffix(&"x".repeat(255), None).len(), 251);
        assert_eq!(truncate_for_suffix("short", Some("yml")), "short");
        // 125 emoji are 250 UTF-16 units; a cut at 247 would split a pair, so it rounds down.
        let cut = truncate_for_suffix(&"\u{1F600}".repeat(125), Some("yml"));
        assert_eq!(cut.chars().count(), 123);
    }

    #[test]
    fn suffixes_follow_brunos_spelling() {
        assert_eq!(suffixed("a", Some("yml"), 0), "a.yml");
        assert_eq!(suffixed("a", Some("yml"), 2), "a 2.yml");
        assert_eq!(suffixed("a", None, 1), "a 1");
    }

    #[test]
    fn create_unique_takes_the_first_free_name() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        fs::write(dir.path().join("a.yml"), "").expect("write");
        fs::write(dir.path().join("a 1.yml"), "").expect("write");
        let root = ItemPath::root();
        let place = NewPlace::new(dir.path(), &root);
        let (path, ()) = create_unique(place, "a", Some("yml"), |p| {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(p)
                .map(drop)
        })
        .expect("creates");
        assert_eq!(path, dir.path().join("a 2.yml"));
    }

    #[test]
    fn create_unique_gives_up_after_200_names() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let mut tries = 0;
        let root = ItemPath::root();
        let place = NewPlace::new(dir.path(), &root);
        let err = create_unique(place, "a", Some("yml"), |_| -> std::io::Result<()> {
            tries += 1;
            Err(ErrorKind::AlreadyExists.into())
        })
        .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::AlreadyExists);
        assert_eq!(tries, 200);
    }

    #[test]
    fn a_rename_target_avoids_other_files_but_not_the_source() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (a, b) = (dir.path().join("a.yml"), dir.path().join("b.yml"));
        fs::write(&a, "").expect("write");
        fs::write(&b, "").expect("write");
        let root = ItemPath::root();
        let target = |source: &Path, name: &str| {
            let place = NewPlace::new(dir.path(), &root);
            let found = unique_rename_target(source, place, name, &|_| false).expect("a target");
            found.path().as_str().to_owned()
        };
        assert_eq!(target(&a, "c.yml"), "c.yml");
        assert_eq!(target(&a, "b.yml"), "b 1.yml");
        assert_eq!(target(&a, "a.yml"), "a.yml", "itself");
        fs::create_dir(dir.path().join("f")).expect("mkdir");
        fs::create_dir(dir.path().join("g")).expect("mkdir");
        assert_eq!(target(&dir.path().join("f"), "g"), "g 1");
    }

    #[test]
    fn a_rename_target_is_never_a_settings_name_but_its_own() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let (root, sub) = (ItemPath::root(), ItemPath::new("sub").expect("path"));
        let target = |parent: &ItemPath, source: &str, name: &str| {
            let place = NewPlace::new(dir.path(), parent);
            let found = unique_rename_target(&dir.path().join(source), place, name, &|_| false);
            found.expect("a target").path().as_str().to_owned()
        };
        assert_eq!(target(&root, "a.yml", "Workspace.yml"), "Workspace 1.yml");
        assert_eq!(target(&sub, "a.yml", "Folder.yml"), "sub/Folder 1.yml");
        assert_eq!(target(&sub, "Folder.yml", "Folder.yml"), "sub/Folder.yml");
    }

    #[test]
    fn a_numbered_name_stays_apart_from_its_siblings_in_any_case() {
        let mut taken = HashSet::from(["folder 1.yml".to_owned()]);
        assert_eq!(
            numbered_apart("Folder", Some("yml"), &mut taken),
            "Folder 2.yml"
        );
        assert_eq!(
            numbered_apart("FOLDER", Some("yml"), &mut taken),
            "FOLDER 3.yml"
        );
        assert_eq!(
            numbered_apart("folder.yml", None, &mut taken),
            "folder.yml 1"
        );
    }
}
