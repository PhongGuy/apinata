//! What a result carries is enough to mask its kept copy: every secret a scan of the request
//! finds before or after its send is in `kept_secrets` with no scan of its own.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use apinata_core::{
    AwsSharedFiles, CancelHandle, Collection, ContextOptions, ExecOptions, Executor, ItemPath,
    IterationData, MemoryStore, RequestResult, RunOptions, ScriptOptions, SecretStore as _,
    VarContext, send_one,
};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

use crate::last_response::kept_secrets;
use crate::send_model::secret_values;

const ROOT: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
const DEV: &str = "name: dev\nvariables:\n  - name: vault\n    secret: true\n";
const VAULT: &str = "vault-value-01";
/// Sets `cred` from the reply, which answers a new value each time.
const CAPTURE: &str = "runtime:\n  actions:\n    - type: set-variable\n      phase: after-response\n      selector:\n        expression: res.body.cred\n        method: jsonq\n      variable:\n        name: cred\n        scope: runtime\n";
const PROFILES: &str = "[one]\naws_access_key_id = AKIAONE\naws_secret_access_key = profile-secret-one\n\n[two]\naws_access_key_id = AKIATWO\naws_secret_access_key = profile-secret-two\n";

const RSA: &str = include_str!("../../apinata-core/tests/fixtures/jwt/rsa.pem");
const OAUTH2: &str = "\n    type: oauth2\n    flow: client_credentials\n    accessTokenUrl: \"{uri}/token\"\n    credentials:\n      clientId: app\n      clientSecret: client-secret-1\n      placement: body\n    tokenConfig:\n      id: main\n      placement:\n        header: Bearer\n    settings:\n      autoFetchToken: true\n      autoRefreshToken: true\n";

/// `/r` answers a new `cred` each time, `/hop` redirects there, `/flaky` fails once, and
/// `/token` issues a numbered OAuth 2 token that is already due for a refresh.
struct Server(AtomicUsize);

impl Respond for Server {
    fn respond(&self, req: &Request) -> ResponseTemplate {
        let n = self.0.fetch_add(1, Ordering::SeqCst);
        match req.url.path() {
            "/hop" => ResponseTemplate::new(302).insert_header("location", "/r"),
            "/flaky" if n == 0 => ResponseTemplate::new(503),
            "/token" => ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": format!("access-token-{n}"),
                "refresh_token": format!("refresh-token-{n}"),
                "token_type": "Bearer",
                "expires_in": 0,
            })),
            _ => ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "cred": format!("captured-{n}"),
                "user": {"id": format!("nested-{n}")},
                "profile": "two",
                "base": "https://127.0.0.1:9",
            })),
        }
    }
}

/// One way a request is sent; the defaults are a plain GET that gets an answer.
struct Case {
    name: &'static str,
    path: &'static str,
    /// The lines under `auth:`, or the whole one-line value.
    auth: String,
    /// Top-level YAML after the request block.
    extra: String,
    folder: &'static str,
    scripts: bool,
    graphql: bool,
    data: Option<&'static str>,
    prompt: bool,
    sends: usize,
    /// Lines under the collection file's `config:`.
    config: String,
}

fn case(name: &'static str, auth: &str) -> Case {
    Case {
        name,
        path: "/r",
        auth: auth.to_owned(),
        extra: String::new(),
        folder: "",
        scripts: false,
        graphql: false,
        data: None,
        prompt: false,
        sends: 1,
        config: String::new(),
    }
}

fn bearer(token: &str) -> String {
    format!("\n    type: bearer\n    token: \"{token}\"\n")
}

fn script(kind: &str, code: &str) -> String {
    format!("runtime:\n  scripts:\n    - type: {kind}\n      code: {code}\n")
}

fn aws(secret: &str, session: &str, profile: &str) -> String {
    format!(
        "\n    type: awsv4\n    accessKeyId: AKIALIT\n    secretAccessKey: \"{secret}\"\n    sessionToken: \"{session}\"\n    service: execute-api\n    region: eu-west-1\n    profileName: \"{profile}\"\n"
    )
}

