//! The address a description fetch answer covers: scheme, host and port of a link.

use apinata_core::DescriptionOrigin;

fn origin(link: &str) -> DescriptionOrigin {
    DescriptionOrigin::of(link).unwrap_or_else(|| panic!("no origin for {link}"))
}

#[test]
fn the_path_query_and_fragment_are_dropped() {
    let a = origin("https://specs.example.com/openapi.json");
    assert_eq!(
        a,
        origin("https://specs.example.com/v2/x.yaml?ref=main#top")
    );
    assert_eq!(a.to_string(), "https://specs.example.com");
    assert_eq!(
        (a.scheme(), a.host(), a.port()),
        ("https", "specs.example.com", None)
    );
}

#[test]
fn a_default_port_is_the_same_origin_and_is_not_written() {
    let explicit = origin("https://specs.example.com:443/a");
    assert_eq!(explicit, origin("https://specs.example.com"));
    assert_eq!(explicit.to_string(), "https://specs.example.com");
    assert_eq!(
        origin("http://specs.example.com:80/a"),
        origin("http://specs.example.com/b")
    );
}

#[test]
fn another_scheme_or_port_is_another_origin() {
    assert_ne!(
        origin("http://specs.example.com"),
        origin("https://specs.example.com")
    );
    let other = origin("https://specs.example.com:8443/a");
    assert_ne!(other, origin("https://specs.example.com"));
    assert_eq!(other.to_string(), "https://specs.example.com:8443");
    assert_eq!(other.port(), Some(8443));
    // 443 is no default for http, so it is kept.
    assert_eq!(
        origin("http://specs.example.com:443").to_string(),
        "http://specs.example.com:443"
    );
}

#[test]
fn the_host_is_lower_case_punycode_without_a_trailing_dot() {
    assert_eq!(
        origin("https://SPECS.Example.COM./a"),
        origin("https://specs.example.com/b")
    );
    let idn = origin("https://bücher.example/a");
    assert_eq!(idn, origin("https://xn--bcher-kva.example"));
    assert_eq!(idn.host(), "xn--bcher-kva.example");
    assert_eq!(idn.to_string(), "https://xn--bcher-kva.example");
}

#[test]
fn an_address_is_written_one_way() {
    let v6 = origin("http://[0:0::a00:1]:8080/a");
    assert_eq!(v6, origin("http://[::a00:1]:8080"));
    assert_eq!(v6.to_string(), "http://[::a00:1]:8080");
    assert_eq!(v6.host(), "[::a00:1]");
    assert_ne!(
        origin("http://10.0.0.1:8080"),
        origin("http://10.0.0.1:8081")
    );
    // IPv4 number forms are expanded as the URL parser reads them.
    assert_eq!(
        origin("http://0x0a000001:8080/a"),
        origin("http://10.0.0.1:8080")
    );
    assert_eq!(origin("http://167772161/a").host(), "10.0.0.1");
}

#[test]
fn a_mapped_address_is_kept_as_parsed_and_shown_dotted() {
    let mapped = origin("http://[::ffff:10.0.0.1]:8080/a");
    assert_eq!(mapped.host(), "[::ffff:a00:1]");
    assert_eq!(mapped.to_string(), "http://[::ffff:a00:1]:8080");
    assert_eq!(mapped.shown(), "http://[::ffff:10.0.0.1]:8080");
    assert_eq!(
        origin("https://specs.example.com:8443/a").shown(),
        "https://specs.example.com:8443"
    );
}

#[test]
fn only_http_and_https_links_without_user_info_have_an_origin() {
    for link in [
        "ftp://specs.example.com/a",
        "file:///tmp/openapi.json",
        "ws://specs.example.com/a",
        "mailto:someone@example.com",
        "not a link",
        "openapi.json",
        "",
        "https://u:p@specs.example.com/x",
        "https://u@specs.example.com/x",
        "https://:p@specs.example.com/x",
    ] {
        assert_eq!(DescriptionOrigin::of(link), None, "{link}");
    }
}

#[test]
fn the_written_form_reads_back_as_itself() {
    for link in [
        "https://specs.example.com/a",
        "http://[::a00:1]:8080/b",
        "https://xn--bcher-kva.example:8443",
        "http://10.0.0.1",
    ] {
        let written = origin(link).to_string();
        assert_eq!(origin(&written).to_string(), written, "{link}");
    }
}
