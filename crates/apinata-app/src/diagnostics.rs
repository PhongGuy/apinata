//! The plain-text facts a bug report needs: versions, platform, display and the log's place.

use std::path::PathBuf;

use crate::applog::{self, LogStatus};
use crate::{open_external, path_display, ui};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::notification::Notification;
use gpui_kit::{App, ClipboardItem, Global, Window, actions};

actions!(
    apinata,
    [
        /// Copies the diagnostic facts to the clipboard.
        CopyDiagnosticInfo,
        /// Shows the folder that holds the log file.
        OpenLogsFolder
    ]
);

/// The folder that holds the log file, set by `app::start_with_trash` from `paths.logs`' parent.
pub struct LogFolder(pub PathBuf);

impl Global for LogFolder {}

/// The gpui-kit version the app is built on; a test keeps it equal to the root pin.
pub const KIT_VERSION: &str = "0.13.0";

/// The facts shown in the diagnostics text, gathered from the running app or given by a test.
#[derive(Debug, Clone, PartialEq)]
pub struct Facts {
    /// The app version.
    pub version: String,
    /// The commit the app was built from, or "unknown".
    pub commit: String,
    /// The operating system, as Rust names it.
    pub os: String,
    /// The CPU architecture, as Rust names it.
    pub arch: String,
    /// The display server, or "native" where the platform names none.
    pub display_server: String,
    /// The window's scale factor.
    pub scale: f32,
    /// The GPU and driver, when the platform reports them.
    pub renderer: Option<String>,
    /// The gpui-kit version.
    pub kit: String,
    /// Where the log file is, or why there is none.
    pub log: String,
}

/// One `Label: value` line per fact under an `Apinata <version>` heading, ending in a newline.
pub fn render(facts: &Facts) -> String {
    let renderer = facts.renderer.as_deref().unwrap_or("unknown");
    format!(
        "Apinata {}\nCommit: {}\nOS: {}\nArchitecture: {}\nDisplay server: {}\n\
         Window scale: {}\nRenderer: {}\nGPUI kit: {}\nLog: {}\n",
        facts.version,
        facts.commit,
        facts.os,
        facts.arch,
        facts.display_server,
        facts.scale,
        renderer,
        facts.kit,
        facts.log,
    )
}

/// The running app's facts: CARGO_PKG_VERSION, APINATA_COMMIT at build time or "unknown",
/// std::env::consts OS and ARCH, `cx.compositor_name()` ("" -> "native"),
/// `window.scale_factor()`, `window.gpu_specs()` as "<device> (<driver>, <driver_info>)"
/// plus ", software" when emulated, KIT_VERSION, and the log as `~`-shortened path,
/// "unavailable (<reason>)" or "not started" from `applog::status()`.
pub fn gather(window: &Window, cx: &App) -> Facts {
    let display_server = match cx.compositor_name() {
        "" => "native",
        name => name,
    };
    let renderer = window.gpu_specs().map(|gpu| {
        let software = if gpu.is_software_emulated {
            ", software"
        } else {
            ""
        };
        format!(
            "{} ({}, {}{software})",
            gpu.device_name, gpu.driver_name, gpu.driver_info
        )
    });
    // The path is shown from home as "~" so the copied text carries no user name.
    let log = match applog::status() {
        LogStatus::Writing(path) => path_display::tilde(&path, dirs::home_dir().as_deref()),
        LogStatus::Unavailable(reason) => format!("unavailable ({reason})"),
        LogStatus::NotStarted => "not started".to_owned(),
    };
    Facts {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        commit: option_env!("APINATA_COMMIT")
            .unwrap_or("unknown")
            .to_owned(),
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        display_server: display_server.to_owned(),
        scale: window.scale_factor(),
        renderer,
        kit: KIT_VERSION.to_owned(),
        log,
    }
}

/// Writes `render(&gather(window, cx))` to the clipboard and shows the "Copied diagnostic info" toast.
pub fn copy(window: &mut Window, cx: &mut App) {
    let text = render(&gather(window, cx));
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    window.push_notification(ui::info_toast("Copied diagnostic info"), cx);
}

/// Creates the folder (0700 on Unix) when missing and hands it to `open_external::show_in_file_manager`;
/// with no `LogFolder` set, an error toast "No log folder".
pub fn open_logs_folder(window: &mut Window, cx: &mut App) {
    let Some(dir) = cx.try_global::<LogFolder>().map(|f| f.0.clone()) else {
        window.push_notification(Notification::error("No log folder"), cx);
        return;
    };
    // The log may not have been written yet, and a file manager cannot show a missing folder.
    if let Err(err) = applog::create_private_dir(&dir) {
        let note = Notification::error(format!("Could not create the log folder: {err}"));
        window.push_notification(note, cx);
        return;
    }
    open_external::show_in_file_manager(&dir, window, cx);
}
