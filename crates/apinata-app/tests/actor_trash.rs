//! Trashing a tree item and undoing it, through the actor with a fake trash.

use crate::support;

use apinata_app::actor::Faults;
use apinata_app::command::{Command, NoticeKind, Target, TreeOp};
use apinata_app::model::CollectionModel;
use apinata_app::snapshot::DiskState;
use apinata_core::{ItemPath, MemoryStore};
use gpui_kit::{Entity, TestAppContext};
use std::sync::Arc;
use support::fake_trash::FakeTrash;
use support::*;

fn tree() -> tempfile::TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/0")),
        ("users/u.yml", &request("u", "http://x/0")),
    ])
}

fn open_with_trash(
    cx: &mut TestAppContext,
    dir: &tempfile::TempDir,
    bin: Arc<FakeTrash>,
) -> Entity<CollectionModel> {
    let root = dir.path().to_path_buf();
    let faults = Faults {
        trash: Some(bin),
        ..Faults::default()
    };
    let model = cx.update(|cx| {
        CollectionModel::open_with_faults(root, Arc::new(MemoryStore::new()), faults, cx)
    });
    cx.run_until_parked();
    model
}

fn trash_item(cx: &mut TestAppContext, model: &Entity<CollectionModel>, rel: &str) -> u64 {
    let id = send(cx, model, Command::Tree(TreeOp::Trash { item: ip(rel) }));
    cx.run_until_parked();
    id
}

#[gpui_kit::test]
fn trashing_an_item_removes_it_and_reports_a_ticket(cx: &mut TestAppContext) {
    let dir = tree();
    let bin = Arc::new(FakeTrash::new());
    let model = open_with_trash(cx, &dir, bin.clone());
    let id = trash_item(cx, &model, "a.yml");
    assert_eq!(
        notices(cx, &model),
        [NoticeKind::Trashed {
            item: ip("a.yml"),
            ticket: id
        }]
    );
    assert!(!dir.path().join("a.yml").exists());
    assert!(!snap(cx, &model).content.requests.contains_key(&ip("a.yml")));
    assert_eq!(bin.len(), 1);
}

#[gpui_kit::test]
fn undo_puts_the_files_back_and_the_item_returns_to_the_tree(cx: &mut TestAppContext) {
    let dir = tree();
    let bin = Arc::new(FakeTrash::new());
    let model = open_with_trash(cx, &dir, bin.clone());
    let ticket = trash_item(cx, &model, "users");
    notices(cx, &model);
    send(cx, &model, Command::Tree(TreeOp::Restore { ticket }));
    cx.run_until_parked();
    assert_eq!(notices(cx, &model), [NoticeKind::Restored(ip("users"))]);
    assert!(dir.path().join("users/u.yml").exists());
    assert!(
        snap(cx, &model)
            .content
            .requests
            .contains_key(&ip("users/u.yml"))
    );
    assert_eq!(bin.len(), 0);
}

#[gpui_kit::test]
fn undo_after_the_toast_expired_does_nothing(cx: &mut TestAppContext) {
    let dir = tree();
    let bin = Arc::new(FakeTrash::new());
    let model = open_with_trash(cx, &dir, bin.clone());
    let ticket = trash_item(cx, &model, "a.yml");
    notices(cx, &model);
    // The toast closing is what forgets the ticket.
    send(cx, &model, Command::Tree(TreeOp::ForgetTrash { ticket }));
    send(cx, &model, Command::Tree(TreeOp::Restore { ticket }));
    cx.run_until_parked();
    assert_eq!(notices(cx, &model), []);
    assert!(!dir.path().join("a.yml").exists());
    assert_eq!(bin.len(), 1, "the item stays in the platform trash");
}

#[gpui_kit::test]
fn undo_onto_a_taken_name_fails_and_never_overwrites(cx: &mut TestAppContext) {
    let dir = tree();
    let bin = Arc::new(FakeTrash::new());
    let model = open_with_trash(cx, &dir, bin.clone());
    let ticket = trash_item(cx, &model, "a.yml");
    notices(cx, &model);
    let newer = request("newer", "http://x/9");
    std::fs::write(dir.path().join("a.yml"), &newer).unwrap();
    send(cx, &model, Command::Tree(TreeOp::Restore { ticket }));
    cx.run_until_parked();
    let got = notices(cx, &model);
    let [NoticeKind::NotRestored { why: message, .. }] = got.as_slice() else {
        panic!("{got:?}")
    };
    assert!(
        message.contains("already exists") && message.contains("left in the trash"),
        "{message}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.yml")).unwrap(),
        newer
    );
    assert_eq!(bin.len(), 1);
}

