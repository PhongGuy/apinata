use apinata_app::command::{Notice, NoticeKind, Target};
use apinata_app::sidebar::batch::{
    Batch, Refusal, UndoClaim, Verb, bulk_delete_ask, claim_undo, delete_for_good_ask, items_label,
    permanent_delete_ask, single_delete_ask,
};
use apinata_app::sidebar::multi::Tally;
use apinata_app::ui::ToastKind;
use apinata_core::ItemPath;
use std::path::PathBuf;

fn ip(p: &str) -> ItemPath {
    ItemPath::new(p).unwrap()
}
fn notice(command: u64, kind: NoticeKind) -> Notice {
    Notice { command, kind }
}
fn failed(command: u64, item: &str, why: &str) -> Notice {
    notice(
        command,
        NoticeKind::Failed {
            target: Some(Target::Request(ip(item))),
            message: why.into(),
            row: None,
        },
    )
}
/// The summary's text, without its kind.
fn text(b: &Batch) -> Option<String> {
    b.summary().map(|(_, text)| text)
}
fn kind(b: &Batch) -> Option<ToastKind> {
    b.summary().map(|(kind, _)| kind)
}
fn root() -> PathBuf {
    PathBuf::from("/c")
}
fn batch(verb: Verb) -> Batch {
    Batch::new(
        verb,
        root(),
        0,
        vec![(5, ip("a.yml")), (6, ip("b.yml")), (7, ip("f/c.yml"))],
    )
}

#[test]
fn a_clean_batch_finishes_without_a_summary() {
    let mut b = batch(Verb::Delete);
    for (id, p) in [(5, "a.yml"), (6, "b.yml"), (7, "f/c.yml")] {
        assert!(b.record(&root(), 0, &notice(id, NoticeKind::Deleted(ip(p)))));
    }
    assert!(b.is_finished());
    assert_eq!(b.summary(), None);
}

#[test]
fn partial_failure_names_each_file_and_reason_in_command_order() {
    let mut b = batch(Verb::Delete);
    b.record(&root(), 0, &notice(5, NoticeKind::Deleted(ip("a.yml"))));
    b.record(&root(), 0, &failed(6, "b.yml", "permission denied"));
    b.record(
        &root(),
        0,
        &notice(7, NoticeKind::NotFound(Target::Request(ip("f/c.yml")))),
    );
    assert!(b.is_finished());
    assert_eq!(
        text(&b).as_deref(),
        Some(
            "Deleted 1 of 3. Could not delete: b.yml (permission denied), c.yml (it no longer exists)"
        )
    );
}

#[test]
fn moves_use_their_own_verb() {
    let mut b = batch(Verb::Move);
    b.record(
        &root(),
        0,
        &notice(
            5,
            NoticeKind::Moved {
                from: ip("a.yml"),
                to: ip("f/a.yml"),
            },
        ),
    );
    b.record(&root(), 0, &failed(6, "b.yml", "exists"));
    b.record(
        &root(),
        0,
        &notice(
            7,
            NoticeKind::Moved {
                from: ip("f/c.yml"),
                to: ip("c.yml"),
            },
        ),
    );
    assert_eq!(
        text(&b).as_deref(),
        Some("Moved 2 of 3. Could not move: b.yml (exists)")
    );
}

#[test]
fn other_roots_untracked_ids_and_unrelated_kinds_are_ignored() {
    let mut b = batch(Verb::Delete);
    assert!(!b.record(
        &PathBuf::from("/other"),
        0,
        &notice(5, NoticeKind::Deleted(ip("a.yml")))
    ));
    // The same root opened again is another instance whose ids start over.
    assert!(!b.record(&root(), 1, &notice(5, NoticeKind::Deleted(ip("a.yml")))));
    assert!(!b.record(&root(), 0, &notice(99, NoticeKind::Deleted(ip("a.yml")))));
    assert!(!b.record(&root(), 0, &notice(5, NoticeKind::Created(ip("a.yml")))));
    assert!(!b.is_finished());
}

