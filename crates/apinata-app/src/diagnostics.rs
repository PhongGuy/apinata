//! The plain-text facts a bug report needs: versions, platform, display and the log's place.

use crate::applog::{self, LogStatus};
use crate::path_display;
use gpui_kit::{App, Window};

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
