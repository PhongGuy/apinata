//! `apinata --version --verbose`: the facts a bug report needs, in the app's wording.

use crate::common;

fn stdout_of(args: &[&str]) -> String {
    let out = common::apinata().args(args).assert().success();
    String::from_utf8(out.get_output().stdout.clone()).unwrap()
}

#[test]
fn version_verbose_prints_the_build_and_platform_facts() {
    let text = stdout_of(&["--version", "--verbose"]);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 5, "{text}");
    assert_eq!(lines[0], format!("apinata {}", env!("CARGO_PKG_VERSION")));
    assert!(
        lines[1].starts_with("Commit: ") && lines[1].len() > 8,
        "{text}"
    );
    assert_eq!(lines[2], format!("OS: {}", std::env::consts::OS));
    assert_eq!(
        lines[3],
        format!("Architecture: {}", std::env::consts::ARCH)
    );
    assert_eq!(lines[4], "Log: none");
}

#[test]
fn the_order_and_short_flag_do_not_matter() {
    let want = stdout_of(&["--version", "--verbose"]);
    assert_eq!(stdout_of(&["--verbose", "--version"]), want);
    assert_eq!(stdout_of(&["-V", "--verbose"]), want);
}

#[test]
fn plain_version_stays_one_line() {
    assert_eq!(
        stdout_of(&["--version"]),
        format!("apinata {}\n", env!("CARGO_PKG_VERSION"))
    );
}