#[test]
fn settle_counts_a_silent_command_as_done_once_acknowledged() {
    let mut b = batch(Verb::Move);
    b.record(
        &root(),
        0,
        &notice(
            5,
            NoticeKind::Moved {
                from: ip("a.yml"),
                to: ip("f/a.yml"),
            },
        ),
    );
    b.record(&root(), 0, &failed(6, "b.yml", "exists"));
    b.settle(6);
    assert!(!b.is_finished(), "command 7 is not acknowledged yet");
    b.settle(7);
    assert!(b.is_finished());
    assert_eq!(
        text(&b).as_deref(),
        Some("Moved 2 of 3. Could not move: b.yml (exists)")
    );
}

#[test]
fn counts_and_the_delete_prompt_text() {
    let t = |folders, requests| Tally {
        folders,
        requests,
        others: 0,
    };
    let none = Tally::default();
    assert_eq!(items_label(1), "1 item");
    assert_eq!(items_label(5), "5 items");
    let clean = bulk_delete_ask(t(1, 2), none, false);
    assert_eq!(&*clean.title, "Delete 1 folder and 2 requests?");
    assert_eq!(
        clean.detail.as_deref(),
        Some("Folders are deleted with everything inside them.")
    );
    let dirty = bulk_delete_ask(t(1, 1), none, true);
    assert_eq!(
        dirty.detail.as_deref(),
        Some(
            "Folders are deleted with everything inside them. Unsaved edits are lost, and Undo \
             doesn't bring them back."
        )
    );
    assert_eq!((dirty.default, dirty.cancel), (1, 0));
    // Without a folder in the set, the folder sentence is left out.
    assert_eq!(
        &*bulk_delete_ask(t(0, 2), none, false).title,
        "Delete 2 requests?"
    );
    assert_eq!(bulk_delete_ask(t(0, 2), none, false).detail, None);
    assert_eq!(
        bulk_delete_ask(t(0, 2), none, true).detail.as_deref(),
        Some("Unsaved edits are lost, and Undo doesn't bring them back.")
    );
}

// Rows nobody selected that go with their folder are counted out in the prompt.
#[test]
fn the_delete_prompt_counts_rows_inside_folders_that_were_not_selected() {
    let t = |folders, requests, others| Tally {
        folders,
        requests,
        others,
    };
    let detail = |ask: apinata_app::confirm::Ask| ask.detail.map(|d| d.to_string());
    assert_eq!(
        detail(bulk_delete_ask(t(1, 5, 0), t(0, 1, 0), false)).as_deref(),
        Some("1 request in this folder was not selected and will be deleted too.")
    );
    assert_eq!(
        detail(bulk_delete_ask(t(2, 4, 0), t(0, 3, 0), true)).as_deref(),
        Some(
            "3 requests in these folders were not selected and will be deleted too. \
             Unsaved edits are lost, and Undo doesn't bring them back."
        )
    );
    assert_eq!(
        detail(permanent_delete_ask(t(1, 0, 0), t(0, 2, 0), false)).as_deref(),
        Some(
            "2 requests in this folder were not selected and will be deleted too. \
             This is permanent."
        )
    );
    assert_eq!(
        detail(bulk_delete_ask(t(1, 1, 0), t(0, 0, 1), false)).as_deref(),
        Some("1 other file in this folder was not selected and will be deleted too.")
    );
    assert_eq!(
        detail(bulk_delete_ask(t(2, 0, 0), t(0, 1, 2), false)).as_deref(),
        Some(
            "1 request and 2 other files in these folders were not selected and will be \
             deleted too."
        )
    );
}

#[test]
fn a_repeated_renumber_warning_is_shown_once_and_does_not_fail_a_move() {
    let mut b = batch(Verb::Move);
    let warn = |id| {
        notice(
            id,
            NoticeKind::Warnings(vec![
                "Moved, but could not renumber the siblings: RO/folder.yml".into(),
            ]),
        )
    };
    let moved = |id, p: &str| {
        notice(
            id,
            NoticeKind::Moved {
                from: ip(p),
                to: ip(&format!("T/{p}")),
            },
        )
    };
    for (id, p) in [(5, "a.yml"), (6, "b.yml"), (7, "f/c.yml")] {
        assert!(b.record(&root(), 0, &warn(id)));
        b.record(&root(), 0, &moved(id, p));
    }
    assert!(b.is_finished());
    assert_eq!(
        text(&b).as_deref(),
        Some("Moved, but could not renumber the siblings: RO/folder.yml")
    );
}