fn restore(
    cx: &mut TestAppContext,
    model: &Entity<CollectionModel>,
    ticket: u64,
) -> Vec<NoticeKind> {
    send(cx, model, Command::Tree(TreeOp::Restore { ticket }));
    cx.run_until_parked();
    notices(cx, model)
}

#[gpui_kit::test]
fn a_restore_with_something_in_its_way_keeps_the_ticket(cx: &mut TestAppContext) {
    let dir = tree();
    let bin = Arc::new(FakeTrash::new());
    let model = open_with_trash(cx, &dir, bin.clone());
    let ticket = trash_item(cx, &model, "users/u.yml");
    notices(cx, &model);
    let item = ip("users/u.yml");
    let path = item.to_path(dir.path());
    let refused = |why: String| {
        let item = item.clone();
        [NoticeKind::NotRestored { item, ticket, why }]
    };
    let aside = tempfile::tempdir().unwrap();
    std::fs::rename(dir.path().join("users"), aside.path().join("users")).unwrap();
    let gone = "\"users\" is no longer a real folder. Put it back, then undo again";
    for _ in 0..2 {
        assert_eq!(restore(cx, &model, ticket), refused(gone.to_owned()));
    }
    assert!(!dir.path().join("users").exists(), "it is not made again");
    std::fs::rename(aside.path().join("users"), dir.path().join("users")).unwrap();
    std::fs::write(&path, request("newer", "http://x/9")).unwrap();
    let taken = format!(
        "{} already exists, so the restored copy was left in the trash",
        path.display()
    );
    assert_eq!(restore(cx, &model, ticket), refused(taken));
    assert_eq!(bin.len(), 1);
    std::fs::remove_file(&path).unwrap();
    let back = [NoticeKind::Restored(item.clone())];
    assert_eq!(restore(cx, &model, ticket), back);
    assert_eq!(bin.len(), 0);
    assert_eq!(restore(cx, &model, ticket), [], "now it is used up");
}

#[gpui_kit::test]
fn a_restore_that_fails_for_another_reason_uses_the_ticket_up(cx: &mut TestAppContext) {
    let dir = tree();
    let model = open_with_trash(cx, &dir, Arc::new(FakeTrash::no_restore()));
    let ticket = trash_item(cx, &model, "a.yml");
    notices(cx, &model);
    let got = restore(cx, &model, ticket);
    assert!(
        matches!(got.as_slice(), [NoticeKind::Failed { .. }]),
        "{got:?}"
    );
    assert_eq!(restore(cx, &model, ticket), []);
}

#[gpui_kit::test]
fn a_broken_trash_fails_the_delete_and_keeps_the_file(cx: &mut TestAppContext) {
    let dir = tree();
    let model = open_with_trash(cx, &dir, Arc::new(FakeTrash::broken()));
    trash_item(cx, &model, "a.yml");
    let got = notices(cx, &model);
    assert!(
        matches!(
            got.as_slice(),
            [NoticeKind::Failed {
                target: Some(Target::Request(_)),
                ..
            }]
        ),
        "{got:?}"
    );
    assert!(dir.path().join("a.yml").exists());
}

#[gpui_kit::test]
fn undo_on_a_platform_without_restore_says_it_cannot_be_restored(cx: &mut TestAppContext) {
    let dir = tree();
    let bin = Arc::new(FakeTrash::no_restore());
    let model = open_with_trash(cx, &dir, bin.clone());
    let ticket = trash_item(cx, &model, "a.yml");
    notices(cx, &model);
    send(cx, &model, Command::Tree(TreeOp::Restore { ticket }));
    cx.run_until_parked();
    let got = notices(cx, &model);
    let [NoticeKind::Failed { message, .. }] = got.as_slice() else {
        panic!("{got:?}")
    };
    assert!(
        message.contains("cannot be restored from here") && message.contains("system trash"),
        "{message}"
    );
    assert!(!dir.path().join("a.yml").exists());
    assert_eq!(bin.len(), 1, "the item stays in the platform trash");
}

