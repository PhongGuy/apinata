//! Planning and applying a spec update through the actor, with a fake trash.

use crate::support;

use apinata_app::actor::Faults;
use apinata_app::command::{Command, Edit, NoticeKind, Target, TreeOp};
use apinata_app::model::CollectionModel;
use apinata_core::import::{
    CollectionFormat, CollectionOptions, ImportBundle, UpdateSummary, parse_collections,
    write_collection,
};
use apinata_core::{AuthSpec, MemoryStore, OAuth2Flow, OAuth2Spec};
use gpui_kit::{Entity, TestAppContext};
use std::fs;
use std::path::Path;
use std::sync::Arc;
use support::fake_trash::FakeTrash;
use support::*;

const V1: &[u8] = include_bytes!("../../apinata-core/tests/fixtures/openapi/update-v1.json");
const V2: &[u8] = include_bytes!("../../apinata-core/tests/fixtures/openapi/update-v2.json");

fn bundle(spec: &[u8]) -> Arc<ImportBundle> {
    let mut all = parse_collections(
        Some(CollectionFormat::OpenApi),
        spec,
        &CollectionOptions::default(),
    )
    .expect("parses");
    Arc::new(all.remove(0))
}

/// A collection imported from the v1 spec, opened with a fake trash.
fn open_v1(
    cx: &mut TestAppContext,
    parent: &Path,
    bin: Arc<FakeTrash>,
) -> (Entity<CollectionModel>, std::path::PathBuf) {
    open_spec(cx, parent, bin, V1)
}

/// A collection imported from `spec`, opened with a fake trash.
fn open_spec(
    cx: &mut TestAppContext,
    parent: &Path,
    bin: Arc<FakeTrash>,
    spec: &[u8],
) -> (Entity<CollectionModel>, std::path::PathBuf) {
    let b = bundle(spec);
    let (c, _) = write_collection(parent, &b.collection, &b.environments, &MemoryStore::new())
        .expect("writes");
    let root = c.root().to_path_buf();
    let faults = Faults {
        trash: Some(bin),
        ..Faults::default()
    };
    let model = cx.update(|cx| {
        CollectionModel::open_with_faults(root.clone(), Arc::new(MemoryStore::new()), faults, cx)
    });
    cx.run_until_parked();
    (model, root)
}

fn plan(
    cx: &mut TestAppContext,
    model: &Entity<CollectionModel>,
    spec: &[u8],
    prune: bool,
) -> Result<UpdateSummary, String> {
    let (reply, answer) = async_channel::bounded(1);
    let bundle = bundle(spec);
    send(
        cx,
        model,
        Command::PlanUpdate {
            folder: None,
            bundle,
            prune,
            reply,
        },
    );
    cx.run_until_parked();
    answer.try_recv().expect("the actor replied")
}

fn apply(
    cx: &mut TestAppContext,
    model: &Entity<CollectionModel>,
    spec: &[u8],
    prune: bool,
) -> Result<UpdateSummary, String> {
    let (reply, answer) = async_channel::bounded(1);
    let bundle = bundle(spec);
    send(
        cx,
        model,
        Command::ApplyUpdate {
            folder: None,
            bundle,
            prune,
            take: Vec::new(),
            reply,
        },
    );
    cx.run_until_parked();
    answer.try_recv().expect("the actor replied")
}

fn info(cx: &mut TestAppContext, model: &Entity<CollectionModel>) -> bool {
    let (reply, answer) = async_channel::bounded(1);
    send(cx, model, Command::UpdateInfo { reply });
    cx.run_until_parked();
    answer.try_recv().expect("the actor replied")
}

#[gpui_kit::test]
fn the_plan_equals_what_apply_then_does(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let (model, root) = open_v1(cx, parent.path(), Arc::new(FakeTrash::new()));
    assert!(info(cx, &model));
    let planned = plan(cx, &model, V2, false).expect("planned");
    assert!(!planned.added.is_empty() && !planned.changed.is_empty());
    let before = fs::read_to_string(root.join("people/getUser.yml")).unwrap();
    let applied = apply(cx, &model, V2, false).expect("applied");
    assert_eq!(format!("{planned:?}"), format!("{applied:?}"));
    assert_ne!(
        fs::read_to_string(root.join("people/getUser.yml")).unwrap(),
        before
    );
}

