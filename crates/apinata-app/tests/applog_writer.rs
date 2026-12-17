//! The log file: where it lives, its line format, the size cap and rotation, permissions,
//! concurrent writers, and the sanitizer every line passes.

use std::fs;
use std::path::Path;

use apinata_app::applog::{LOG_CAP, LogFile, MAX_MESSAGE, format_line, rotated_path, sanitize};
use apinata_app::persist::Paths;
use apinata_core::SecretMask;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

fn at() -> jiff::Timestamp {
    jiff::Timestamp::from_second(1_765_000_000).unwrap()
}

fn log_path(dir: &Path) -> std::path::PathBuf {
    Paths::in_dir(dir).logs
}

#[test]
fn the_log_lives_in_the_profiles_logs_folder() {
    let dir = tempfile::tempdir().unwrap();
    let path = log_path(dir.path());
    assert_eq!(path, dir.path().join("logs").join("apinata.log"));
    assert_eq!(
        rotated_path(&path),
        dir.path().join("logs").join("apinata.1.log")
    );
    assert_eq!(LOG_CAP, 1024 * 1024);
    if let Some(p) = Paths::platform() {
        assert!(
            p.logs.ends_with("apinata/logs/apinata.log"),
            "{}",
            p.logs.display()
        );
    }
}

#[test]
fn a_line_carries_time_pid_level_and_area() {
    assert_eq!(
        format_line(
            at(),
            42,
            log::Level::Warn,
            "gpui::window",
            "lost the surface"
        ),
        "2025-12-06T05:46:40.000Z pid=42 WARN gpui::window: lost the surface\n"
    );
    assert_eq!(
        format_line(at(), 7, log::Level::Error, "panic", "first\nsecond"),
        "2025-12-06T05:46:40.000Z pid=7 ERROR panic: first\n    second\n"
    );
}

#[test]
fn a_long_message_is_cut_on_a_char_boundary() {
    let long = "é".repeat(MAX_MESSAGE);
    let line = format_line(at(), 1, log::Level::Warn, "a", &long);
    assert!(line.ends_with(" [cut]\n"), "{}", &line[line.len() - 20..]);
    assert!(line.len() < MAX_MESSAGE + 100, "{}", line.len());
}

#[test]
fn the_file_rotates_once_it_would_pass_the_cap() {
    let dir = tempfile::tempdir().unwrap();
    let path = log_path(dir.path());
    let mut file = LogFile::open(&path, 1000).unwrap();
    // 25 numbered lines of 100 bytes: 1-10 fill the file, 11 rotates, 21 rotates again.
    for i in 1..=25 {
        file.append(&format!("{i:03}{}\n", "x".repeat(96))).unwrap();
    }
    let main = fs::read_to_string(&path).unwrap();
    let old = fs::read_to_string(rotated_path(&path)).unwrap();
    assert_eq!((main.len(), old.len()), (500, 1000));
    assert!(
        main.starts_with("021") && old.starts_with("011"),
        "{main:.3} {old:.3}"
    );
    let names: Vec<_> = fs::read_dir(path.parent().unwrap()).unwrap().collect();
    assert_eq!(names.len(), 2, "only the log and one rotated file");
}

#[test]
fn a_file_already_at_the_cap_rotates_on_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = log_path(dir.path());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "y".repeat(1000)).unwrap();
    let file = LogFile::open(&path, 1000).unwrap();
    assert_eq!(file.path(), path.as_path());
    assert_eq!(fs::metadata(&path).unwrap().len(), 0);
    assert_eq!(fs::metadata(rotated_path(&path)).unwrap().len(), 1000);
}

#[cfg(unix)]
#[test]
fn the_folder_and_file_are_private() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let path = log_path(dir.path());
    let mut file = LogFile::open(&path, LOG_CAP).unwrap();
    file.append("one\n").unwrap();
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(path.parent().unwrap()), 0o700);
    assert_eq!(mode(&path), 0o600);
}

