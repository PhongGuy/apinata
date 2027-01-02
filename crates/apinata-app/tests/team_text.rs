//! What the team dialogs say for each failure.

use apinata_app::team_text::{
    SyncKind, clash_text, clone_stopped_text, error_text, finding_line, folder_exists_text,
    problem_lines, problem_toast, read_only_toast, replaced_text, server_warning,
    sign_in_error_text, sync_status, unopenable_text,
};
use apinata_app::workspace::ClashAnswer;
use apinata_core::team::{
    Block, ClashError, Finding, Replaced, ServerUrl, TeamError, TeamState, TeamStatus,
};

fn all() -> Vec<TeamError> {
    vec![
        TeamError::BadServerUrl("Enter the server address.".into()),
        TeamError::PasswordSignInOff,
        TeamError::Unauthenticated,
        TeamError::Forbidden("x".into()),
        TeamError::NotFound("x".into()),
        TeamError::Conflict("x".into()),
        TeamError::Invalid {
            field: Some("slug".into()),
            message: "must be lowercase".into(),
        },
        TeamError::RateLimited {
            retry_after_secs: Some(30),
        },
        TeamError::RateLimited {
            retry_after_secs: None,
        },
        TeamError::Unavailable(String::new()),
        TeamError::Server {
            status: 500,
            code: "internal".into(),
            message: "x".into(),
        },
        TeamError::Offline("refused".into()),
        TeamError::Timeout,
        TeamError::Protocol("x".into()),
        TeamError::Secrets("locked".into()),
        TeamError::Store("disk full".into()),
        TeamError::Busy,
        TeamError::Client("no TLS backend".into()),
    ]
}

#[test]
fn a_401_reads_as_a_wrong_password_at_sign_in_and_as_signed_out_elsewhere() {
    assert_eq!(
        sign_in_error_text(&TeamError::Unauthenticated),
        "Sign-in failed. Check the username and password."
    );
    assert_eq!(
        error_text(&TeamError::Unauthenticated),
        "You are signed out of this server. Sign in again."
    );
    assert_eq!(
        sign_in_error_text(&TeamError::Timeout),
        error_text(&TeamError::Timeout)
    );
}

#[test]
fn rate_limits_say_when_to_retry_and_field_errors_name_the_field() {
    assert_eq!(
        error_text(&TeamError::RateLimited {
            retry_after_secs: Some(30)
        }),
        "Too many attempts. Try again in 30 seconds."
    );
    assert_eq!(
        error_text(&TeamError::RateLimited {
            retry_after_secs: None
        }),
        "Too many attempts. Try again shortly."
    );
    assert_eq!(
        error_text(&TeamError::Invalid {
            field: Some("slug".into()),
            message: "must be lowercase".into()
        }),
        "slug: must be lowercase"
    );
    assert_eq!(
        error_text(&TeamError::Server {
            status: 500,
            code: String::new(),
            message: String::new()
        }),
        "The server answered with an error (HTTP 500)."
    );
}

#[test]
fn a_client_that_cannot_start_is_not_blamed_on_the_connection() {
    let text = error_text(&TeamError::Client("no TLS backend".into()));
    assert_ne!(text, error_text(&TeamError::Offline("x".into())));
    assert_eq!(
        text,
        "Apinata could not start its connection to servers: no TLS backend"
    );
}

#[test]
fn the_workspace_list_texts_name_the_workspace_and_the_folder() {
    assert_eq!(
        unopenable_text("the slug is not a folder name"),
        "This workspace cannot be opened: the slug is not a folder name."
    );
    assert_eq!(
        folder_exists_text("api", std::path::Path::new("/w")),
        "A folder named api already exists in /w."
    );
    assert_eq!(
        clone_stopped_text(),
        "The clone stopped unexpectedly. Try again."
    );
}

#[test]
fn a_busy_team_file_asks_to_try_again() {
    assert_eq!(
        error_text(&TeamError::Busy),
        "Another Apinata window or command is changing the team server list. Try again."
    );
}

