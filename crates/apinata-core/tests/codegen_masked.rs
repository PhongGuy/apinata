//! `generate_masked`: no target shows a secret in any form, whatever characters it holds.

use crate::common;

use apinata_core::{ResolvedRequest, Target, generate, generate_masked};
use common::resolved_one;

// Characters string literals escape, between distinct alphanumeric runs: no escaper changes
// letters or digits, so any escaped or unescaped form of the secret keeps a run whole.
const SECRET: &str = "Qx7Zr$Wv9Kp'Jm4Hs\"Bt2Ny\\Fd6Lc`Gu3Tk#{Ye8Pw}\nRo5Xa-\u{fc}\u{20ac}-Vi1Mq";
const RUNS: [&str; 9] = [
    "Qx7Zr", "Wv9Kp", "Jm4Hs", "Bt2Ny", "Fd6Lc", "Gu3Tk", "Ye8Pw", "Ro5Xa", "Vi1Mq",
];

/// `text` inside a double-quoted YAML scalar.
fn yaml(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

/// The secret up to its newline, for slots that cannot hold one.
fn head() -> &'static str {
    SECRET.split('\n').next().unwrap_or_default()
}

/// One request per slot a secret can sit in, with the secret value it holds there.
fn slots() -> Vec<(&'static str, ResolvedRequest, &'static str)> {
    let s = yaml(SECRET);
    let h = yaml(head());
    let url = "http://x.test/p";
    vec![
        (
            "header",
            resolved_one(
                "GET",
                url,
                &format!("  headers:\n    - name: X-K\n      value: \"k {h} k\"\n"),
                "",
            ),
            head(),
        ),
        (
            "text body",
            resolved_one(
                "POST",
                url,
                &format!("  body:\n    type: text\n    data: \"pw={s};\"\n"),
                "",
            ),
            SECRET,
        ),
        (
            "json body",
            resolved_one(
                "POST",
                url,
                &format!(
                    "  body:\n    type: json\n    data: \"{{\\\"pw\\\": {}}}\"\n",
                    yaml(&serde_json::to_string(SECRET).unwrap_or_default())
                ),
                "",
            ),
            SECRET,
        ),
        (
            "form body",
            resolved_one(
                "POST",
                url,
                &format!(
                    "  body:\n    type: form-urlencoded\n    data:\n      - name: pw\n        value: \"{s}\"\n"
                ),
                "",
            ),
            SECRET,
        ),
        (
            "multipart text",
            resolved_one(
                "POST",
                url,
                &format!(
                    "  body:\n    type: multipart-form\n    data:\n      - name: pw\n        type: text\n        value: \"{s}\"\n"
                ),
                "",
            ),
            SECRET,
        ),
        (
            "basic auth",
            resolved_one(
                "GET",
                url,
                &format!("  auth:\n    type: basic\n    username: bob\n    password: \"{h}\"\n"),
                "",
            ),
            head(),
        ),
        (
            "multipart file path",
            resolved_one(
                "POST",
                url,
                &format!(
                    "  body:\n    type: multipart-form\n    data:\n      - name: up\n        type: file\n        value: [\"/data/{h}.bin\"]\n"
                ),
                "",
            ),
            head(),
        ),
        (
            "digest auth",
            resolved_one(
                "GET",
                url,
                &format!("  auth:\n    type: digest\n    username: bob\n    password: \"{s}\"\n"),
                "",
            ),
            SECRET,
        ),
    ]
}

#[test]
fn no_target_shows_a_secret_that_it_escapes() {
    for (slot, req, secret) in slots() {
        for target in Target::ALL {
            let raw = generate(&req, *target);
            let masked = generate_masked(&req, *target, &[(secret, "{{token}}")], "[redacted]");
            let runs = RUNS.iter().filter(|run| secret.contains(*run));
            for run in runs {
                if raw.contains(run) {
                    assert!(
                        masked.contains("{{token}}") || masked.contains("[redacted]"),
                        "{} {slot}: no mask in {masked}",
                        target.id()
                    );
                }
                assert!(
                    !masked.contains(run),
                    "{} leaks {run} from the {slot}: {masked}",
                    target.id()
                );
            }
        }
    }
}

// Characters a URL keeps or percent-encodes, but no `/`, `?`, `#` or backslash, which would
// change the URL's shape.
const URL_SECRET: &str = "Qx7Zr$Wv9Kp'Jm4Hs`Bt2Ny Fd6Lc";

#[test]
fn a_secret_anywhere_in_the_url_is_masked_in_every_target() {
    let urls = [
        ("query", format!("http://x.test/p?k=1{URL_SECRET}")),
        ("path segment", format!("http://x.test/p/{URL_SECRET}/z")),
        ("userinfo", format!("http://bob:{URL_SECRET}@x.test/p")),
    ];
    for (slot, url) in urls {
        let req = resolved_one("GET", &url, "", "");
        for target in Target::ALL {
            let masked = generate_masked(&req, *target, &[(URL_SECRET, "<secret>")], "<secret>");
            for run in &RUNS[..5] {
                assert!(
                    !masked.contains(run),
                    "{} leaks {run} from the {slot}: {masked}",
                    target.id()
                );
            }
            assert!(
                masked.contains("<secret>"),
                "{} {slot}: {masked}",
                target.id()
            );
        }
    }
}

#[test]
fn a_secret_inside_another_never_splits_it() {
    let req = resolved_one(
        "POST",
        "http://x.test/p",
        "  body:\n    type: text\n    data: \"Ab$9-long-Cd'7 and Ab$9\"\n",
        "",
    );
    for target in Target::ALL {
        let masked = generate_masked(
            &req,
            *target,
            &[("Ab$9", "{{short}}"), ("Ab$9-long-Cd'7", "{{long}}")],
            "[redacted]",
        );
        assert!(masked.contains("{{long}}"), "{}: {masked}", target.id());
        assert!(masked.contains("{{short}}"), "{}: {masked}", target.id());
        assert!(!masked.contains("Cd"), "{}: {masked}", target.id());
    }
}

#[test]
fn without_a_secret_to_mask_the_snippet_is_unchanged() {
    let req = resolved_one("GET", "http://x.test/p", "", "");
    for target in Target::ALL {
        // A value under 4 characters is never masked, as every redactor leaves it.
        let masked = generate_masked(&req, *target, &[("x.t", "{{h}}")], "[redacted]");
        assert_eq!(masked, generate(&req, *target), "{}", target.id());
    }
}

#[test]
fn a_secret_the_body_writes_with_escapes_is_hidden() {
    for body in ["pw=\\\\u00733cr3t-Token;", "<pw>&#115;3cr3t-Token</pw>"] {
        let req = resolved_one(
            "POST",
            "http://x.test/p",
            &format!("  body:\n    type: text\n    data: \"{body}\"\n"),
            "",
        );
        let masked = generate_masked(
            &req,
            Target::Curl,
            &[("s3cr3t-Token", "{{token}}")],
            "[redacted]",
        );
        assert!(!masked.contains("3cr3t"), "{body}: {masked}");
    }
}