/// The seqs of `files`, on disk and in the model, which must agree.
fn seqs<const N: usize>(
    cx: &mut TestAppContext,
    model: &Entity<CollectionModel>,
    dir: &tempfile::TempDir,
    files: [&str; N],
) -> [u64; N] {
    let s = snap(cx, model);
    files.map(|file| {
        let text = std::fs::read_to_string(dir.path().join(file)).unwrap();
        let line = text.lines().find(|l| l.trim_start().starts_with("seq:"));
        let on_disk: u64 = line.unwrap().trim()[4..].trim().parse().unwrap();
        assert_eq!(s.content.requests[&ip(file)].seq, Some(on_disk), "{file}");
        on_disk
    })
}

#[gpui_kit::test]
fn undoing_deletes_oldest_first_keeps_the_numbers_dense(cx: &mut TestAppContext) {
    let numbered = |name: &str, seq: &str| {
        request(name, "http://x/0").replace("seq: 1", &format!("seq: {seq}"))
    };
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &numbered("a", "1")),
        ("b.yml", &numbered("b", "2")),
        ("c.yml", &numbered("c", "3")),
    ]);
    let model = open_with_trash(cx, &dir, Arc::new(FakeTrash::new()));
    let a = trash_item(cx, &model, "a.yml");
    let b = trash_item(cx, &model, "b.yml");
    notices(cx, &model);

    send(cx, &model, Command::Tree(TreeOp::Restore { ticket: a }));
    cx.run_until_parked();
    assert_eq!(notices(cx, &model), [NoticeKind::Restored(ip("a.yml"))]);
    assert_eq!(seqs(cx, &model, &dir, ["a.yml", "c.yml"]), [1, 2]);

    send(cx, &model, Command::Tree(TreeOp::Restore { ticket: b }));
    cx.run_until_parked();
    assert_eq!(notices(cx, &model), [NoticeKind::Restored(ip("b.yml"))]);
    assert_eq!(
        seqs(cx, &model, &dir, ["a.yml", "b.yml", "c.yml"]),
        [1, 2, 3]
    );
}

const NO_BIN: &str = "there is no Recycle Bin for this location";

#[gpui_kit::test]
fn an_item_the_trash_cannot_hold_is_reported_with_its_kind_and_stays(cx: &mut TestAppContext) {
    let dir = tree();
    let bin = Arc::new(FakeTrash::cannot_hold(&["a.yml", "users"], NO_BIN));
    let model = open_with_trash(cx, &dir, bin.clone());
    for (rel, folder) in [("a.yml", false), ("users", true)] {
        trash_item(cx, &model, rel);
        let want = NoticeKind::CannotTrash {
            item: ip(rel),
            folder,
            why: NO_BIN.into(),
        };
        assert_eq!(notices(cx, &model), [want]);
        assert!(dir.path().join(rel).exists());
    }
    assert_eq!(bin.len(), 0);
}

#[gpui_kit::test]
fn any_other_refusal_is_a_plain_failure(cx: &mut TestAppContext) {
    let dir = tree();
    let model = open_with_trash(cx, &dir, Arc::new(FakeTrash::refusing("access is denied")));
    trash_item(cx, &model, "a.yml");
    let got = notices(cx, &model);
    assert!(
        matches!(got.as_slice(), [NoticeKind::Failed { .. }]),
        "{got:?}"
    );
    assert!(dir.path().join("a.yml").exists());
}

fn delete_for_good(
    cx: &mut TestAppContext,
    model: &Entity<CollectionModel>,
    rel: &str,
    folder: bool,
) -> Vec<NoticeKind> {
    let op = TreeOp::DeleteForGood {
        item: ip(rel),
        folder,
    };
    send(cx, model, Command::Tree(op));
    cx.run_until_parked();
    notices(cx, model)
}

