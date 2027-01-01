//! The team sync machine's transitions, one scenario per test.

use apinata_core::team::{
    Block, Role, SyncFailure, TeamAction as A, TeamEvent as E, TeamMachine, TeamState as S,
};

/// The machine after `events`, and the actions of the last one.
fn run(role: Role, events: Vec<E>) -> (TeamMachine, Vec<A>) {
    let mut m = TeamMachine::new(role);
    let mut last = Vec::new();
    for event in events {
        last = m.handle(event);
    }
    (m, last)
}

fn pulled(unpushed: usize) -> E {
    E::Pulled {
        unpushed,
        conflicted: false,
    }
}

/// A save that has been committed and is now pushing.
fn pushing() -> Vec<E> {
    vec![E::Changed, E::DebounceElapsed, E::Committed]
}

fn secret() -> SyncFailure {
    SyncFailure::Refused {
        findings: Vec::new(),
        more: 0,
    }
}

/// Events that lead a writer to each state, by its name.
fn every_state() -> Vec<(&'static str, Vec<E>)> {
    let offline = || {
        E::PullFailed(SyncFailure::Offline {
            message: "down".into(),
        })
    };
    vec![
        ("idle", vec![]),
        ("committing", vec![E::Changed, E::DebounceElapsed]),
        ("pushing", pushing()),
        ("pulling", vec![E::RemoteMoved]),
        ("offline", vec![E::RemoteMoved, offline()]),
        ("signed out", vec![E::SignedOut]),
        (
            "refused",
            [pushing(), vec![E::PushFailed(secret())]].concat(),
        ),
        (
            "squashing",
            [pushing(), vec![E::PushFailed(secret()), E::Retry]].concat(),
        ),
        ("hook", vec![E::Changed, E::DebounceElapsed, refused()]),
    ]
}

fn refused() -> E {
    E::CommitRefused {
        output: "no".into(),
    }
}

fn held() -> E {
    E::CommitHeld {
        message: "a.txt".into(),
    }
}

fn waiting() -> S {
    S::Blocked(Block::Held {
        message: "a.txt".into(),
    })
}

#[test]
fn the_role_picks_the_first_state() {
    assert_eq!(TeamMachine::new(Role::Write).state(), &S::Idle);
    assert_eq!(TeamMachine::new(Role::Admin).state(), &S::Idle);
    assert_eq!(
        TeamMachine::new(Role::Read).state(),
        &S::ReadOnly { paused: false }
    );
}

#[test]
fn a_change_debounces_then_commits_and_pushes() {
    let (mut m, last) = run(Role::Write, vec![E::Changed]);
    assert_eq!((m.state(), last), (&S::Idle, vec![A::StartDebounce]));
    assert_eq!(m.handle(E::DebounceElapsed), [A::Commit]);
    assert_eq!(m.state(), &S::Committing);
    assert_eq!(m.handle(E::Committed), [A::Push]);
    assert_eq!(m.handle(E::PushAccepted), Vec::<A>::new());
    assert_eq!(m.state(), &S::Idle);
}

#[test]
fn a_flush_commits_at_once() {
    let (m, last) = run(Role::Write, vec![E::Changed, E::Flush]);
    assert_eq!(
        (m.state(), last),
        (&S::Committing, vec![A::CancelDebounce, A::Commit])
    );
}

#[test]
fn changes_while_busy_wait_for_the_push_to_land() {
    let mut events = pushing();
    events.push(E::Changed);
    let (mut m, last) = run(Role::Write, events);
    assert_eq!((m.state(), last), (&S::Pushing, vec![]));
    assert_eq!(m.handle(E::PushAccepted), [A::StartDebounce]);
}

#[test]
fn a_remote_move_pulls_and_unpushed_commits_then_push() {
    let (mut m, last) = run(Role::Write, vec![E::RemoteMoved]);
    assert_eq!((m.state(), last), (&S::Pulling, vec![A::Pull]));
    assert_eq!(m.handle(pulled(1)), [A::Push]);
    let (m, _) = run(Role::Write, vec![E::RemoteMoved, pulled(0)]);
    assert_eq!(m.state(), &S::Idle);
}

