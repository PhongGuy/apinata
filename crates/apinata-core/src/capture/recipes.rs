//! How to point common clients at a capture's CA, as data the shells format.

use std::net::SocketAddr;
use std::path::Path;

/// How a client is pointed at the capture's CA.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RecipeKind {
    /// An environment variable `name` set to `value`.
    EnvVar,
    /// A command-line flag `name` given `value`.
    Flag,
    /// A manual import: run the command `name` with `value` as its last argument.
    Import,
}

/// One client's way to trust a capture's CA, with the CA path or SPKI pin filled in.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct TrustRecipe {
    /// The client, for a person: "Node.js".
    pub client: String,
    /// What kind of setting `name` is.
    pub kind: RecipeKind,
    /// The variable, the flag, or the import command.
    pub name: String,
    /// The CA file's path or the SPKI pin, unquoted.
    pub value: String,
    /// One line on what it does or needs.
    pub note: String,
}

/// The recipes for trusting the CA file `ca_file`, whose shared leaf key has `spki_pin`, while
/// using the proxy at `proxy`; one per client, in a fixed order.
pub fn trust_recipes(ca_file: &Path, spki_pin: &str, proxy: SocketAddr) -> Vec<TrustRecipe> {
    // Quoting is each shell's job, so the path goes in raw.
    let path = ca_file.to_string_lossy().into_owned();
    let make = |client: &str, kind, name: &str, value: &str, note: String| TrustRecipe {
        client: client.to_owned(),
        kind,
        name: name.to_owned(),
        value: value.to_owned(),
        note,
    };
    let env = |client: &str, name: &str, note: &str| {
        make(client, RecipeKind::EnvVar, name, &path, note.to_owned())
    };
    // These variables swap out the client's whole bundle rather than adding to it.
    let replaced = "replaces the CA bundle, so HTTPS to hosts that are not intercepted fails";
    vec![
        env("OpenSSL tools", "SSL_CERT_FILE", replaced),
        env("Node.js", "NODE_EXTRA_CA_CERTS", "adds to the bundle"),
        env("Python requests", "REQUESTS_CA_BUNDLE", replaced),
        env("curl", "CURL_CA_BUNDLE", replaced),
        // The SPKI list accepts the pinned leaf for any host, so the profile must be disposable.
        make(
            "Chromium",
            RecipeKind::Flag,
            "--ignore-certificate-errors-spki-list",
            spki_pin,
            format!(
                "skips the CA's host limit, so Chromium trusts the capture for every host; start it with a new empty --user-data-dir and --proxy-server=http://{proxy} and use that profile for nothing else"
            ),
        ),
        make(
            "Firefox",
            RecipeKind::Import,
            "certutil -A -d sql:<profile dir> -n apinata-capture -t C,, -i",
            &path,
            "imports the CA into one profile; it expires within a day".to_owned(),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_recipes_name_each_client_its_setting_and_the_filled_value() {
        let pem = Path::new("/tmp/my dir/c.ca.pem");
        let proxy: SocketAddr = "127.0.0.1:8888".parse().unwrap();
        let got: Vec<(String, RecipeKind, String, String, String)> =
            trust_recipes(pem, "ab+/c=", proxy)
                .into_iter()
                .map(|r| (r.client, r.kind, r.name, r.value, r.note))
                .collect();
        // A variable that swaps out the client's whole bundle breaks HTTPS to every host the
        // capture does not intercept, so exactly those notes must say so.
        let warning = "replaces the CA bundle, so HTTPS to hosts that are not intercepted fails";
        for (_, _, name, _, note) in &got {
            let replaces = matches!(
                name.as_str(),
                "SSL_CERT_FILE" | "REQUESTS_CA_BUNDLE" | "CURL_CA_BUNDLE"
            );
            assert_eq!(
                note.contains(warning),
                replaces,
                "{name}: the note must warn exactly when the bundle is replaced: {note}"
            );
        }
        let path = "/tmp/my dir/c.ca.pem";
        let row = |client: &str, kind: RecipeKind, name: &str, value: &str, note: &str| {
            (
                client.to_owned(),
                kind,
                name.to_owned(),
                value.to_owned(),
                note.to_owned(),
            )
        };
        let want = vec![
            row(
                "OpenSSL tools",
                RecipeKind::EnvVar,
                "SSL_CERT_FILE",
                path,
                "replaces the CA bundle, so HTTPS to hosts that are not intercepted fails",
            ),
            row(
                "Node.js",
                RecipeKind::EnvVar,
                "NODE_EXTRA_CA_CERTS",
                path,
                "adds to the bundle",
            ),
            row(
                "Python requests",
                RecipeKind::EnvVar,
                "REQUESTS_CA_BUNDLE",
                path,
                "replaces the CA bundle, so HTTPS to hosts that are not intercepted fails",
            ),
            row(
                "curl",
                RecipeKind::EnvVar,
                "CURL_CA_BUNDLE",
                path,
                "replaces the CA bundle, so HTTPS to hosts that are not intercepted fails",
            ),
            row(
                "Chromium",
                RecipeKind::Flag,
                "--ignore-certificate-errors-spki-list",
                "ab+/c=",
                "skips the CA's host limit, so Chromium trusts the capture for every host; start it with a new empty --user-data-dir and --proxy-server=http://127.0.0.1:8888 and use that profile for nothing else",
            ),
            row(
                "Firefox",
                RecipeKind::Import,
                "certutil -A -d sql:<profile dir> -n apinata-capture -t C,, -i",
                path,
                "imports the CA into one profile; it expires within a day",
            ),
        ];
        assert_eq!(
            got, want,
            "the recipes' content is pinned here and nowhere else"
        );
    }
}
