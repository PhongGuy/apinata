//! The diagnostics text: its exact shape over injected facts, the facts the running app
//! gathers, and the kit version kept in step with the workspace pin.

use crate::support;

use apinata_app::diagnostics::{Facts, KIT_VERSION, gather, render};
use gpui_kit::{AppContext as _, TestAppContext};
use support::*;

fn facts() -> Facts {
    Facts {
        version: "0.4.0".into(),
        commit: "abc1234".into(),
        os: "linux".into(),
        arch: "x86_64".into(),
        display_server: "Wayland".into(),
        scale: 1.5,
        renderer: Some("AMD Radeon (radv, Mesa 25.1)".into()),
        kit: "0.13.0".into(),
        log: "~/.local/share/apinata/logs/apinata.log".into(),
    }
}

#[test]
fn the_text_lists_each_fact_on_its_own_line() {
    insta::assert_snapshot!(render(&facts()), @r"
    Apinata 0.4.0
    Commit: abc1234
    OS: linux
    Architecture: x86_64
    Display server: Wayland
    Window scale: 1.5
    Renderer: AMD Radeon (radv, Mesa 25.1)
    GPUI kit: 0.13.0
    Log: ~/.local/share/apinata/logs/apinata.log
    ");
}

#[test]
fn an_unknown_renderer_says_so() {
    let text = render(&Facts {
        renderer: None,
        scale: 2.0,
        ..facts()
    });
    assert!(text.contains("\nRenderer: unknown\n"), "{text}");
    assert!(text.contains("\nWindow scale: 2\n"), "{text}");
    assert!(text.ends_with('\n'), "{text}");
}

#[gpui_kit::test]
fn the_running_app_reports_its_own_facts_and_no_other_paths(cx: &mut TestAppContext) {
    let col = two_requests();
    let s = started(cx, &col);
    let facts = cx.update_window(s.win, |_, w, cx| gather(w, cx)).unwrap();
    assert_eq!(facts.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(facts.os, std::env::consts::OS);
    assert_eq!(facts.arch, std::env::consts::ARCH);
    assert_eq!(facts.kit, KIT_VERSION);
    assert_eq!(facts.log, "not started");
    assert!(facts.scale > 0.0, "{}", facts.scale);
    let text = render(&facts);
    for private in [
        s.root.display().to_string(),
        s.files.path().display().to_string(),
    ] {
        assert!(!text.contains(&private), "{private} in {text}");
    }
}

#[test]
fn the_kit_version_matches_the_workspace_pin() {
    let manifest = include_str!("../../../Cargo.toml");
    let pin = format!("gpui-kit = {{ version = \"={KIT_VERSION}\"");
    assert!(
        manifest.contains(&pin),
        "root Cargo.toml no longer pins {pin}"
    );
}
