//! The platform's trash behind the [`Trash`] seam. Tests use a fake and never reach this.
//!
//! The `trash` crate's delete returns nothing, so where it can list the trash (freedesktop
//! and Windows) the trashed item is found again by listing before and after, and restore goes
//! through its `os_limited` API. An item still in place afterwards was refused. macOS has no
//! listing, so the item is looked up by name in `~/.Trash` and put back by a rename. Elsewhere
//! there is no trash at all.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::trash::{Trash, TrashError, TrashHandle};

/// The user's real trash.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct SystemTrash;

impl SystemTrash {
    /// The platform trash.
    pub fn new() -> SystemTrash {
        SystemTrash
    }
}

#[cfg_attr(
    not(any(
        windows,
        target_os = "macos",
        all(
            unix,
            not(target_os = "macos"),
            not(target_os = "ios"),
            not(target_os = "android")
        )
    )),
    allow(dead_code)
)]
fn failed(error: impl std::fmt::Display) -> TrashError {
    TrashError::Failed(error.to_string())
}

impl Trash for SystemTrash {
    fn available(&self) -> bool {
        imp::available()
    }

    fn trash(&self, path: &Path) -> Result<TrashHandle, TrashError> {
        imp::trash(path)
    }

    fn restore(&self, handle: &TrashHandle) -> Result<(), TrashError> {
        imp::restore(handle)
    }
}

/// Whether a bin that finds items by name can put `handle` back: an item it never named
/// cannot be told apart from others there, and a named one must still be in the bin.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn check_by_name(handle: &TrashHandle, in_bin: impl Fn(&OsStr) -> bool) -> Result<(), TrashError> {
    if handle.id().is_empty() {
        return Err(TrashError::RestoreUnsupported);
    }
    if !in_bin(handle.id()) {
        return Err(TrashError::Missing);
    }
    Ok(())
}

/// `path` without the verbatim prefix `canonicalize` adds on Windows, which is the form the
/// recycle bin reports original locations in. Other paths come back unchanged.
#[cfg_attr(not(windows), allow(dead_code))]
fn shell_form(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{share}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => PathBuf::from(rest),
        _ => path.to_path_buf(),
    }
}

