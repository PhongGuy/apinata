//! `capture::parse_size`: the CLI's and the app's size syntax.

use apinata_core::capture::parse_size;

#[test]
fn sizes_take_bytes_or_binary_units() {
    assert_eq!(parse_size("1000"), Ok(1000));
    assert_eq!(parse_size("0"), Ok(0));
    assert_eq!(parse_size("512KiB"), Ok(512 * 1024));
    assert_eq!(parse_size("1MiB"), Ok(1024 * 1024));
    assert_eq!(parse_size("64MiB"), Ok(64 * 1024 * 1024));
    assert_eq!(parse_size("1GiB"), Ok(1024 * 1024 * 1024));
    for bad in [
        "",
        "MiB",
        "+1",
        "-1",
        "1 MiB",
        "1mib",
        "1MB",
        "1.5MiB",
        "99999999999999999999",
        "99999999999999999GiB",
    ] {
        assert!(parse_size(bad).is_err(), "{bad:?}");
    }
}
