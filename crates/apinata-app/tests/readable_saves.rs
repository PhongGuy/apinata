//! A save whose file would not read back fails as any other: the edit stays, and a notice says why.

use crate::support;

use apinata_app::command::{Command, Edit, NoticeKind, Target};
use gpui_kit::TestAppContext;
use support::*;

/// `1` and `1.0` are two keys that are both written `1`.
const ALIKE: &str = "note:\n  1: a\n  1.0: b\n";

#[gpui_kit::test]
fn an_edit_that_would_not_read_back_stays_unsaved_and_says_why(cx: &mut TestAppContext) {
    let a = format!("{}{ALIKE}", request("a", "http://x/0"));
    let dev = format!("name: dev\n{ALIKE}");
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &a),
        ("environments/dev.yml", &dev),
    ]);
    let model = open(cx, &dir);
    let color = Command::Edit {
        target: Target::Environment("dev".into()),
        edit: Edit::Color(Some("#ff0000".into())),
    };
    for (edit, target, rel) in [
        (
            edit_url("a.yml", "http://x/mine"),
            Target::Request(ip("a.yml")),
            "a.yml",
        ),
        (
            color,
            Target::Environment("dev".into()),
            "environments/dev.yml",
        ),
    ] {
        let before = std::fs::read_to_string(dir.path().join(rel)).unwrap();
        send(cx, &model, edit);
        send(cx, &model, Command::Save(target.clone()));
        cx.run_until_parked();
        let got = notices(cx, &model);
        assert!(
            matches!(got.as_slice(), [NoticeKind::Failed { target: Some(t), message, .. }]
                if *t == target && message.ends_with(
                    "not saved: the file would not read back correctly (note)")),
            "{got:?}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join(rel)).unwrap(),
            before
        );
    }
    let s = snap(cx, &model);
    assert_eq!(url(&s, "a.yml"), "http://x/mine");
    assert!(s.content.requests[&ip("a.yml")].dirty);
    assert!(s.content.environments.iter().any(|e| e.dirty));
}