#[test]
fn a_batch_where_nothing_succeeded_is_an_error() {
    for verb in [Verb::Delete, Verb::Move, Verb::Paste] {
        let mut b = batch(verb);
        for (id, p) in [(5, "a.yml"), (6, "b.yml"), (7, "f/c.yml")] {
            b.record(&root(), 0, &failed(id, p, "permission denied"));
        }
        assert!(b.is_finished());
        assert_eq!(kind(&b), Some(ToastKind::Error), "{verb:?}");
    }
}

#[test]
fn a_batch_where_some_succeeded_is_a_warning() {
    let mut b = batch(Verb::Paste);
    b.record(&root(), 0, &notice(5, NoticeKind::Created(ip("a.yml"))));
    b.record(&root(), 0, &failed(6, "b.yml", "permission denied"));
    b.record(&root(), 0, &failed(7, "f/c.yml", "permission denied"));
    assert_eq!(kind(&b), Some(ToastKind::Warning));
    assert!(text(&b).unwrap().starts_with("Pasted 1 of 3."));
}

#[test]
fn a_batch_with_only_side_effect_warnings_is_a_warning() {
    let mut b = batch(Verb::Move);
    b.record(
        &root(),
        0,
        &notice(5, NoticeKind::Warnings(vec!["could not renumber".into()])),
    );
    b.settle(7);
    assert_eq!(kind(&b), Some(ToastKind::Warning));
}

#[test]
fn the_unsaved_notice_counts_only_the_dirty_pastes_that_were_written() {
    let mut b = Batch::new(
        Verb::Paste,
        root(),
        0,
        vec![(5, ip("a.yml")), (6, ip("b.yml"))],
    );
    b.note_unsaved(vec![5, 6], false);
    b.record(&root(), 0, &notice(5, NoticeKind::Created(ip("a.yml"))));
    b.record(&root(), 0, &failed(6, "b.yml", "hidden by the ignore rule"));
    assert!(b.is_finished());
    assert_eq!(
        b.unsaved_notice().as_deref(),
        Some("Pasted the saved version of 1 item; unsaved edits were not copied.")
    );
    assert_eq!(kind(&b), Some(ToastKind::Warning));
}

fn restores(items: &[&str]) -> Batch {
    let sent = (items.iter().enumerate())
        .map(|(i, p)| (10 + i as u64, ip(p)))
        .collect();
    Batch::new(Verb::Restore, root(), 0, sent)
}

#[test]
fn a_clean_restore_names_one_item_or_counts_several() {
    let mut one = restores(&["a.yml"]);
    one.record(&root(), 0, &notice(10, NoticeKind::Restored(ip("a.yml"))));
    assert!(one.is_finished() && one.summary().is_none());
    assert_eq!(one.restored_message().as_deref(), Some("Restored \"a\""));
    let mut two = restores(&["a.yml", "f/c.yml"]);
    two.record(&root(), 0, &notice(10, NoticeKind::Restored(ip("a.yml"))));
    two.record(&root(), 0, &notice(11, NoticeKind::Restored(ip("f/c.yml"))));
    assert!(two.is_finished());
    assert_eq!(two.restored_message().as_deref(), Some("Restored 2 items"));
}

#[test]
fn a_failed_single_restore_reads_like_a_failed_delete() {
    let mut b = restores(&["a.yml"]);
    b.record(&root(), 0, &failed(10, "a.yml", "a.yml already exists"));
    assert!(b.is_finished() && b.restored_message().is_none());
    assert_eq!(kind(&b), Some(ToastKind::Error));
    assert_eq!(
        text(&b).as_deref(),
        Some("Restored 0 of 1. Could not restore: a.yml (a.yml already exists)")
    );
}