#[cfg(unix)]
#[test]
fn an_unwritable_folder_is_an_error_not_a_panic() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let locked = dir.path().join("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
    // Root ignores the mode; the case cannot be shown then.
    let writable = fs::write(locked.join("probe"), "p").is_ok();
    if !writable {
        assert!(LogFile::open(&log_path(&locked), LOG_CAP).is_err());
    }
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn a_rotation_that_cannot_rename_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = log_path(dir.path());
    // A non-empty directory where the rotated file belongs makes the rename fail.
    fs::create_dir_all(rotated_path(&path).join("blocker")).unwrap();
    let mut file = LogFile::open(&path, 100).unwrap();
    file.append(&format!("{}\n", "a".repeat(59))).unwrap();
    assert!(file.append(&format!("{}\n", "b".repeat(59))).is_err());
}

#[test]
fn two_writers_on_one_file_leave_only_whole_lines() {
    let dir = tempfile::tempdir().unwrap();
    let path = log_path(dir.path());
    let threads: Vec<_> = ["a", "b"]
        .into_iter()
        .map(|tag| {
            let path = path.clone();
            std::thread::spawn(move || {
                let mut file = LogFile::open(&path, LOG_CAP).unwrap();
                for i in 0..500 {
                    file.append(&format!("{tag}-{i:03}-{}\n", "z".repeat(100)))
                        .unwrap();
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    let text = fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 1000);
    for line in lines {
        let (tag, rest) = line.split_at(2);
        assert!(tag == "a-" || tag == "b-", "{line}");
        assert_eq!(rest.len(), 104, "{line}");
        assert!(rest[4..].chars().all(|c| c == 'z'), "{line}");
    }
}

#[test]
fn urls_lose_their_credentials_query_and_fragment() {
    let cases = [
        (
            "GET https://alice:pa55@api.example.com:8443/v1/items?token=abc#top failed",
            "GET https://api.example.com:8443/v1/items failed",
        ),
        ("ws://localhost/socket?key=k1", "ws://localhost/socket"),
        (
            "see \"http://h.example/a?b\" now",
            "see \"http://h.example/a\" now",
        ),
        ("(see https://h.example/p?q=1)", "(see https://h.example/p)"),
        ("HTTPS://U:P@H/x?q", "HTTPS://H/x"),
        ("http://[::1]:8080/x?y", "http://[::1]:8080/x"),
        ("file:///home/x/y.yml", "file:///home/x/y.yml"),
        ("no url here: a?b#c", "no url here: a?b#c"),
    ];
    for (input, want) in cases {
        assert_eq!(sanitize(input, None), want, "{input}");
    }
}

#[test]
fn an_at_sign_after_a_delimiter_withholds_the_whole_address() {
    // Such an `@` may end a password or sit in the path or query; neither reading may leak.
    let cases = [
        ("https://u:p?ss@host/x", "p?ss"),
        ("https://u:p#ss@host/x", "p#ss"),
        ("https://u:p/ss@host/x", "p/ss"),
        (
            "https://h.example/x?mail=a@secret.example",
            "secret.example",
        ),
        ("https://h.example/x#frag@tail.example/y", "tail.example"),
    ];
    for (input, hidden) in cases {
        let out = sanitize(&format!("GET {input} failed"), None);
        assert_eq!(out, "GET https://[address withheld] failed", "{input}");
        assert!(!out.contains(hidden), "{hidden} left in {out}");
    }
}

#[test]
fn a_password_holding_an_at_sign_is_still_cut() {
    let out = sanitize("GET https://u:p@ss@host/x?q=1 failed", None);
    assert_eq!(out, "GET https://host/x failed");
}

#[test]
fn known_secret_values_are_masked_in_their_wire_forms() {
    let secret = "s3cr3t value/42";
    let mask = SecretMask::new(&[secret.to_owned()]);
    let basic = STANDARD.encode(format!("alice:{secret}"));
    let upper = secret.to_uppercase();
    let text = format!(
        "raw {secret}; upper {upper}; pct s3cr3t%20value%2F42; basic {basic}; \
         path https://h.example/s3cr3t%20value%2F42/x"
    );
    let out = sanitize(&text, Some(&mask));
    for form in [
        secret,
        upper.as_str(),
        "s3cr3t%20value%2F42",
        basic.as_str(),
    ] {
        assert!(!out.contains(form), "{form} left in {out}");
    }
    assert!(out.contains("[redacted]"), "{out}");
    assert!(out.contains("https://h.example/"), "{out}");
}