#[gpui_kit::test]
fn a_delete_for_good_removes_the_item_and_gives_no_ticket(cx: &mut TestAppContext) {
    let dir = tree();
    let bin = Arc::new(FakeTrash::new());
    let model = open_with_trash(cx, &dir, bin.clone());
    let got = delete_for_good(cx, &model, "users", true);
    assert_eq!(got, [NoticeKind::Deleted(ip("users"))]);
    assert!(!dir.path().join("users").exists());
    assert_eq!(bin.len(), 0, "the trash is not involved");
    assert!(
        !snap(cx, &model)
            .content
            .requests
            .contains_key(&ip("users/u.yml"))
    );
}

#[gpui_kit::test]
fn a_delete_for_good_of_another_kind_fails_and_deletes_nothing(cx: &mut TestAppContext) {
    let dir = tree();
    let model = open_with_trash(cx, &dir, Arc::new(FakeTrash::new()));
    let got = delete_for_good(cx, &model, "users", false);
    let [NoticeKind::Failed { message, .. }] = got.as_slice() else {
        panic!("{got:?}")
    };
    assert_eq!(message, "it changed on disk, so nothing was deleted");
    assert!(dir.path().join("users/u.yml").exists());
}

#[test]
fn a_refusal_nobody_offers_on_still_reads_as_an_error() {
    let kind = NoticeKind::CannotTrash {
        item: ip("a.yml"),
        folder: false,
        why: NO_BIN.into(),
    };
    assert_eq!(
        apinata_app::shell::notice_message(&kind).as_deref(),
        Some(
            "could not move it to the trash: there is no Recycle Bin for this location, so \
             nothing was deleted; to delete it for good, use your file manager"
        )
    );
}

// The rename is not in a snapshot yet, and a new item already sits at the old path.
#[gpui_kit::test]
fn a_delete_for_good_follows_a_rename_in_flight(cx: &mut TestAppContext) {
    let dir = tree();
    let model = open_with_trash(cx, &dir, Arc::new(FakeTrash::new()));
    let ops = [
        TreeOp::Rename {
            item: ip("a.yml"),
            name: "b".into(),
            rename_file: true,
        },
        TreeOp::CreateRequest {
            parent: ItemPath::root(),
            name: "a".into(),
        },
        TreeOp::DeleteForGood {
            item: ip("a.yml"),
            folder: false,
        },
    ];
    for op in ops {
        send(cx, &model, Command::Tree(op));
    }
    cx.run_until_parked();
    let want = [
        NoticeKind::Moved {
            from: ip("a.yml"),
            to: ip("b.yml"),
        },
        NoticeKind::Created(ip("a.yml")),
        NoticeKind::Deleted(ip("b.yml")),
    ];
    assert_eq!(notices(cx, &model), want);
    assert!(!dir.path().join("b.yml").exists());
    assert!(dir.path().join("a.yml").exists(), "the new item is kept");
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_delete_for_good_counts_when_the_siblings_cannot_be_renumbered(cx: &mut TestAppContext) {
    let locked = request("x", "http://x/0").replace("seq: 1", "seq: 2");
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/0")),
        ("RO/folder.yml", &folder("RO").replace("seq: 1", "seq: 2")),
        ("RO/x.yml", &locked),
    ]);
    let model = open_with_trash(cx, &dir, Arc::new(FakeTrash::new()));
    // An edit held back by a change on disk is what the delete has to forget.
    let file = dir.path().join("a.yml");
    std::fs::write(&file, request("a", "http://x/disk")).unwrap();
    send(cx, &model, Command::Reload(vec![file.clone()]));
    send(cx, &model, edit_url("a.yml", "http://x/mine"));
    cx.run_until_parked();
    let a = Target::Request(ip("a.yml"));
    assert!(snap(cx, &model).stale.contains_key(&a));
    notices(cx, &model);

    let _guard = ReadOnly::new(dir.path().join("RO"));
    // Root writes through the mode, so the failure cannot be staged.
    if std::fs::write(dir.path().join("RO/probe"), "").is_ok() {
        return;
    }
    let got = delete_for_good(cx, &model, "RO/x.yml", false);
    let [NoticeKind::Failed { message, .. }] = got.as_slice() else {
        panic!("{got:?}")
    };
    assert!(message.starts_with("RO/x.yml: "), "{message}");

    let got = delete_for_good(cx, &model, "a.yml", false);
    let [NoticeKind::Warnings(texts), NoticeKind::Deleted(item)] = got.as_slice() else {
        panic!("{got:?}")
    };
    let [text] = texts.as_slice() else {
        panic!("{texts:?}")
    };
    assert!(
        text.starts_with("Deleted, but could not renumber the siblings: RO/folder.yml"),
        "{text}"
    );
    assert_eq!(item, &ip("a.yml"));
    assert!(!file.exists());
    assert!(!snap(cx, &model).stale.contains_key(&a), "forgotten");
}