#[test]
fn a_conflicted_pull_pushes_its_fallback() {
    let (m, last) = run(
        Role::Write,
        vec![
            E::RemoteMoved,
            E::Pulled {
                unpushed: 1,
                conflicted: true,
            },
        ],
    );
    assert_eq!((m.state(), last), (&S::Pushing, vec![A::Push]));
}

#[test]
fn a_remote_move_during_a_commit_pulls_once_the_push_lands() {
    let (mut m, last) = run(
        Role::Write,
        vec![E::Changed, E::DebounceElapsed, E::RemoteMoved],
    );
    assert_eq!((m.state(), last), (&S::Committing, vec![]));
    assert_eq!(m.handle(E::Committed), [A::Push]);
    assert_eq!(m.handle(E::PushAccepted), [A::Pull]);
}

#[test]
fn the_third_non_fast_forward_in_a_row_waits_for_a_notice() {
    let nff = || E::PushFailed(SyncFailure::NonFastForward);
    let mut events = pushing();
    events.extend([nff(), pulled(1), nff(), pulled(1)]);
    let (mut m, _) = run(Role::Write, events);
    assert_eq!(m.handle(nff()), Vec::<A>::new());
    assert_eq!(m.state(), &S::Idle);
    assert_eq!(m.handle(E::RemoteMoved), [A::Pull]);
}

#[test]
fn an_accepted_push_resets_the_non_fast_forward_count() {
    let nff = || E::PushFailed(SyncFailure::NonFastForward);
    let mut events = pushing();
    events.extend([nff(), pulled(1), nff(), pulled(1), E::PushAccepted]);
    events.extend(pushing());
    events.extend([nff(), pulled(1)]);
    let (mut m, _) = run(Role::Write, events);
    assert_eq!(m.handle(nff()), [A::Pull]);
}

#[test]
fn under_the_read_role_a_pull_skips_the_push() {
    let (m, last) = run(Role::Read, vec![E::RemoteMoved, pulled(2)]);
    assert_eq!((m.state(), last), (&S::ReadOnly { paused: false }, vec![]));
}

#[test]
fn an_outside_edit_under_the_read_role_pauses_pulls_until_discarded() {
    let (mut m, last) = run(Role::Read, vec![E::Changed]);
    assert_eq!(last, [A::CheckDirty]);
    assert_eq!(m.handle(E::Dirty(true)), Vec::<A>::new());
    assert_eq!(m.state(), &S::ReadOnly { paused: true });
    assert_eq!(m.handle(E::RemoteMoved), Vec::<A>::new());
    assert_eq!(m.handle(E::Flush), Vec::<A>::new());
    assert_eq!(m.handle(E::Discard), [A::DiscardChanges, A::Pull]);
    assert_eq!(m.state(), &S::Pulling);
}

#[test]
fn a_403_on_push_turns_read_only_and_a_raised_role_pushes_the_kept_commits() {
    let mut events = pushing();
    events.push(E::PushFailed(SyncFailure::Forbidden));
    let (mut m, _) = run(Role::Write, events);
    assert_eq!(
        (m.state(), m.role()),
        (&S::ReadOnly { paused: false }, Role::Read)
    );
    assert_eq!(m.handle(E::RemoteMoved), [A::Pull]);
    assert_eq!(m.handle(pulled(1)), Vec::<A>::new());
    assert_eq!(m.handle(E::RoleChanged(Role::Write)), [A::Pull]);
    assert_eq!(m.handle(pulled(1)), [A::Push]);
}

#[test]
fn a_lowered_role_while_idle_turns_read_only() {
    let (m, _) = run(Role::Write, vec![E::RoleChanged(Role::Read)]);
    assert_eq!(m.state(), &S::ReadOnly { paused: false });
}

