//! Host normalisation, loopback detection and the per-user trust file.

use apinata_core::{
    TrustError, TrustStore, bare_host_refusal, is_loopback, normalize_bare_host, normalize_host,
    typed_host,
};
use std::fs;
use std::net::IpAddr;
use std::path::Path;
use tempfile::TempDir;

#[test]
fn loopback_is_127_slash_8_ipv6_one_and_mapped_127() {
    for ip in [
        "127.0.0.1",
        "127.255.0.9",
        "::1",
        "::ffff:127.0.0.1",
        "::ffff:127.1.2.3",
    ] {
        assert!(is_loopback(ip.parse::<IpAddr>().unwrap()), "{ip}");
    }
    for ip in [
        "10.0.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "0.0.0.0",
        "::",
        "::ffff:10.0.0.1",
        "fe80::1",
        "192.0.2.1",
    ] {
        assert!(!is_loopback(ip.parse::<IpAddr>().unwrap()), "{ip}");
    }
}

#[test]
fn hosts_normalise_as_the_url_parser_reads_them() {
    let cases = [
        ("Example.COM", "example.com"),
        ("example.com.", "example.com"),
        ("https://API.example.com:8443/v1?x=1", "api.example.com"),
        ("user:pw@api.example.com", "api.example.com"),
        ("BÜCHER.example", "xn--bcher-kva.example"),
        ("ab%43d.example", "abcd.example"),
        ("0x7f.1", "127.0.0.1"),
        ("2130706433", "127.0.0.1"),
        ("127.0.0.1.", "127.0.0.1"),
        ("::1", "[::1]"),
        ("[::1]:8080", "[::1]"),
        ("[::FFFF:127.0.0.1]", "[::ffff:7f00:1]"),
    ];
    for (input, expected) in cases {
        assert_eq!(normalize_host(input).as_deref(), Some(expected), "{input}");
    }
    for bad in ["", "   ", "http://", "exa mple.com", "[::1"] {
        assert_eq!(normalize_host(bad), None, "{bad:?}");
    }
}

#[test]
fn a_missing_file_is_an_empty_store_and_save_round_trips_normalised_entries() {
    let dir = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let path = dir.path().join("nested/trusted-hosts.json");
    let mut store = TrustStore::load(&path).expect("missing file loads empty");
    assert!(store.trusted(coll.path()).is_empty());

    store.trust(coll.path(), "API.Example.com.").unwrap();
    store
        .trust(coll.path(), "https://api.example.com:443/")
        .unwrap();
    store.deny(coll.path(), "Evil.Example").unwrap();
    store.save().expect("saves, creating the directory");

    let loaded = TrustStore::load(&path).unwrap();
    assert_eq!(loaded.trusted(coll.path()), ["api.example.com"]);
    assert_eq!(loaded.denied(coll.path()), ["evil.example"]);
    assert!(loaded.is_trusted(coll.path(), "API.EXAMPLE.COM"));
    assert!(loaded.is_trusted(coll.path(), "api.example.com."));
    assert!(
        !loaded.is_trusted(coll.path(), "sub.api.example.com"),
        "no wildcards"
    );
    assert!(!loaded.is_trusted(coll.path(), "evil.example"));
    assert!(loaded.is_denied(coll.path(), "EVIL.example."));

    let other = TempDir::new().unwrap();
    assert!(
        !loaded.is_trusted(other.path(), "api.example.com"),
        "per collection"
    );

    // The file holds the documented shape under the canonical root, and no temporary is left.
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let root = fs::canonicalize(coll.path()).unwrap();
    let key = root.to_string_lossy();
    assert_eq!(json["version"], 1);
    assert_eq!(
        json["collections"][key.as_ref()]["trusted"][0],
        "api.example.com"
    );
    assert_eq!(
        json["collections"][key.as_ref()]["denied"][0],
        "evil.example"
    );
    let names: Vec<_> = fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, ["trusted-hosts.json"]);
}