#[test]
fn no_text_uses_a_double_dash_an_emoji_or_another_client_name() {
    let mut texts: Vec<String> = (all().iter())
        .flat_map(|e| [error_text(e), sign_in_error_text(e)])
        .collect();
    let held = [
        "a.yml has a conflict from git that is not resolved yet, so nothing is sent to your team. \
         Resolve it, then stage it in Changes or run git add. Sync goes on by itself.",
        "No branch is checked out here, as in the middle of a rebase, so nothing is sent to your \
         team. Finish the rebase or switch to a branch. Sync goes on by itself.",
    ]
    .map(|message| Block::Held {
        message: message.into(),
    });
    let in_the_way = [
        "Your team's changes would replace your own f1, which git does not track. Nothing was \
         changed. Move it out of the collection folder; if you only rename it, it may be sent to \
         your team. Sync then goes on by itself, or choose Retry. The team's version takes its \
         place, and what you change there is sent to everyone.",
        "Your team's changes would replace your own f1, which git does not track. Nothing was \
         changed. Move it out of the collection folder; if you only rename it, sync may pause and \
         Discard would delete it. Sync then goes on by itself, or choose Retry.",
    ]
    .map(|message| Block::InTheWay {
        message: message.into(),
    });
    // What is wrong and how to get out, then what holds right after a pull and what holds later.
    let told = [
        (
            "was deleted or renamed by your team but",
            "Everything else is up to date.",
        ),
        (
            "is not in the version you have checked out, but the old file",
            "Commits, pulls and switches wait until it is gone.",
        ),
    ];
    let stuck = told.map(|(start, end)| Block::NotRemoved {
        message: format!(
            "a.yml {start} could not be removed here: \
             Permission denied (os error 13). Close programs that use it or delete it \
             yourself, then try again. {end}"
        ),
    });
    for block in held.into_iter().chain(in_the_way).chain(stuck) {
        texts.push(problem_toast("api", &block));
        let status = TeamStatus::new(TeamState::Blocked(block), 1, vec![]);
        texts.extend(problem_lines(&status, 0, 0));
        texts.push(sync_status(&status, false, 0, 0).1);
    }
    for text in texts {
        assert!(!text.is_empty());
        assert!(!text.contains(" -- "), "{text}");
        assert!(!text.to_lowercase().contains("bruno"), "{text}");
        assert!(text.chars().all(|c| (c as u32) < 0x2000), "{text}");
    }
}

#[test]
fn only_plain_http_to_another_host_warns() {
    let warn = |s: &str| server_warning(&ServerUrl::parse(s).unwrap());
    assert!(warn("http://team.example.com").is_some());
    assert!(warn("https://team.example.com").is_none());
    assert!(warn("http://127.0.0.1:8080").is_none());
}

#[test]
fn hidden_characters_in_a_finding_are_shown_escaped() {
    let found = Finding::new(
        "secret\u{202E}x",
        "refs/heads/a\u{2028}b",
        "x\u{202E}lmy.yml\u{85}\u{200D}",
        "rule\u{2029}",
    )
    .with_detail("key\u{200B}name");
    assert_eq!(
        finding_line(&found),
        "x\\u{202E}lmy.yml\\u{85}\\u{200D}: rule\\u{2029} \
         (secret\\u{202E}x: key\\u{200B}name) on refs/\u{2060}heads/\u{2060}a\\u{2028}b"
    );
}

#[test]
fn ordinary_non_ascii_in_a_finding_is_shown_unchanged() {
    let found = Finding::new(
        "secret_value",
        "refs/heads/main",
        "café/日本語.yml",
        "secret_value",
    );
    assert_eq!(
        finding_line(&found),
        "café/日本語.yml: secret_value on refs/\u{2060}heads/\u{2060}main"
    );
}

