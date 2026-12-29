//! Replaced histories at their edges: a refusal nobody acted on for months, branches that move while
//! they are sent, a git that fails, and files of mine that a command would replace.
#![cfg(unix)]

use crate::git_support::Sandbox;
use crate::git_sync::rev;
use crate::rewritten_history::{disagree, hand, kept, refused, run_named};

use std::time::{SystemTime, UNIX_EPOCH};

use apinata_core::WayOut;

/// The refusal comes, nobody acts on it for `days`, then it comes again and I run its reset.
#[test]
fn a_reset_named_today_keeps_my_work_for_another_90_days() {
    for days in [1, 91] {
        let sb = Sandbox::new();
        let col = disagree(&sb);
        let head = rev(&sb, &col, "HEAD");
        refused(hand(&sb, &col));
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let made = now.as_secs() - days * 24 * 60 * 60;
        for name in kept(&sb, &col) {
            let id = rev(&sb, &col, &name);
            let (dir, part) = name.rsplit_once('/').unwrap();
            let (below, named) = dir.rsplit_once('/').unwrap();
            let (_, pair) = named.split_once('-').unwrap();
            let older = format!("{below}/{made}-{pair}/{part}");
            sb.git(&col, &["update-ref", &older, &id]);
            sb.git(&col, &["update-ref", "-d", &name]);
        }
        let (way, _) = refused(hand(&sb, &col));
        assert!(matches!(way, WayOut::Reset { .. }), "{way:?}");
        assert_eq!(kept(&sb, &col).len(), 4, "{days}");
        run_named(&sb, &col, &way);
        hand(&sb, &col).unwrap();
        sb.git(&col, &["reflog", "expire", "--expire=all", "--all"]);
        sb.git(&col, &["gc", "-q", "--prune=now"]);
        sb.git(&col, &["cat-file", "-e", &format!("{head}:mine.txt")]);
        assert_eq!(kept(&sb, &col).len(), 4, "{days}");
    }
}