#[gpui_kit::test]
fn the_model_shows_the_updated_content_after_apply(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let (model, _) = open_v1(cx, parent.path(), Arc::new(FakeTrash::new()));
    let before = url(&snap(cx, &model), "people/getUser.yml");
    apply(cx, &model, V2, false).expect("applied");
    let s = snap(cx, &model);
    assert_ne!(url(&s, "people/getUser.yml"), before);
    assert!(s.content.requests.contains_key(&ip("people/listUsers.yml")));
}

#[gpui_kit::test]
fn without_prune_nothing_is_removed(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let bin = Arc::new(FakeTrash::new());
    let (model, root) = open_v1(cx, parent.path(), bin.clone());
    let s = apply(cx, &model, V2, false).expect("applied");
    assert!(s.pruned.is_empty() && !s.orphaned.is_empty());
    assert!(root.join("legacy/removeLegacy.yml").exists());
    assert_eq!(bin.len(), 0);
}

#[gpui_kit::test]
fn prune_trashes_the_orphan_and_it_can_be_restored(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let bin = Arc::new(FakeTrash::new());
    let (model, root) = open_v1(cx, parent.path(), bin.clone());
    let planned = plan(cx, &model, V2, true).expect("planned");
    assert!(
        root.join("legacy/removeLegacy.yml").exists(),
        "a plan writes nothing"
    );
    let s = apply(cx, &model, V2, true).expect("applied");
    // The removal is undone in the app, so the applied run says nothing the plan did not.
    assert!(s.notes.iter().all(|n| !n.detail.contains("trash")), "{s:?}");
    assert_eq!(format!("{planned:?}"), format!("{s:?}"));
    assert_eq!(s.pruned.len(), 1);
    let file = root.join("legacy/removeLegacy.yml");
    let item = ip("legacy/removeLegacy.yml");
    assert!(!file.exists());
    assert_eq!(bin.len(), 1);
    let got = notices(cx, &model);
    let [
        NoticeKind::Trashed {
            item: trashed,
            ticket,
        },
    ] = got.as_slice()
    else {
        panic!("{got:?}")
    };
    assert_eq!(*trashed, item);
    send(
        cx,
        &model,
        Command::Tree(TreeOp::Restore { ticket: *ticket }),
    );
    cx.run_until_parked();
    assert_eq!(notices(cx, &model), [NoticeKind::Restored(item)]);
    assert!(file.exists());
    assert_eq!(bin.len(), 0);
}

#[gpui_kit::test]
fn undo_on_a_platform_without_restore_points_to_the_system_trash(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let bin = Arc::new(FakeTrash::no_restore());
    let (model, root) = open_v1(cx, parent.path(), bin.clone());
    apply(cx, &model, V2, true).expect("applied");
    let got = notices(cx, &model);
    let [NoticeKind::Trashed { ticket, .. }] = got.as_slice() else {
        panic!("{got:?}")
    };
    send(
        cx,
        &model,
        Command::Tree(TreeOp::Restore { ticket: *ticket }),
    );
    cx.run_until_parked();
    let got = notices(cx, &model);
    let [NoticeKind::Failed { message, .. }] = got.as_slice() else {
        panic!("{got:?}")
    };
    assert!(
        message.contains("cannot be restored from here") && message.contains("system trash"),
        "{message}"
    );
    assert!(!root.join("legacy/removeLegacy.yml").exists());
    assert_eq!(bin.len(), 1, "the request stays in the platform trash");
}

#[gpui_kit::test]
fn a_collection_without_a_baseline_says_so(cx: &mut TestAppContext) {
    let dir = collection();
    let model = open(cx, &dir);
    assert!(!info(cx, &model));
    for result in [plan(cx, &model, V2, false), apply(cx, &model, V2, false)] {
        let message = result.expect_err("refused");
        assert!(message.contains("Not imported from a spec"), "{message}");
    }
}

#[gpui_kit::test]
fn unsaved_edits_block_apply_and_change_nothing(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let (model, root) = open_v1(cx, parent.path(), Arc::new(FakeTrash::new()));
    send(cx, &model, edit_url("people/getUser.yml", "http://edited/"));
    cx.run_until_parked();
    let before = fs::read_to_string(root.join("people/getUser.yml")).unwrap();
    let message = apply(cx, &model, V2, false).expect_err("blocked");
    assert!(message.contains("unsaved edits"), "{message}");
    assert_eq!(
        fs::read_to_string(root.join("people/getUser.yml")).unwrap(),
        before
    );
    assert!(
        plan(cx, &model, V2, false).is_ok(),
        "a plan is still allowed"
    );
}

