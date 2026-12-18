//! The window stays left to right whatever language the system prefers: the app's text is
//! English and its own layout does not mirror.

use gpui_kit::TestAppContext;
use gpui_kit::base::LayoutDirection;

#[gpui_kit::test]
fn init_lays_the_app_out_left_to_right_over_an_earlier_direction(cx: &mut TestAppContext) {
    cx.update(|cx| {
        LayoutDirection::Rtl.set_global(cx);
        apinata_app::app::init_kit(cx);
        assert_eq!(LayoutDirection::global(cx), LayoutDirection::Ltr);
    });
}

// The binary and the pilot host are not linked here, so their sources are read instead: a
// bare kit init in either would follow the system language again.
#[test]
fn every_launch_path_initializes_the_kit_through_the_app() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    for rel in ["src/main.rs", "../../tools/apinata-pilot/src/lib.rs"] {
        let src = std::fs::read_to_string(root.join(rel)).unwrap();
        assert!(src.contains("apinata_app::app::init_kit(cx)"), "{rel}");
        assert!(!src.contains("_kit::init("), "{rel}");
    }
}

#[cfg(target_os = "linux")]
mod system_language {
    use gpui_kit::base::LayoutDirection;
    use std::process::Command;
    use std::time::Duration;

    const CHILD: &str = "APINATA_LAYOUT_DIRECTION_CHILD";
    const THIS_TEST: &str =
        "layout_direction::system_language::an_arabic_system_language_leaves_the_app_left_to_right";

    // Only a real application reads the system language (the test scheduler never does), so
    // the child runs a headless one. LANGUAGE is process-wide, hence the child.
    #[test]
    fn an_arabic_system_language_leaves_the_app_left_to_right() {
        if std::env::var_os(CHILD).is_some() {
            assert_eq!(LayoutDirection::system(), LayoutDirection::Rtl);
            // A quit only lands once the event loop runs, so it is spawned; the watchdog
            // ends a child whose loop never stops.
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_secs(60));
                std::process::exit(1);
            });
            gpui_kit::platform::headless().run(|cx| {
                apinata_app::app::init_kit(cx);
                assert_eq!(LayoutDirection::global(cx), LayoutDirection::Ltr);
                cx.spawn(async |cx| cx.update(|cx| cx.quit())).detach();
            });
            return;
        }
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", THIS_TEST, "--test-threads=1"])
            .env(CHILD, "1")
            .env("LANGUAGE", "ar")
            .output()
            .expect("the test binary re-runs");
        let out = String::from_utf8_lossy(&child.stdout);
        assert!(child.status.success() && out.contains("1 passed"), "{out}");
    }
}