#[test]
fn a_secret_refusal_blocks_commits_locally_and_retry_squashes() {
    let mut events = pushing();
    events.push(E::PushFailed(secret()));
    let (mut m, _) = run(Role::Write, events);
    let blocked = S::Blocked(Block::Refused {
        findings: Vec::new(),
        more: 0,
    });
    assert_eq!(m.state(), &blocked);
    assert_eq!(m.handle(E::Changed), [A::StartDebounce]);
    assert_eq!(m.handle(E::DebounceElapsed), [A::Commit]);
    assert_eq!(m.handle(E::Committed), Vec::<A>::new());
    assert_eq!(m.state(), &blocked);
    assert_eq!(m.handle(E::RemoteMoved), Vec::<A>::new());
    assert_eq!(m.handle(E::Retry), [A::Squash]);
    assert_eq!(m.state(), &S::Squashing);
    assert_eq!(m.handle(pulled(1)), [A::Push]);
}

#[test]
fn a_401_signs_out_and_signing_in_pulls() {
    let mut events = pushing();
    events.push(E::PushFailed(SyncFailure::Unauthenticated));
    let (mut m, _) = run(Role::Write, events);
    assert_eq!(m.state(), &S::Blocked(Block::SignedOut));
    assert_eq!(m.handle(E::SignedIn), [A::Pull]);
    let (m, _) = run(Role::Write, vec![E::SignedOut]);
    assert_eq!(m.state(), &S::Blocked(Block::SignedOut));
}

#[test]
fn a_404_is_gone_and_retry_does_nothing() {
    let (mut m, _) = run(
        Role::Write,
        vec![E::RemoteMoved, E::PullFailed(SyncFailure::NotFound)],
    );
    assert_eq!(m.state(), &S::Blocked(Block::Gone));
    assert_eq!(m.handle(E::Retry), Vec::<A>::new());
    let (m, _) = run(
        Role::Write,
        vec![E::RemoteMoved, E::PullFailed(SyncFailure::Forbidden)],
    );
    assert_eq!(
        m.state(),
        &S::Blocked(Block::Gone),
        "a read grant always allows a fetch"
    );
}

#[test]
fn a_hook_refusing_the_flush_inside_a_pull_or_squash_blocks_until_retry() {
    let refused = || E::CommitRefused {
        output: "nope".into(),
    };
    let (mut m, _) = run(Role::Write, vec![E::RemoteMoved, refused()]);
    assert_eq!(
        m.state(),
        &S::Blocked(Block::Hook {
            output: "nope".into()
        })
    );
    assert_eq!(m.handle(E::Retry), [A::Commit]);
    assert_eq!(m.state(), &S::Committing);
    let mut events = pushing();
    events.extend([E::PushFailed(secret()), E::Retry, refused()]);
    let (m, _) = run(Role::Write, events);
    assert_eq!(
        m.state(),
        &S::Blocked(Block::Hook {
            output: "nope".into()
        })
    );
}

#[test]
fn a_refused_commit_hook_blocks_until_a_later_commit_passes() {
    let refused = E::CommitRefused {
        output: "nope".into(),
    };
    let (mut m, _) = run(Role::Write, vec![E::Changed, E::DebounceElapsed, refused]);
    assert_eq!(
        m.state(),
        &S::Blocked(Block::Hook {
            output: "nope".into()
        })
    );
    assert_eq!(m.handle(E::Changed), [A::StartDebounce]);
    assert_eq!(m.handle(E::DebounceElapsed), [A::Commit]);
    assert_eq!(m.state(), &S::Committing);
    assert_eq!(m.handle(E::Committed), [A::Push]);
}

#[test]
fn offline_commits_pile_up_and_reaching_the_server_pulls() {
    let down = E::PullFailed(SyncFailure::Offline {
        message: "down".into(),
    });
    let (mut m, _) = run(Role::Write, vec![E::RemoteMoved, down]);
    assert_eq!(m.state(), &S::Offline);
    assert_eq!(m.handle(E::Changed), [A::StartDebounce]);
    assert_eq!(m.handle(E::DebounceElapsed), [A::Commit]);
    assert_eq!(m.handle(E::Committed), Vec::<A>::new());
    assert_eq!(m.state(), &S::Offline);
    assert_eq!(m.handle(E::Reachable), [A::Pull]);
}