#[test]
fn trust_and_deny_move_a_host_between_lists_and_remove_clears_it() {
    let dir = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let mut store = TrustStore::empty(dir.path().join("t.json"));
    store.deny(coll.path(), "api.example.com").unwrap();
    store.trust(coll.path(), "api.example.com").unwrap();
    assert!(store.is_trusted(coll.path(), "api.example.com"));
    assert!(!store.is_denied(coll.path(), "api.example.com"));
    store.deny(coll.path(), "API.example.com").unwrap();
    assert!(!store.is_trusted(coll.path(), "api.example.com"));
    assert!(store.is_denied(coll.path(), "api.example.com"));
    assert!(store.remove(coll.path(), "api.example.com."));
    assert!(!store.remove(coll.path(), "api.example.com"));
    assert!(!store.is_denied(coll.path(), "api.example.com"));
    assert_eq!(
        store.trust(coll.path(), "exa mple"),
        Err(TrustError::InvalidHost {
            host: "exa mple".into()
        })
    );
}

#[test]
fn collection_keys_are_canonical_roots() {
    let dir = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    fs::create_dir(coll.path().join("sub")).unwrap();
    let spelled = coll.path().join("sub/..");
    let mut store = TrustStore::empty(dir.path().join("t.json"));
    store.trust(&spelled, "api.example.com").unwrap();
    assert!(store.is_trusted(coll.path(), "api.example.com"));
}

#[test]
fn hand_written_entries_are_normalised_and_bad_files_are_errors() {
    let dir = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let root = fs::canonicalize(coll.path()).unwrap();
    let path = dir.path().join("t.json");
    let file = serde_json::json!({
        "version": 1,
        "collections": { root.to_string_lossy(): { "trusted": ["API.Example.COM.", "not a host"] } }
    });
    fs::write(&path, file.to_string()).unwrap();
    let store = TrustStore::load(&path).unwrap();
    assert_eq!(store.trusted(coll.path()), ["api.example.com"]);
    assert!(store.denied(coll.path()).is_empty());

    fs::write(&path, "{ not json").unwrap();
    assert!(matches!(
        TrustStore::load(&path),
        Err(TrustError::Malformed { .. })
    ));
    fs::write(&path, r#"{"version": 2, "collections": {}}"#).unwrap();
    assert!(matches!(
        TrustStore::load(&path),
        Err(TrustError::Malformed { .. })
    ));
}

#[test]
fn the_default_path_is_under_the_config_dir() {
    let expected = dirs::config_dir().map(|d| d.join("apinata/trusted-hosts.json"));
    assert_eq!(TrustStore::default_path(), expected);
}

#[test]
fn a_bare_host_is_normalised_and_anything_else_is_refused() {
    for (input, expected) in [
        ("api.example.com", "api.example.com"),
        ("API.Example.com.", "api.example.com"),
        ("[::1]", "[::1]"),
        ("10.0.0.1", "10.0.0.1"),
    ] {
        assert_eq!(
            normalize_bare_host(input).as_deref(),
            Some(expected),
            "{input}"
        );
    }
    for bad in [
        "http://good.example",
        "good.example@evil.example",
        "evil.example#.good.example",
        "evil.example/.good",
        "good.example:8080",
        "ex\tample.com",
        "exa mple",
        "",
    ] {
        assert_eq!(normalize_bare_host(bad), None, "{bad:?}");
    }
}

#[test]
fn concurrent_saves_never_collide_on_a_temporary_file() {
    // Several processes (the app, the CLI) may save at once; each save must succeed and the
    // file must always read as a whole document.
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("trusted-hosts.json");
    let writers: Vec<_> = (0..8)
        .map(|n| {
            let path = path.clone();
            std::thread::spawn(move || {
                for i in 0..50 {
                    let mut store = TrustStore::empty(&path);
                    store
                        .trust(Path::new("/c"), &format!("h{n}-{i}.example"))
                        .unwrap();
                    store.save().unwrap();
                    TrustStore::load(&path).unwrap();
                }
            })
        })
        .collect();
    for writer in writers {
        writer.join().expect("a save or load failed");
    }
    let leftovers: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|n| n != "trusted-hosts.json")
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[cfg(unix)]
#[test]
fn saving_through_a_symlink_writes_its_target_and_keeps_the_link() {
    let dir = tempfile::TempDir::new().unwrap();
    let dotfiles = dir.path().join("dotfiles");
    std::fs::create_dir(&dotfiles).unwrap();
    let real = dotfiles.join("trusted-hosts.json");
    let link = dir.path().join("trusted-hosts.json");
    std::os::unix::fs::symlink("dotfiles/trusted-hosts.json", &link).unwrap();
    let mut store = TrustStore::empty(&link);
    store.trust(Path::new("/c"), "a.example").unwrap();
    store.save().unwrap();
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        TrustStore::load(&real)
            .unwrap()
            .is_trusted(Path::new("/c"), "a.example")
    );
}

