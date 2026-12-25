//! What the command line writes can be opened again, and a write that could not be is refused.

use crate::common;

use apinata_core::{BodySpec, Collection, ItemPath};
use common::{ROOT, apinata, write_tree};
use predicates::prelude::*;
use predicates::str::contains;
use std::fs;

const REFUSED: &str = "not saved: the file would not read back correctly";

/// `1` and `1.0` are two keys that are both written `1`.
const ALIKE: &str = "note:\n  1: a\n  1.0: b\n";

#[test]
fn an_imported_request_opens_with_the_body_and_header_it_was_given() {
    let dir = write_tree(&[("opencollection.yml", ROOT)]);
    let command = "curl 'https://x.test/a?x=1&y=2' -H 'Accept: */*' -H 'X-Flags: 0b11' \
                   -H 'Content-Type: text/plain' --data-binary '\tone\n\u{feff}two\u{2028}'";
    let tabbed = "curl 'https://x.test/b?x=1&y=2' -H 'Accept: */*' \
                  -H 'Content-Type: text/plain' --data-binary '\tone\ntwo'";
    for (name, command) in [("a", command), ("b", tabbed)] {
        apinata()
            .args(["import", "request", "--name", name, "--collection"])
            .arg(dir.path())
            .write_stdin(command)
            .assert()
            .code(0);
    }
    let c = Collection::open(dir.path()).unwrap();
    assert!(c.load_errors().is_empty(), "{:?}", c.load_errors());
    let read = |name: &str| c.request(&ItemPath::new(name).unwrap()).unwrap();
    let a = read("a.yml");
    let flags = a.headers().into_iter().find(|h| h.name == "X-Flags");
    assert_eq!(flags.unwrap().value, "0b11");
    let body = |spec: BodySpec| match spec {
        BodySpec::Text(text) => text,
        _ => panic!("a text body"),
    };
    assert_eq!(body(a.body()), "\tone\n\u{feff}two\u{2028}");
    assert_eq!(body(read("b.yml").body()), "\tone\ntwo");
}

#[test]
fn a_replace_that_would_not_read_back_lists_the_file_as_failed() {
    let request = |name: &str| {
        format!(
            "info:\n  name: {name}\n  type: http\n  seq: 1\n\nhttp:\n  method: GET\n  url: http://x/needle\n"
        )
    };
    let bad = format!("{}{ALIKE}", request("a"));
    let dir = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &bad),
        ("b.yml", &request("b")),
    ]);
    apinata()
        .current_dir(dir.path())
        .args(["replace", "needle", "thread"])
        .assert()
        .code(0)
        .stderr(contains("failed: a: ").and(contains(format!("a.yml: {REFUSED} (note)"))));
    let read = |rel: &str| fs::read_to_string(dir.path().join(rel)).unwrap();
    assert_eq!(read("a.yml"), bad);
    assert!(read("b.yml").contains("http://x/thread"));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 3, "no temp file");
}

#[test]
fn a_command_whose_write_would_not_read_back_exits_3() {
    let dev = format!("name: dev\nvariables:\n  - name: host\n    value: s3cret\n{ALIKE}");
    let dir = write_tree(&[("opencollection.yml", ROOT), ("environments/dev.yml", &dev)]);
    apinata()
        .current_dir(dir.path())
        .args(["env", "set", "dev", "host=new"])
        .assert()
        .code(3)
        .stderr(contains(format!("{REFUSED} (note)")).and(contains("s3cret").not()));
    let environments = dir.path().join("environments");
    assert_eq!(
        fs::read_to_string(environments.join("dev.yml")).unwrap(),
        dev
    );
    assert_eq!(
        fs::read_dir(environments).unwrap().count(),
        1,
        "no temp file"
    );
}