#[gpui_kit::test]
fn a_broken_trash_refuses_a_prune_before_writing(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let (model, root) = open_v1(cx, parent.path(), Arc::new(FakeTrash::broken()));
    let before = fs::read_to_string(root.join("people/getUser.yml")).unwrap();
    for result in [plan(cx, &model, V2, true), apply(cx, &model, V2, true)] {
        let message = result.expect_err("refused");
        assert!(message.contains("The trash is not available"), "{message}");
    }
    assert!(root.join("legacy/removeLegacy.yml").exists());
    assert_eq!(
        fs::read_to_string(root.join("people/getUser.yml")).unwrap(),
        before,
        "nothing was written"
    );
    assert!(
        apply(cx, &model, V2, false).is_ok(),
        "no prune needs no trash"
    );
}

/// Three requests in one folder; `ONE` drops the first and last, `THREE_DOCS` changes the
/// first one's description.
const THREE: &[u8] = br#"{"openapi":"3.0.3","info":{"title":"Shop","version":"1"},"paths":{
 "/legacy/a":{"get":{"tags":["legacy"],"operationId":"legacyA","responses":{"200":{"description":"ok"}}}},
 "/legacy/b":{"get":{"tags":["legacy"],"operationId":"legacyB","responses":{"200":{"description":"ok"}}}},
 "/legacy/c":{"get":{"tags":["legacy"],"operationId":"legacyC","responses":{"200":{"description":"ok"}}}}}}"#;
const ONE: &[u8] = br#"{"openapi":"3.0.3","info":{"title":"Shop","version":"2"},"paths":{
 "/legacy/b":{"get":{"tags":["legacy"],"operationId":"legacyB","responses":{"200":{"description":"ok"}}}}}}"#;
const THREE_DOCS: &[u8] = br#"{"openapi":"3.0.3","info":{"title":"Shop","version":"3"},"paths":{
 "/legacy/a":{"get":{"tags":["legacy"],"operationId":"legacyA","description":"Now documented.","responses":{"200":{"description":"ok"}}}},
 "/legacy/b":{"get":{"tags":["legacy"],"operationId":"legacyB","responses":{"200":{"description":"ok"}}}},
 "/legacy/c":{"get":{"tags":["legacy"],"operationId":"legacyC","responses":{"200":{"description":"ok"}}}}}}"#;

/// Applies `ONE` with removal to the open `THREE` collection; the tickets, newest removal first,
/// the order an undo restores them in.
fn prune_two(cx: &mut TestAppContext, model: &Entity<CollectionModel>) -> Vec<u64> {
    apply(cx, model, ONE, true).expect("applied");
    let mut tickets: Vec<u64> = notices(cx, model)
        .into_iter()
        .filter_map(|n| match n {
            NoticeKind::Trashed { ticket, .. } => Some(ticket),
            _ => None,
        })
        .collect();
    assert_eq!(tickets.len(), 2);
    tickets.reverse();
    tickets
}

fn restore(cx: &mut TestAppContext, model: &Entity<CollectionModel>, ticket: u64) {
    send(cx, model, Command::Tree(TreeOp::Restore { ticket }));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn an_undone_removal_is_refreshed_by_a_later_update_as_generated(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let (model, _) = open_spec(cx, parent.path(), Arc::new(FakeTrash::new()), THREE);
    for ticket in prune_two(cx, &model) {
        restore(cx, &model, ticket);
    }
    let got = notices(cx, &model);
    assert!(
        got.iter().all(|n| matches!(n, NoticeKind::Restored(_))),
        "{got:?}"
    );
    let s = apply(cx, &model, THREE_DOCS, false).expect("applied");
    let changed: Vec<&str> = s.changed.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(changed, ["legacy/legacyA.yml"], "{s:?}");
    assert!(
        s.notes.iter().all(|n| !n.detail.contains("not generated")),
        "{:?}",
        s.notes
    );
}

#[gpui_kit::test]
fn undo_after_a_later_update_re_added_the_request_never_overwrites_it(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let bin = Arc::new(FakeTrash::new());
    let (model, root) = open_spec(cx, parent.path(), bin.clone(), THREE);
    let tickets = prune_two(cx, &model);
    let s = apply(cx, &model, THREE_DOCS, false).expect("applied");
    assert_eq!(s.added.len(), 2, "{s:?}");
    let files = ["legacy/legacyA.yml", "legacy/legacyC.yml"];
    let re_added: Vec<Vec<u8>> = files
        .iter()
        .map(|f| fs::read(root.join(f)).unwrap())
        .collect();
    for ticket in tickets {
        restore(cx, &model, ticket);
        let got = notices(cx, &model);
        assert!(
            matches!(got.as_slice(), [NoticeKind::NotRestored { .. }]),
            "the restore is refused: {got:?}"
        );
    }
    let now: Vec<Vec<u8>> = files
        .iter()
        .map(|f| fs::read(root.join(f)).unwrap())
        .collect();
    assert_eq!(now, re_added, "the re-added files are untouched");
    assert_eq!(bin.len(), 2, "the removed ones stay in the trash");
}

/// Changes the file at `rel` on disk in a setting no spec owns, so a prune still takes it.
pub(crate) fn change_timeout(root: &Path, rel: &str) -> std::path::PathBuf {
    let file = root.join(rel);
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("timeout: inherit"), "{text}");
    fs::write(&file, text.replace("timeout: inherit", "timeout: 5000")).unwrap();
    file
}