#[test]
fn wildcards_and_empty_labels_are_refused_with_a_reason() {
    for (bad, reason) in [
        ("*.example.com", "wildcard"),
        ("api.*.example", "wildcard"),
        ("example.com..", "empty label"),
        (".example.com", "empty label"),
        ("api..example.com", "empty label"),
    ] {
        assert_eq!(normalize_bare_host(bad), None, "{bad:?}");
        let message = bare_host_refusal(bad);
        assert!(message.contains(reason), "{bad:?}: {message}");
    }
}

#[test]
fn a_user_at_host_refusal_never_names_the_host_after_the_at() {
    let message = bare_host_refusal("good.example@evil.example");
    assert!(!message.contains("evil.example"), "{message}");
    assert!(message.contains("bare host name"), "{message}");
}

#[test]
fn display_host_shows_an_ipv4_mapped_address_dotted_and_leaves_the_rest() {
    use apinata_core::{display_host, normalize_host};
    let mapped = normalize_host("[::ffff:10.0.0.1]").unwrap();
    assert_eq!(display_host(&mapped), "[::ffff:10.0.0.1]");
    for same in ["api.example.com", "10.0.0.1", "[::1]", "[2001:db8::1]"] {
        assert_eq!(display_host(same), same);
    }
}

#[test]
fn display_host_handles_case_brackets_and_mapped_forms() {
    use apinata_core::display_host;
    // Hex digits in any case parse; the dotted form is lower case digits anyway.
    assert_eq!(display_host("[::FFFF:A00:1]"), "[::ffff:10.0.0.1]");
    assert_eq!(display_host("[::ffff:a00:1]"), "[::ffff:10.0.0.1]");
    // The dotted input form is shown as itself.
    assert_eq!(display_host("[::ffff:127.0.0.1]"), "[::ffff:127.0.0.1]");
    assert_eq!(display_host("[::FFFF:127.0.0.1]"), "[::ffff:127.0.0.1]");
    // Without brackets it is not an IPv6 host form, so it is left alone.
    assert_eq!(display_host("::ffff:127.0.0.1"), "::ffff:127.0.0.1");
    assert_eq!(display_host("[::ffff:7f00:1"), "[::ffff:7f00:1");
    // Names keep their case: display never rewrites a name.
    assert_eq!(display_host("API.Example.COM"), "API.Example.COM");
    // An IPv6 address that is not IPv4-mapped is unchanged, as is junk in brackets.
    assert_eq!(display_host("[2001:DB8::1]"), "[2001:DB8::1]");
    assert_eq!(display_host("[not-an-ip]"), "[not-an-ip]");
}

#[test]
fn a_pasted_url_becomes_its_host_and_a_bare_host_stays_as_typed() {
    for (input, expected) in [
        ("api.example.com", "api.example.com"),
        ("https://API.Example.com", "api.example.com"),
        ("http://api.example.com:8443", "api.example.com"),
        (
            "https://api.example.com/v1/users?page=2#top",
            "api.example.com",
        ),
        ("  http://[::1]:9000/x ", "[::1]"),
    ] {
        assert_eq!(typed_host(input).as_deref(), Ok(expected), "{input:?}");
    }
}