#[test]
fn secret_lines_name_path_rule_code_and_ref_and_count_the_rest() {
    let found = Finding::new(
        "secret_value",
        "refs/heads/main",
        "environments/dev.yml",
        "secret_value",
    );
    let status = TeamStatus::new(
        TeamState::Blocked(Block::Refused {
            findings: vec![found.clone()],
            more: 3,
        }),
        2,
        vec![],
    );
    assert_eq!(
        finding_line(&found),
        "environments/dev.yml: secret_value on refs/\u{2060}heads/\u{2060}main"
    );
    assert_eq!(
        problem_lines(&status, 0, 0),
        [
            "The server refused the push because it found secrets:",
            "environments/dev.yml: secret_value on refs/\u{2060}heads/\u{2060}main",
            "and 3 more",
            "Remove them, save, then Retry.",
            "2 local commits are not on the server yet.",
        ]
    );
}

#[test]
fn a_paused_read_only_folder_explains_discard_and_counts_one_commit() {
    let status = TeamStatus::new(TeamState::ReadOnly { paused: true }, 1, vec![]);
    assert_eq!(
        problem_lines(&status, 0, 0),
        [
            "You can only read this workspace, so changes are not saved.",
            "Files changed here outside the app hold back updates. Discard them to keep pulling.",
            "1 local commit is not on the server yet.",
        ]
    );
}

#[test]
fn quiet_states_say_so_in_one_line() {
    assert_eq!(
        problem_lines(&TeamStatus::new(TeamState::Idle, 0, vec![]), 0, 0),
        ["In sync."]
    );
    assert_eq!(
        problem_lines(&TeamStatus::new(TeamState::Pushing, 4, vec![]), 0, 0),
        ["Syncing."]
    );
    let hook = TeamStatus::new(
        TeamState::Blocked(Block::Hook {
            output: "nope\n".into(),
        }),
        0,
        vec![],
    );
    assert_eq!(
        problem_lines(&hook, 0, 0),
        ["A commit hook refused the commit:", "nope"]
    );
}

#[test]
fn every_other_state_has_its_own_line() {
    let line = |state: TeamState| problem_lines(&TeamStatus::new(state, 0, vec![]), 0, 0);
    assert_eq!(
        line(TeamState::Offline),
        ["The server cannot be reached. Changes are committed here and pushed once it is back."]
    );
    assert_eq!(
        line(TeamState::Blocked(Block::SignedOut)),
        [
            "You are signed out of this team server. Changes are committed here until you sign in again."
        ]
    );
    assert_eq!(
        line(TeamState::Blocked(Block::Failed {
            message: " boom\n".into()
        })),
        ["Sync failed:", "boom"]
    );
    assert_eq!(line(TeamState::Committing), ["Syncing."]);
    assert_eq!(line(TeamState::Squashing), ["Syncing."]);
}

#[test]
fn each_state_has_one_status() {
    let at = |state, unpushed| TeamStatus::new(state, unpushed, vec![]);
    let cases = [
        (
            sync_status(&at(TeamState::Idle, 0), false, 0, 0),
            (SyncKind::Synced, "synced"),
        ),
        (
            sync_status(&at(TeamState::ReadOnly { paused: false }, 0), true, 0, 0),
            (SyncKind::Synced, "synced, read only"),
        ),
        (
            sync_status(&at(TeamState::Pulling, 0), false, 0, 0),
            (SyncKind::Syncing, "syncing"),
        ),
        (
            sync_status(&at(TeamState::Offline, 0), false, 0, 0),
            (SyncKind::Offline, "offline"),
        ),
        (
            sync_status(&at(TeamState::Offline, 3), false, 0, 0),
            (SyncKind::Offline, "offline, 3 unpushed"),
        ),
        (
            sync_status(&at(TeamState::Blocked(Block::SignedOut), 0), false, 2, 0),
            (SyncKind::Problem, "problem: signed out"),
        ),
        (
            sync_status(&at(TeamState::ReadOnly { paused: true }, 0), true, 0, 0),
            (SyncKind::Problem, "problem: outside edits"),
        ),
        (
            sync_status(&at(TeamState::Idle, 0), false, 1, 0),
            (SyncKind::Problem, "problem: 1 clash to settle"),
        ),
        (
            sync_status(&at(TeamState::Idle, 0), false, 2, 0),
            (SyncKind::Problem, "problem: 2 clashes to settle"),
        ),
        (
            sync_status(&at(TeamState::Idle, 0), false, 0, 1),
            (SyncKind::Problem, "problem: 1 secret to move"),
        ),
        (
            sync_status(&at(TeamState::Idle, 0), false, 0, 2),
            (SyncKind::Problem, "problem: 2 secrets to move"),
        ),
        (
            sync_status(&at(TeamState::Idle, 0), false, 1, 2),
            (
                SyncKind::Problem,
                "problem: 1 clash to settle, 2 secrets to move",
            ),
        ),
    ];
    for ((kind, text), (want_kind, want_text)) in cases {
        assert_eq!((kind, text.as_str()), (want_kind, want_text));
    }
}