#[gpui_kit::test]
fn held_back_edits_block_apply_and_remove_nothing(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let bin = Arc::new(FakeTrash::new());
    let (model, root) = open_v1(cx, parent.path(), bin.clone());
    let rel = "legacy/removeLegacy.yml";
    let file = change_timeout(&root, rel);
    send(cx, &model, Command::Reload(vec![file.clone()]));
    send(cx, &model, edit_url(rel, "http://mine/"));
    cx.run_until_parked();
    let held = Target::Request(ip(rel));
    assert!(snap(cx, &model).stale.contains_key(&held), "held back");
    let user = fs::read_to_string(root.join("people/getUser.yml")).unwrap();
    for prune in [true, false] {
        let message = apply(cx, &model, V2, prune).expect_err("blocked");
        assert_eq!(
            message,
            "Save or discard your unsaved edits in this collection first"
        );
        assert!(file.exists());
        assert_eq!(bin.len(), 0);
        let now = fs::read_to_string(root.join("people/getUser.yml")).unwrap();
        assert_eq!(now, user, "nothing was written");
        assert!(snap(cx, &model).stale.contains_key(&held), "still held");
    }
    assert!(
        plan(cx, &model, V2, true).is_ok(),
        "a plan is still allowed"
    );
    send(cx, &model, Command::DiscardStale(held));
    cx.run_until_parked();
    let done = apply(cx, &model, V2, true).expect("applied once discarded");
    assert_eq!(done.pruned, [ip(rel)]);
}

// With its request gone from the collection no banner offers to discard the edit, and the
// update cannot lose it, so it must not block every update until the collection closes.
#[gpui_kit::test]
fn an_edit_held_for_a_request_no_longer_there_does_not_block(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let (model, root) = open_v1(cx, parent.path(), Arc::new(FakeTrash::new()));
    let rel = "legacy/removeLegacy.yml";
    fs::remove_file(root.join(rel)).unwrap();
    send(cx, &model, Command::Reload(vec![root.join(rel)]));
    send(cx, &model, edit_url(rel, "http://mine/"));
    cx.run_until_parked();
    let s = snap(cx, &model);
    assert!(s.stale.contains_key(&Target::Request(ip(rel))), "held back");
    assert!(!s.content.requests.contains_key(&ip(rel)), "gone");
    apply(cx, &model, V2, false).expect("applied");
}

#[gpui_kit::test]
fn held_back_folder_settings_block_apply(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let bin = Arc::new(FakeTrash::new());
    let (model, root) = open_v1(cx, parent.path(), bin.clone());
    let file = root.join("legacy/folder.yml");
    fs::write(&file, folder("Changed on disk")).unwrap();
    let held = Target::Folder(ip("legacy"));
    send(cx, &model, Command::Reload(vec![file]));
    let edit = Command::Edit {
        target: held.clone(),
        edit: Edit::Docs("mine".into()),
    };
    send(cx, &model, edit);
    cx.run_until_parked();
    assert!(snap(cx, &model).stale.contains_key(&held), "held back");
    let message = apply(cx, &model, V2, true).expect_err("blocked");
    assert!(message.contains("unsaved edits"), "{message}");
    assert_eq!(bin.len(), 0);
    send(cx, &model, Command::DiscardStale(held));
    cx.run_until_parked();
    apply(cx, &model, V2, true).expect("applied once discarded");
}