#[test]
fn a_url_with_a_user_name_or_another_scheme_is_still_refused() {
    for bad in [
        "http://good.example@evil.example",
        "https://user:pw@evil.example/",
        "ftp://files.example",
        "good.example@evil.example",
        "evil.example#.good.example",
        "good.example:8080",
        "http://",
    ] {
        assert!(typed_host(bad).is_err(), "{bad:?}");
    }
    let message = typed_host("http://good.example@evil.example").unwrap_err();
    assert!(!message.contains("evil.example"), "{message}");
}

#[test]
fn refusals_start_with_a_capital() {
    for bad in ["exa mple", "good.example:8080", "*.example", "a@b.example"] {
        let message = bare_host_refusal(bad);
        assert!(
            message.starts_with(char::is_uppercase),
            "{bad:?}: {message}"
        );
    }
}

/// A trust file written by hand for one collection, beside a second collection that trusts
/// `api.example.com`.
struct ByHand {
    dir: TempDir,
    coll: TempDir,
    other: TempDir,
}

impl ByHand {
    fn new(trusted: &[&str], denied: &[&str]) -> ByHand {
        let hand = ByHand {
            dir: TempDir::new().unwrap(),
            coll: TempDir::new().unwrap(),
            other: TempDir::new().unwrap(),
        };
        let key = |dir: &TempDir| {
            let root = fs::canonicalize(dir.path()).unwrap();
            root.to_string_lossy().into_owned()
        };
        let mut file = serde_json::json!({"version": 1, "collections": {}});
        file["collections"][key(&hand.coll).as_str()] =
            serde_json::json!({"trusted": trusted, "denied": denied});
        file["collections"][key(&hand.other).as_str()] =
            serde_json::json!({"trusted": ["api.example.com"], "denied": []});
        fs::write(hand.path(), file.to_string()).unwrap();
        hand
    }

    fn path(&self) -> std::path::PathBuf {
        self.dir.path().join("t.json")
    }

    fn load(&self) -> TrustStore {
        TrustStore::load(self.path()).unwrap()
    }

    fn trusts(&self, host: &str) -> bool {
        self.load().is_trusted(self.coll.path(), host)
    }

    fn on_disk(&self) -> serde_json::Value {
        let root = fs::canonicalize(self.coll.path()).unwrap();
        let file: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(self.path()).unwrap()).unwrap();
        file["collections"][root.to_string_lossy().as_ref()].clone()
    }
}

#[test]
fn a_host_on_both_lists_is_denied_in_any_spelling() {
    for (trusted, denied, host) in [
        ("api.example.com", "api.example.com", "api.example.com"),
        ("api.example.com", "API.Example.com.", "api.example.com"),
        (
            "API.example.com",
            "https://api.example.com:8443/v1",
            "api.example.com",
        ),
        (
            "https://api.example.com/",
            "api.example.com:443",
            "api.example.com",
        ),
        (
            "xn--bcher-kva.example",
            "bücher.example",
            "xn--bcher-kva.example",
        ),
        ("10.0.0.1", "0xa.1", "10.0.0.1"),
        ("[2001:db8::1]", "2001:DB8::1", "[2001:db8::1]"),
        ("api.example.com..", "api.example.com", "api.example.com"),
        ("unix:/run/a.sock", " unix:/run/a.sock ", "unix:/run/a.sock"),
    ] {
        let hand = ByHand::new(&[trusted, "kept.example"], &[denied]);
        for _ in 0..3 {
            let store = hand.load();
            assert!(!store.is_trusted(hand.coll.path(), host), "{denied:?}");
            assert!(store.is_denied(hand.coll.path(), host), "{denied:?}");
            assert!(
                store.is_trusted(hand.coll.path(), "kept.example"),
                "{denied:?}"
            );
            assert!(
                store.unreadable_denied(hand.coll.path()).is_empty(),
                "{denied:?}"
            );
            store.save().unwrap();
        }
    }
}

