//! A position or a name written into a file: what changes, and what every failure leaves alone.

use super::*;
use tempfile::TempDir;

const ORDER: &[&[&str]] = &[order::TOP, order::INFO];
const TEXT: &str = "# a\ninfo:\n  name: x # b\n  seq: 1\nhttp: {url: u}\nnote: 1.10\n";

fn seq(value: u64) -> Option<Value> {
    Some(Value::from(value))
}

/// The document at `r.yml` in a folder of its own, loaded from `text`.
fn load(text: &str) -> (TempDir, Document) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("r.yml");
    std::fs::write(&path, text).expect("write");
    let doc = Document::load(&path).expect("loads");
    (dir, doc)
}

fn read(doc: &Document) -> String {
    std::fs::read_to_string(doc.path()).expect("read")
}

/// The names in `dir`, hidden ones included.
fn names(dir: &TempDir) -> Vec<String> {
    let entries = std::fs::read_dir(dir.path()).expect("lists");
    let name = |entry: std::io::Result<std::fs::DirEntry>| entry.expect("entry").file_name();
    let mut names: Vec<_> = entries
        .map(|entry| name(entry).to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The error of writing `seq: 2`, after checking that the document and `dir` stayed as they were.
#[track_caller]
fn refused(dir: &TempDir, doc: &mut Document) -> SaveError {
    let state = |doc: &Document| {
        let trees = (doc.saved.clone(), doc.root.clone());
        let unsaved = (doc.unsaved, doc.is_dirty());
        let hashes = (doc.loaded_hash, doc.conflict_hash);
        (trees, unsaved, hashes, doc.old_auth, doc.disk)
    };
    let (before, listed) = (state(doc), names(dir));
    let text = std::fs::read(doc.path()).ok();
    let error = (doc.write_info("seq", seq(2), ORDER)).expect_err("refused");
    assert!(state(doc) == before, "{error}");
    assert_eq!(std::fs::read(doc.path()).ok(), text, "{error}");
    assert_eq!(names(dir), listed, "no temporary file is left");
    error
}

#[track_caller]
fn assert_io(error: &SaveError, kind: std::io::ErrorKind) {
    assert!(
        matches!(error, SaveError::Io { source, .. } if source.kind() == kind),
        "{error:?}"
    );
}

#[test]
fn only_the_value_changes_and_the_next_save_works() {
    let (dir, mut doc) = load(TEXT);
    doc.write_info("seq", seq(2), ORDER).expect("writes");
    let numbered = TEXT.replace("seq: 1", "seq: 2");
    assert_eq!(read(&doc), numbered);
    let name = Some(Value::from("y"));
    doc.write_info("name", name, ORDER).expect("writes");
    assert_eq!(read(&doc), numbered.replace("name: x", "name: y"));
    doc.write_info("seq", None, ORDER).expect("removes");
    let last = numbered
        .replace("name: x", "name: y")
        .replace("  seq: 2\n", "");
    assert_eq!(read(&doc), last);
    assert!(!doc.is_dirty() && doc.get(&["info", "seq"]).is_none());
    assert_eq!(names(&dir), ["r.yml"]);
    doc.set(&["http", "url"], Value::from("v"), ORDER);
    doc.save().expect("the hash is that of the new text");
}

#[test]
fn unsaved_edits_stay_unsaved_and_out_of_the_file() {
    let (_dir, mut doc) = load(TEXT);
    doc.set(&["http", "url"], Value::from("mine"), ORDER);
    doc.set(&["info", "seq"], Value::from(9), ORDER);
    doc.write_info("seq", seq(2), ORDER).expect("writes");
    assert_eq!(read(&doc), TEXT.replace("seq: 1", "seq: 2"));
    assert!(doc.is_dirty());
    assert_eq!(doc.get(&["info", "seq"]), seq(2).as_ref());
    assert_eq!(doc.get_saved(&["http", "url"]), Some(&Value::from("u")));
    doc.save().expect("saves");
    assert!(read(&doc).contains("url: mine"));
}

// The disk is not even looked at, so a file changed by another program is no conflict here.
#[test]
fn a_value_the_file_has_already_only_reaches_the_draft() {
    let (_dir, mut doc) = load(TEXT);
    doc.set(&["info", "seq"], Value::from(9), ORDER);
    std::fs::write(doc.path(), "theirs").expect("write");
    doc.write_info("seq", seq(1), ORDER).expect("nothing to do");
    assert!(!doc.is_dirty());
    assert_eq!(read(&doc), "theirs");
}

#[test]
fn a_file_without_a_place_for_the_value_is_written_afresh() {
    let (_dir, mut doc) = load("info:\n  name: x # b\n  seq:\nhttp: {url: u}\n");
    doc.write_info("seq", seq(2), ORDER).expect("writes");
    let afresh = "info:\n  name: x\n  seq: 2\n\nhttp:\n  url: u\n";
    assert_eq!(read(&doc), afresh);
    assert!(!doc.is_dirty());
}

// The file still has the old block after an edit in place, and only a new text is without it.
#[test]
fn an_old_auth_block_is_remembered_for_as_long_as_the_file_has_it() {
    for (seq_line, after) in [("seq: 1", OldAuth::Differs), ("seq:", OldAuth::None)] {
        let auth = |token| format!("  auth: {{type: bearer, token: {token}}}\n");
        let (new, old) = (auth("new"), auth("OLD"));
        let (_dir, mut doc) = load(&format!(
            "info:\n  name: x\n  {seq_line}\nhttp:\n  url: u\n{new}runtime:\n{old}"
        ));
        doc.migrate_runtime_auth("http");
        assert_eq!(doc.old_auth(), OldAuth::Differs);
        doc.write_info("seq", seq(2), ORDER).expect("writes");
        assert_eq!(doc.old_auth(), after, "{seq_line}");
        assert_eq!(read(&doc).contains("OLD"), after != OldAuth::None);
    }
}

#[test]
fn a_file_known_to_be_gone_is_not_made_again() {
    let (dir, mut doc) = load(TEXT);
    std::fs::remove_file(doc.path()).expect("rm");
    doc.mark_removed();
    assert_io(&refused(&dir, &mut doc), std::io::ErrorKind::NotFound);
}

#[test]
fn a_refused_edit_and_a_draft_are_not_written() {
    let (dir, mut doc) = load(TEXT);
    doc.refuse("url", RequestKind::Http);
    let error = refused(&dir, &mut doc);
    assert!(matches!(error, SaveError::Refused { .. }), "{error:?}");
    let mut draft = Document::draft(dir.path().join("d.yml"), doc.saved.clone());
    assert_io(&refused(&dir, &mut draft), std::io::ErrorKind::NotFound);
}

#[test]
fn a_file_never_on_the_disk_is_made_unless_something_is_there() {
    let dir = TempDir::new().expect("tempdir");
    let mut doc = Document::new(dir.path().join("r.yml"), Mapping::new());
    std::fs::write(doc.path(), "theirs").expect("write");
    let error = refused(&dir, &mut doc);
    assert!(matches!(error, SaveError::Conflict { .. }), "{error:?}");
    std::fs::remove_file(doc.path()).expect("rm");
    doc.write_info("seq", seq(2), ORDER).expect("writes");
    assert_eq!(read(&doc), "info:\n  seq: 2\n");
}

#[test]
fn a_file_that_changed_is_a_conflict_and_one_that_went_is_not_found() {
    let (dir, mut doc) = load(TEXT);
    // The same content in other bytes is a change too.
    std::fs::write(doc.path(), format!("{TEXT}# theirs\n")).expect("write");
    let error = refused(&dir, &mut doc);
    assert!(matches!(error, SaveError::Conflict { .. }), "{error:?}");
    std::fs::remove_file(doc.path()).expect("rm");
    assert_io(&refused(&dir, &mut doc), std::io::ErrorKind::NotFound);
    std::fs::create_dir(doc.path()).expect("mkdir");
    let error = refused(&dir, &mut doc);
    assert!(matches!(error, SaveError::Io { .. }), "{error:?}");
}

// A conflict is reported once for the same content, until a write of ours ends it.
#[test]
fn a_write_ends_a_reported_conflict_and_a_refusal_does_not() {
    for seq_line in ["seq: 1", "seq:"] {
        let text = TEXT.replace("seq: 1", seq_line);
        let theirs = text.replace("url: u", "url: theirs");
        let (dir, mut doc) = load(&text);
        doc.set(&["http", "url"], Value::from("mine"), ORDER);
        doc.mark_unsaved();
        let reload_theirs = |doc: &mut Document| {
            std::fs::write(doc.path(), &theirs).expect("write");
            let fresh = Document::load(doc.path()).expect("loads");
            doc.refresh(fresh)
        };
        assert_eq!(reload_theirs(&mut doc), Refresh::Conflict, "{seq_line}");
        let error = refused(&dir, &mut doc);
        assert!(matches!(error, SaveError::Conflict { .. }), "{error:?}");
        assert_eq!(reload_theirs(&mut doc), Refresh::Unchanged, "{seq_line}");
        std::fs::write(doc.path(), &text).expect("write");
        doc.write_info("seq", seq(2), ORDER).expect("writes");
        assert!(doc.is_dirty());
        assert_eq!(reload_theirs(&mut doc), Refresh::Conflict, "{seq_line}");
    }
}

#[test]
fn a_new_text_that_would_not_read_back_is_not_written() {
    let (dir, mut doc) = load("info:\n  name: x\n  seq:\nnote: {1: a, 1.0: b}\n");
    assert_io(&refused(&dir, &mut doc), std::io::ErrorKind::InvalidData);
}

#[test]
fn a_read_only_file_stays_read_only() {
    let (dir, mut doc) = load(TEXT);
    let mut flags = std::fs::metadata(doc.path()).expect("stat").permissions();
    flags.set_readonly(true);
    std::fs::set_permissions(doc.path(), flags).expect("chmod");
    if cfg!(windows) {
        // Windows does not replace such a file.
        assert_io(
            &refused(&dir, &mut doc),
            std::io::ErrorKind::PermissionDenied,
        );
    } else {
        doc.write_info("seq", seq(2), ORDER).expect("writes");
        assert_eq!(read(&doc), TEXT.replace("seq: 1", "seq: 2"));
    }
    let meta = std::fs::metadata(doc.path()).expect("stat");
    assert!(meta.permissions().readonly());
}

#[cfg(windows)]
#[test]
fn a_file_held_for_a_moment_is_waited_for() {
    use crate::file_replace::holders;
    let (_dir, mut doc) = load(TEXT);
    holders::hold(doc.path());
    doc.write_info("seq", seq(2), ORDER).expect("writes");
    assert!(!holders::is_held(doc.path()), "written without a retry");
    assert_eq!(read(&doc), TEXT.replace("seq: 1", "seq: 2"));
}

#[cfg(windows)]
#[test]
fn a_file_saved_by_its_holder_meanwhile_is_kept() {
    use crate::file_replace::holders;
    let (dir, mut doc) = load(TEXT);
    let path = doc.path().to_path_buf();
    holders::hold_then(doc.path(), move || {
        std::fs::write(path, "theirs").expect("write");
    });
    let error = (doc.write_info("seq", seq(2), ORDER)).expect_err("held");
    assert!(matches!(error, SaveError::Io { .. }), "{error:?}");
    assert_eq!(read(&doc), "theirs");
    assert_eq!(doc.get_saved(&["info", "seq"]), seq(1).as_ref());
    assert_eq!(names(&dir), ["r.yml"]);
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    #[test]
    fn a_link_stays_and_its_target_keeps_its_mode() {
        let (dir, _) = load(TEXT);
        let target = dir.path().join("r.yml");
        let mode = std::fs::Permissions::from_mode(0o640);
        std::fs::set_permissions(&target, mode).expect("chmod");
        let link = dir.path().join("l.yml");
        symlink(&target, &link).expect("symlink");
        let mut doc = Document::load(&link).expect("loads");
        doc.write_info("seq", seq(2), ORDER).expect("writes");
        let meta = std::fs::symlink_metadata(&link).expect("stat");
        assert!(meta.is_symlink());
        let text = std::fs::read_to_string(&target).expect("read");
        assert_eq!(text, TEXT.replace("seq: 1", "seq: 2"));
        let meta = std::fs::metadata(&target).expect("stat");
        assert_eq!(meta.permissions().mode() & 0o777, 0o640);
        std::fs::remove_file(&target).expect("rm");
        let error = (doc.write_info("seq", seq(3), ORDER)).expect_err("leads nowhere");
        assert_io(&error, std::io::ErrorKind::NotFound);
    }

    #[test]
    fn a_pipe_in_place_of_the_file_is_a_conflict_and_never_opened() {
        let (dir, mut doc) = load(TEXT);
        let path = doc.path().to_path_buf();
        std::fs::remove_file(&path).expect("rm");
        crate::hang_guard::mkfifo(&path);
        let result = crate::hang_guard::off_the_pipe(&path, move || {
            doc.write_info("seq", Some(Value::from(2)), ORDER)
        });
        let error = result.expect_err("no regular file");
        assert!(matches!(error, SaveError::Conflict { .. }), "{error:?}");
        assert_eq!(names(&dir), ["r.yml"]);
    }

    #[test]
    fn a_folder_that_takes_no_new_file_keeps_the_old_one() {
        let (dir, mut doc) = load(TEXT);
        let mode = |mode| std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(dir.path(), mode(0o555)).expect("chmod");
        // Root may write anyway.
        if std::fs::write(dir.path().join("probe"), "").is_err() {
            let error = refused(&dir, &mut doc);
            assert_io(&error, std::io::ErrorKind::PermissionDenied);
        }
        std::fs::set_permissions(dir.path(), mode(0o755)).expect("chmod");
    }
}
