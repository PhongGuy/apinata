//! The notice text of a failed sync.

use apinata_app::sync_text::{Direction, failure};
use apinata_core::SyncError;

#[test]
fn a_missing_identity_says_where_to_set_it() {
    for direction in [Direction::Pull, Direction::Push] {
        assert_eq!(
            failure(&SyncError::NoIdentity, direction),
            "Git needs your name and email before it can replay local commits. Commit once \
             from Changes to set them."
        );
    }
}

#[test]
fn a_file_that_could_not_be_removed_keeps_the_case_of_its_name() {
    let error = SyncError::NotRemoved {
        path: "get user.yml".into(),
        why: "Permission denied (os error 13)".into(),
    };
    let text = failure(&error, Direction::Pull);
    assert!(
        text.starts_with("get user.yml is not in the version you have checked out"),
        "{text}"
    );
}