#[test]
fn a_partial_restore_is_a_warning_naming_the_failure() {
    let mut b = restores(&["a.yml", "c.yml"]);
    b.record(&root(), 0, &failed(10, "a.yml", "exists"));
    b.record(&root(), 0, &notice(11, NoticeKind::Restored(ip("c.yml"))));
    assert!(b.is_finished() && b.restored_message().is_none());
    assert_eq!(kind(&b), Some(ToastKind::Warning));
    assert_eq!(
        text(&b).as_deref(),
        Some("Restored 1 of 2. Could not restore: a.yml (exists)")
    );
}

#[test]
fn only_a_restore_batch_counts_a_restored_notice() {
    let mut b = batch(Verb::Delete);
    assert!(!b.record(&root(), 0, &notice(5, NoticeKind::Restored(ip("a.yml")))));
    assert!(b.restored_message().is_none());
}

#[test]
fn an_empty_restore_says_nothing() {
    let b = restores(&[]);
    assert!(b.is_finished());
    assert!(b.restored_message().is_none() && b.summary().is_none());
}

#[test]
fn an_unanswered_restore_is_no_longer_in_the_trash() {
    let mut b = restores(&["a.yml", "c.yml"]);
    b.record(&root(), 0, &notice(11, NoticeKind::Restored(ip("c.yml"))));
    b.settle(11);
    assert!(b.is_finished() && b.restored_message().is_none());
    assert_eq!(kind(&b), Some(ToastKind::Warning));
    assert_eq!(
        text(&b).as_deref(),
        Some("Restored 1 of 2. Could not restore: a.yml (it is no longer in the trash)")
    );
}

const NO_BIN: &str = "there is no Recycle Bin for this location";

fn refusal(item: &str, folder: bool, why: &str) -> Refusal {
    Refusal {
        item: ip(item),
        folder,
        why: why.into(),
    }
}

fn cannot_trash(command: u64, item: &str) -> Notice {
    let kind = NoticeKind::CannotTrash {
        item: ip(item),
        folder: false,
        why: NO_BIN.into(),
    };
    notice(command, kind)
}

fn detail(refused: &[Refusal], dirty: bool) -> String {
    let ask = delete_for_good_ask(refused, dirty);
    ask.detail.expect("a detail").to_string()
}

#[test]
fn offered_items_leave_the_summary_and_other_failures_stay() {
    let mut b = batch(Verb::Delete);
    b.record(&root(), 0, &notice(5, NoticeKind::Deleted(ip("a.yml"))));
    b.record(&root(), 0, &cannot_trash(6, "b.yml"));
    b.record(&root(), 0, &failed(7, "f/c.yml", "access is denied"));
    assert!(b.is_finished());
    assert_eq!(b.take_refused(), [refusal("b.yml", false, NO_BIN)]);
    assert!(b.is_finished());
    assert_eq!(
        text(&b).as_deref(),
        Some("Deleted 1 of 2. Could not delete: c.yml (access is denied)")
    );
    assert!(b.take_refused().is_empty(), "each item is offered once");
}

#[test]
fn a_batch_of_offered_items_only_says_nothing() {
    let mut b = Batch::new(Verb::Delete, root(), 0, vec![(5, ip("a.yml"))]);
    b.record(&root(), 0, &cannot_trash(5, "a.yml"));
    assert_eq!(b.take_refused().len(), 1);
    assert_eq!(b.summary(), None);
}

#[test]
fn items_not_offered_are_reported_as_before() {
    let mut b = Batch::new(Verb::Delete, root(), 0, vec![(5, ip("a.yml"))]);
    b.record(&root(), 0, &cannot_trash(5, "a.yml"));
    assert_eq!(kind(&b), Some(ToastKind::Error));
    assert_eq!(
        text(&b).as_deref(),
        Some(
            "Deleted 0 of 1. Could not delete: a.yml (could not move it to the trash: there is \
             no Recycle Bin for this location, so nothing was deleted; to delete it for good, \
             use your file manager)"
        )
    );
}

#[test]
fn the_question_defaults_to_cancel_and_the_other_button_is_dangerous() {
    let ask = delete_for_good_ask(&[refusal("users/get.yml", false, NO_BIN)], false);
    assert_eq!(&*ask.title, "Delete \"users/get.yml\" for good?");
    assert_eq!((ask.default, ask.cancel), (0, 0));
    let choices: Vec<(&str, &str, bool)> = (ask.choices.iter())
        .map(|c| (c.id, &*c.label, c.danger))
        .collect();
    assert_eq!(
        choices,
        [
            ("confirm-cancel", "Cancel", false),
            ("confirm-delete-for-good", "Delete for good", true),
        ]
    );
}