// The app lists such an item but cannot open it, so nobody could discard the edit.
#[gpui_kit::test]
fn an_edit_held_for_an_item_the_app_cannot_open_does_not_block(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let (model, root) = open_v1(cx, parent.path(), Arc::new(FakeTrash::new()));
    let file = root.join("odd.yml");
    fs::write(&file, ODD_MCP).unwrap();
    send(cx, &model, Command::Reload(vec![file.clone()]));
    cx.run_until_parked();
    fs::write(&file, ODD_MCP.replace("command: node", "command: deno")).unwrap();
    send(cx, &model, Command::Reload(vec![file]));
    send(cx, &model, edit_url("odd.yml", "http://mine/"));
    cx.run_until_parked();
    let held = Target::Request(ip("odd.yml"));
    assert!(snap(cx, &model).stale.contains_key(&held), "held back");
    apply(cx, &model, V2, true).expect("applied");
}

fn type_secret(
    cx: &mut TestAppContext,
    model: &Entity<CollectionModel>,
    target: &Target,
    secret: &str,
) {
    let mut auth = OAuth2Spec::new(OAuth2Flow::ClientCredentials);
    auth.access_token_url = "http://id/token".into();
    auth.client_id = "svc".into();
    auth.client_secret = secret.into();
    let typed = Command::Edit {
        target: target.clone(),
        edit: Edit::Auth(AuthSpec::OAuth2(auth)),
    };
    send(cx, model, typed);
    cx.run_until_parked();
}

// Replaces the saved client secret of `rel`. The reference to `.env` keeps its name, so the
// request reads as saved while only the app holds the new value.
fn replace_secret(cx: &mut TestAppContext, model: &Entity<CollectionModel>, rel: &str) -> Target {
    let target = Target::Request(ip(rel));
    type_secret(cx, model, &target, "old-secret");
    send(cx, model, Command::Save(target.clone()));
    type_secret(cx, model, &target, "new-secret");
    let s = snap(cx, model);
    assert!(s.secrets_unsaved.contains(&target), "only held");
    assert!(!s.content.requests[&ip(rel)].dirty, "reads as saved");
    target
}

#[gpui_kit::test]
fn a_replaced_secret_blocks_a_prune_of_its_request_until_saved(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let bin = Arc::new(FakeTrash::new());
    let (model, root) = open_v1(cx, parent.path(), bin.clone());
    let rel = "legacy/removeLegacy.yml";
    let target = replace_secret(cx, &model, rel);
    let user = fs::read_to_string(root.join("people/getUser.yml")).unwrap();
    let message = apply(cx, &model, V2, true).expect_err("blocked");
    assert_eq!(
        message,
        "Save or discard your unsaved edits in this collection first"
    );
    assert!(root.join(rel).exists());
    assert_eq!(bin.len(), 0);
    let now = fs::read_to_string(root.join("people/getUser.yml")).unwrap();
    assert_eq!(now, user, "nothing was written");
    assert!(snap(cx, &model).secrets_unsaved.contains(&target));
    send(cx, &model, Command::Save(target));
    cx.run_until_parked();
    let env = fs::read_to_string(root.join(".env")).unwrap();
    assert!(env.contains("new-secret"), "{env}");
    let done = apply(cx, &model, V2, true).expect("applied once saved");
    assert_eq!(done.pruned, [ip(rel)]);
}

#[gpui_kit::test]
fn a_replaced_secret_does_not_block_an_update_without_prune(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let (model, _) = open_v1(cx, parent.path(), Arc::new(FakeTrash::new()));
    let target = replace_secret(cx, &model, "legacy/removeLegacy.yml");
    apply(cx, &model, V2, false).expect("applied");
    assert!(snap(cx, &model).secrets_unsaved.contains(&target), "kept");
}

// The update rewrites this request, but never its auth.
#[gpui_kit::test]
fn a_secret_of_a_request_the_spec_keeps_does_not_block_a_prune(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let (model, root) = open_v1(cx, parent.path(), Arc::new(FakeTrash::new()));
    let target = replace_secret(cx, &model, "people/getUser.yml");
    let done = apply(cx, &model, V2, true).expect("applied");
    assert_eq!(done.pruned, [ip("legacy/removeLegacy.yml")]);
    let changed: Vec<&str> = done.changed.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(changed, ["people/getUser.yml"]);
    assert!(snap(cx, &model).secrets_unsaved.contains(&target), "kept");
    send(cx, &model, Command::Save(target));
    cx.run_until_parked();
    let env = fs::read_to_string(root.join(".env")).unwrap();
    assert!(env.contains("new-secret"), "{env}");
}

