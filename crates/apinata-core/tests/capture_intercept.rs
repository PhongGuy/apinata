//! HTTPS interception: CONNECT tunnels to listed hosts, decrypted with the per-capture CA.
use crate::capture_support::run;
use apinata_core::capture::{self, CaptureError, CaptureOptions};
use base64::Engine as _;

#[tokio::test]
async fn bad_intercept_lists_are_refused_before_binding() {
    // Holding the port proves the refusal comes first: a bind would fail with `Bind`.
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = held.local_addr().unwrap().port();
    for bad in [
        "",
        "127.0.0.1",
        "[::1]",
        "::1",
        "*.a.test",
        "a.test:443",
        "https://a.test",
        "a.test/x",
        "unix:/tmp/s",
        "a..test",
    ] {
        let options = CaptureOptions::new().port(port).intercept(vec![bad.into()]);
        match capture::start(options, |_| {}).await {
            Err(CaptureError::Intercept(why)) => assert!(why.contains(bad), "{bad:?}: {why}"),
            Err(other) => panic!("{bad:?}: {other:?}"),
            Ok(_) => panic!("{bad:?} accepted"),
        }
    }
    let options = CaptureOptions::new()
        .port(port)
        .upstream("http://127.0.0.1:1")
        .intercept(vec!["a.test".into()]);
    match capture::start(options, |_| {}).await {
        Err(CaptureError::Intercept(why)) => assert!(why.contains("upstream"), "{why}"),
        Err(other) => panic!("{other:?}"),
        Ok(_) => panic!("accepted with an upstream"),
    }
}

#[tokio::test]
async fn the_ca_is_offered_only_while_intercepting() {
    let plain = run(CaptureOptions::new()).await;
    assert!(plain.handle.ca_pem().is_none() && plain.handle.spki_pin().is_none());
    let r = run(CaptureOptions::new().intercept(vec!["localhost".into()])).await;
    let pem = r.handle.ca_pem().expect("a CA while intercepting");
    assert!(pem.starts_with("-----BEGIN CERTIFICATE-----"), "{pem}");
    assert!(!pem.contains("PRIVATE"), "no key in the PEM");
    let pin = r.handle.spki_pin().expect("a pin while intercepting");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(&pin)
            .unwrap()
            .len(),
        32
    );
    let other = run(CaptureOptions::new().intercept(vec!["localhost".into()])).await;
    assert_ne!(
        other.handle.ca_pem(),
        Some(pem),
        "each capture has its own CA"
    );
}