#[test]
fn a_denied_entry_that_names_no_host_pauses_its_collection_only() {
    for raw in [
        "*.example.com",
        "a..b",
        "",
        "a.example,b.example",
        "\"api.example.com\"",
        "good.example@evil.example",
        "https:/api.example.com/v1",
        "wss:/api.example.com",
        "Unix:/run/a.sock",
    ] {
        let hand = ByHand::new(&["api.example.com", "b.example"], &["evil.example", raw]);
        let store = hand.load();
        assert!(
            !store.is_trusted(hand.coll.path(), "api.example.com"),
            "{raw:?}"
        );
        assert!(!store.is_trusted(hand.coll.path(), "b.example"), "{raw:?}");
        assert!(store.is_denied(hand.coll.path(), "evil.example"), "{raw:?}");
        assert_eq!(
            store.trusted(hand.coll.path()),
            ["api.example.com", "b.example"]
        );
        assert_eq!(store.denied(hand.coll.path()), ["evil.example"]);
        assert_eq!(store.unreadable_denied(hand.coll.path()), [raw]);
        assert!(
            store.is_trusted(hand.other.path(), "api.example.com"),
            "{raw:?}"
        );
        assert!(store.unreadable_denied(hand.other.path()).is_empty());
    }
}

#[test]
fn an_unrelated_save_keeps_a_paused_list_and_removing_the_entry_restores_it() {
    let hand = ByHand::new(
        &["api.example.com"],
        &["*.example.com", "evil.example", "*.example.com"],
    );
    let mut store = hand.load();
    store.trust(hand.other.path(), "new.example").unwrap();
    store.save().unwrap();
    assert_eq!(
        hand.on_disk(),
        serde_json::json!({
            "trusted": ["api.example.com"],
            "denied": ["evil.example", "*.example.com", "*.example.com"]
        })
    );
    assert!(!hand.trusts("api.example.com"));
    let mut store = hand.load();
    assert!(store.remove(hand.coll.path(), "*.example.com"));
    assert!(store.is_trusted(hand.coll.path(), "api.example.com"));
    store.save().unwrap();
    assert!(hand.trusts("api.example.com"));
    assert_eq!(hand.load().denied(hand.coll.path()), ["evil.example"]);
    assert!(hand.load().unreadable_denied(hand.coll.path()).is_empty());
}

#[test]
fn a_collection_with_only_an_unreadable_entry_survives_a_save() {
    let hand = ByHand::new(&[], &["*.example.com"]);
    hand.load().save().unwrap();
    assert_eq!(
        hand.load().unreadable_denied(hand.coll.path()),
        ["*.example.com"]
    );
}

#[test]
fn removing_an_unreadable_entry_lifts_no_other_refusal() {
    let raw = "good.example@evil.example";
    let hand = ByHand::new(&["api.example.com"], &[raw, "evil.example"]);
    let mut store = hand.load();
    assert!(store.remove(hand.coll.path(), raw));
    assert!(store.is_denied(hand.coll.path(), "evil.example"));
    // The same text on both lists is one entry to the person removing it.
    let hand = ByHand::new(&["*.example.com", "api.example.com"], &["*.example.com"]);
    let mut store = hand.load();
    assert!(store.remove(hand.coll.path(), "*.example.com"));
    assert_eq!(store.trusted(hand.coll.path()), ["api.example.com"]);
}

#[test]
fn trusting_while_paused_names_the_entry_to_remove() {
    let hand = ByHand::new(&["api.example.com"], &["*.example.com"]);
    let mut store = hand.load();
    let before = store.clone();
    let Err(TrustError::Malformed { path, message }) = store.trust(hand.coll.path(), "b.example")
    else {
        panic!("trusting while paused must fail");
    };
    assert_eq!(path, hand.path());
    assert_eq!(
        message,
        "remove the denied entry \"*.example.com\" first: it names no host, so trusted hosts \
         are paused"
    );
    assert_eq!(store, before);
    // Refusing still works, and other collections are not held up.
    store.deny(hand.coll.path(), "api.example.com").unwrap();
    assert!(store.is_denied(hand.coll.path(), "api.example.com"));
    store.trust(hand.other.path(), "b.example").unwrap();
}