#[test]
fn a_flush_while_offline_or_blocked_commits_locally() {
    let down = E::PullFailed(SyncFailure::Offline {
        message: "down".into(),
    });
    let (mut m, _) = run(Role::Write, vec![E::RemoteMoved, down]);
    assert_eq!(m.handle(E::Flush), [A::CancelDebounce, A::Commit]);
    assert_eq!(m.state(), &S::Offline);
    let mut events = pushing();
    events.push(E::PushFailed(secret()));
    let (mut m, _) = run(Role::Write, events);
    assert_eq!(m.handle(E::Flush), [A::CancelDebounce, A::Commit]);
    assert!(matches!(m.state(), S::Blocked(Block::Refused { .. })));
    let (mut m, _) = run(Role::Read, vec![]);
    assert_eq!(m.handle(E::Flush), Vec::<A>::new());
}

#[test]
fn a_read_role_pull_that_finds_a_dirty_tree_pauses() {
    let (m, last) = run(Role::Read, vec![E::RemoteMoved, E::Dirty(true)]);
    assert_eq!((m.state(), last), (&S::ReadOnly { paused: true }, vec![]));
}

#[test]
fn the_gone_notice_blocks_from_any_state() {
    let (m, _) = run(Role::Write, vec![E::Gone]);
    assert_eq!(m.state(), &S::Blocked(Block::Gone));
    let (m, _) = run(Role::Read, vec![E::Gone]);
    assert_eq!(m.state(), &S::Blocked(Block::Gone));
}

#[test]
fn reachable_outside_offline_changes_nothing() {
    let (mut m, _) = run(Role::Write, vec![]);
    assert_eq!(m.handle(E::Reachable), Vec::<A>::new());
    assert_eq!(m.state(), &S::Idle);
}

#[test]
fn any_other_failure_blocks_and_retry_pulls() {
    let other = E::PushFailed(SyncFailure::Other {
        message: "boom".into(),
    });
    let mut events = pushing();
    events.push(other);
    let (mut m, _) = run(Role::Write, events);
    assert_eq!(
        m.state(),
        &S::Blocked(Block::Failed {
            message: "boom".into()
        })
    );
    assert_eq!(m.handle(E::Retry), [A::Pull]);
}

#[test]
fn a_role_lowered_mid_commit_settles_read_only_and_ignores_the_late_result() {
    let lowered = E::RoleChanged(Role::Read);
    let (mut m, _) = run(Role::Write, vec![E::Changed, E::DebounceElapsed, lowered]);
    assert_eq!(m.state(), &S::ReadOnly { paused: false });
    assert_eq!(m.handle(E::Committed), Vec::<A>::new());
    assert_eq!(m.state(), &S::ReadOnly { paused: false });
    assert_eq!(
        m.handle(E::CommitRefused {
            output: "nope".into()
        }),
        Vec::<A>::new()
    );
    assert_eq!(m.state(), &S::ReadOnly { paused: false });
}

#[test]
fn a_role_lowered_while_a_hook_blocks_settles_read_only() {
    let refused = E::CommitRefused {
        output: "nope".into(),
    };
    let events = vec![
        E::Changed,
        E::DebounceElapsed,
        refused,
        E::RoleChanged(Role::Read),
    ];
    let (m, _) = run(Role::Write, events);
    assert_eq!(m.state(), &S::ReadOnly { paused: false });
}

#[test]
fn a_role_lowered_while_a_secret_blocks_settles_read_only() {
    let mut events = pushing();
    events.extend([E::PushFailed(secret()), E::RoleChanged(Role::Read)]);
    let (m, _) = run(Role::Write, events);
    assert_eq!(m.state(), &S::ReadOnly { paused: false });
}

#[test]
fn a_hook_refusing_the_flush_inside_a_pull_pulls_once_the_commit_lands() {
    let (mut m, _) = run(
        Role::Write,
        vec![
            E::RemoteMoved,
            E::CommitRefused {
                output: "nope".into(),
            },
        ],
    );
    assert_eq!(m.handle(E::Retry), [A::Commit]);
    assert_eq!(m.handle(E::Committed), [A::Push]);
    assert_eq!(m.handle(E::PushAccepted), [A::Pull]);
}