#[test]
fn toasts_name_the_collection_and_the_reason() {
    let secret = Block::Refused {
        findings: vec![Finding::new("secret_value", "r", "a.yml", "secret_value")],
        more: 1,
    };
    assert_eq!(
        problem_toast("api", &secret),
        "Sync of api stopped: the server found secrets."
    );
    assert_eq!(
        problem_toast("api", &Block::Gone),
        "Sync of api stopped: the workspace is gone, or you no longer have access to it."
    );
    assert_eq!(
        read_only_toast("api"),
        "You can only read api, so your changes are not saved."
    );
}

#[test]
fn a_finding_outside_any_file_is_named_instead_of_showing_a_slash() {
    let file = Finding::new("secret_value", "refs/heads/main", "a.yml", "secret_value");
    let bare = Finding::new("secret_value", "refs/tags/v1", "/", "secret_value");
    let status = TeamStatus::new(
        TeamState::Blocked(Block::Refused {
            findings: vec![file, bare],
            more: 0,
        }),
        0,
        vec![],
    );
    let lines = problem_lines(&status, 0, 0);
    assert_eq!(
        lines[1],
        "a.yml: secret_value on refs/\u{2060}heads/\u{2060}main"
    );
    assert_eq!(
        lines[2],
        "not in a file (a commit or tag message, or a tag's target): secret_value on refs/\u{2060}tags/\u{2060}v1"
    );
}

#[test]
fn a_finding_names_its_code_only_when_it_differs_from_the_rule() {
    let found = Finding::new("secret_pattern", "refs/heads/main", "notes.txt", "aws");
    assert_eq!(
        finding_line(&found),
        "notes.txt: aws (secret_pattern) on refs/\u{2060}heads/\u{2060}main"
    );
}

#[test]
fn an_idle_folder_with_clashes_says_they_wait_instead_of_in_sync() {
    let idle = TeamStatus::new(TeamState::Idle, 0, vec![]);
    assert_eq!(problem_lines(&idle, 1, 0), ["1 clash to settle."]);
    assert_eq!(problem_lines(&idle, 2, 0), ["2 clashes to settle."]);
}

#[test]
fn an_idle_folder_with_secrets_to_move_says_they_wait_instead_of_in_sync() {
    let idle = TeamStatus::new(TeamState::Idle, 0, vec![]);
    assert_eq!(problem_lines(&idle, 0, 1), ["1 secret to move."]);
    assert_eq!(problem_lines(&idle, 0, 2), ["2 secrets to move."]);
}

#[test]
fn an_idle_folder_with_clashes_and_secrets_to_move_names_both() {
    let idle = TeamStatus::new(TeamState::Idle, 0, vec![]);
    assert_eq!(
        problem_lines(&idle, 1, 2),
        ["1 clash to settle, 2 secrets to move."]
    );
}

fn refused(findings: Vec<Finding>, more: usize) -> Block {
    Block::Refused { findings, more }
}