#[test]
fn a_name_that_could_not_be_read_back_is_never_denied() {
    let dir = TempDir::new().unwrap();
    let coll = TempDir::new().unwrap();
    let mut store = TrustStore::empty(dir.path().join("t.json"));
    store.trust(coll.path(), "api.example.com").unwrap();
    for host in [
        "*.x",
        "https://*.x/",
        "a..b",
        "a,b",
        "me@evil.example",
        "https:/x",
    ] {
        assert_eq!(
            store.deny(coll.path(), host),
            Err(TrustError::InvalidHost { host: host.into() }),
            "{host:?}"
        );
        assert!(!store.is_trusted(coll.path(), host), "{host:?}");
    }
    store.save().unwrap();
    let back = TrustStore::load(store.path()).unwrap();
    assert!(back.is_trusted(coll.path(), "api.example.com"));
}

#[test]
fn a_denied_socket_still_works() {
    let hand = ByHand::new(&["unix:/run/b.sock"], &["unix:/run/a.sock"]);
    let mut store = hand.load();
    assert!(store.is_denied(hand.coll.path(), "unix:/run/a.sock"));
    assert!(store.is_trusted(hand.coll.path(), "unix:/run/b.sock"));
    store.deny(hand.coll.path(), "unix:/run/b.sock").unwrap();
    store.save().unwrap();
    assert!(!hand.trusts("unix:/run/b.sock"));
    assert_eq!(
        hand.load().denied(hand.coll.path()),
        ["unix:/run/a.sock", "unix:/run/b.sock"]
    );
}

#[test]
fn a_denied_socket_written_as_a_url_pauses_the_list_until_it_is_removed() {
    let socket = "unix:/run/a.sock";
    let raw = "http://unix:/run/a.sock:/v1";
    let hand = ByHand::new(&[socket], &[raw]);
    assert!(!hand.trusts(socket));
    let mut store = hand.load();
    assert!(store.remove(hand.coll.path(), raw));
    store.save().unwrap();
    assert!(hand.trusts(socket));

    // The socket's own key is a refusal that can be read, so it pauses nothing.
    let plain = ByHand::new(&[], &[socket]);
    let store = plain.load();
    assert!(store.is_denied(plain.coll.path(), socket));
    assert!(store.unreadable_denied(plain.coll.path()).is_empty());
}

#[test]
fn untrust_takes_a_host_off_the_trusted_list() {
    let hand = ByHand::new(&["a.example", "b.example"], &["evil.example"]);
    let mut store = hand.load();
    assert!(store.untrust(hand.coll.path(), "a.example"));
    assert!(!store.untrust(hand.coll.path(), "a.example"), "it is gone");
    assert_eq!(store.trusted(hand.coll.path()), ["b.example"]);
    assert_eq!(store.denied(hand.coll.path()), ["evil.example"]);
}

#[test]
fn untrust_leaves_an_unreadable_entry_of_the_same_text() {
    let raw = "*.example.com";
    let hand = ByHand::new(&[raw, "api.example.com"], &[raw]);
    let mut store = hand.load();
    assert!(store.untrust(hand.coll.path(), raw));
    assert_eq!(store.trusted(hand.coll.path()), ["api.example.com"]);
    assert_eq!(store.unreadable_denied(hand.coll.path()), [raw]);
    store.save().unwrap();
    assert!(!hand.trusts("api.example.com"), "the list is still paused");
}

#[test]
fn untrust_leaves_a_host_that_is_only_denied() {
    let hand = ByHand::new(&[], &["x.example"]);
    let mut store = hand.load();
    assert!(!store.untrust(hand.coll.path(), "x.example"));
    assert!(store.is_denied(hand.coll.path(), "x.example"));
}

#[test]
fn a_denied_address_range_pauses_the_list() {
    let hand = ByHand::new(&["192.168.1.5"], &["192.168.1.0/24"]);
    assert!(!hand.trusts("192.168.1.5"));
    assert_eq!(
        hand.load().unreadable_denied(hand.coll.path()),
        ["192.168.1.0/24"]
    );
}