// An update never touches a request that was never saved, so its secret is not at risk.
#[gpui_kit::test]
fn a_secret_of_a_never_saved_request_does_not_block(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let (model, _) = open_v1(cx, parent.path(), Arc::new(FakeTrash::new()));
    let draft = crate::actor_drafts::create(cx, &model, ip("legacy"));
    let draft = Target::Request(draft);
    type_secret(cx, &model, &draft, "typed-secret");
    assert!(snap(cx, &model).secrets_unsaved.contains(&draft), "held");
    apply(cx, &model, V2, true).expect("applied");
    assert!(snap(cx, &model).secrets_unsaved.contains(&draft), "kept");
}

// Its folder went from disk before the edit, so the edit is held; an update leaves drafts alone.
#[gpui_kit::test]
fn an_edit_held_for_a_never_saved_request_does_not_block(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let (model, root) = open_v1(cx, parent.path(), Arc::new(FakeTrash::new()));
    let draft = crate::actor_drafts::create(cx, &model, ip("legacy"));
    fs::remove_dir_all(root.join("legacy")).unwrap();
    send(cx, &model, Command::Reload(vec![root.join("legacy")]));
    send(cx, &model, edit_url(draft.as_str(), "http://mine/"));
    cx.run_until_parked();
    let held = Target::Request(draft.clone());
    let s = snap(cx, &model);
    assert!(s.stale.contains_key(&held), "held back");
    assert!(s.content.requests.contains_key(&draft), "still listed");
    apply(cx, &model, V2, true).expect("applied");
    assert!(snap(cx, &model).stale.contains_key(&held), "still held");
}

/// Sends an update from `V2`, then an edit of each of `rels`, all before the actor runs.
fn update_then_edit(
    cx: &mut TestAppContext,
    model: &Entity<CollectionModel>,
    prune: bool,
    rels: &[&str],
) -> UpdateSummary {
    let (reply, answer) = async_channel::bounded(1);
    let update = Command::ApplyUpdate {
        folder: None,
        bundle: bundle(V2),
        prune,
        take: Vec::new(),
        reply,
    };
    send(cx, model, update);
    for rel in rels {
        send(cx, model, edit_url(rel, "http://mine/"));
    }
    cx.run_until_parked();
    answer.try_recv().expect("replied").expect("applied")
}

#[gpui_kit::test]
fn a_removal_holds_edits_of_what_changed_outside_and_of_nothing_else(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let (model, root) = open_v1(cx, parent.path(), Arc::new(FakeTrash::new()));
    // Behind the removed request, so its removal gives each a new number.
    let (outside, renumbered) = ("legacy/own.yml", "legacy/other.yml");
    let own = |seq: u64, url: &str| request("own", url).replace("seq: 1", &format!("seq: {seq}"));
    fs::write(root.join(outside), own(7, "http://x/0")).unwrap();
    fs::write(root.join(renumbered), own(8, "http://x/0")).unwrap();
    send(cx, &model, Command::ReloadAll);
    cx.run_until_parked();
    let before = fs::read_to_string(root.join(renumbered)).unwrap();
    fs::write(root.join(outside), own(7, "http://x/disk")).unwrap();
    let updated = "people/getUser.yml";
    let s = update_then_edit(cx, &model, true, &[outside, renumbered, updated]);
    assert_eq!(s.pruned.len(), 1, "{s:?}");
    assert!(s.changed.iter().any(|c| c.path == ip(updated)), "{s:?}");
    assert_ne!(fs::read_to_string(root.join(renumbered)).unwrap(), before);
    let now = snap(cx, &model);
    let held: Vec<&Target> = now.stale.keys().collect();
    assert_eq!(held, [&Target::Request(ip(outside))]);
    assert_eq!(url(&now, outside), "http://x/disk");
    assert_eq!(url(&now, renumbered), "http://mine/");
    assert_eq!(url(&now, updated), "http://mine/");
}

#[gpui_kit::test]
fn an_edit_of_a_request_the_update_could_not_write_is_held(cx: &mut TestAppContext) {
    let parent = tempfile::tempdir().unwrap();
    let (model, root) = open_v1(cx, parent.path(), Arc::new(FakeTrash::new()));
    let rel = "people/getUser.yml";
    change_timeout(&root, rel);
    let s = update_then_edit(cx, &model, false, &[rel]);
    assert!(s.changed.iter().all(|c| c.path != ip(rel)), "{s:?}");
    let now = snap(cx, &model);
    assert!(now.stale.contains_key(&Target::Request(ip(rel))));
    assert_ne!(url(&now, rel), "http://mine/");
}