#[test]
fn a_detail_shows_after_the_rule_beside_any_code() {
    let main = "refs/heads/main";
    let same = Finding::new(
        "secret_value",
        main,
        "environments/prod.yml",
        "secret_value",
    )
    .with_detail("token");
    let differs = Finding::new("secret_pattern", main, "notes.txt", "aws").with_detail("key");
    assert_eq!(
        finding_line(&same),
        "environments/prod.yml: secret_value (token) on refs/\u{2060}heads/\u{2060}main"
    );
    assert_eq!(
        finding_line(&differs),
        "notes.txt: aws (secret_pattern: key) on refs/\u{2060}heads/\u{2060}main"
    );
}

#[test]
fn a_mixed_refusal_lists_secrets_and_other_refusals_under_their_own_headings() {
    let main = "refs/heads/main";
    let block = refused(
        vec![
            Finding::new(
                "format_unsupported",
                main,
                "opencollection.yml",
                "workspace_format",
            )
            .with_detail("format missing"),
            Finding::new(
                "secret_value",
                main,
                "environments/prod.yml",
                "secret_value",
            )
            .with_detail("token"),
            Finding::new("future_code", main, "a.yml", "new_rule"),
        ],
        2,
    );
    let status = TeamStatus::new(TeamState::Blocked(block.clone()), 0, vec![]);
    let at = "on refs/\u{2060}heads/\u{2060}main";
    assert_eq!(
        problem_lines(&status, 0, 0),
        [
            "The server refused the push because it found secrets:".to_owned(),
            format!("environments/prod.yml: secret_value (token) {at}"),
            "The server refused the push:".to_owned(),
            format!(
                "opencollection.yml: workspace_format (format_unsupported: format missing) {at}"
            ),
            format!("a.yml: new_rule (future_code) {at}"),
            "and 2 more".to_owned(),
            "Fix them, save, then Retry.".to_owned(),
        ]
    );
    assert_eq!(
        sync_status(&status, false, 0, 0),
        (SyncKind::Problem, "problem: secrets found".into())
    );
    assert_eq!(
        problem_toast("api", &block),
        "Sync of api stopped: the server found secrets."
    );
}

#[test]
fn a_refusal_without_secrets_never_says_secrets_were_found() {
    let found = Finding::new("safety_relaxation", "refs/heads/main", "a.yml", "scripts");
    let block = refused(vec![found], 0);
    let status = TeamStatus::new(TeamState::Blocked(block.clone()), 0, vec![]);
    assert_eq!(
        problem_lines(&status, 0, 0),
        [
            "The server refused the push:",
            "a.yml: scripts (safety_relaxation) on refs/\u{2060}heads/\u{2060}main",
            "Fix them, save, then Retry.",
        ]
    );
    assert_eq!(
        sync_status(&status, false, 0, 0),
        (SyncKind::Problem, "problem: push refused".into())
    );
    assert_eq!(
        problem_toast("api", &block),
        "Sync of api stopped: the server refused the push."
    );
}

#[test]
fn a_clash_that_was_not_settled_says_what_to_do() {
    let (mine, delete) = (ClashAnswer::UseMine, ClashAnswer::DeleteAgain);
    let full = ClashError::TrashCannotHold {
        why: "it is full".into(),
    };
    let failed = ClashError::Trash {
        message: "it broke".into(),
    };
    for (answer, error, want) in [
        (
            delete,
            ClashError::Renamed,
            "its name or a folder's name is spelled differently on disk now, so nothing was \
             deleted. Rename it back and try again, or choose Keep theirs.",
        ),
        (
            mine,
            ClashError::Renamed,
            "its name or a folder's name is spelled differently on disk now, so nothing was \
             written and your side is still kept. Rename it back and try again.",
        ),
        (
            delete,
            full,
            "it is full, so nothing was deleted. Delete it in your file manager, or choose Keep \
             theirs.",
        ),
        // The file may be gone here, so the text doesn't say that it isn't.
        (delete, failed, "it broke"),
        (
            mine,
            ClashError::Linked,
            "it or a folder above it is a link, so nothing was changed.",
        ),
    ] {
        assert_eq!(clash_text(answer, &error), want);
    }
}