#[test]
fn a_flush_while_busy_commits_as_soon_as_the_step_settles() {
    let mut events = pushing();
    events.push(E::Flush);
    let (mut m, last) = run(Role::Write, events);
    assert_eq!((m.state(), last), (&S::Pushing, vec![]));
    assert_eq!(m.handle(E::PushAccepted), [A::CancelDebounce, A::Commit]);
    assert_eq!(m.state(), &S::Committing);
    let (mut m, _) = run(Role::Write, vec![E::RemoteMoved, E::Flush]);
    assert_eq!(m.handle(pulled(0)), [A::CancelDebounce, A::Commit]);
}

#[test]
fn a_commit_that_could_not_be_tried_blocks_in_every_state_and_retry_pulls() {
    let failed = || E::CommitFailed {
        message: "in the way".into(),
    };
    for (name, mut events) in every_state() {
        events.push(failed());
        let (mut m, _) = run(Role::Write, events);
        let blocked = S::Blocked(Block::Failed {
            message: "in the way".into(),
        });
        assert_eq!(m.state(), &blocked, "{name}");
        assert_eq!(m.handle(E::Retry), [A::Pull], "{name}");
        assert_eq!(m.state(), &S::Pulling, "{name}");
    }
}

#[test]
fn a_reader_ignores_a_commit_that_could_not_be_tried() {
    let (m, last) = run(
        Role::Read,
        vec![E::CommitFailed {
            message: "late".into(),
        }],
    );
    assert_eq!((m.state(), last), (&S::ReadOnly { paused: false }, vec![]));
}

#[test]
fn a_held_commit_goes_on_after_the_next_one_lands() {
    for (name, mut events) in every_state() {
        events.push(held());
        let (m, _) = run(Role::Write, events);
        assert_eq!(m.state(), &waiting(), "{name}");
        // The pull or squash that began with this commit is still owed.
        let owed = matches!(name, "pulling" | "squashing");
        let then = if owed { vec![A::Pull] } else { vec![] };

        let mut by_change = m.clone();
        assert_eq!(by_change.handle(E::Changed), [A::StartDebounce], "{name}");
        assert_eq!(by_change.state(), &waiting(), "{name}");
        assert_eq!(by_change.handle(E::DebounceElapsed), [A::Commit], "{name}");
        let mut by_retry = m;
        assert_eq!(by_retry.handle(E::Retry), [A::Commit], "{name}");
        for mut m in [by_change, by_retry] {
            assert_eq!(m.state(), &S::Committing, "{name}");
            assert_eq!(m.handle(E::Committed), [A::Push], "{name}");
            assert_eq!(m.handle(E::PushAccepted), then, "{name}");
        }
    }
}

#[test]
fn a_held_commit_with_nothing_left_to_commit_settles() {
    let saved = vec![E::Changed, E::DebounceElapsed, held()];
    let again = vec![E::DebounceElapsed, E::NothingCommitted];
    let (m, last) = run(Role::Write, [saved.clone(), again.clone()].concat());
    assert_eq!((m.state(), last), (&S::Idle, vec![]));
    let (m, last) = run(Role::Write, [vec![E::RemoteMoved, held()], again].concat());
    assert_eq!((m.state(), last), (&S::Pulling, vec![A::Pull]));
    // A flush commits in place, and what comes of it clears the block too.
    let flushed = [saved, vec![E::Flush]].concat();
    let (mut m, last) = run(Role::Write, flushed);
    assert_eq!(
        (m.state(), last),
        (&waiting(), vec![A::CancelDebounce, A::Commit])
    );
    let mut landed = m.clone();
    assert_eq!(landed.handle(E::Committed), [A::Push]);
    assert_eq!(m.handle(E::NothingCommitted), Vec::<A>::new());
    assert_eq!(m.state(), &S::Idle);
}

#[test]
fn a_pull_stays_owed_however_often_the_commit_is_held() {
    let events = vec![
        E::RemoteMoved,
        E::Flush,
        held(),
        held(),
        E::Retry,
        held(),
        E::Retry,
        E::NothingCommitted,
    ];
    let (m, last) = run(Role::Write, events);
    assert_eq!((m.state(), last), (&S::Pulling, vec![A::Pull]));
}