#[test]
fn the_detail_for_one_item_says_only_what_is_true() {
    let file = [refusal("a.yml", false, NO_BIN)];
    assert_eq!(
        detail(&file, false),
        "There is no Recycle Bin for this location. This is permanent."
    );
    let large = [refusal("f", true, "it is too large for the Recycle Bin")];
    assert_eq!(
        detail(&large, true),
        "It is too large for the Recycle Bin. Everything inside it is deleted too. Unsaved \
         edits are lost. This is permanent."
    );
}

#[test]
fn several_items_are_listed_up_to_five() {
    let names = ["a.yml", "b.yml", "c.yml", "d.yml", "e.yml", "f", "g.yml"];
    let all: Vec<Refusal> = (names.iter())
        .map(|n| refusal(n, *n == "f", NO_BIN))
        .collect();
    let ask = delete_for_good_ask(&all, false);
    assert_eq!(&*ask.title, "Delete 7 items for good?");
    assert_eq!(
        detail(&all, true),
        "There is no Recycle Bin for this location. Items: \"a.yml\", \"b.yml\", \"c.yml\", \
         \"d.yml\", \"e.yml\" and 2 more. Folders are deleted with everything inside them. \
         Unsaved edits are lost. This is permanent."
    );
    assert_eq!(
        detail(&all[..2], false),
        "There is no Recycle Bin for this location. Items: \"a.yml\", \"b.yml\". This is \
         permanent."
    );
}

#[test]
fn mixed_or_singular_reasons_become_one_that_fits_all() {
    let large = "it is too large for the Recycle Bin";
    let long = "its path is too long for the Recycle Bin";
    for (first, second) in [(large, NO_BIN), (large, large), (long, long)] {
        let two = [
            refusal("a.yml", false, first),
            refusal("b.yml", false, second),
        ];
        assert_eq!(
            detail(&two, false),
            "The Recycle Bin can't take them. Items: \"a.yml\", \"b.yml\". This is permanent."
        );
    }
}

fn sent(first: u64, items: &[&str]) -> Batch {
    let sent = (first..).zip(items.iter().map(|i| ip(i))).collect();
    Batch::new(Verb::Delete, root(), 0, sent)
}

#[test]
fn only_what_a_delete_for_good_removed_counts_as_deleted() {
    let mut b = sent(5, &["a.yml", "f"]).for_good();
    b.record(&root(), 0, &notice(5, NoticeKind::Deleted(ip("a.yml"))));
    b.record(
        &root(),
        0,
        &failed(6, "f", "only part of it was deleted: busy"),
    );
    assert_eq!(b.deleted(), [(5, ip("a.yml"))]);

    let mut b = sent(5, &["a.yml"]);
    b.record(&root(), 0, &notice(5, NoticeKind::Deleted(ip("a.yml"))));
    assert!(b.deleted().is_empty(), "another delete is not for good");
}

#[test]
fn ctrl_z_waits_for_a_delete_for_good() {
    let trash = |id| sent(id, &["a.yml"]).into_trash();
    let good = |id| sent(id, &["b.yml"]).for_good();
    assert_eq!(claim_undo(&mut []), UndoClaim::Newest);
    assert_eq!(claim_undo(&mut [sent(1, &["a.yml"])]), UndoClaim::Newest);
    let mut older_trash = [trash(1), good(2)];
    assert_eq!(claim_undo(&mut older_trash), UndoClaim::Wait);
    assert!(
        !older_trash[0].undo_owed(),
        "the older delete is not undone instead"
    );
    let mut newer_trash = [good(1), trash(2)];
    assert_eq!(claim_undo(&mut newer_trash), UndoClaim::Owed);
    assert!(newer_trash[1].undo_owed());
    assert_eq!(
        claim_undo(&mut newer_trash),
        UndoClaim::Wait,
        "a second press waits"
    );
}