#[test]
fn a_clash_on_a_path_windows_reads_as_another_names_every_reason() {
    for answer in [ClashAnswer::UseMine, ClashAnswer::DeleteAgain] {
        assert_eq!(
            clash_text(answer, &ClashError::UnsafeName),
            "a name in its path has a backslash or a colon in it, or ends in a dot or a space, \
             which Windows reads as another path, so nothing was changed."
        );
    }
}

#[test]
fn a_held_sync_shows_its_own_text_and_waits_for_the_person() {
    let block = Block::Held {
        message: "a.yml has a conflict from git.".into(),
    };
    assert_eq!(
        problem_toast("api", &block),
        "Sync of api stopped: something in git is waiting for you."
    );
    let status = TeamStatus::new(TeamState::Blocked(block), 0, vec![]);
    assert_eq!(
        problem_lines(&status, 0, 0),
        ["a.yml has a conflict from git."]
    );
    assert_eq!(
        sync_status(&status, false, 0, 0),
        (SyncKind::Problem, "problem: waiting for you".to_owned())
    );
}

#[test]
fn a_file_in_the_way_shows_its_own_text() {
    let block = Block::InTheWay {
        message: "Your team's changes would replace your own .env.".into(),
    };
    assert_eq!(
        problem_toast("api", &block),
        "Sync of api stopped: something is in the way."
    );
    let status = TeamStatus::new(TeamState::Blocked(block), 0, vec![]);
    assert_eq!(
        problem_lines(&status, 0, 0),
        ["Your team's changes would replace your own .env."]
    );
    assert_eq!(
        sync_status(&status, false, 0, 0),
        (
            SyncKind::Problem,
            "problem: something is in the way".to_owned()
        )
    );
}

#[test]
fn a_replaced_history_says_what_changed_and_where_the_old_files_are() {
    let text = replaced_text(3);
    assert_eq!(
        text,
        "Your team replaced its history, and 3 files changed or went away here. What you had \
         not sent yet is kept. The old files stay on this computer for 90 days; the guide says \
         how to get one back."
    );
    assert!(replaced_text(1).contains("and 1 file changed or went away here."));
    let mut status = TeamStatus::new(TeamState::Idle, 0, Vec::new());
    status.replaced = Some(Replaced::new(3, "a1".into()));
    assert_eq!(problem_lines(&status, 0, 0), ["In sync.".to_owned(), text]);
}

#[test]
fn a_repository_left_out_has_a_line_before_a_replaced_history() {
    let mut status = TeamStatus::new(TeamState::Idle, 0, Vec::new());
    status.left_out = vec!["sub".into()];
    status.replaced = Some(Replaced::new(3, "a1".into()));
    let line = "sub is a git repository of its own, so it is not committed or sent to your team. \
                Your copy stays here. To add it on purpose, use git submodule add.";
    let want = ["In sync.".to_owned(), line.to_owned(), replaced_text(3)];
    assert_eq!(problem_lines(&status, 0, 0), want);
}

#[test]
fn a_hidden_character_in_a_left_out_name_is_shown() {
    let mut status = TeamStatus::new(TeamState::Idle, 0, Vec::new());
    status.left_out = vec!["a\u{202e}b".into()];
    let lines = problem_lines(&status, 0, 0);
    assert!(lines[1].starts_with("a\\u{202E}b is a git"), "{lines:?}");
}

#[test]
fn submodules_have_their_lines_between_the_folders_and_a_replaced_history() {
    let mut status = TeamStatus::new(TeamState::Idle, 0, Vec::new());
    status.left_out = vec!["own".into()];
    status.submodules.top = "/repo".into();
    status.submodules.left_out = vec!["a\u{202e}b".into()];
    status.submodules.behind = vec!["lib".into()];
    status.replaced = Some(Replaced::new(3, "a1".into()));
    let lines = problem_lines(&status, 0, 0);
    assert_eq!(lines.len(), 5, "{lines:?}");
    assert!(lines[1].starts_with("own is a git repository"), "{lines:?}");
    assert!(
        lines[2].starts_with("Left out: a\\u{202E}b. This submodule"),
        "{lines:?}"
    );
    assert!(
        lines[3].starts_with("Committed lib at your version"),
        "{lines:?}"
    );
    assert_eq!(lines[4], replaced_text(3));
}

