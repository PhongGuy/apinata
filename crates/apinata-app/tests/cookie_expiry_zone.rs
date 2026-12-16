//! A typed local cookie expiry resolves against the zone's daylight saving changes.
//! The test re-runs itself in a child process with TZ set, so the shared test process keeps
//! its own zone.

use apinata_app::cookie_jar::parse_expires;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TZ_CHILD: &str = "APINATA_COOKIE_EXPIRY_TZ_CHILD";
const THIS_TEST: &str =
    "cookie_expiry_zone::a_typed_expiry_takes_the_earlier_repeated_hour_and_refuses_a_skipped_one";

fn at_secs(secs: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(secs)
}

fn in_copenhagen() {
    let now = at_secs(1_800_000_000);
    // 02:30 on 27 October 2030 happens twice; the first, at +02:00, is 00:30 UTC.
    assert_eq!(
        parse_expires("2030-10-27 02:30", now),
        Ok(Some(at_secs(1_919_291_400)))
    );
    // 02:30 on 31 March 2030 never happens, so it is refused.
    assert!(parse_expires("2030-03-31 02:30", now).is_err());
    assert_eq!(
        parse_expires("2030-06-15 12:00", now),
        Ok(Some(at_secs(1_907_748_000)))
    );
}

#[test]
fn a_typed_expiry_takes_the_earlier_repeated_hour_and_refuses_a_skipped_one() {
    if std::env::var_os(TZ_CHILD).is_some() {
        in_copenhagen();
        return;
    }
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", THIS_TEST, "--test-threads=1"])
        .env(TZ_CHILD, "1")
        .env("TZ", "Europe/Copenhagen")
        .output()
        .expect("the test binary re-runs");
    let out = String::from_utf8_lossy(&child.stdout);
    assert!(child.status.success() && out.contains("1 passed"), "{out}");
}