fn apikey(placement: &str, value: &str) -> String {
    format!(
        "\n    type: apikey\n    key: X-Key\n    value: \"{value}\"\n    placement: {placement}\n"
    )
}

fn basic(password: &str) -> String {
    format!("\n    type: basic\n    username: \"us:er\"\n    password: \"{password}\"\n")
}

/// Each auth that signs or answers a challenge, with `secret` as its credential.
fn signers(secret: &str) -> [(&'static str, String); 7] {
    [
        (
            "digest",
            format!("\n    type: digest\n    username: u\n    password: \"{secret}\"\n"),
        ),
        (
            "wsse",
            format!("\n    type: wsse\n    username: u\n    password: \"{secret}\"\n"),
        ),
        (
            "ntlm",
            format!("\n    type: ntlm\n    username: u\n    password: \"{secret}\"\n"),
        ),
        (
            "oauth1",
            format!(
                "\n    type: oauth1\n    consumerKey: ck\n    consumerSecret: \"{secret}\"\n    accessToken: at\n    accessTokenSecret: \"{secret}\"\n    signatureMethod: HMAC-SHA1\n"
            ),
        ),
        (
            "hawk",
            format!(
                "\n    type: hawk\n    authId: id-1\n    authKey: \"{secret}\"\n    algorithm: sha256\n"
            ),
        ),
        (
            "edgegrid",
            format!(
                "\n    type: akamai-edgegrid\n    accessToken: at-1\n    clientToken: ct-1\n    clientSecret: \"{secret}\"\n"
            ),
        ),
        (
            "jwt",
            format!(
                "\n    type: jwt\n    algorithm: HS256\n    secret: \"{secret}\"\n    payload: '{{\"a\": 1}}'\n    placement: header\n"
            ),
        ),
    ]
}

/// The case's collection files, against the server at `uri`.
fn files(case: &Case, uri: &str) -> Vec<(&'static str, String)> {
    let base = match case.path {
        "" => "http://127.0.0.1:1",
        path if path.starts_with("{{") => "",
        _ => uri,
    };
    let port = uri.rsplit(':').next().unwrap();
    let (kind, method) = if case.graphql {
        ("graphql", "POST")
    } else {
        ("http", "GET")
    };
    let auth = case.auth.replace("{uri}", uri);
    let body = if case.graphql {
        "  body:\n    query: \"{ a }\"\n    variables: \"\"\n"
    } else {
        ""
    };
    let request = format!(
        "info:\n  name: r\n  type: {kind}\n  seq: 1\n{kind}:\n  method: {method}\n  url: \"{base}{}\"\n  auth:{auth}{body}{}",
        case.path, case.extra
    );
    vec![
        (
            "opencollection.yml",
            match case.config.as_str() {
                "" => ROOT.to_owned(),
                config => format!("{ROOT}config:\n{}", config.replace("{port}", port)),
            },
        ),
        ("environments/dev.yml", DEV.to_owned()),
        (".env", "DOT=dotenv-value-02\n".to_owned()),
        (
            "f/folder.yml",
            format!(
                "info:\n  name: f\n  type: folder\n  seq: 1\n{}",
                case.folder
            ),
        ),
        ("f/r.yml", request),
    ]
}

fn write(dir: &Path, files: &[(&str, String)]) {
    for (rel, text) in files {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

/// Sends `case` and returns its last result with the secrets a scan finds around that send.
async fn sent(case: &Case) -> (RequestResult, Vec<String>) {
    let server = MockServer::builder().start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(Server(AtomicUsize::new(0)))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), &files(case, &server.uri()));
    write(dir.path(), &[("aws/credentials", PROFILES.to_owned())]);
    let c = Collection::open(dir.path()).unwrap();
    assert!(
        c.load_errors().is_empty(),
        "{}: {:?}",
        case.name,
        c.load_errors()
    );
    let store = MemoryStore::new();
    store.set(&c.secret_key("dev", "vault"), VAULT).unwrap();
    let aws = dir.path().join("aws");
    let options = ContextOptions::new()
        .env("dev")
        .secrets(Arc::new(store))
        .aws_shared_files(AwsSharedFiles::new(
            aws.join("credentials"),
            aws.join("config"),
        ));
    let mut ctx = VarContext::new(&c, options).unwrap();
    ctx.runtime_vars().set_text("cred", "first-cred-value");
    ctx.runtime_vars().set_text("profile", "one");
    ctx.runtime_vars().set_text("base", server.uri());
    ctx.runtime_vars().mark_sensitive("sess");
    if case.prompt {
        ctx = ctx.with_prompt_values([("Token", "prompt-value-03")]);
    }
    if let Some(data) = case.data {
        let data = IterationData::from_csv(data).unwrap();
        ctx = ctx.for_iteration(Some(&data), 0, 1);
    }
    let item = ItemPath::new("f/r.yml").unwrap();
    let file = c.request(&item).unwrap();
    let exec = Arc::new(Executor::new(ExecOptions::new()).unwrap());
    let opts = RunOptions::new()
        .scripts(ScriptOptions::new().enabled(case.scripts))
        .retries(1);
    let mut last = None;
    for _ in 0..case.sends {
        let mut found = secret_values(file, &ctx);
        let cancel = CancelHandle::new();
        let result = send_one(item.clone(), file, &ctx, &exec, &opts, &cancel).await;
        // Empty means the request does not resolve, so the case would check nothing. Before the
        // first send that is expected of one still without its token.
        let after = secret_values(file, &ctx);
        assert!(!after.is_empty(), "{}: does not resolve", case.name);
        found.extend(after);
        last = Some((result, found));
    }
    last.unwrap()
}

fn cases() -> Vec<Case> {
    let mut cases = vec![
        case("basic", &basic("pass-word-1")),
        case("bearer", &bearer("literal-token")),
        case("apikey header", &apikey("header", "literal key/1")),
        case("apikey query", &apikey("query", "literal key/1")),
        case("awsv4", &aws("aws-secret-1", "aws-session-1", "")),
        case("awsv4 profile", &aws("", "", "one")),
        case("short", &bearer("abc")),
        case("secret variable", &bearer("{{vault}}")),
        case(".env variable", &bearer("{{process.env.DOT}}")),
        Case {
            folder: "request:\n  auth:\n    type: bearer\n    token: folder-token-1\n",
            ..case("inherited", " inherit\n")
        },
        Case {
            data: Some("row\nrow-token-1\n"),
            ..case("data row", &bearer("{{row}}"))
        },
        Case {
            prompt: true,
            ..case("prompt answer", &bearer("{{?Token}}"))
        },
        Case {
            graphql: true,
            ..case("graphql", &bearer("literal-token"))
        },
        Case {
            path: "/hop",
            ..case("redirected", &bearer("literal-token"))
        },
        Case {
            path: "/flaky",
            ..case("retried", &bearer("literal-token"))
        },
        Case {
            path: "",
            ..case("no answer", &bearer("literal-token"))
        },
        Case {
            scripts: true,
            extra: script(
                "before-request",
                "\"req.setHeader('Authorization', 'Bearer scripted-token');\"",
            ),
            ..case("script replaces the header", &bearer("literal-token"))
        },
        Case {
            scripts: true,
            extra: script(
                "before-request",
                "\"req.setHeader('X-Key', 'scripted-key');\"",
            ),
            ..case(
                "script replaces the api key",
                &apikey("header", "literal-key"),
            )
        },
        Case {
            scripts: true,
            extra: script(
                "before-request",
                "\"bru.setEnvVar('vault', 'scripted-vault');\"",
            ),
            ..case("script replaces a secret variable", &basic("{{vault}}"))
        },
        case("oauth2", OAUTH2),
        case(
            "asap",
            &format!(
                "\n    type: asap\n    issuer: i\n    audience: a\n    keyId: i/k\n    privateKey: \"{}\"\n",
                RSA.trim().replace('\n', "\\\\n")
            ),
        ),
    ];
    for (name, auth) in [
        ("basic captured", basic("{{cred}}")),
        ("bearer captured", bearer("{{cred}}")),
        ("apikey header captured", apikey("header", "{{cred}}")),
        ("apikey query captured", apikey("query", "{{cred}}")),
        ("awsv4 captured", aws("{{cred}}", "{{cred}}", "")),
    ] {
        cases.push(Case {
            extra: CAPTURE.to_owned(),
            ..case(name, &auth)
        });
    }
    cases.extend(
        signers("signer-secret-1")
            .iter()
            .map(|(name, auth)| case(name, auth)),
    );
    // What a send learns too late to use, or drops before it is used: a reply that replaces a
    // credential, a refreshed token, a script that sets a variable before the request resolves.
    for (name, auth) in signers("{{cred}}") {
        cases.push(Case {
            extra: CAPTURE.to_owned(),
            ..case(name, &auth)
        });
    }
    cases.push(Case {
        extra: CAPTURE.replace("cred", "profile"),
        ..case("awsv4 profile captured", &aws("", "", "{{profile}}"))
    });
    // The reply also moves the url to https, where the certificate applies.
    let base = CAPTURE
        .replace("runtime:\n  actions:\n", "")
        .replace("cred", "base");
    cases.push(Case {
        path: "{{base}}/r",
        extra: format!("{CAPTURE}{base}"),
        config: "  clientCertificates:\n    - domain: 127.0.0.1\n      type: pem\n      certificateFilePath: c.pem\n      privateKeyFilePath: c.key\n      passphrase: \"{{cred}}\"\n".to_owned(),
        ..case("certificate passphrase captured", " inherit\n")
    });
    cases.push(Case {
        extra: CAPTURE.to_owned(),
        config: "  proxy:\n    inherit: false\n    config:\n      protocol: http\n      hostname: 127.0.0.1\n      port: \"{port}\"\n      auth:\n        username: proxy-user\n        password: \"{{cred}}\"\n".to_owned(),
        ..case("proxy password captured", " inherit\n")
    });
    cases.push(Case {
        scripts: true,
        extra: script("before-request", "\"bru.setVar('cred', 'scripted-cred');\""),
        ..case("script replaces a token's variable", &bearer("{{cred}}"))
    });
    cases.push(Case {
        sends: 2,
        scripts: true,
        extra: script(
            "before-request",
            "\"bru.setVar('cred', 'scripted-' + Date.now());\"",
        ),
        ..case(
            "script replaces an oauth2 secret",
            &OAUTH2.replace("client-secret-1", "\"{{cred}}\""),
        )
    });
    // An object a person marked secret is read by path, so each part read is one.
    let whole = CAPTURE
        .replace("runtime:\n", "")
        .replace("res.body.cred", "res.body")
        .replace("name: cred", "name: sess");
    cases.push(Case {
        path: "/r?t={{sess.cred}}&u={{sess.user}}",
        scripts: true,
        extra: format!(
            "{}{whole}",
            script(
                "before-request",
                "\"bru.setVar('sess', {cred: 'scripted-part', user: {id: 'scripted-id'}});\""
            )
        ),
        ..case("marked object captured", " inherit\n")
    });
    // A plain variable that wraps a secret: the secret inside it is what a scan finds.
    cases.push(Case {
        path: "/r?q={{wrapped}}",
        extra: format!(
            "{CAPTURE}  variables:\n    - name: wrapped\n      value: \"{{{{vault}}}}-{{{{cred}}}}\"\n"
        ),
        ..case("wrapped secret captured", " inherit\n")
    });
    cases.push(Case {
        sends: 2,
        ..case("oauth2 refreshed", OAUTH2)
    });
    cases
}

#[tokio::test]
async fn a_result_carries_every_secret_a_scan_of_its_request_finds() {
    let mut wrong = Vec::new();
    for case in cases() {
        let (result, mut found) = sent(&case).await;
        assert_eq!(
            result.response.is_none(),
            case.path.is_empty(),
            "{}: {:?}",
            case.name,
            result.error
        );
        let kept = kept_secrets(&[], &result);
        // A scan signs a token of its own, dated and numbered apart from the one sent.
        found.retain(|v| !v.starts_with("eyJ"));
        let mut missing: Vec<&String> = found.iter().filter(|v| !kept.contains(v)).collect();
        missing.dedup();
        if !missing.is_empty() {
            wrong.push(format!("{}: {missing:?}", case.name));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