/// Freedesktop and Windows: the cfg under which the crate offers `os_limited`.
#[cfg(any(
    windows,
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    )
))]
mod imp {
    use super::{TrashError, TrashHandle, failed};
    use std::collections::HashSet;
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};
    use trash::os_limited;

    /// Makes the home trash (`$XDG_DATA_HOME/Trash` with `files` and `info`) if it is missing,
    /// owner-only as the freedesktop spec asks. The crate would create it on delete but with
    /// the umask's mode, and only after `available` has already said no.
    #[cfg(not(windows))]
    fn ensure_home_trash() -> Result<(), String> {
        use std::os::unix::fs::DirBuilderExt;
        let home = dirs::data_dir()
            .ok_or_else(|| "no data directory".to_owned())?
            .join("Trash");
        for sub in ["files", "info"] {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(home.join(sub))
                .map_err(|e| format!("{}: {e}", home.join(sub).display()))?;
        }
        Ok(())
    }

    /// Windows always has a recycle bin; elsewhere the home trash must exist or be creatable.
    pub fn available() -> bool {
        #[cfg(windows)]
        return true;
        #[cfg(not(windows))]
        ensure_home_trash().is_ok()
    }

    pub fn trash(path: &Path) -> Result<TrashHandle, TrashError> {
        #[cfg(not(windows))]
        ensure_home_trash().map_err(TrashError::Unavailable)?;
        // The crate canonicalises the parent directory only, so the listing is matched on the
        // same form, without the verbatim prefix the recycle bin never reports.
        let name = path.file_name().ok_or_else(|| failed("no file name"))?;
        let parent = path.parent().ok_or_else(|| failed("no parent directory"))?;
        let parent = parent.canonicalize().map_err(failed)?;
        let original: PathBuf = super::shell_form(&parent).join(name);
        take(&original, || trash::delete(&original), || listed(&original))
    }

    /// Trashes `original` with `delete`, then asks the bin through `list` what became of it. An
    /// item still in place was `Refused`, or `CannotHold` when Windows says the bin never can; one
    /// gone without an entry gets an empty id, which `restore` reports as unsupported.
    fn take(
        original: &Path,
        delete: impl FnOnce() -> Result<(), trash::Error>,
        list: impl Fn() -> Result<Vec<trash::TrashItem>, TrashError>,
    ) -> Result<TrashHandle, TrashError> {
        let known: HashSet<OsString> = list()?.into_iter().map(|i| i.id).collect();
        delete().map_err(|e| match &e {
            trash::Error::Os { code, description } => {
                let never = cannot_hold(*code);
                if !in_place(original) {
                    return TrashError::Failed(never.unwrap_or(description).to_owned());
                }
                match never {
                    Some(why) => TrashError::CannotHold(why.to_owned()),
                    None => TrashError::Refused(description.clone()),
                }
            }
            e => TrashError::Unavailable(describe(e)),
        })?;
        // The newest entry for this path that was not there before is the one just made.
        let made = list().ok().and_then(|items| {
            let new = items.into_iter().filter(|i| !known.contains(&i.id));
            new.max_by_key(|i| i.time_deleted)
        });
        match made {
            Some(item) => Ok(TrashHandle::new(original.to_path_buf(), item.id)),
            None if in_place(original) => {
                Err(TrashError::Refused("the trash did not take it".into()))
            }
            None => Ok(TrashHandle::new(original.to_path_buf(), OsString::new())),
        }
    }

    /// Whether anything, a dangling link included, may still sit at `path`.
    fn in_place(path: &Path) -> bool {
        !matches!(path.symlink_metadata(), Err(e) if says_gone(&e))
    }

    /// Whether `error` proves the path is missing. The error kind also calls an unreachable share
    /// "not found", so this reads the code: 2 is a missing file everywhere, 3 a missing folder on
    /// Windows.
    fn says_gone(error: &std::io::Error) -> bool {
        matches!(error.raw_os_error(), Some(2 | 3))
    }

    /// Why the Recycle Bin can never hold an item, for the shell's error `code`; `None` for any
    /// other failure. A permanent delete is offered on these codes, so no other may join them.
    fn cannot_hold(code: i32) -> Option<&'static str> {
        match code.cast_unsigned() {
            0x8027_0036 | 0x8027_003A => Some("there is no Recycle Bin for this location"),
            0x8027_0037 => Some("it is too large for the Recycle Bin"),
            0x8027_0038 => Some("its path is too long for the Recycle Bin"),
            _ => None,
        }
    }

    pub fn restore(handle: &TrashHandle) -> Result<(), TrashError> {
        if handle.id().is_empty() {
            return Err(TrashError::RestoreUnsupported);
        }
        let item = listed(handle.original())?
            .into_iter()
            .find(|i| &i.id == handle.id())
            .ok_or(TrashError::Missing)?;
        os_limited::restore_all([item]).map_err(|e| failed(describe(&e)))
    }

    fn listed(original: &Path) -> Result<Vec<trash::TrashItem>, TrashError> {
        let all = os_limited::list().map_err(|e| TrashError::Unavailable(describe(&e)))?;
        Ok(all
            .into_iter()
            .filter(|i| i.original_path() == original)
            .collect())
    }

    /// The crate's `Display` is its debug dump; name only the cases a user can act on.
    fn describe(error: &trash::Error) -> String {
        match error {
            trash::Error::RestoreCollision { path, .. } => {
                format!("{} already exists", path.display())
            }
            trash::Error::CouldNotAccess { target } => format!("cannot access {target}"),
            trash::Error::Os { description, .. } | trash::Error::Unknown { description } => {
                description.clone()
            }
            #[cfg(not(windows))]
            trash::Error::FileSystem { path, source } => format!("{}: {source}", path.display()),
            _ => "the trash refused it".to_owned(),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::cell::Cell;
        use std::fs;
        use trash::TrashItem;

        /// A file in a temporary directory, standing in for the item to trash.
        fn victim() -> (tempfile::TempDir, PathBuf) {
            let dir = tempfile::tempdir().expect("tempdir");
            let path = dir.path().join("a.yml");
            fs::write(&path, "x").expect("write");
            (dir, path)
        }

        fn entry(path: &Path, id: &str, time_deleted: i64) -> TrashItem {
            TrashItem {
                id: id.into(),
                name: path.file_name().expect("name").to_owned(),
                original_parent: path.parent().expect("parent").to_owned(),
                time_deleted,
            }
        }

        /// A listing that gives `before` on the first call and `after` on the later ones.
        fn lists(
            before: Vec<TrashItem>,
            after: Result<Vec<TrashItem>, &'static str>,
        ) -> impl Fn() -> Result<Vec<TrashItem>, TrashError> {
            let first = Cell::new(true);
            move || match first.replace(false) {
                true => Ok(before.clone()),
                false => after.clone().map_err(failed),
            }
        }

        fn os(code: u32) -> trash::Error {
            trash::Error::Os {
                code: code.cast_signed(),
                description: "windows error: as the crate says".into(),
            }
        }

        fn refused(got: Result<TrashHandle, TrashError>) -> String {
            match got {
                Err(TrashError::Refused(why)) => why,
                other => panic!("expected a refusal, got {other:?}"),
            }
        }

        #[test]
        fn a_new_entry_in_the_bin_is_the_handle() {
            let (_dir, path) = victim();
            let old = entry(&path, "old", 9);
            let after = vec![
                old.clone(),
                entry(&path, "new", 5),
                entry(&path, "newest", 6),
            ];
            let got = take(
                &path,
                || {
                    fs::remove_file(&path).expect("rm");
                    Ok(())
                },
                lists(vec![old], Ok(after)),
            );
            let handle = got.expect("trashed");
            assert_eq!(handle.id(), "newest");
            assert_eq!(handle.original(), path);
        }

        #[test]
        fn an_item_the_bin_did_not_take_is_refused_while_it_is_still_there() {
            let (_dir, path) = victim();
            let old = entry(&path, "old", 9);
            for after in [Ok(vec![old.clone()]), Err("no listing")] {
                refused(take(&path, || Ok(()), lists(vec![old.clone()], after)));
                assert!(path.exists(), "the item stays");
            }
        }

        #[test]
        fn an_item_gone_without_an_entry_gets_a_handle_that_names_none() {
            for after in [Ok(Vec::new()), Err("no listing")] {
                let (_dir, path) = victim();
                let gone = || {
                    fs::remove_file(&path).expect("rm");
                    Ok(())
                };
                let handle = take(&path, gone, lists(Vec::new(), after)).expect("trashed");
                assert!(handle.id().is_empty(), "{handle:?}");
                let back = restore(&handle);
                assert!(
                    matches!(back, Err(TrashError::RestoreUnsupported)),
                    "{back:?}"
                );
            }
        }

        #[cfg(unix)]
        #[test]
        fn a_dangling_link_counts_as_still_there() {
            let (dir, _) = victim();
            let link = dir.path().join("link.yml");
            std::os::unix::fs::symlink(dir.path().join("nowhere"), &link).expect("link");
            refused(take(&link, || Ok(()), lists(Vec::new(), Ok(Vec::new()))));
        }

        #[test]
        fn an_unreachable_share_does_not_prove_an_item_gone() {
            let code = std::io::Error::from_raw_os_error;
            assert!(says_gone(&code(2)));
            // Windows' "network path not found" and "network name not found".
            assert!(!says_gone(&code(53)) && !says_gone(&code(67)));
        }

        #[test]
        fn only_the_four_recycle_bin_codes_say_the_bin_cannot_hold_an_item() {
            let no_bin = "there is no Recycle Bin for this location";
            for (code, want) in [
                (0x8027_0036_u32, no_bin),
                (0x8027_003A, no_bin),
                (0x8027_0037, "it is too large for the Recycle Bin"),
                (0x8027_0038, "its path is too long for the Recycle Bin"),
            ] {
                let (_dir, path) = victim();
                let got = take(&path, || Err(os(code)), lists(Vec::new(), Ok(Vec::new())));
                assert!(
                    matches!(&got, Err(TrashError::CannotHold(why)) if why == want),
                    "{code:#x}: {got:?}"
                );
                assert!(path.exists());
            }
        }

        #[test]
        fn any_other_windows_failure_is_a_plain_refusal_in_the_crates_words() {
            // Neighbouring shell codes, access denied, a file in use, an invalid name, and unspecified.
            for code in [
                0x8027_0035_u32,
                0x8027_0039,
                0x8027_003B,
                0x8007_0005,
                0x8007_0020,
                0x8007_007B,
                0x8000_4005,
            ] {
                let (_dir, path) = victim();
                let got = take(&path, || Err(os(code)), lists(Vec::new(), Ok(Vec::new())));
                assert_eq!(
                    refused(got),
                    "windows error: as the crate says",
                    "{code:#x}"
                );
            }
        }

        #[test]
        fn a_windows_failure_is_no_refusal_once_the_item_is_gone() {
            for code in [0x8027_003A_u32, 0x8007_0002] {
                let (_dir, path) = victim();
                fs::remove_file(&path).expect("rm");
                let got = take(&path, || Err(os(code)), lists(Vec::new(), Ok(Vec::new())));
                assert!(
                    matches!(got, Err(TrashError::Failed(_))),
                    "{code:#x}: {got:?}"
                );
            }
        }

        #[test]
        fn a_failure_that_is_not_from_windows_keeps_its_own_words() {
            let (_dir, path) = victim();
            let delete = || {
                Err(trash::Error::Unknown {
                    description: "no home".into(),
                })
            };
            let got = take(&path, delete, lists(Vec::new(), Ok(Vec::new())));
            assert!(
                matches!(&got, Err(TrashError::Unavailable(why)) if why == "no home"),
                "{got:?}"
            );
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{TrashError, TrashHandle, failed};
    use std::ffi::OsString;
    use std::path::{Path, PathBuf};

    fn bin() -> Option<PathBuf> {
        dirs::home_dir().map(|h| h.join(".Trash"))
    }

    pub fn available() -> bool {
        bin().is_some_and(|b| b.is_dir())
    }

    pub fn trash(path: &Path) -> Result<TrashHandle, TrashError> {
        let name = path.file_name().ok_or_else(|| failed("no file name"))?;
        let bin = bin().ok_or_else(|| TrashError::Unavailable("no home directory".into()))?;
        // Finder renames a clash and another volume has its own bin, so an item not found
        // under its own name in `~/.Trash` gets an empty id and restore reports it unsupported.
        let free = !bin.join(name).exists();
        trash::delete(path).map_err(|e| TrashError::Unavailable(format!("{e:?}")))?;
        let id = if free && bin.join(name).exists() {
            name.to_owned()
        } else {
            OsString::new()
        };
        Ok(TrashHandle::new(path.to_path_buf(), id))
    }

    pub fn restore(handle: &TrashHandle) -> Result<(), TrashError> {
        let bin = bin().ok_or_else(|| TrashError::Unavailable("no home directory".into()))?;
        super::check_by_name(handle, |name| bin.join(name).exists())?;
        std::fs::rename(bin.join(handle.id()), handle.original()).map_err(failed)
    }
}

/// Platforms the crate has no trash for: nothing is trashed, so nothing is restored.
#[cfg(not(any(
    windows,
    target_os = "macos",
    all(
        unix,
        not(target_os = "macos"),
        not(target_os = "ios"),
        not(target_os = "android")
    )
)))]
mod imp {
    use super::{TrashError, TrashHandle};
    use std::path::Path;