#[test]
fn a_remote_move_while_a_commit_waits_is_pulled_afterwards() {
    for block in [held(), refused()] {
        let events = vec![E::Changed, E::DebounceElapsed, block, E::RemoteMoved];
        let (mut m, last) = run(Role::Write, events);
        assert_eq!(last, Vec::<A>::new());
        assert!(matches!(m.state(), S::Blocked(_)), "{:?}", m.state());
        assert_eq!(m.handle(E::Retry), [A::Commit]);
        assert_eq!(m.handle(E::NothingCommitted), [A::Pull]);
    }
}

#[test]
fn a_role_lowered_while_a_commit_is_held_settles_read_only() {
    let reader = S::ReadOnly { paused: false };
    let lowered = E::RoleChanged(Role::Read);
    let events = vec![E::Changed, E::DebounceElapsed, held(), lowered];
    let (mut m, _) = run(Role::Write, events);
    assert_eq!(m.state(), &reader);
    assert_eq!(m.handle(held()), Vec::<A>::new());
    assert_eq!(m.state(), &reader);
}

fn in_the_way(count: usize) -> E {
    let paths = (1..=count).map(|n| format!("f{n}")).collect();
    E::PullFailed(SyncFailure::InTheWay { paths })
}

/// A machine whose pull met a file of the person's.
fn stopped(role: Role) -> TeamMachine {
    let (m, last) = run(role, vec![E::RemoteMoved, in_the_way(1)]);
    assert!(
        matches!(m.state(), S::Blocked(Block::InTheWay { .. })),
        "{m:?}"
    );
    assert_eq!(last, []);
    m
}