#[test]
fn use_mine_names_the_way_out_only_for_a_file_in_the_way() {
    let (mine, delete) = (ClashAnswer::UseMine, ClashAnswer::DeleteAgain);
    let there = "something else is in the place of the file or a folder above it";
    assert_eq!(
        clash_text(mine, &ClashError::NotAFile),
        format!(
            "{there}, so nothing was written and your side is still kept. Rename what is there \
             and try again, or choose Keep theirs to drop your side."
        )
    );
    for (answer, error) in [
        (delete, ClashError::NotAFile),
        (ClashAnswer::DeleteWithoutTrash, ClashError::NotAFile),
        (mine, ClashError::Linked),
        (delete, ClashError::Linked),
        (mine, ClashError::UnsafeName),
    ] {
        let want = format!("{error}, so nothing was changed.");
        assert_eq!(clash_text(answer, &error), want);
    }
}

#[test]
fn a_gone_workspace_says_what_to_do_and_counts_what_was_never_sent() {
    let lines = |unpushed| {
        let status = TeamStatus::new(TeamState::Blocked(Block::Gone), unpushed, vec![]);
        problem_lines(&status, 0, 0)
    };
    let first = [
        "This workspace is no longer on the server, or you no longer have access to it.",
        "Ask your team whether it was replaced. If it was, open the new one from Team workspaces.",
        "The files in this folder stay as they are, but nothing is sent or fetched anymore.",
    ];
    let last = "Keep this folder until you have what you need from it. Don't copy whole files into \
                the new workspace: they can bring back what your team removed, such as a leaked \
                secret. Make your changes there again.";
    assert_eq!(lines(0), [&first[..], &[last]].concat());
    for (unpushed, counted) in [
        (1, "1 local commit was never sent."),
        (3, "3 local commits were never sent."),
    ] {
        assert_eq!(lines(unpushed), [&first[..], &[counted, last]].concat());
    }
}

#[test]
fn flags_are_drawn_whole_and_other_hyphens_are_left_alone() {
    use apinata_app::team_text::flags_whole;
    assert_eq!(
        flags_whole("git merge --no-ff 12ab\n-x"),
        "git merge -\u{2060}-\u{2060}no-\u{2060}ff 12ab\n-\u{2060}x"
    );
    for plain in ["a read-only folder", "one - two", "a -", ""] {
        assert_eq!(flags_whole(plain), plain);
    }
}

#[test]
fn a_file_that_could_not_be_removed_shows_its_own_text() {
    let block = Block::NotRemoved {
        message: "a.yml was deleted or renamed by your team.".into(),
    };
    assert_eq!(
        problem_toast("api", &block),
        "Sync of api stopped: an old file could not be removed here."
    );
    let status = TeamStatus::new(TeamState::Blocked(block), 0, vec![]);
    assert_eq!(
        problem_lines(&status, 0, 0),
        ["a.yml was deleted or renamed by your team."]
    );
    assert_eq!(
        sync_status(&status, false, 0, 0),
        (
            SyncKind::Problem,
            "problem: a file could not be removed".to_owned()
        )
    );
}

#[test]
fn a_switch_that_waits_shows_its_own_text() {
    let block = Block::NotWritten {
        message: "The last branch switch is done, but a.yml waits.".into(),
    };
    assert_eq!(
        problem_toast("api", &block),
        "Sync of api stopped: a branch switch is not finished here."
    );
    let status = TeamStatus::new(TeamState::Blocked(block), 0, vec![]);
    assert_eq!(
        problem_lines(&status, 0, 0),
        ["The last branch switch is done, but a.yml waits."]
    );
    assert_eq!(
        sync_status(&status, false, 0, 0),
        (
            SyncKind::Problem,
            "problem: a branch switch is not finished".to_owned()
        )
    );
}