// A rename still in flight when the delete is sent moves the item, and the answer says where to.
#[test]
fn a_deleted_item_is_named_where_the_collection_found_it() {
    let mut b = sent(5, &["a.yml"]).for_good();
    b.record(&root(), 0, &notice(5, NoticeKind::Deleted(ip("Z.yml"))));
    assert_eq!(b.deleted(), [(5, ip("Z.yml"))]);
}

// The undo returns it to where it was when the trash took it, not to where the delete looked.
#[test]
fn a_trashed_item_is_named_where_the_collection_found_it() {
    let mut b = sent(5, &["a.yml"]).into_trash();
    let kind = NoticeKind::Trashed {
        item: ip("f/Z.yml"),
        ticket: 5,
    };
    b.record(&root(), 0, &notice(5, kind));
    assert_eq!(b.trashed(), [(5, ip("f/Z.yml"))]);
    assert_eq!(b.trashed_message(), "Deleted \"Z\"");
}

#[test]
fn items_never_sent_are_failures_of_the_batch() {
    let unsent = vec![(ip("b.yml"), "a pull is running".to_owned())];
    let mut b = sent(5, &["a.yml"]).for_good().with_unsent(unsent.clone());
    assert!(!b.is_finished());
    b.record(&root(), 0, &notice(5, NoticeKind::Deleted(ip("a.yml"))));
    assert!(b.is_finished());
    let why = "Could not delete: b.yml (a pull is running)";
    assert_eq!(text(&b), Some(format!("Deleted 1 of 2. {why}")));
    assert_eq!(kind(&b), Some(ToastKind::Warning));
    let none = sent(5, &[]).for_good().with_unsent(unsent);
    assert_eq!(text(&none), Some(format!("Deleted 0 of 1. {why}")));
    assert_eq!(kind(&none), Some(ToastKind::Error));
}

fn partly(command: u64, item: &str, why: &str) -> Notice {
    let kind = NoticeKind::PartlyDeleted {
        item: ip(item),
        why: why.into(),
    };
    notice(command, kind)
}

#[test]
fn originals_that_all_went_need_no_notice() {
    let mut b = batch(Verb::RemoveOriginal);
    for (id, p) in [(5, "a.yml"), (6, "b.yml"), (7, "f/c.yml")] {
        b.record(&root(), 0, &notice(id, NoticeKind::Deleted(ip(p))));
    }
    assert!(b.is_finished());
    assert_eq!(b.summary(), None);
}

#[test]
fn a_kept_original_is_a_warning_that_says_the_copy_was_pasted() {
    let one = || Batch::new(Verb::RemoveOriginal, root(), 0, vec![(5, ip("p/f"))]);
    let mut b = one();
    b.record(&root(), 0, &failed(5, "p/f", "it has unsaved edits"));
    let told = "Pasted a copy, but the original was left in place: f (it has unsaved edits)";
    assert_eq!(b.summary(), Some((ToastKind::Warning, told.to_owned())));

    let mut b = one();
    b.record(&root(), 0, &partly(5, "p/f", "p/f/x.yml: in use"));
    let told = "Pasted a complete copy, but only part of the original was deleted: \
                f (p/f/x.yml: in use)";
    assert_eq!(b.summary(), Some((ToastKind::Warning, told.to_owned())));
}

// Every original went, but the siblings of one could not be renumbered.
#[test]
fn a_warning_is_still_told_when_every_original_went() {
    let mut b = Batch::new(Verb::RemoveOriginal, root(), 0, vec![(5, ip("a.yml"))]);
    let why = "Deleted, but could not renumber the siblings: in use";
    let warned = NoticeKind::Warnings(vec![why.into()]);
    b.record(&root(), 0, &notice(5, warned));
    b.record(&root(), 0, &notice(5, NoticeKind::Deleted(ip("a.yml"))));
    assert_eq!(b.summary(), Some((ToastKind::Warning, why.to_owned())));
}

