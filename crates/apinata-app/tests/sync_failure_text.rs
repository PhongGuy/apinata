//! The notice text of a failed sync.

use apinata_app::sync_text::{Direction, failure, switch_failure};
use apinata_core::{SwitchError, SyncError};

const LOCAL: &str = "error: unable to unlink old 'a.yml': Permission denied";
const WRITABLE: &str =
    "\nMake the folder writable or close the program that uses the file, then try again.";

#[test]
fn a_file_git_cannot_replace_gets_no_word_about_credentials() {
    let stderr = LOCAL.to_owned();
    assert_eq!(
        failure(&SyncError::Failed { stderr }, Direction::Pull),
        format!("Error: unable to unlink old 'a.yml': Permission denied{WRITABLE}")
    );
    let stderr = LOCAL.to_owned();
    assert_eq!(
        switch_failure(&SwitchError::Failed { stderr }),
        format!("{LOCAL}{WRITABLE}")
    );
}

#[test]
fn a_refused_key_or_an_unknown_host_still_gets_its_advice() {
    let said = |stderr: &str| {
        let stderr = stderr.to_owned();
        failure(&SyncError::Failed { stderr }, Direction::Push)
    };
    assert_eq!(
        said("git@example.com: Permission denied (publickey)."),
        "git@example.com: Permission denied (publickey).\nSet up a credential helper or \
         ssh-agent, then try again."
    );
    assert_eq!(
        said("Host key verification failed."),
        "Host key verification failed.\nConnect once with ssh to accept the host key, then try \
         again."
    );
}

#[test]
fn a_switch_that_failed_for_another_reason_keeps_its_text() {
    assert_eq!(
        switch_failure(&SwitchError::Dirty),
        "commit or discard your changes before switching branches"
    );
}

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