#[test]
fn a_file_in_the_way_is_told_by_role() {
    let told = |role, count| {
        let (m, _) = run(role, vec![E::RemoteMoved, in_the_way(count)]);
        match m.state() {
            S::Blocked(Block::InTheWay { message }) => message.clone(),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(
        told(Role::Write, 1),
        "Your team's changes would replace your own f1, which git does not track. Nothing was \
         changed. Move it out of the collection folder; if you only rename it, it may be sent to \
         your team. Sync then goes on by itself, or choose Retry. The team's version takes its \
         place, and what you change there is sent to everyone."
    );
    assert_eq!(told(Role::Admin, 1), told(Role::Write, 1));
    assert_eq!(
        told(Role::Read, 1),
        "Your team's changes would replace your own f1, which git does not track. Nothing was \
         changed. Move it out of the collection folder; if you only rename it, sync may pause and \
         Discard would delete it. Sync then goes on by itself, or choose Retry."
    );
    assert_eq!(
        told(Role::Write, 7),
        "Your team's changes would replace your own f1, f2, f3, f4, f5 and 2 more, which git does \
         not track. Nothing was changed. Move them out of the collection folder; if you only \
         rename them, they may be sent to your team. Sync then goes on by itself, or choose \
         Retry. The team's versions take their place, and what you change there is sent to \
         everyone."
    );
    assert_eq!(
        told(Role::Read, 2),
        "Your team's changes would replace your own f1, f2, which git does not track. Nothing was \
         changed. Move them out of the collection folder; if you only rename them, sync may pause \
         and Discard would delete them. Sync then goes on by itself, or choose Retry."
    );
}

#[test]
fn a_file_in_the_way_is_looked_for_again() {
    for (role, other) in [(Role::Write, Role::Read), (Role::Read, Role::Write)] {
        for event in [E::RemoteMoved, E::Retry, E::RoleChanged(other)] {
            let mut m = stopped(role);
            assert_eq!(m.handle(event.clone()), [A::Pull], "{role:?} {event:?}");
            assert_eq!(m.state(), &S::Pulling);
        }
        let mut m = stopped(role);
        assert_eq!(m.handle(E::Changed), [A::StartDebounce], "{role:?}");
        assert_eq!(m.state(), stopped(role).state());
        assert_eq!(m.handle(E::DebounceElapsed), [A::Pull], "{role:?}");
        m.handle(pulled(0));
        assert!(matches!(m.state(), S::Idle | S::ReadOnly { paused: false }));
    }
}

#[test]
fn a_repository_in_the_way_waits_like_a_file() {
    for role in [Role::Write, Role::Read] {
        let message = "sub is in the way".to_owned();
        let failure = SyncFailure::RepositoryInTheWay {
            message: message.clone(),
        };
        let (mut m, last) = run(role, vec![E::RemoteMoved, E::PullFailed(failure)]);
        assert_eq!(last, []);
        assert_eq!(m.state(), &S::Blocked(Block::InTheWay { message }));
        assert_eq!(m.handle(E::Changed), [A::StartDebounce]);
        assert_eq!(m.handle(E::DebounceElapsed), [A::Pull]);
    }
}

#[test]
fn nothing_else_wakes_a_sync_with_a_file_in_the_way() {
    for role in [Role::Write, Role::Read] {
        for event in [
            E::Committed,
            E::NothingCommitted,
            E::Dirty(true),
            E::Dirty(false),
            E::Discard,
            E::SignedIn,
            E::Reachable,
            E::RoleChanged(role),
        ] {
            let mut m = stopped(role);
            assert_eq!(m.handle(event.clone()), [], "{role:?} {event:?}");
            assert_eq!(m.state(), stopped(role).state(), "{role:?} {event:?}");
        }
    }
}

#[test]
fn a_flush_with_a_file_in_the_way_commits_and_stays() {
    let mut m = stopped(Role::Write);
    assert_eq!(m.handle(E::Changed), [A::StartDebounce]);
    // The debounce runs on, or the pull that this change asked for would be forgotten.
    assert_eq!(m.handle(E::Flush), [A::Commit]);
    for result in [E::Committed, E::NothingCommitted] {
        assert_eq!(m.handle(result), []);
        assert_eq!(m.state(), stopped(Role::Write).state());
    }
    assert_eq!(m.handle(E::DebounceElapsed), [A::Pull]);
    assert_eq!(stopped(Role::Read).handle(E::Flush), []);
}

#[test]
fn a_held_commit_keeps_the_pull_owed() {
    let mut m = stopped(Role::Write);
    m.handle(E::Flush);
    m.handle(held());
    assert_eq!(m.state(), &waiting());
    assert_eq!(m.handle(E::NothingCommitted), [A::Pull]);
}

#[test]
fn a_change_during_the_refused_pull_is_not_lost() {
    for role in [Role::Write, Role::Read] {
        let (mut m, last) = run(role, vec![E::RemoteMoved, E::Changed, in_the_way(1)]);
        assert_eq!(last, [A::StartDebounce], "{role:?}");
        assert_eq!(m.handle(E::DebounceElapsed), [A::Pull], "{role:?}");
    }
    let events = vec![E::RemoteMoved, E::Changed, E::Flush, in_the_way(1)];
    let (mut m, last) = run(Role::Write, events);
    assert_eq!(last, [A::Commit, A::StartDebounce]);
    assert_eq!(m.handle(E::Committed), []);
    assert_eq!(m.handle(E::DebounceElapsed), [A::Pull]);
}

#[test]
fn a_refused_squash_goes_on_with_a_pull() {
    let mut events = pushing();
    events.extend([E::PushFailed(secret()), E::Retry, in_the_way(1)]);
    let (mut m, _) = run(Role::Write, events);
    assert!(
        matches!(m.state(), S::Blocked(Block::InTheWay { .. })),
        "{m:?}"
    );
    assert_eq!(m.handle(E::Retry), [A::Pull]);
}

fn not_removed() -> E {
    E::NotRemoved {
        message: "a.yml could not be removed".into(),
    }
}

fn waits_for_removal() -> S {
    S::Blocked(Block::NotRemoved {
        message: "a.yml could not be removed".into(),
    })
}

#[test]
fn a_file_that_could_not_be_removed_is_told_from_every_state() {
    for (name, mut events) in every_state() {
        events.push(not_removed());
        let (m, last) = run(Role::Write, events);
        assert_eq!((m.state(), last), (&waits_for_removal(), vec![]), "{name}");
    }
    let (m, last) = run(Role::Read, vec![E::RemoteMoved, not_removed()]);
    assert_eq!((m.state(), last), (&waits_for_removal(), vec![]));
}

#[test]
fn a_file_that_could_not_be_removed_is_tried_again() {
    for (role, other) in [(Role::Write, Role::Read), (Role::Read, Role::Write)] {
        let blocked = || run(role, vec![E::RemoteMoved, not_removed()]).0;
        for event in [E::RemoteMoved, E::Retry, E::RoleChanged(other)] {
            let mut m = blocked();
            assert_eq!(m.handle(event.clone()), [A::Pull], "{role:?} {event:?}");
            assert_eq!(m.state(), &S::Pulling);
        }
        let mut m = blocked();
        assert_eq!(m.handle(E::Changed), [A::StartDebounce], "{role:?}");
        assert_eq!(m.state(), &waits_for_removal());
        assert_eq!(m.handle(E::DebounceElapsed), [A::Pull], "{role:?}");
        // What could not be sent meanwhile is sent now.
        let sends = if role == Role::Write {
            vec![A::Push]
        } else {
            vec![]
        };
        assert_eq!(m.handle(pulled(1)), sends, "{role:?}");
    }
}

#[test]
fn nothing_else_wakes_a_sync_that_waits_for_a_removal() {
    for role in [Role::Write, Role::Read] {
        for event in [
            E::Committed,
            E::NothingCommitted,
            E::Dirty(true),
            E::Discard,
            E::SignedIn,
            E::Reachable,
            E::RoleChanged(role),
        ] {
            let (mut m, _) = run(role, vec![E::RemoteMoved, not_removed()]);
            assert_eq!(m.handle(event.clone()), [], "{role:?} {event:?}");
            assert_eq!(m.state(), &waits_for_removal(), "{role:?} {event:?}");
        }
    }
}

#[test]
fn a_flush_while_a_removal_waits_tries_once() {
    let (mut m, _) = run(Role::Write, vec![E::RemoteMoved, not_removed()]);
    assert_eq!(m.handle(E::Flush), [A::Commit]);
    assert_eq!(m.handle(not_removed()), []);
    assert_eq!(m.state(), &waits_for_removal());
}

#[test]
fn a_change_during_the_pull_that_left_a_file_is_not_lost() {
    for role in [Role::Write, Role::Read] {
        let (mut m, last) = run(role, vec![E::RemoteMoved, E::Changed, not_removed()]);
        assert_eq!(last, [A::StartDebounce], "{role:?}");
        assert_eq!(m.handle(E::DebounceElapsed), [A::Pull], "{role:?}");
    }
}

#[test]
fn a_reader_at_rest_looks_again_when_asked_to_later() {
    let (mut m, _) = run(Role::Read, vec![]);
    assert_eq!(m.handle(E::DebounceElapsed), [A::CheckDirty]);
    assert_eq!(m.state(), &S::ReadOnly { paused: false });
    m.handle(E::Dirty(true));
    assert_eq!(m.handle(E::DebounceElapsed), []);
}

fn not_written() -> E {
    E::NotWritten {
        message: "a.yml could not be written".into(),
    }
}

fn waits_for_a_switch() -> S {
    S::Blocked(Block::NotWritten {
        message: "a.yml could not be written".into(),
    })
}

#[test]
fn a_switch_that_waits_for_files_is_tried_again() {
    for (role, other) in [(Role::Write, Role::Read), (Role::Read, Role::Write)] {
        let blocked = || run(role, vec![E::RemoteMoved, not_written()]).0;
        assert_eq!(blocked().state(), &waits_for_a_switch(), "{role:?}");
        for event in [E::RemoteMoved, E::Retry, E::RoleChanged(other)] {
            let mut m = blocked();
            assert_eq!(m.handle(event.clone()), [A::Pull], "{role:?} {event:?}");
        }
        let mut m = blocked();
        assert_eq!(m.handle(E::Changed), [A::StartDebounce], "{role:?}");
        assert_eq!(m.state(), &waits_for_a_switch());
        assert_eq!(m.handle(E::DebounceElapsed), [A::Pull], "{role:?}");
    }
}
