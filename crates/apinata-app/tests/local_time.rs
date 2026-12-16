//! Local wall-clock labels follow the zone, with DST, at fixed instants.
//! The test re-runs itself in a child process with TZ set, so the shared test process keeps
//! its own zone.

use apinata_app::last_response::local_labels;
use apinata_app::log_feed::clock_label;
use apinata_app::mock_server::hit_time;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TZ_CHILD: &str = "APINATA_LOCAL_TIME_TZ_CHILD";
const THIS_TEST: &str = "local_time::labels_follow_the_zone_and_its_daylight_saving";

fn at_millis(ms: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(ms)
}

fn in_berlin() {
    let winter = at_millis(1_893_553_445_123);
    let summer = at_millis(1_909_224_000_500);
    assert_eq!(clock_label(winter), "04:04:05.123");
    assert_eq!(clock_label(summer), "14:00:00.500");
    assert_eq!(hit_time("2030-01-02T03:04:05Z"), "04:04:05");
    assert_eq!(hit_time("2030-07-02T12:00:00Z"), "14:00:00");
    assert_eq!(hit_time("soon"), "soon");
    assert_eq!(
        local_labels(winter, winter + Duration::from_secs(120)),
        (
            "2 Jan, 04:04 (2 minutes ago)".to_owned(),
            "2030-01-02 04:04:05 +01:00".to_owned()
        )
    );
    assert_eq!(
        local_labels(summer, at_millis(1_924_992_000_000)),
        (
            "2 Jul 2030, 14:00 (6 months ago)".to_owned(),
            "2030-07-02 14:00:00 +02:00".to_owned()
        )
    );
}

#[test]
fn labels_follow_the_zone_and_its_daylight_saving() {
    if std::env::var_os(TZ_CHILD).is_some() {
        in_berlin();
        return;
    }
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", THIS_TEST, "--test-threads=1"])
        .env(TZ_CHILD, "1")
        .env("TZ", "Europe/Berlin")
        .output()
        .expect("the test binary re-runs");
    let out = String::from_utf8_lossy(&child.stdout);
    assert!(child.status.success() && out.contains("1 passed"), "{out}");
}
