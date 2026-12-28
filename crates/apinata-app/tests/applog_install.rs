//! The process-wide log: the log and tracing bridges, learned secrets, the panic hook and an
//! unwritable folder. Installing is once per process, so each such test re-runs itself in a
//! child with `CHILD_DIR` set to a temporary profile directory.

use crate::support;

use std::path::Path;
use std::process::Command as Process;
use std::sync::Arc;

use apinata_app::applog::{self, Area, LogStatus, MAX_MESSAGE, crash_text};
use apinata_app::command::Command;
use apinata_app::persist::Paths;
use apinata_core::{Collection, MemoryStore, SecretStore};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use gpui_kit::TestAppContext;
use support::*;

const CHILD_DIR: &str = "APINATA_APPLOG_CHILD_DIR";

// Runs `test` alone in a child of this binary over `dir`, and returns its stderr.
fn run_child(test: &str, dir: &Path) -> String {
    run_child_with(test, dir, &[])
}

// The same, with the harness's capture off so what the child prints with `eprintln!` comes back.
fn run_child_uncaptured(test: &str, dir: &Path) -> String {
    run_child_with(test, dir, &["--nocapture"])
}

fn run_child_with(test: &str, dir: &Path, extra: &[&str]) -> String {
    let out = Process::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--test-threads=1"])
        .args(extra)
        .env(CHILD_DIR, dir)
        .output()
        .expect("the test binary re-runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{stderr}"
    );
    stderr
}

fn read_log(dir: &Path) -> String {
    std::fs::read_to_string(Paths::in_dir(dir).logs).unwrap_or_default()
}

fn child_dir() -> Option<std::path::PathBuf> {
    std::env::var_os(CHILD_DIR).map(Into::into)
}

#[test]
fn before_install_nothing_is_written_and_status_says_so() {
    assert_eq!(applog::status(), LogStatus::NotStarted);
    applog::record(log::Level::Error, "test", "goes nowhere");
}

#[test]
fn learned_secrets_are_masked_in_later_text() {
    applog::learn_secrets(&["learned-secret-8812".to_owned(), String::new()]);
    assert_eq!(
        applog::redact_known("a learned-secret-8812 b http://u:p@h/x?q"),
        "a [redacted] b http://h/x"
    );
}

#[test]
fn only_allow_listed_targets_are_kept() {
    for kept in [
        "gpui::window",
        "gpui::text_system",
        "gpui_platform_linux::linux::wayland::client",
        "gpui_platform_macos::window",
        "gpui_platform_apple::text_system",
        "gpui_platform_windows::platform",
        "gpui_renderer_wgpu::wgpu_renderer",
        "gpui_renderer_wgpu::cosmic_text_system",
        "gpui_renderer_d3d11::directx_renderer",
        "wgpu_hal::vulkan",
        "naga",
        "apinata_core::capture",
        "apinata_test",
    ] {
        assert!(applog::target_allowed(kept), "{kept}");
    }
    for dropped in [
        "hyper::proto",
        "reqwest::connect",
        "rustls::conn",
        "gpui_pre_reqwest",
        "http_client",
        "gpui_linux::wayland",
        "gpui_wgpu::wgpu_renderer",
        "zbus::conn",
        "gpuiish",
        "",
    ] {
        assert!(!applog::target_allowed(dropped), "{dropped}");
    }
}

#[test]
fn targets_that_log_painted_or_response_text_are_dropped() {
    for dropped in [
        "gpui::fast::text",
        "gpui::fast::text::inner",
        "gpui_base::text::format",
        "gpui_base::text::format::markdown",
        "gpui_base::text::format::html",
        "gpui_base::text::node",
        "gpui::asset_cache",
    ] {
        assert!(!applog::target_allowed(dropped), "{dropped}");
    }
    for kept in [
        "gpui",
        "gpui::fast",
        "gpui::fast::textual",
        "gpui_base::text",
        "gpui_base::text::formatter",
        "gpui_base::text::nodes",
        "gpui::asset_cached",
        "gpui::elements::img",
    ] {
        assert!(applog::target_allowed(kept), "{kept}");
    }
}

#[test]
fn a_crash_note_keeps_a_static_message_and_withholds_a_formatted_one() {
    let fixed: Box<dyn std::any::Any + Send> = Box::new("static note");
    assert_eq!(
        crash_text("main", Some("src/x.rs:3:9"), fixed.as_ref(), ""),
        "panic in thread 'main' at src/x.rs:3:9: static note"
    );
    let formatted: Box<dyn std::any::Any + Send> = Box::new(format!("token {}", "s-1234"));
    assert_eq!(
        crash_text("worker", None, formatted.as_ref(), "0: frame"),
        "panic in thread 'worker' at unknown location: [message withheld]\nbacktrace:\n0: frame"
    );
}

