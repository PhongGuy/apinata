//! The gate in front of a description link: who is asked, what is shown.

use apinata_app::contract_load::{
    FETCH_TIMEOUT, LinkGate, fetch_question, link_gate, link_host, refusal, shown_link,
};

#[test]
fn loopback_and_typed_links_are_fetched_without_asking() {
    for host in ["127.0.0.1", "localhost", "[::1]", "127.8.8.8"] {
        assert_eq!(
            link_gate(host, None, false, false),
            LinkGate::Fetch,
            "{host}"
        );
        assert_eq!(
            link_gate(host, Some(false), false, false),
            LinkGate::Fetch,
            "{host}"
        );
    }
    assert_eq!(
        link_gate("specs.example.com", None, true, false),
        LinkGate::Fetch
    );
}

#[test]
fn another_host_follows_the_kept_answer() {
    let host = "specs.example.com";
    assert_eq!(link_gate(host, None, false, false), LinkGate::Ask);
    assert_eq!(link_gate(host, Some(true), false, false), LinkGate::Fetch);
    assert_eq!(
        link_gate(host, Some(false), false, false),
        LinkGate::Refused
    );
    // "Fetch again" is the person asking, so a kept "never" is asked about again.
    assert_eq!(link_gate(host, Some(false), false, true), LinkGate::Ask);
    assert_eq!(link_gate(host, None, false, true), LinkGate::Ask);
    // An address on the local network is not loopback.
    assert_eq!(link_gate("192.168.1.10", None, false, false), LinkGate::Ask);
    assert_eq!(
        link_gate("169.254.169.254", None, false, false),
        LinkGate::Ask
    );
}

#[test]
fn the_host_is_lower_case_and_absent_for_a_bad_link() {
    assert_eq!(
        link_host("https://Specs.Example.com:8443/a.json").as_deref(),
        Some("specs.example.com")
    );
    assert_eq!(link_host("http://[::1]:9/a").as_deref(), Some("[::1]"));
    assert_eq!(link_host("not a link"), None);
}

#[test]
fn the_shown_link_has_no_query_fragment_or_user_info() {
    assert_eq!(
        shown_link("https://user:pw@specs.example.com:8443/v1/openapi.json?token=s3cr3t#top"),
        "https://specs.example.com:8443/v1/openapi.json"
    );
    assert_eq!(
        shown_link("http://specs.example.com"),
        "http://specs.example.com/"
    );
    assert_eq!(shown_link("not a link"), "the link");
}

#[test]
fn the_question_names_the_link_without_its_query_and_defaults_to_not_now() {
    let ask = fetch_question("https://specs.example.com/openapi.json?token=s3cr3t");
    assert_eq!(
        ask.title.to_string(),
        "Fetch this collection's OpenAPI description?"
    );
    let detail = ask.detail.as_ref().expect("a detail").to_string();
    assert!(
        detail.contains("\nhttps://specs.example.com/openapi.json\n"),
        "{detail}"
    );
    assert!(!detail.contains("s3cr3t"), "{detail}");
    let ids: Vec<&str> = ask.choices.iter().map(|c| c.id).collect();
    assert_eq!(
        ids,
        [
            "contract-fetch-allow",
            "contract-fetch-never",
            "contract-fetch-skip"
        ]
    );
    assert_eq!((ask.default, ask.cancel), (2, 2));
}

#[test]
fn the_link_sits_on_its_own_line_so_scheme_and_host_stay_together() {
    let ask = fetch_question("https://specs.example.com/v1/openapi.json?token=s3cr3t");
    let detail = ask.detail.as_ref().expect("a detail").to_string();
    let line = detail
        .lines()
        .find(|l| l.contains("specs.example.com"))
        .expect("a line with the host");
    assert_eq!(
        line, "https://specs.example.com/v1/openapi.json",
        "{detail}"
    );
    assert!(!line.contains(char::is_whitespace), "{line}");
}

#[test]
fn the_refusal_names_the_host_and_the_timeout_is_ten_seconds() {
    assert_eq!(
        refusal("specs.example.com"),
        "fetching the OpenAPI description from specs.example.com is not allowed"
    );
    assert_eq!(FETCH_TIMEOUT.as_secs(), 10);
}

#[test]
fn lookalike_hosts_are_asked() {
    // Each link only looks local: a loopback name as a label, a mapped public address, and
    // loopback as the user info of another host.
    for link in [
        "http://127.0.0.1.evil.example/x",
        "http://localhost.evil.example/x",
        "http://[::ffff:8.8.8.8]/x",
        "http://127.0.0.1@evil.example/x",
    ] {
        let host = link_host(link).expect("a host");
        assert_eq!(
            link_gate(&host, None, false, false),
            LinkGate::Ask,
            "{link}"
        );
    }
    assert_eq!(
        link_host("http://127.0.0.1@evil.example/").as_deref(),
        Some("evil.example")
    );
}

#[test]
fn the_question_says_fetch_allows_the_address_and_never_refuses_the_host() {
    let detail = |link: &str| {
        let ask = fetch_question(link);
        ask.detail.as_ref().expect("a detail").to_string()
    };
    let shown = detail("https://specs.example.com:8443/v1/openapi.json?token=s3cr3t");
    assert!(
        shown.ends_with(
            "\nFetch it only if you trust where this collection came from. Fetch also allows \
             other links on https://specs.example.com:8443; Never refuses every link on \
             specs.example.com."
        ),
        "{shown}"
    );
    let default_port = detail("https://specs.example.com:443/openapi.json");
    assert!(
        default_port.contains("other links on https://specs.example.com; Never"),
        "{default_port}"
    );
    assert!(!default_port.contains(":443"), "{default_port}");
    let mapped = detail("http://[::ffff:10.0.0.1]:8080/openapi.json");
    assert!(
        mapped.contains(
            "other links on http://[::ffff:10.0.0.1]:8080; Never refuses every link on [::ffff:10.0.0.1]."
        ),
        "{mapped}"
    );
    let idn = detail("https://bücher.example/openapi.json");
    assert!(
        idn.contains(
            "other links on https://xn--bcher-kva.example; Never refuses every link on xn--bcher-kva.example."
        ),
        "{idn}"
    );
}

#[test]
fn the_question_for_a_link_with_no_address_claims_no_scope_and_hides_user_info() {
    let ask = fetch_question("https://user:pw@specs.example.com/a");
    let detail = ask.detail.as_ref().expect("a detail").to_string();
    assert!(!detail.contains("Fetch also allows"), "{detail}");
    assert!(!detail.contains("user:"), "{detail}");
    assert!(!detail.contains("pw"), "{detail}");
}