#[test]
fn several_originals_are_counted_and_each_says_why() {
    let mut b = batch(Verb::RemoveOriginal);
    b.record(&root(), 0, &notice(5, NoticeKind::Deleted(ip("a.yml"))));
    b.record(&root(), 0, &notice(6, NoticeKind::Deleted(ip("b.yml"))));
    b.record(
        &root(),
        0,
        &failed(7, "f/c.yml", "it changed after it was copied"),
    );
    let one = "Pasted copies, but 1 of 3 originals was left in place: \
               c.yml (it changed after it was copied)";
    assert_eq!(b.summary(), Some((ToastKind::Warning, one.to_owned())));

    let mut b = batch(Verb::RemoveOriginal);
    b.record(&root(), 0, &notice(5, NoticeKind::Deleted(ip("a.yml"))));
    b.record(&root(), 0, &failed(6, "b.yml", "it has unsaved edits"));
    b.record(&root(), 0, &partly(7, "f/c.yml", "in use"));
    let two = "Pasted copies, but 2 of 3 originals were not fully removed: \
               b.yml (it has unsaved edits), c.yml (only part of it was deleted: in use)";
    assert_eq!(b.summary(), Some((ToastKind::Warning, two.to_owned())));
}

#[test]
fn the_question_for_one_item_names_lost_edits_and_undo_only_where_there_is_one() {
    let detail = |folder, permanent, dirty| {
        let ask = single_delete_ask("users", folder, permanent, dirty);
        assert_eq!(&*ask.title, "Delete \"users\"?");
        assert_eq!(ask.default, if permanent { ask.cancel } else { 1 });
        ask.detail.map(|d| d.to_string())
    };
    assert_eq!(detail(false, false, false), None);
    assert_eq!(
        detail(true, false, false).as_deref(),
        Some("Everything inside it is deleted too.")
    );
    assert_eq!(
        detail(false, false, true).as_deref(),
        Some("Unsaved edits are lost, and Undo doesn't bring them back.")
    );
    assert_eq!(
        detail(true, false, true).as_deref(),
        Some(
            "Everything inside it is deleted too. Unsaved edits are lost, and Undo doesn't bring \
             them back."
        )
    );
    assert_eq!(
        detail(false, true, true).as_deref(),
        Some("Unsaved edits are lost. This is permanent.")
    );
    assert_eq!(
        detail(true, true, false).as_deref(),
        Some("Everything inside it is deleted too. This is permanent.")
    );
    let several = Tally {
        folders: 0,
        requests: 2,
        others: 0,
    };
    let ask = permanent_delete_ask(several, Tally::default(), true);
    assert_eq!(
        ask.detail.as_deref(),
        Some("Unsaved edits are lost. This is permanent.")
    );
}

#[test]
fn sources_kept_later_join_the_unsaved_notice_once_each() {
    let mut b = batch(Verb::Paste);
    b.note_unsaved(vec![5], true);
    b.note_unsaved(vec![6], true);
    b.note_unsaved(vec![6], true);
    for (id, p) in [(5, "a.yml"), (6, "b.yml"), (7, "f/c.yml")] {
        b.record(&root(), 0, &notice(id, NoticeKind::Created(ip(p))));
    }
    assert_eq!(
        b.unsaved_notice().as_deref(),
        Some(
            "Pasted the saved version of 2 items; unsaved edits were not copied and the \
             original was left in place."
        )
    );
}

#[test]
fn an_item_that_was_already_there_is_not_counted_as_moved() {
    let mut b = batch(Verb::Move);
    let moved = NoticeKind::Moved {
        from: ip("a.yml"),
        to: ip("f/a.yml"),
    };
    b.record(&root(), 0, &notice(5, moved));
    assert!(b.record(&root(), 0, &notice(7, NoticeKind::Unmoved(ip("f/c.yml")))));
    assert!(!b.is_finished());
    b.record(&root(), 0, &failed(6, "b.yml", "exists"));
    assert!(b.is_finished());
    assert_eq!(
        text(&b).as_deref(),
        Some("Moved 1 of 2. Could not move: b.yml (exists)")
    );
}

#[test]
fn an_item_that_was_already_there_is_no_failure() {
    let mut b = batch(Verb::Move);
    for (id, p) in [(5, "a.yml"), (6, "b.yml"), (7, "f/c.yml")] {
        assert!(b.record(&root(), 0, &notice(id, NoticeKind::Unmoved(ip(p)))));
    }
    assert!(b.is_finished());
    assert_eq!(b.summary(), None);
}