    pub fn available() -> bool {
        false
    }

    pub fn trash(_: &Path) -> Result<TrashHandle, TrashError> {
        Err(TrashError::Unavailable("this platform has no trash".into()))
    }

    pub fn restore(_: &TrashHandle) -> Result<(), TrashError> {
        Err(TrashError::RestoreUnsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn handle(id: &str) -> TrashHandle {
        TrashHandle::new(PathBuf::from("/c/a.yml"), id.into())
    }

    #[test]
    fn an_item_the_bin_never_named_cannot_be_restored_on_this_platform() {
        let got = check_by_name(&handle(""), |_| true);
        assert!(
            matches!(got, Err(TrashError::RestoreUnsupported)),
            "{got:?}"
        );
    }

    #[test]
    fn a_named_item_gone_from_the_bin_is_missing() {
        let got = check_by_name(&handle("a.yml"), |_| false);
        assert!(matches!(got, Err(TrashError::Missing)), "{got:?}");
    }

    #[test]
    fn a_named_item_still_in_the_bin_can_be_put_back() {
        let got = check_by_name(&handle("a.yml"), |name| name == "a.yml");
        assert!(got.is_ok(), "{got:?}");
    }

    #[test]
    fn a_verbatim_drive_path_takes_the_form_the_recycle_bin_reports() {
        assert_eq!(
            shell_form(Path::new(r"\\?\C:\dir\a.yml")),
            PathBuf::from(r"C:\dir\a.yml")
        );
    }

    #[test]
    fn a_verbatim_share_path_takes_the_form_the_recycle_bin_reports() {
        assert_eq!(
            shell_form(Path::new(r"\\?\UNC\host\share\a.yml")),
            PathBuf::from(r"\\host\share\a.yml")
        );
    }

    #[test]
    fn a_plain_path_is_left_alone() {
        for plain in ["/home/u/a.yml", r"C:\dir\a.yml", r"\\?\Volume{x}\a.yml"] {
            assert_eq!(shell_form(Path::new(plain)), PathBuf::from(plain));
        }
    }
}