/// A read-only folder, writable again on drop so its temporary parent can be removed.
#[cfg(unix)]
struct ReadOnly(std::path::PathBuf);

#[cfg(unix)]
impl ReadOnly {
    fn new(dir: std::path::PathBuf) -> ReadOnly {
        let guard = ReadOnly(dir);
        guard.set(0o555);
        guard
    }

    fn set(&self, mode: u32) {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(mode)).unwrap();
    }
}

#[cfg(unix)]
impl Drop for ReadOnly {
    fn drop(&mut self) {
        self.set(0o755);
    }
}

/// `users/u.yml` is in the trash, and `users` went away and came back; the app has read only
/// that it went.
fn trashed_in_a_folder_just_back(
    cx: &mut TestAppContext,
    dir: &tempfile::TempDir,
) -> (Entity<CollectionModel>, u64) {
    std::fs::write(dir.path().join("users/v.yml"), request("v", "http://x/0")).unwrap();
    let model = open_with_trash(cx, dir, Arc::new(FakeTrash::new()));
    for rel in ["a.yml", "users/v.yml"] {
        send(cx, &model, edit_url(rel, "http://x/draft"));
    }
    let ticket = trash_item(cx, &model, "users/u.yml");
    let away = tempfile::tempdir().unwrap();
    std::fs::rename(dir.path().join("users"), away.path().join("users")).unwrap();
    send(cx, &model, Command::ReloadAll);
    cx.run_until_parked();
    std::fs::rename(away.path().join("users"), dir.path().join("users")).unwrap();
    notices(cx, &model);
    (model, ticket)
}

fn change_outside(dir: &tempfile::TempDir, rel: &str) -> Command {
    std::fs::write(dir.path().join(rel), request("disk", "http://x/disk")).unwrap();
    Command::Reload(vec![dir.path().join(rel)])
}

#[gpui_kit::test]
fn a_restore_leaves_a_change_elsewhere_for_the_app_to_see(cx: &mut TestAppContext) {
    let dir = tree();
    std::fs::write(dir.path().join("b.yml"), request("b", "http://x/0")).unwrap();
    let (model, ticket) = trashed_in_a_folder_just_back(cx, &dir);
    let watcher = [change_outside(&dir, "a.yml"), change_outside(&dir, "b.yml")];
    send(cx, &model, Command::Tree(TreeOp::Restore { ticket }));
    for reload in watcher {
        send(cx, &model, reload);
    }
    // Typed before any of this was shown.
    send(cx, &model, edit_url("b.yml", "http://x/mine"));
    cx.run_until_parked();
    let s = snap(cx, &model);
    assert!(s.content.requests.contains_key(&ip("users/u.yml")));
    let b = Target::Request(ip("b.yml"));
    assert!(s.stale.contains_key(&b), "the edit is held");
    assert_eq!(url(&s, "b.yml"), "http://x/disk");
    let a = &s.content.requests[&ip("a.yml")];
    assert_eq!(a.disk, DiskState::Changed, "the unsaved one is marked");
}

#[gpui_kit::test]
fn a_restore_tells_what_changed_in_the_folder_it_read(cx: &mut TestAppContext) {
    let dir = tree();
    let (model, ticket) = trashed_in_a_folder_just_back(cx, &dir);
    let watcher = change_outside(&dir, "users/v.yml");
    send(cx, &model, Command::Tree(TreeOp::Restore { ticket }));
    send(cx, &model, watcher);
    cx.run_until_parked();
    let s = snap(cx, &model);
    assert!(s.content.requests.contains_key(&ip("users/u.yml")));
    let v = &s.content.requests[&ip("users/v.yml")];
    assert_eq!(
        (v.disk, v.url.as_str()),
        (DiskState::Changed, "http://x/draft")
    );
    let users = s.content.rows.iter().find(|r| r.path == ip("users"));
    assert_eq!(users.unwrap().disk, DiskState::Present);
}