// A multi-line value, masked whole because sanitizing runs before lines are indented.
const PEM: &str =
    "-----BEGIN TEST KEY-----\nMIIBpem-line-one-4471\nline-two-xyz-9902\n-----END TEST KEY-----";
// Placed so the 8 KiB cut would fall inside it, were it not masked first.
const STRADDLE: &str = "straddle-secret-77123456";

#[test]
fn warnings_from_log_and_tracing_reach_the_file_sanitized() {
    if let Some(dir) = child_dir() {
        let path = Paths::in_dir(&dir).logs;
        assert_eq!(applog::install(&path), LogStatus::Writing(path.clone()));
        assert_eq!(applog::install(&path), LogStatus::Writing(path));
        applog::learn_secrets(&["bridge-secret-5521".to_owned(), PEM.to_owned()]);
        applog::learn_secrets(&[STRADDLE.to_owned()]);
        log::warn!(target: "apinata_test", "sent https://alice:pw@api.example.com/x?token=q1 with bridge-secret-5521");
        tracing::warn!(target: "apinata_test", "tracing saw bridge-secret-5521");
        tracing::warn!(target: "hyper::proto", "tracing network bridge-secret-5521");
        log::warn!(target: "hyper::proto", "network line bridge-secret-5521");
        log::warn!(target: "gpui::window", "surface lost for bridge-secret-5521");
        log::warn!(target: "apinata_test", "key follows:\n{PEM}\nend of key");
        let pad = "p".repeat(MAX_MESSAGE - 8);
        log::warn!(target: "apinata_test", "{pad}{STRADDLE}");
        log::info!("info stays out");
        log::error!(target: "apinata_test", "an error line");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    run_child(
        "applog_install::warnings_from_log_and_tracing_reach_the_file_sanitized",
        dir.path(),
    );
    let log = read_log(dir.path());
    assert!(
        log.contains(" WARN apinata_test: sent https://api.example.com/x with [redacted]\n"),
        "{log}"
    );
    assert!(log.contains("tracing saw [redacted]"), "{log}");
    assert!(
        log.contains(" WARN gpui::window: surface lost for [redacted]\n"),
        "{log}"
    );
    assert!(
        !log.contains("network"),
        "a hyper target reached the file: {log}"
    );
    assert!(
        log.contains("key follows:\n    [redacted]\n    end of key\n"),
        "{log}"
    );
    assert!(log.contains(" [cut]\n"), "the padded line was cut: {log}");
    assert!(
        log.contains(" ERROR apinata_test: an error line\n"),
        "{log}"
    );
    assert!(!log.contains("info stays out"), "{log}");
    for leaked in [
        "bridge-secret-5521",
        "alice",
        "token=q1",
        "MIIBpem-line-one-4471",
        "line-two-xyz-9902",
        "straddle",
    ] {
        assert!(!log.contains(leaked), "{leaked} in {log}");
    }
    for line in log.lines().filter(|l| !l.starts_with("    ")) {
        assert!(line.starts_with("20") && line.contains(" pid="), "{line}");
    }
}

#[test]
fn every_area_has_a_short_lowercase_name() {
    let areas = [
        (Area::Drafts, "drafts"),
        (Area::Cookies, "cookies"),
        (Area::Update, "update"),
        (Area::Theme, "theme"),
        (Area::Session, "session"),
        (Area::Startup, "startup"),
        (Area::Keychain, "keychain"),
        (Area::Files, "files"),
    ];
    for (area, name) in areas {
        assert_eq!(area.as_str(), name);
    }
}

#[test]
fn a_report_reaches_the_file_and_stderr_sanitized() {
    if let Some(dir) = child_dir() {
        let path = Paths::in_dir(&dir).logs;
        assert!(matches!(applog::install(&path), LogStatus::Writing(_)));
        applog::learn_secrets(&["report-secret-3317".to_owned()]);
        applog::report(
            log::Level::Error,
            Area::Cookies,
            "could not save to https://bob:pw@jar.example.com/c?sid=9#top with report-secret-3317",
        );
        applog::report(log::Level::Warn, Area::Drafts, "3 older drafts left closed");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let stderr = run_child_uncaptured(
        "applog_install::a_report_reaches_the_file_and_stderr_sanitized",
        dir.path(),
    );
    let log = read_log(dir.path());
    assert!(
        log.contains(
            " ERROR cookies: could not save to https://jar.example.com/c with [redacted]\n"
        ),
        "{log}"
    );
    assert!(
        log.contains(" WARN drafts: 3 older drafts left closed\n"),
        "{log}"
    );
    assert!(
        stderr.contains(
            "apinata: cookies: could not save to https://jar.example.com/c with [redacted]\n"
        ),
        "{stderr}"
    );
    assert!(
        stderr.contains("apinata: drafts: 3 older drafts left closed\n"),
        "{stderr}"
    );
    for leaked in ["report-secret-3317", "bob", "sid=9", "#top"] {
        assert!(!log.contains(leaked), "{leaked} in {log}");
        assert!(!stderr.contains(leaked), "{leaked} in {stderr}");
    }
}

#[test]
fn a_report_before_install_is_echoed_and_makes_no_file() {
    if child_dir().is_some() {
        applog::report(
            log::Level::Error,
            Area::Startup,
            "no home at https://carol:pw@h.example.com/x?k=1",
        );
        assert_eq!(applog::status(), LogStatus::NotStarted);
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let stderr = run_child_uncaptured(
        "applog_install::a_report_before_install_is_echoed_and_makes_no_file",
        dir.path(),
    );
    assert!(
        stderr.contains("apinata: startup: no home at https://h.example.com/x\n"),
        "{stderr}"
    );
    assert!(!stderr.contains("carol"), "{stderr}");
    assert!(!Paths::in_dir(dir.path()).logs.exists());
}

#[cfg(unix)]
#[test]
fn a_report_is_still_echoed_when_the_log_cannot_be_written() {
    use std::os::unix::fs::PermissionsExt as _;
    if let Some(dir) = child_dir() {
        let status = applog::install(&Paths::in_dir(&dir.join("locked")).logs);
        assert!(matches!(status, LogStatus::Unavailable(_)), "{status:?}");
        applog::report(log::Level::Warn, Area::Files, "could not remove a file");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let locked = dir.path().join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
    // Root ignores the mode; the case cannot be shown then.
    if std::fs::write(locked.join("probe"), "p").is_err() {
        let stderr = run_child_uncaptured(
            "applog_install::a_report_is_still_echoed_when_the_log_cannot_be_written",
            dir.path(),
        );
        assert!(
            stderr.contains("apinata: files: could not remove a file\n"),
            "{stderr}"
        );
    }
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn a_panic_leaves_a_crash_note_without_its_formatted_message() {
    if let Some(dir) = child_dir() {
        let path = Paths::in_dir(&dir).logs;
        assert!(matches!(applog::install(&path), LogStatus::Writing(_)));
        let secret = "panic-secret-9931";
        assert!(std::panic::catch_unwind(|| panic!("token {secret}")).is_err());
        assert!(std::panic::catch_unwind(|| panic!("static crash note")).is_err());
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    run_child(
        "applog_install::a_panic_leaves_a_crash_note_without_its_formatted_message",
        dir.path(),
    );
    let log = read_log(dir.path());
    assert!(log.contains("[message withheld]"), "{log}");
    assert!(log.contains("static crash note"), "{log}");
    assert!(log.contains("applog_install.rs:"), "the location: {log}");
    assert!(log.contains("panic in thread '"), "{log}");
    assert!(!log.contains("panic-secret-9931"), "{log}");
}

const DEV: &str = "name: dev\nvariables:\n  - secret: true\n    name: token\n";
const SECRET: &str = "env-token value/77";

// Every form the secret may be logged in.
fn forms() -> Vec<String> {
    vec![
        SECRET.to_owned(),
        SECRET.to_uppercase(),
        "env-token%20value%2F77".to_owned(),
        STANDARD.encode(format!("alice:{SECRET}")),
    ]
}

#[gpui_kit::test]
fn a_collections_secret_values_never_reach_the_log(cx: &mut TestAppContext) {
    let Some(dir) = child_dir() else {
        let dir = tempfile::tempdir().unwrap();
        run_child(
            "applog_install::a_collections_secret_values_never_reach_the_log",
            dir.path(),
        );
        let log = read_log(dir.path());
        assert_eq!(log.matches(" WARN apinata_test: saw ").count(), 4, "{log}");
        for form in forms() {
            assert!(!log.contains(&form), "{form} in {log}");
        }
        return;
    };
    assert!(matches!(
        applog::install(&Paths::in_dir(&dir).logs),
        LogStatus::Writing(_)
    ));
    let tree = write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://127.0.0.1:9/{{token}}")),
        ("environments/dev.yml", DEV),
    ]);
    let store = Arc::new(MemoryStore::new());
    let c = Collection::open(tree.path()).unwrap();
    store.set(&c.secret_key("dev", "token"), SECRET).unwrap();
    let model = open_with(cx, &tree, store);
    send(cx, &model, Command::SelectEnvironment(Some("dev".into())));
    // Asking for the secret values builds the context, which teaches the log its values.
    let (reply, answer) = async_channel::bounded(1);
    send(cx, &model, Command::SecretValues { reply });
    cx.run_until_parked();
    answer
        .try_recv()
        .expect("the actor replied")
        .expect("built");
    for form in forms() {
        log::warn!(target: "apinata_test", "saw {form}");
    }
}

#[cfg(unix)]
#[test]
fn an_unwritable_folder_leaves_the_log_off_with_one_note() {
    use std::os::unix::fs::PermissionsExt as _;
    if let Some(dir) = child_dir() {
        let locked = dir.join("locked");
        let status = applog::install(&Paths::in_dir(&locked).logs);
        assert!(matches!(status, LogStatus::Unavailable(_)), "{status:?}");
        assert_eq!(applog::status(), status);
        log::warn!("goes nowhere");
        log::error!("still nowhere");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let locked = dir.path().join("locked");
    std::fs::create_dir(&locked).unwrap();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o500)).unwrap();
    // Root ignores the mode; the case cannot be shown then.
    if std::fs::write(locked.join("probe"), "p").is_err() {
        let stderr = run_child(
            "applog_install::an_unwritable_folder_leaves_the_log_off_with_one_note",
            dir.path(),
        );
        assert_eq!(
            stderr.matches("apinata: log file unavailable").count(),
            1,
            "{stderr}"
        );
    }
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn a_probe_for_a_font_that_cannot_exist_is_not_logged() {
    let probe = "failed to load font Font { family: \"gpui-kit-font-that-is-not-installed\", \
                 weight: FontWeight(400.0) }: no font found";
    assert!(applog::startup_probe("gpui::text_system", probe));
    let ours = probe.replace("gpui-kit-font", "apinata-font");
    assert!(applog::startup_probe("gpui::text_system", &ours));
    // A real missing font stays in the log, and so does the same text from elsewhere.
    let real = "failed to load font Font { family: \"Inter\" }: no font found";
    assert!(!applog::startup_probe("gpui::text_system", real));
    assert!(!applog::startup_probe("gpui::window", probe));
}

#[gpui_kit::test]
fn an_update_that_fails_after_later_leaves_a_line(cx: &mut TestAppContext) {
    use apinata_app::app::AppState;
    use apinata_app::updates::{CheckResult, Checker, Offer, Stager};
    use gpui_kit::{AppContext as _, Task};
    let Some(dir) = child_dir() else {
        let dir = tempfile::tempdir().unwrap();
        run_child(
            "applog_install::an_update_that_fails_after_later_leaves_a_line",
            dir.path(),
        );
        let log = read_log(dir.path());
        let line = " WARN update: put off, download: the download does not match its checksum\n";
        assert_eq!(log.matches(line).count(), 1, "{log}");
        return;
    };
    assert!(matches!(
        applog::install(&Paths::in_dir(&dir).logs),
        LogStatus::Writing(_)
    ));
    let col = two_requests();
    let _s = started(cx, &col);
    let checker: Checker = Arc::new(|_| {
        Task::ready(Ok(CheckResult::Available(Offer {
            version: "9.0.0".into(),
            notes: None,
            release_notes: None,
            notes_error: None,
            download_page: "https://example.com/download".into(),
        })))
    });
    let (finish, rx) = async_channel::bounded::<()>(1);
    let stager: Stager = Arc::new(move |cx, _| {
        let rx = rx.clone();
        cx.background_spawn(async move {
            let _ = rx.recv().await;
            Err("the download does not match its checksum".to_owned())
        })
    });
    let updates = cx.update(|cx| cx.global::<AppState>().updates.clone());
    updates.update(cx, |u, cx| {
        u.set_checker(Some(checker), cx);
        u.set_stager(Some(stager), cx);
        u.check_now(cx);
    });
    cx.run_until_parked();
    updates.update(cx, |u, cx| {
        u.prepare(|_, _| {}, cx);
        u.later(cx);
    });
    finish.try_send(()).unwrap();
    cx.run_until_parked();
}
