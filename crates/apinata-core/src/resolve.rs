//! Turns a request file into what would be sent, with every variable expanded.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use url::Url;
use yaml_serde::{Mapping, Value};

use crate::aws_profile::profile_keys;
use crate::collection::Collection;
use crate::context::{Defaults, VarContext};
use crate::decomment::decomment;
use crate::dynamic::{Generator, mock};
use crate::edgegrid;
use crate::edit::KeyValue;
use crate::edit::omitted_names;
use crate::edit::settings::{read_disable_cookies, read_http_version, read_verify};
use crate::edit::{
    AsapSpec, AuthSpec, EdgeGridSpec, HawkSpec, JwtAlgorithm, JwtPlacement, JwtSpec, OAuth1KeyKind,
    OAuth1Placement, OAuth1SignatureMethod, OAuth1Spec, OAuth2Spec, OAuth2Stage, TokenPlacement,
    TokenSource,
};
use crate::edit::{Param, ParamKind};
use crate::encode_url::{authority_span, encode_url};
use crate::error::ResolveError;
use crate::file_access::{FileAccess, FileReadError, FileScope};
use crate::hawk;
use crate::header_check::header_problem;
use crate::hidden_at::json_hidden_suffix;
use crate::hidden_place::{
    HiddenClass, HiddenFinding, HiddenPlace, HiddenScan, LabelMask, Shown, label_secrets,
};
use crate::interpolate::{Tracker, Vars, interpolate, interpolate_tracked};
use crate::item_path::ItemPath;
use crate::js;
use crate::jwt_auth;
use crate::multipart::{Part, PartValue};
use crate::network::{
    CertPath, CertificateFiles, CertificateKind, CollectionProxy, DomainChoice, NetworkBasis,
    PacWarning, RequestNetwork, RequestProxy, ResolvedCertificate, ResolvedProxy,
    resolve_host_overrides,
};
use crate::oauth1;
use crate::oauth2::OAuth2Error;
use crate::oauth2::config::TokenConfig;
use crate::post_response::has_other_actions;
use crate::prompt::missing_labels;
use crate::request::{RequestFile, RequestKind};
use crate::session_log::Redactor;
use crate::sigv4::{SigV4, infer_scope};
use crate::url_mask::{Parts, Sent, UrlMask, can_be_cut, url_rest};
use crate::url_params::table_escape_spots;
use crate::{HttpVersionPolicy, TlsVerify};

mod kept;

pub(crate) use kept::secrets_now;

/// A request with its variables resolved, ready to send.
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct ResolvedRequest {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    /// What stops a header from being sent, worded without its value; see `header_problem`.
    header_problem: Option<String>,
    body: Body,
    settings: Settings,
    warnings: Vec<Warning>,
    /// Non-empty values substituted from sensitive variables, deduplicated, first-substituted order.
    sensitive_values: Vec<String>,
    /// Whether a sensitive value reaches the host; see `secret_reaches_host`.
    secret_host: bool,
    /// The host as the request file templated it.
    template_host: String,
    /// The URL text as interpolated, before parsing turns a non-ASCII host into punycode.
    url_text: String,
    /// `url_text` as parsed, before auth adds to its query.
    parsed_url: Url,
    /// The sensitive values only the process environment holds, which no one marked secret and
    /// which often name a server.
    ordinary: Vec<String>,
    /// Where the secrets of `url_text` stand in it.
    url_mask: UrlMask,
    /// The files the body reads, in body order.
    files: Vec<FileRef>,
    /// The root and access every file the request names is read under.
    file_scope: FileScope,
    network: RequestNetwork,
    /// Auth the executor applies per hop; never printed by `Debug`.
    send_auth: Option<SendAuth>,
    /// The effective auth's credentials, kept out of logs; never printed by `Debug`.
    auth_secrets: Vec<String>,
    /// Values computed for this send (the OAuth2 or JWT token); never printed by `Debug`.
    derived: Vec<String>,
    /// Whether the body was built from a GraphQL body spec.
    graphql: bool,
}

/// Auth that cannot be a header at resolve: digest answers a challenge, WSSE needs a fresh nonce
/// per send, NTLM answers a challenge, and SigV4, OAuth 1.0, EdgeGrid and Hawk sign each hop.
#[derive(Clone, PartialEq)]
pub(crate) enum SendAuth {
    Digest {
        username: String,
        password: String,
    },
    AwsV4(SigV4),
    OAuth1(Box<oauth1::Signer>),
    Wsse {
        username: String,
        password: String,
    },
    Ntlm {
        username: String,
        password: String,
        domain: String,
    },
    EdgeGrid(Box<edgegrid::Signer>),
    Hawk(Box<hawk::Signer>),
}

/// A file the body reads: the path read, the path before joining to the root, and the text as
/// the request file wrote it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FileRef {
    pub(crate) path: PathBuf,
    pub(crate) given: PathBuf,
    pub(crate) written: PathBuf,
}

/// One request's lookup map, the tracker recording its sensitive substitutions and the
/// generator its `{{$name}}` values come from.
struct Scope {
    vars: Vars,
    tracker: Tracker,
    generator: RefCell<Generator>,
}

impl Scope {
    /// Expands `text` over the map, recording any sensitive substitution.
    fn expand(&self, text: &str) -> Result<String, ResolveError> {
        interpolate_tracked(text, &self.vars, Some(&self.tracker), &self.generator)
    }
}

/// The request's transport settings after Bruno's coercions.
#[derive(Debug, Clone, PartialEq)]
struct Settings {
    timeout: Option<Duration>,
    follow_redirects: bool,
    max_redirects: u32,
    forward_authorization_header: bool,
    encode_url: bool,
    omit_headers: Vec<String>,
    /// `Some(false)` skips the certificate check; `None` follows the executor's default.
    verify_tls: Option<bool>,
    /// The request's own HTTP version; `None` follows the executor's default.
    http_version: Option<HttpVersionPolicy>,
    /// The request keeps the cookie jar out of every hop.
    disable_cookies: bool,
}

/// Something in the request that Apinata does not honour.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Warning {
    /// The collection, a folder or the request has scripts, which are not executed.
    ScriptsNotRun,
    /// The collection, a folder or the request has actions other than post-response
    /// variables, which are not executed.
    ActionsNotRun,
    /// The request sets `encodeUrl: false`, but the URL is normalized anyway.
    EncodeUrlIgnored,
    /// The URL's userinfo was not sent because the request has path params.
    UrlCredentialsDropped,
    /// The OAuth 2.0 token has expired and the auth's settings keep it.
    OAuth2TokenExpired,
    /// A script named a next request that is not in this run, so the run ended.
    NextRequestNotFound,
    /// Scripts jumped between requests more than 10,000 times, so the run ended.
    NextRequestLoop,
    /// A parallel run: the request changed cookies, and the later requests of its iteration
    /// read the jar as the iteration began, so they did not see the change.
    ParallelCookiesUnseen,
    /// AWS SigV4 auth lacks an access key, a secret key or a service, so the request is unsigned.
    AwsV4Unsigned,
    /// The AWS profile could not be read, so the auth fields were used.
    AwsProfileUnavailable,
    /// A proxy auto-config failure sent hops directly.
    ProxyAutoConfig(PacWarning),
    /// NTLM to an http target through an http(s) proxy ended in 401, which a proxy that
    /// switches upstream connections mid-handshake causes as well as wrong credentials.
    NtlmProxyUnauthorized,
    /// The named `settings` key has a value that is not understood, so its safe default applies.
    SettingIgnored(&'static str),
    /// A script of a single send called the named run control (`skipRequest`, `stopExecution`
    /// or `setNextRequest`), which only a run obeys.
    RunControlIgnored(&'static str),
    /// A gRPC request in a run has its own per-message hooks, which runs do not run.
    GrpcMessageHooksNotRun,
    /// An MCP request in a run has its own before-request script, which runs do not run.
    McpPreRequestNotRun,
    /// A place of the resolved request holds a hidden or direction-changing character. The
    /// request is not changed by it. Boxed so every other warning stays small.
    HiddenCharacter(Box<HiddenFinding>),
    /// This many more places hold such a character than the warnings before it list.
    HiddenCharactersOmitted(usize),
    /// A request a script ran gave `warning` when sent. The request is named by its path in
    /// the collection, or not at all (`None`) when the path holds a secret.
    RanRequest {
        /// The path of the request that gave the warning; boxed to keep every warning small.
        path: Option<Box<str>>,
        /// The warning, never itself a `RanRequest`.
        warning: Box<Warning>,
    },
    /// This many more warnings of requests a script ran than the warnings before it list.
    RanRequestWarningsOmitted(usize),
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Warning::ProxyAutoConfig(w) => {
                return write!(f, "proxy auto-config {w}; connected directly");
            }
            Warning::SettingIgnored(key) => {
                let fallback = match *key {
                    "verifySsl" => "certificates are verified",
                    "disableCookies" => "the cookie jar is not used",
                    _ => "the default is used",
                };
                return write!(
                    f,
                    "settings.{key} has a value that is not understood; {fallback}"
                );
            }
            Warning::RunControlIgnored(name) => {
                return write!(f, "{name} only takes effect in a run; this send ignored it");
            }
            Warning::HiddenCharacter(finding) => return finding.fmt(f),
            Warning::HiddenCharactersOmitted(count) => {
                let places = if *count == 1 { "place" } else { "places" };
                return write!(
                    f,
                    "hidden characters in {count} more {places} are not listed"
                );
            }
            Warning::RanRequest { path, warning } => {
                return match path {
                    Some(path) => write!(f, "from request \"{}\": {warning}", Shown(path)),
                    None => write!(f, "from a request a script ran: {warning}"),
                };
            }
            Warning::RanRequestWarningsOmitted(count) => {
                let (warnings, is) = match count {
                    1 => ("warning", "is"),
                    _ => ("warnings", "are"),
                };
                return write!(
                    f,
                    "{count} more {warnings} of requests a script ran {is} not listed"
                );
            }
            Warning::ScriptsNotRun => "scripts not executed",
            Warning::ActionsNotRun => "actions other than post-response variables are not executed",
            Warning::EncodeUrlIgnored => "encodeUrl: false is not supported; the URL is normalized",
            Warning::UrlCredentialsDropped => {
                "credentials in the URL were not sent because the request has path params"
            }
            Warning::OAuth2TokenExpired => "the OAuth 2.0 token has expired and was sent anyway",
            Warning::NextRequestNotFound => {
                "the next request a script named is not in this run, so the run ended"
            }
            Warning::NextRequestLoop => {
                "scripts jumped between requests more than 10,000 times, so the run ended"
            }
            Warning::ParallelCookiesUnseen => {
                "its cookie changes reach the next iteration, not the requests running alongside it"
            }
            Warning::AwsV4Unsigned => {
                "AWS SigV4 needs an access key, a secret key and a service; the request is sent unsigned"
            }
            Warning::AwsProfileUnavailable => {
                "the AWS profile could not be read; the auth fields were used"
            }
            Warning::GrpcMessageHooksNotRun => {
                "per-message gRPC hooks don't run in collection runs"
            }
            Warning::McpPreRequestNotRun => "before-request scripts don't run on MCP calls",
            Warning::NtlmProxyUnauthorized => {
                "NTLM through an HTTP proxy ended in 401: the credentials may be wrong, or the \
                 proxy may not keep one connection to the server for the handshake; use https \
                 to rule out the proxy"
            }
        })
    }
}

/// A resolved request body.
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub enum Body {
    /// No body is sent.
    None,
    /// A JSON, text or XML body, sent as is.
    Text(String),
    /// Form fields, in order; senders encode them as `application/x-www-form-urlencoded`, as
    /// Bruno's `buildFormUrlEncodedPayload` does.
    FormUrlEncoded(Vec<(String, String)>),
    /// Multipart form parts, in order: one per text value or per file path. Files are not
    /// read until the request is sent.
    Multipart(Vec<Part>),
    /// The bytes of one file, read when the request is sent. `content_type` is the selected
    /// entry's type, already set as the `Content-Type` header.
    File {
        /// The file, joined to the collection root unless absolute; never interpolated.
        path: PathBuf,
        /// The entry's interpolated content type, possibly empty.
        content_type: String,
    },
    /// Bytes a script sent as a binary body, sent unchanged with no added content type.
    Bytes(Vec<u8>),
}

impl Body {
    /// The file code generation reads the body from: a file body's own path, or `body.bin` for
    /// bytes a script sent, which have no file, so the snippet's reader supplies one.
    pub(crate) fn source_file(&self) -> &Path {
        match self {
            Body::File { path, .. } => path,
            _ => Path::new("body.bin"),
        }
    }
}

impl ResolvedRequest {
    /// A copy with `map` applied to every text code generation writes: method, URL, header
    /// names and values, body text, form fields, multipart parts (file paths included), and the
    /// digest credentials. A file body's path, never interpolated, a bytes body, and other send
    /// auth are kept.
    pub(crate) fn map_text(&self, map: impl Fn(&str) -> String) -> ResolvedRequest {
        let pairs = |list: &[(String, String)]| -> Vec<(String, String)> {
            list.iter().map(|(n, v)| (map(n), map(v))).collect()
        };
        let body = match &self.body {
            Body::None => Body::None,
            Body::Text(text) => Body::Text(map(text)),
            Body::FormUrlEncoded(fields) => Body::FormUrlEncoded(pairs(fields)),
            Body::Multipart(parts) => {
                Body::Multipart(parts.iter().map(|p| p.map_text(&map)).collect())
            }
            Body::File { path, content_type } => Body::File {
                path: path.clone(),
                content_type: map(content_type),
            },
            Body::Bytes(bytes) => Body::Bytes(bytes.clone()),
        };
        let send_auth = match &self.send_auth {
            Some(SendAuth::Digest { username, password }) => Some(SendAuth::Digest {
                username: map(username),
                password: map(password),
            }),
            other => other.clone(),
        };
        ResolvedRequest {
            method: map(&self.method),
            url: self.mapped_url(&map),
            url_text: map(&self.url_text),
            headers: pairs(&self.headers),
            body,
            send_auth,
            ..self.clone()
        }
    }

    /// The sent URL with `map` applied. A secret that parsing rewrote no longer stands in it, so
    /// the URL is parsed again from its text as written, with `map` applied there; failing that,
    /// the parts that hold what is left of the secret are hidden.
    fn mapped_url(&self, map: &impl Fn(&str) -> String) -> String {
        let sent = map(&self.url);
        if self.url_mask.parts(&self.url, false) == Parts::default() {
            return sent;
        }
        // What auth added to the query follows the parsed URL. Parsing the text again is
        // faithful only where encoding and dropped credentials did not shape the parsed URL.
        let added = self.url.strip_prefix(self.parsed_url.as_str());
        let text = map(&self.url_text);
        // A value only the OS environment supplied is shown as other text of the URL is.
        let mapped_all = (self.sensitive_values.iter())
            .filter(|v| !self.ordinary.contains(v) && self.url_text.contains(v.as_str()))
            .all(|v| !text.contains(v.as_str()));
        let faithful = text != self.url_text
            && mapped_all
            && parse_url(&self.url_text).is_ok_and(|url| url == self.parsed_url);
        match (parse_url(&text).ok().filter(|_| faithful), added) {
            (Some(again), Some(added))
                if again.query().is_some() == self.parsed_url.query().is_some() =>
            {
                format!("{again}{}", map(added))
            }
            _ => self.url_mask.hide(&sent),
        }
    }

    /// Whether the body was built from a GraphQL body spec (file or script-set).
    pub(crate) fn graphql(&self) -> bool {
        self.graphql
    }

    /// The HTTP method, uppercased.
    pub fn method(&self) -> &str {
        &self.method
    }

    /// Replaces the URL that is sent, keeping the host checks made for the original; only the
    /// path and query may differ. `path` is its path before parsing and `hidden` the secrets the
    /// new parts hold, which are hidden with the values derived for this send.
    pub(crate) fn set_sent_url(&mut self, url: String, path: &str, hidden: &[String]) {
        self.derived.extend_from_slice(hidden);
        self.url = url;
        if let Ok(parsed) = Url::parse(&self.url) {
            // Against the new URL, which may spell the query anew.
            self.trace_url();
            self.url_mask = self.url_mask.with_path(&parsed, path, hidden);
            self.parsed_url = parsed;
        }
        self.url_text.clone_from(&self.url);
    }

    /// The final URL, ready to send: interpolated, path params filled, `http://` prepended when
    /// it had no scheme, any query apikey set, and normalized as a WHATWG URL parser would.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Why an enabled header cannot be sent (bad name or value), naming it as the file writes it
    /// and never quoting its value. A request with a problem is refused at send.
    pub fn header_problem(&self) -> Option<&str> {
        self.header_problem.as_deref()
    }

    /// Headers in send order: collection, folder and request headers merged, then auth.
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    /// The body to send.
    pub fn body(&self) -> &Body {
        &self.body
    }

    /// How long to wait for the response; `None` means no limit.
    pub fn timeout(&self) -> Option<Duration> {
        self.settings.timeout
    }

    /// Whether redirects are followed.
    pub fn follow_redirects(&self) -> bool {
        self.settings.follow_redirects
    }

    /// The most redirects to follow, as configured even when redirects are off.
    pub fn max_redirects(&self) -> u32 {
        self.settings.max_redirects
    }

    /// Whether `Authorization` is kept on a redirect to another origin.
    pub fn forward_authorization_header(&self) -> bool {
        self.settings.forward_authorization_header
    }

    /// The request's own certificate check: `Some(false)` skips it, `Some(true)` insists on it,
    /// `None` follows the executor's default.
    pub fn verify_tls(&self) -> Option<bool> {
        self.settings.verify_tls
    }

    /// The request's own HTTP version; `None` follows the executor's default.
    pub fn http_version(&self) -> Option<HttpVersionPolicy> {
        self.settings.http_version
    }

    /// Whether this request neither sends the jar's cookies nor stores its own.
    pub fn cookies_disabled(&self) -> bool {
        self.settings.disable_cookies
    }

    /// The default headers this request switches off, from `settings.omitHeaders`, trimmed.
    pub fn omitted_headers(&self) -> &[String] {
        &self.settings.omit_headers
    }

    /// What Apinata will not honour for this request, in variant order, each at most once,
    /// then one warning per place that holds a hidden character.
    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    /// The digest or SigV4 auth the executor applies to each hop.
    pub(crate) fn send_auth(&self) -> Option<&SendAuth> {
        self.send_auth.as_ref()
    }

    /// The credentials of the effective auth, as `secret_names::auth_secrets` lists them.
    pub(crate) fn auth_secrets(&self) -> &[String] {
        &self.auth_secrets
    }

    /// The values resolution derived rather than read: the OAuth2 or JWT token placed on the
    /// request.
    pub(crate) fn derived(&self) -> &[String] {
        &self.derived
    }

    /// The non-empty values resolution substituted from secrets, sensitive overrides, `.env`
    /// and the process environment, without repeats, in first-substituted order.
    pub fn sensitive_values(&self) -> &[String] {
        &self.sensitive_values
    }

    /// The templated host when a sensitive value reaches the host, as `resolve` judged it.
    pub(crate) fn secret_in_host(&self) -> Option<&str> {
        self.secret_host.then_some(self.template_host.as_str())
    }

    /// Joins `values` (what scripts read) to the sensitive values and, when a script changed the
    /// template's host from `written_host`, judges the host again against them; an unchanged
    /// host's placeholders were already judged by the taint-aware tracker. A host found to hold
    /// one is quoted as `<redacted>`, since the edited template may carry the literal secret.
    pub(crate) fn add_sensitive_values(&mut self, values: &[String], written_host: &str) {
        for value in values {
            if !value.is_empty() && !self.sensitive_values.contains(value) {
                self.sensitive_values.push(value.clone());
            }
        }
        mask_hidden(&mut self.warnings, values);
        self.trace_url();
        if self.template_host == written_host {
            return;
        }
        // The parsed URL holds a non-ASCII host as punycode, so the text before parsing is
        // judged too, as `resolve_prepared` judges it.
        let reaches = [&self.url_text, &self.url]
            .into_iter()
            .any(|text| secret_reaches_host(text, values))
            || Url::parse(&self.url).is_ok_and(|url| secret_in_parsed_host(&url, values));
        if reaches {
            self.secret_host = true;
            self.template_host = "<redacted>".to_owned();
        }
    }

    /// Notes which of `read`, what the scripts of `req` read, are ordinary, before
    /// [`ResolvedRequest::add_sensitive_values`] joins them.
    pub(crate) fn add_ordinary(&mut self, req: &RequestFile, ctx: &VarContext, read: &[String]) {
        self.ordinary.extend(ordinary_values(req, ctx, read));
    }

    /// Finds where the sensitive values stand in the URL.
    fn trace_url(&mut self) {
        let (text, url) = (&self.url_text, &self.parsed_url);
        let values = &self.sensitive_values;
        // What auth writes into the query, each with where a server may start to cut it: nobody
        // cuts at the delimiters of a server.
        let after_server = |text: &str| match text.contains("://") {
            true => url_rest(text),
            false => 0,
        };
        let (signed, placed) = match &self.send_auth {
            Some(SendAuth::OAuth1(signer)) if signer.placement == oauth1::Placement::Query => {
                let whole = [&signer.consumer_key, &signer.token, &signer.verifier];
                let callback = (signer.callback.as_str(), after_server(&signer.callback));
                let mut placed = whole.map(|v| (v.as_str(), 0)).to_vec();
                placed.push(callback);
                (true, placed)
            }
            _ if self.url != url.as_str() => (false, vec![(&*self.url, url_rest(&self.url))]),
            _ => (false, Vec::new()),
        };
        // Only a value that can be cut is worth looking for.
        let mut known = (values.iter().chain(&self.auth_secrets).chain(&self.derived))
            .filter(|v| !placed.is_empty() && can_be_cut(v));
        let places_cuttable = known.any(|v| {
            let mask = Redactor::new(&[v]);
            let cut =
                |(text, from): &(&str, usize)| mask.text_ranges(text).iter().any(|r| r.end > *from);
            placed.iter().any(cut)
        });
        let sent = Sent {
            url: &self.url,
            signed,
            places_cuttable,
        };
        self.url_mask = UrlMask::trace(text, url, &sent, values, &self.ordinary);
    }

    /// Which parts of this request's URLs hold a secret that masking its value would miss.
    pub(crate) fn url_mask(&self) -> &UrlMask {
        &self.url_mask
    }

    /// The files the body reads, in body order.
    pub(crate) fn files(&self) -> &[FileRef] {
        &self.files
    }

    /// The root and access the request's files are read under.
    pub(crate) fn file_scope(&self) -> &FileScope {
        &self.file_scope
    }

    /// The proxy and client certificate the collection chose for this request.
    pub fn network(&self) -> &RequestNetwork {
        &self.network
    }
}

/// Where an auth puts its credential on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AuthPlacement {
    /// In the header of this name, as written.
    Header(String),
    /// As a query parameter.
    Query,
    /// Nowhere, as an apikey with no known placement.
    Unplaced,
}

/// A request after its auth and body kinds are checked and its headers merged, with every
/// field still a template; scripts edit it before [`resolve_prepared`] interpolates it.
#[derive(Clone)]
#[non_exhaustive]
pub struct PreparedRequest {
    req: RequestFile,
    method: String,
    url: String,
    /// Merged headers with any bearer or apikey header placed as axios would set it.
    headers: Vec<(String, String)>,
    /// The index in `headers` of that auth header, which is dropped if its key expands to empty.
    auth_slot: Option<usize>,
    /// The merged headers before auth, kept until a setter touches the headers, so an untouched
    /// request interpolates in the same order, with the same errors, as the file alone.
    pristine: Option<Vec<(String, String)>>,
    auth: Option<Mapping>,
    body: BodySpec,
    settings: Settings,
    has_settings_block: bool,
}

impl PreparedRequest {
    /// The host as the URL template writes it, before any script edits it.
    pub(crate) fn written_host(&self) -> String {
        template_host(&with_scheme(self.url.clone())).to_owned()
    }

    /// The HTTP method, uppercased.
    pub fn method(&self) -> &str {
        &self.method
    }

    /// Sets the method, uppercased.
    pub fn set_method(&mut self, method: impl Into<String>) {
        self.method = method.into().to_ascii_uppercase();
    }

    /// The URL template, before interpolation and path params.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Replaces the URL template.
    pub fn set_url(&mut self, url: impl Into<String>) {
        self.url = url.into();
    }

    /// The merged header templates in send order, bearer and header apikey auth included.
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    /// The template of the header `name`, matched case-insensitively; the last one wins, as
    /// it does when the names fold after interpolation.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .rev()
            .find(|(existing, _)| existing.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Sets a header as axios does: the first name matching in any case keeps its spelling and
    /// position and takes the value, and later matches are dropped so they cannot override it.
    pub fn set_header(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.put_header(name.into(), value.into(), false);
    }

    /// As [`PreparedRequest::set_header`], except that the first match also takes `name`'s
    /// spelling, as a gRPC hook's metadata `upsert` does.
    pub(crate) fn upsert_header(&mut self, name: &str, value: &str) {
        self.put_header(name.to_owned(), value.to_owned(), true);
    }

    fn put_header(&mut self, name: String, value: String, respell: bool) {
        let first = self
            .headers
            .iter()
            .position(|(existing, _)| existing.eq_ignore_ascii_case(&name));
        self.pristine = None;
        match first {
            Some(first) => {
                self.retain_headers(|i, existing| {
                    i <= first || !existing.eq_ignore_ascii_case(&name)
                });
                self.headers[first].1 = value;
                if respell {
                    self.headers[first].0 = name;
                }
            }
            None => self.headers.push((name, value)),
        }
    }

    /// Removes every header named `name` in any case.
    pub fn remove_header(&mut self, name: &str) {
        self.pristine = None;
        self.retain_headers(|_, existing| !existing.eq_ignore_ascii_case(name));
    }

    /// Replaces all headers, auth headers included.
    pub fn set_headers(&mut self, headers: Vec<(String, String)>) {
        self.pristine = None;
        self.auth_slot = None;
        self.headers = headers;
    }

    /// Keeps the headers `keep` accepts by index and name, following the auth header's index.
    fn retain_headers(&mut self, mut keep: impl FnMut(usize, &str) -> bool) {
        let slot = self.auth_slot.take();
        for (i, header) in std::mem::take(&mut self.headers).into_iter().enumerate() {
            if keep(i, &header.0) {
                if slot == Some(i) {
                    self.auth_slot = Some(self.headers.len());
                }
                self.headers.push(header);
            }
        }
    }

    /// The body template of a JSON, text or XML body; `None` for other kinds.
    pub fn body_text(&self) -> Option<&str> {
        match &self.body {
            BodySpec::Text { data, .. } => Some(data),
            _ => None,
        }
    }

    /// Replaces the body template of a JSON, text or XML body; `false`, changing nothing, for
    /// other kinds.
    pub fn set_body_text(&mut self, text: impl Into<String>) -> bool {
        match &mut self.body {
            BodySpec::Text { data, .. } => {
                *data = text.into();
                true
            }
            _ => false,
        }
    }

    /// A GraphQL body as scripts see it: the file's raw query and variables text as an object,
    /// or what a script or the send left there; `None` for other kinds.
    pub(crate) fn graphql_body(&self) -> Option<serde_json::Value> {
        match &self.body {
            BodySpec::Graphql { query, variables } => {
                Some(serde_json::json!({ "query": query, "variables": variables }))
            }
            BodySpec::GraphqlData(data) => Some(data.clone()),
            _ => None,
        }
    }

    /// Replaces a GraphQL body with a script value; `false`, changing nothing, for other kinds.
    pub(crate) fn set_graphql_body(&mut self, data: serde_json::Value) -> bool {
        let is_graphql = matches!(
            self.body,
            BodySpec::Graphql { .. } | BodySpec::GraphqlData(_)
        );
        if is_graphql {
            self.body = BodySpec::GraphqlData(data);
        }
        is_graphql
    }

    /// After the send, an object GraphQL body becomes the object that was sent, query expanded
    /// and variables parsed, as later phases read it; a text body stays as the script set it.
    pub(crate) fn settle_graphql_body(&mut self, sent: &Body) {
        let object = match &self.body {
            BodySpec::Graphql { .. } => true,
            BodySpec::GraphqlData(data) => data.is_object(),
            _ => false,
        };
        if let (true, Body::Text(text)) = (object, sent)
            && let Ok(data) = serde_json::from_str(text)
        {
            self.body = BodySpec::GraphqlData(data);
        }
    }

    /// Whether the content type, a `Content-Type` header or else the body's default, says JSON.
    pub fn is_json_body(&self) -> bool {
        let default = match &self.body {
            BodySpec::Text { content_type, .. } => *content_type,
            BodySpec::Graphql { .. } | BodySpec::GraphqlData(_) => "application/json",
            _ => "",
        };
        self.header("content-type")
            .unwrap_or(default)
            .to_ascii_lowercase()
            .contains("json")
    }

    /// How long to wait for the response; `None` means no limit.
    pub fn timeout(&self) -> Option<Duration> {
        self.settings.timeout
    }

    /// Sets how long to wait for the response; `None` means no limit.
    pub fn set_timeout(&mut self, timeout: Option<Duration>) {
        self.settings.timeout = timeout;
    }

    /// Sets the most redirects to follow.
    pub fn set_max_redirects(&mut self, max: u32) {
        self.settings.max_redirects = max;
    }

    /// The auth that applies after inheritance: `none`, `basic`, `bearer`, `apikey`, `oauth2`,
    /// `digest`, `awsv4`, `oauth1`, `wsse`, `ntlm` or `akamai-edgegrid`.
    pub fn auth_mode(&self) -> &str {
        match &self.auth {
            Some(map) => match map.get("type") {
                Some(Value::String(kind)) => kind,
                _ => "none",
            },
            None => "none",
        }
    }

    /// The bearer token or apikey value as written, when it holds no variable: what a script
    /// reading the merged headers sees in the clear, even when the request cannot resolve.
    pub(crate) fn literal_auth_values(&self) -> Vec<String> {
        let field = match self.auth_mode() {
            "bearer" => "token",
            "apikey" => "value",
            _ => return Vec::new(),
        };
        let value = text(self.auth.as_ref().and_then(|auth| auth.get(field)));
        if value.is_empty() || value.contains("{{") {
            return Vec::new();
        }
        vec![value]
    }

    /// Where the effective apikey or oauth2 auth puts its credential, or `None` for any other
    /// mode; an apikey's header name is its key as written, before interpolation.
    pub(crate) fn auth_placement(&self) -> Option<AuthPlacement> {
        let auth = self.auth.as_ref()?;
        match self.auth_mode() {
            "apikey" => Some(
                match auth
                    .get("placement")
                    .and_then(js::yaml_to_string)
                    .as_deref()
                {
                    Some("header") => AuthPlacement::Header(text(auth.get("key"))),
                    Some("query") => AuthPlacement::Query,
                    _ => AuthPlacement::Unplaced,
                },
            ),
            "oauth2" => Some(
                match OAuth2Spec::from_yaml(&Value::Mapping(auth.clone()))?.token_placement {
                    TokenPlacement::Query { .. } => AuthPlacement::Query,
                    _ => AuthPlacement::Header("Authorization".to_owned()),
                },
            ),
            _ => None,
        }
    }

    /// The request with no auth: the effective auth and any header it placed are gone.
    pub(crate) fn without_auth(mut self) -> Self {
        // An untouched request restores its headers from before auth; an edited one drops the
        // auth header by its index.
        match (&self.pristine, self.auth_slot.take()) {
            (Some(raw), _) => self.headers = raw.clone(),
            (None, Some(slot)) => {
                self.headers.remove(slot);
            }
            (None, None) => {}
        }
        self.auth = None;
        self
    }

    /// The request's name.
    pub fn name(&self) -> &str {
        self.req.name()
    }

    /// The request's `info.tags`.
    pub fn tags(&self) -> Vec<String> {
        match self.req.document().get(&["info", "tags"]) {
            Some(Value::Sequence(tags)) => tags.iter().filter_map(js::yaml_to_string).collect(),
            _ => Vec::new(),
        }
    }

    /// The enabled path params as `(name, raw value)`, in file order.
    pub fn path_params(&self) -> Vec<(String, String)> {
        let Some(Value::Sequence(params)) =
            self.req.document().get(&[self.req.root_key(), "params"])
        else {
            return Vec::new();
        };
        params
            .iter()
            .filter(|p| text(p.get("type")) == "path" && !js::is_disabled(p))
            .map(|p| (text(p.get("name")), text(p.get("value"))))
            .collect()
    }
}

// Templates are not secrets, but a script may have written a literal value into the URL.
impl fmt::Debug for PreparedRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedRequest")
            .field("method", &self.method)
            .field("url", &redact_url(&self.url))
            .finish_non_exhaustive()
    }
}

/// Resolve `req` against `ctx`: [`prepare`] followed by [`resolve_prepared`].
///
/// Fails with [`ResolveError::UnsupportedAuth`] or [`ResolveError::UnsupportedBody`] when the
/// auth or body cannot be sent, with [`ResolveError::InvalidUrl`] when the URL does not parse,
/// with [`ResolveError::InvalidProxy`] when the collection's proxy is unusable, with
/// [`ResolveError::CertificateDomainTooCostly`] when a limit ends the choice of the client
/// certificate, with [`ResolveError::PromptRequired`] when a prompt variable has no answer, and with
/// [`ResolveError::UndefinedVariable`] or [`ResolveError::CyclicVariable`] when a
/// placeholder cannot be expanded.
pub fn resolve(req: &RequestFile, ctx: &VarContext) -> Result<ResolvedRequest, ResolveError> {
    resolve_prepared(prepare(req, ctx)?, ctx)
}

/// Resolves `req` as Send would, then turns it into a JSON POST of `body` with `content-type`
/// and `accept` forced to `application/json`; `fallback` fills a missing timeout.
///
/// Fails as [`resolve`] does, except that the request's own body is never read.
pub(crate) fn introspection(
    req: &RequestFile,
    ctx: &VarContext,
    body: String,
    fallback: Duration,
) -> Result<ResolvedRequest, ResolveError> {
    // Dropping the body first keeps the user's query and variables out of both interpolation
    // and the prompt scan; URL, headers, auth and network resolve exactly as for Send.
    let mut bare = req.clone();
    bare.set_body(crate::edit::BodySpec::None);
    let mut prepared = prepare(&bare, ctx)?;
    // Schema loads ignore the context default, so an inherited timeout still takes `fallback`.
    prepared.set_timeout(settings(bare.document().get(&["settings"]), None).timeout);
    prepared.set_method("POST");
    let mut resolved = resolve_prepared(prepared, ctx)?;
    resolved.body = Body::Text(body);
    for name in ["content-type", "accept"] {
        set_header(
            &mut resolved.headers,
            name.to_owned(),
            "application/json".to_owned(),
        );
    }
    resolved.settings.timeout.get_or_insert(fallback);
    Ok(resolved)
}

/// Checks the auth and body kinds of `req` and merges its headers, interpolating nothing.
///
/// Fails with [`ResolveError::UnsupportedAuth`] or [`ResolveError::UnsupportedBody`].
pub fn prepare(req: &RequestFile, ctx: &VarContext) -> Result<PreparedRequest, ResolveError> {
    prepare_plain(req, ctx).map_err(|e| e.with_hint(|name| ctx.undefined_hint(req, name)))
}

fn prepare_plain(req: &RequestFile, ctx: &VarContext) -> Result<PreparedRequest, ResolveError> {
    if req.kind().is_session() {
        return Err(ResolveError::UnsupportedKind { kind: req.kind() });
    }
    prepare_unchecked(req, ctx)
}

/// [`prepare`] without the kind refusal. A socket item is prepared as a bodyless `GET` and a
/// gRPC item as a bodyless `POST`, neither of whose URLs passes through `encodeUrl`.
pub(crate) fn prepare_unchecked(
    req: &RequestFile,
    ctx: &VarContext,
) -> Result<PreparedRequest, ResolveError> {
    let socket = req.kind().is_socket();
    let grpc = req.kind() == RequestKind::Grpc;
    let defaults = ctx.defaults_for(req);
    // Auth and body kinds are checked before anything is interpolated, so they fail first.
    let auth = effective_auth(req.document().get(&[req.root_key(), "auth"]), &defaults)?.cloned();
    let body = match req.kind() {
        RequestKind::Graphql => graphql_spec(req.document().get(&[req.root_key(), "body"])),
        RequestKind::Websocket | RequestKind::SocketIo | RequestKind::Mcp | RequestKind::Grpc => {
            BodySpec::None
        }
        RequestKind::Http => body_spec(req.document().get(&[req.root_key(), "body"]))?,
    };
    let raw = raw_headers(req, &defaults);
    let mut headers = raw.clone();
    let auth_slot = auth
        .as_ref()
        .and_then(header_auth)
        .map(|(name, value)| set_header(&mut headers, name, value));
    let settings_block = req.document().get(&["settings"]);
    Ok(PreparedRequest {
        req: req.clone(),
        // The method is sent as written, uppercased, and never interpolated, as axios does.
        method: if socket {
            "GET".to_owned()
        } else if grpc {
            "POST".to_owned()
        } else {
            req.method().to_ascii_uppercase()
        },
        url: req.url().to_owned(),
        headers,
        auth_slot,
        pristine: Some(raw),
        auth,
        body,
        settings: settings(settings_block, ctx.default_timeout()),
        has_settings_block: !socket && !grpc && matches!(settings_block, Some(Value::Mapping(_))),
    })
}

/// Interpolates `prepared` against `ctx`: path params, basic auth and a query apikey, the body,
/// warnings and the sensitive values substituted.
///
/// Fails with [`ResolveError::InvalidUrl`], [`ResolveError::InvalidProxy`],
/// [`ResolveError::CertificateDomainTooCostly`], [`ResolveError::PromptRequired`],
/// [`ResolveError::UndefinedVariable`] or [`ResolveError::CyclicVariable`] as [`resolve`] does.
pub fn resolve_prepared(
    prepared: PreparedRequest,
    ctx: &VarContext,
) -> Result<ResolvedRequest, ResolveError> {
    resolve_with(prepared, ctx, TokenMode::Place)
}

/// Whether a resolve places the cached OAuth 2.0 token or leaves it out.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TokenMode {
    /// The token is placed, and a missing one fails the resolve.
    Place,
    /// No token is looked up or placed; everything else resolves as it would for a send.
    Skip,
}

/// [`resolve_prepared`], placing the OAuth 2.0 token as `token` says.
fn resolve_with(
    prepared: PreparedRequest,
    ctx: &VarContext,
    token: TokenMode,
) -> Result<ResolvedRequest, ResolveError> {
    let PreparedRequest {
        req,
        method,
        url: template,
        headers: edited,
        auth_slot,
        pristine,
        auth,
        body,
        settings,
        has_settings_block,
    } = prepared;
    // The hint is filled once here, where the request is at hand for the leak guard.
    let outcome = (|| -> Result<ResolvedRequest, ResolveError> {
        // Every unanswered prompt is named before any other placeholder can fail.
        let missing = missing_labels(&req, ctx);
        if !missing.is_empty() {
            return Err(ResolveError::PromptRequired { labels: missing });
        }
        let defaults = ctx.defaults_for(&req);
        let (vars, sensitive) = ctx.lookup_for(&req);
        let names = sensitive.clone();
        let scope = Scope {
            vars,
            tracker: ctx.tracker(sensitive),
            generator: RefCell::new(ctx.generator()),
        };
        // Mocked once, so the escape pass below rebuilds the same dynamic values.
        let spots = table_escape_spots(&template, &query_cells(&req.params()));
        let (raw_url, spots) = mock_around(&template, &spots, &mut scope.generator.borrow_mut());
        let url = scope.expand(&raw_url)?;
        let written = written_escapes(&raw_url, &spots, &url, &scope.vars);
        let (url, path_values) = fill_path_params(
            &url,
            req.document().get(&[req.root_key(), "params"]),
            &scope,
        )?;
        // Trim before the empty test so the marks from `written_escapes`, counted from the end,
        // are moved by the padding that fell off the tail.
        let mut url = url;
        let tail_cut = url.len() - url.trim_end_matches(URL_PADDING).len();
        trim_padding(&mut url);
        if url.is_empty() {
            return Err(ResolveError::EmptyUrl);
        }
        let written: Vec<usize> = written
            .into_iter()
            .filter(|from_end| *from_end > tail_cut)
            .map(|from_end| from_end - tail_cut)
            .collect();
        // A refused scheme names the URL as templated once a secret reached it, as the parse
        // error below does.
        let templated = |err| match err {
            ResolveError::InvalidUrl { .. } if !scope.tracker.is_empty() => {
                ResolveError::InvalidUrl {
                    url: redact_url(&template),
                }
            }
            err => err,
        };
        let url_text = if req.kind() == RequestKind::Grpc {
            grpc_scheme(url).map_err(templated)?
        } else if req.kind().is_socket() {
            ws_scheme(url).map_err(templated)?
        } else {
            with_scheme(url)
        };
        // Bruno runs `encodeUrl` only for a request that has a settings block with it on.
        let encode = has_settings_block && settings.encode_url;
        let encoded = encode.then(|| {
            // A path param may shorten the path, so a mark there can fall off the front.
            let written: Vec<usize> = written
                .iter()
                .filter_map(|from_end| url_text.len().checked_sub(*from_end))
                .collect();
            encode_url(&url_text, &written)
        });
        // Once a secret reached the URL, a parse error names the URL as templated so the error
        // text never carries the value; callers get no `sensitive_values` to scrub it with.
        let mut url = parse_url(encoded.as_deref().unwrap_or(&url_text)).map_err(|err| {
            if scope.tracker.is_empty() {
                err
            } else {
                ResolveError::InvalidUrl {
                    url: redact_url(&with_scheme(template.clone())),
                }
            }
        })?;
        // Any path param, used or not, makes the reference rebuild the URL from its origin,
        // which holds no userinfo.
        // The drop is told to the user, so a credential they wrote is never silently lost.
        let credentials_dropped = has_path_param(req.document().get(&[req.root_key(), "params"]))
            && (!url.username().is_empty() || url.password().is_some());
        if credentials_dropped {
            let _ = url.set_username("");
            let _ = url.set_password(None);
        }
        let parsed_url = url.clone();

        // Interpolated names then fold case-insensitively, as axios's `AxiosHeaders.set` does.
        // Untouched headers take auth afterwards, as today; edited ones already hold it.
        let untouched = pristine.is_some();
        let mut headers = Vec::new();
        let mut written_headers: Vec<WrittenHeader> = Vec::new();
        for (i, (name, value)) in pristine.unwrap_or(edited).into_iter().enumerate() {
            let written = name.clone();
            let name = scope.expand(&name)?;
            // An apikey whose key expands to empty names no header, and its value is never read.
            if !untouched && auth_slot == Some(i) && name.is_empty() {
                continue;
            }
            let expanded = scope.expand(&value)?;
            written_headers.push(WrittenHeader {
                name: name.clone(),
                spelled: written,
                value,
            });
            set_header(&mut headers, name, expanded);
        }
        let auth_inputs = match &auth {
            Some(auth) => apply_auth(auth, &scope, &mut headers, &mut url, untouched)?,
            None => Vec::new(),
        };
        let mut auth_warnings = Vec::new();
        let mut profile_secrets = Vec::new();
        let send_auth = match &auth {
            Some(auth) => per_hop_auth(
                auth,
                &scope,
                &url,
                ctx,
                &mut auth_warnings,
                &mut profile_secrets,
            )?,
            None => None,
        };
        let placed = match &auth {
            Some(auth) => place_oauth2_token(auth, &req, ctx, &mut headers, &mut url, token)?,
            None => None,
        };
        let signed = match &auth {
            Some(auth) => {
                match place_jwt_token(auth, &scope, &ctx.file_scope(), &mut headers, &mut url)? {
                    Some(signed) => Some(signed),
                    None => place_asap_token(auth, &scope, &mut headers)?,
                }
            }
            None => None,
        };
        let mut files = Vec::new();
        let graphql = matches!(body, BodySpec::Graphql { .. } | BodySpec::GraphqlData(_));
        let (body, content_type, written_body) = render_body(body, &scope, ctx.root(), &mut files)?;
        match content_type {
            ContentType::None => {}
            // The default content type yields to any header of that name the user enabled.
            ContentType::Default(content_type) => {
                if !headers
                    .iter()
                    .any(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                {
                    headers.push(("content-type".to_owned(), content_type.to_owned()));
                }
            }
            ContentType::Forced(value) => {
                set_header(&mut headers, "content-type".to_owned(), value);
            }
        }
        let mut warnings = warnings(&req, &defaults, &settings);
        if credentials_dropped {
            warnings.push(Warning::UrlCredentialsDropped);
        }
        let Scope {
            vars,
            tracker,
            generator,
        } = scope;
        let mut sensitive_values = tracker.into_values();
        warnings.extend(auth_warnings);
        for secret in profile_secrets {
            if !secret.is_empty() && !sensitive_values.contains(&secret) {
                sensitive_values.push(secret);
            }
        }
        let mut derived = Vec::new();
        let mut token_fields = None;
        if let Some(PlacedToken {
            secrets,
            expired,
            token,
            fields,
        }) = placed
        {
            token_fields = Some(fields);
            derived.extend(token);
            if expired {
                warnings.push(Warning::OAuth2TokenExpired);
            }
            for secret in secrets {
                if !sensitive_values.contains(&secret) {
                    sensitive_values.push(secret);
                }
            }
        }
        if let Some((secrets, token)) = signed {
            derived.push(token);
            for secret in secrets {
                if !secret.is_empty() && !sensitive_values.contains(&secret) {
                    sensitive_values.push(secret);
                }
            }
        }
        // Judge every text the parser could have seen, then the parsed host for what it decoded.
        let secret_host = [Some(&url_text), encoded.as_ref()]
            .into_iter()
            .flatten()
            .any(|text| secret_reaches_host(text, &sensitive_values))
            || url.host_str().is_some_and(|host| {
                let host = host.to_lowercase();
                sensitive_values
                    .iter()
                    .map(|v| url_normal(v))
                    .any(|v| !v.is_empty() && host.contains(&v))
            });
        let url = String::from(url);
        let auth_secrets = crate::secret_names::auth_secrets(
            auth.as_ref(),
            (&headers, &url, send_auth.as_ref()),
            &vars,
        );
        let lookup = (&vars, &generator);
        let network = resolve_network(&req, ctx, lookup, &names, &url, &mut sensitive_values)?;
        let header_problem = first_header_problem(&headers, &written_headers, &sensitive_values);
        let mut hidden = HiddenScan::new(&vars);
        // The URL as written, then each path parameter value that was filled into it.
        let only_template = [template.as_str()];
        let with_values: Vec<&str>;
        let written_url: &[&str] = if path_values.is_empty() {
            &only_template
        } else {
            with_values = (only_template.into_iter())
                .chain(path_values.iter().map(String::as_str))
                .collect();
            &with_values
        };
        hidden.check(
            || HiddenPlace::Url,
            &url_text,
            written_url,
            HiddenClass::All,
        );
        // Single places go before the lists, so a long list cannot crowd them out.
        for input in &auth_inputs {
            hidden.check(
                || HiddenPlace::Auth(input.field),
                &input.resolved,
                &[input.written.as_str()],
                HiddenClass::All,
            );
        }
        if let Some(fields) = &token_fields {
            check_hidden_authorize_fields(&mut hidden, fields);
            check_hidden_token_fields(&mut hidden, fields);
        }
        check_hidden_body_text(&mut hidden, &body, &written_body);
        // A name is masked by a value only as long as one a script send is masked by; what
        // a script read is masked at any length once it is known.
        let in_names = label_secrets(&[], &sensitive_values);
        check_hidden_headers(&mut hidden, &headers, &written_headers, &sensitive_values);
        check_hidden_fields(&mut hidden, &body, &written_body);
        if let Some(fields) = &token_fields {
            check_hidden_authorize_params(&mut hidden, fields);
            check_hidden_token_params(&mut hidden, fields);
        }
        warnings.extend(hidden.finish(&in_names));
        let ordinary = ordinary_values(&req, ctx, &sensitive_values);
        let mut request = ResolvedRequest {
            method,
            url,
            headers,
            header_problem,
            body,
            settings,
            warnings,
            sensitive_values,
            secret_host,
            template_host: template_host(&with_scheme(template)).to_owned(),
            url_text,
            parsed_url,
            ordinary,
            url_mask: UrlMask::default(),
            files,
            file_scope: ctx.file_scope(),
            network,
            send_auth,
            auth_secrets,
            derived,
            graphql,
        };
        request.trace_url();
        Ok(request)
    })();
    outcome.map_err(|e| e.with_hint(|name| ctx.undefined_hint(&req, name)))
}

/// The `values` that come from the process environment and from no secret or `.env` file.
fn ordinary_values(req: &RequestFile, ctx: &VarContext, values: &[String]) -> Vec<String> {
    if values.is_empty() {
        return Vec::new();
    }
    let mut found: Vec<String> = (ctx.process_env().into_iter().flatten())
        .filter(|(key, _)| !ctx.dotenv_keys().contains(key))
        .map(|(_, value)| js::to_text(value))
        .filter(|value| values.contains(value))
        .collect();
    if !found.is_empty() {
        let secret = crate::secret_names::named_values(req, ctx);
        found.retain(|value| !secret.contains(value));
    }
    found
}

/// The hidden-character warnings a send of `req` would report, for a request that was never
/// resolved because its OAuth 2.0 token could not be fetched. Empty when `req` cannot be
/// resolved without its token either.
pub fn unsent_hidden_warnings(req: &RequestFile, ctx: &VarContext) -> Vec<Warning> {
    hidden_of_unsent_file(req, ctx, &[])
}

/// [`unsent_hidden_warnings`], with `read` (what the scripts read) kept out of every label.
pub(crate) fn hidden_of_unsent_file(
    req: &RequestFile,
    ctx: &VarContext,
    read: &[String],
) -> Vec<Warning> {
    match prepare_unchecked(req, ctx) {
        Ok(prepared) => hidden_of_unsent(prepared, ctx, read),
        Err(_) => Vec::new(),
    }
}

/// [`hidden_of_unsent_file`] for `prepared`, the templates as a script may have edited them.
pub(crate) fn hidden_of_unsent(
    prepared: PreparedRequest,
    ctx: &VarContext,
    read: &[String],
) -> Vec<Warning> {
    // The resolve a send runs, less the token it would place.
    let Ok(resolved) = resolve_with(prepared, ctx, TokenMode::Skip) else {
        return Vec::new();
    };
    // What a send reports besides is untrue of a request that was never sent.
    let mut found: Vec<Warning> = (resolved.warnings.iter())
        .filter(|w| {
            matches!(
                w,
                Warning::HiddenCharacter(_) | Warning::HiddenCharactersOmitted(_)
            )
        })
        .cloned()
        .collect();
    mask_hidden(&mut found, &label_secrets(&[], &resolved.auth_secrets));
    mask_hidden(&mut found, read);
    found
}

/// Which requests of an OAuth 2 auth a hidden-character check covers.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenScope {
    /// The browser sign-in only: what is known before the browser opens.
    SignIn,
    /// The sign-in and the token request, as a send checks them.
    All,
}

/// The hidden-character warnings of `req`'s OAuth 2 auth within `scope`, capped as a send
/// caps them; empty for another auth or settings that do not resolve.
pub(crate) fn token_request_warnings(
    req: &RequestFile,
    ctx: &VarContext,
    scope: TokenScope,
) -> Vec<Warning> {
    let Some(spec) = effective_oauth2(req, ctx) else {
        return Vec::new();
    };
    let Ok(cfg) = TokenConfig::new(&spec, req, ctx) else {
        return Vec::new();
    };
    let (vars, _) = ctx.lookup_for(req);
    let fields = TokenFields { spec, cfg };
    let all = scope == TokenScope::All;
    let mut hidden = HiddenScan::new(&vars);
    check_hidden_authorize_fields(&mut hidden, &fields);
    if all {
        check_hidden_token_fields(&mut hidden, &fields);
    }
    check_hidden_authorize_params(&mut hidden, &fields);
    if all {
        check_hidden_token_params(&mut hidden, &fields);
    }
    hidden.finish(&label_secrets(&[], &fields.cfg.secrets))
}

/// One header the request file wrote: its resolved name, then its name and value as written.
struct WrittenHeader {
    name: String,
    spelled: String,
    value: String,
}

/// How a message names resolved header `name`, the entry the file wrote for it (the latest
/// winning, as `set_header` does) and whether the name holds secret text. A header the file
/// never wrote (auth, body) is named as resolved, or as an auth header when a secret is in
/// its name, so no message echoes secret text.
fn header_label<'a>(
    name: &'a str,
    written: &'a [WrittenHeader],
    secrets: &[String],
) -> (&'a str, Option<&'a WrittenHeader>, bool) {
    let masked = secrets
        .iter()
        .any(|s| !s.is_empty() && name.contains(s.as_str()));
    let entry = written
        .iter()
        .rev()
        .find(|entry| entry.name.eq_ignore_ascii_case(name));
    let label = match entry {
        Some(entry) => entry.spelled.as_str(),
        None if masked => "an authentication header",
        None => name,
    };
    (label, entry, masked)
}

/// The first header the HTTP stack would reject, named as `header_label` names it.
fn first_header_problem(
    headers: &[(String, String)],
    written: &[WrittenHeader],
    secrets: &[String],
) -> Option<String> {
    headers.iter().find_map(|(name, value)| {
        let (label, _, masked) = header_label(name, written, secrets);
        header_problem(label, name, value, masked)
    })
}

/// Reports each header name and each header value to `scan`, in header order, named as
/// `header_label` names the header. The label is only copied for a header that has a finding.
fn check_hidden_headers(
    scan: &mut HiddenScan,
    headers: &[(String, String)],
    written: &[WrittenHeader],
    secrets: &[String],
) {
    let in_names = label_secrets(&[], secrets);
    for (name, value) in headers {
        // A short value is in too many names to mask them, but a name that is the whole value
        // (an API key's header named by a secret) is that value.
        let (label, entry, masked) = header_label(name, written, &in_names);
        let whole = secrets
            .iter()
            .any(|s| !s.is_empty() && name.eq_ignore_ascii_case(s));
        let masked = masked || whole;
        // A script may have spelled the name with a secret in it, so the label is judged too.
        let label = || (entry.is_some() || !masked).then(|| label.to_owned());
        let spelled = entry.map(|entry| entry.spelled.as_str());
        let written_value = entry.map(|entry| entry.value.as_str());
        scan.check(
            || HiddenPlace::HeaderName(label()),
            name,
            spelled.as_slice(),
            HiddenClass::All,
        );
        scan.check(
            || HiddenPlace::HeaderValue(label()),
            value,
            written_value.as_slice(),
            HiddenClass::All,
        );
    }
}

/// Reports the two URLs and the state of an OAuth 2 browser sign-in to `scan`; a look-alike
/// URL sends the login to the wrong place. All are empty for a grant that has no sign-in.
fn check_hidden_authorize_fields(scan: &mut HiddenScan, fields: &TokenFields) {
    let TokenFields { spec, cfg } = fields;
    let single = [
        (
            "authorize URL of OAuth 2",
            cfg.authorization_url.as_str(),
            &spec.authorization_url,
        ),
        (
            "callback URL of OAuth 2",
            cfg.callback_url.as_str(),
            &spec.callback_url,
        ),
        // The state is sent trimmed, so what the trim drops is not reported.
        ("state of OAuth 2", cfg.state.trim(), &spec.state),
    ];
    for (field, resolved, written) in single {
        scan.check(
            || HiddenPlace::Auth(field),
            resolved,
            &[written.as_str()],
            HiddenClass::All,
        );
    }
}

/// Reports each additional parameter of an OAuth 2 authorization request to `scan`, named as
/// the browser is sent it; `finish` drops a name that holds a secret.
fn check_hidden_authorize_params(scan: &mut HiddenScan, fields: &TokenFields) {
    let TokenFields { spec, cfg } = fields;
    let sent = (cfg.params.iter().zip(&cfg.param_sources))
        .filter(|(param, _)| param.stage == OAuth2Stage::Authorization);
    for (param, at) in sent {
        let Some(written) = spec.params.get(*at) else {
            continue;
        };
        let label = || Some(param.name.clone());
        scan.check(
            || HiddenPlace::AuthorizeParamName(label()),
            &param.name,
            &[written.name.as_str()],
            HiddenClass::All,
        );
        scan.check(
            || HiddenPlace::AuthorizeParamValue(label()),
            &param.value,
            &[written.value.as_str()],
            HiddenClass::All,
        );
    }
}

/// Reports the single fields of an OAuth 2 token request to `scan`, each named by a fixed
/// phrase. A refresh URL left to default to the token URL is not reported twice.
fn check_hidden_token_fields(scan: &mut HiddenScan, fields: &TokenFields) {
    let TokenFields { spec, cfg } = fields;
    let refresh = match cfg.refresh_url == cfg.token_url {
        true => "",
        false => cfg.refresh_url.as_str(),
    };
    let single = [
        (
            "token URL of OAuth 2",
            cfg.token_url.as_str(),
            &spec.access_token_url,
        ),
        ("refresh URL of OAuth 2", refresh, &spec.refresh_token_url),
        ("client id of OAuth 2", &cfg.client_id, &spec.client_id),
        ("scope of OAuth 2", &cfg.scope, &spec.scope),
        ("username of OAuth 2", &cfg.username, &spec.username),
        (
            "client secret of OAuth 2",
            &cfg.client_secret,
            &spec.client_secret,
        ),
        ("password of OAuth 2", &cfg.password, &spec.password),
    ];
    for (field, resolved, written) in single {
        scan.check(
            || HiddenPlace::Auth(field),
            resolved,
            &[written.as_str()],
            HiddenClass::All,
        );
    }
}

/// Reports each additional parameter of an OAuth 2 token or refresh request to `scan`, named
/// as it is sent; `finish` drops a name that holds a secret. Those of the authorization
/// request are reported apart, as the browser's.
fn check_hidden_token_params(scan: &mut HiddenScan, fields: &TokenFields) {
    let TokenFields { spec, cfg } = fields;
    let sent = (cfg.params.iter().zip(&cfg.param_sources))
        .filter(|(param, _)| param.stage != OAuth2Stage::Authorization);
    for (param, at) in sent {
        let Some(written) = spec.params.get(*at) else {
            continue;
        };
        let label = || Some(param.name.clone());
        scan.check(
            || HiddenPlace::TokenParamName(label()),
            &param.name,
            &[written.name.as_str()],
            HiddenClass::All,
        );
        scan.check(
            || HiddenPlace::TokenParamValue(label()),
            &param.value,
            &[written.value.as_str()],
            HiddenClass::All,
        );
    }
}

/// Reports a text body to `scan`, for direction controls only: joiners, marks and fillers
/// are ordinary in free text.
fn check_hidden_body_text(scan: &mut HiddenScan, body: &Body, written: &WrittenBody) {
    let (Body::Text(text), WrittenBody::Text(written)) = (body, written) else {
        return;
    };
    let written = [written[0].as_str(), written[1].as_str()];
    scan.check(|| HiddenPlace::Body, text, &written, HiddenClass::Direction);
}

/// Reports each form or multipart field to `scan`, in field order: its name, then its text
/// value or file path. A field is named as the file spells it; a file's bytes are never read.
fn check_hidden_fields(scan: &mut HiddenScan, body: &Body, written: &WrittenBody) {
    match (body, written) {
        (Body::FormUrlEncoded(fields), WrittenBody::Form(written)) => {
            for ((name, value), (spelled, written_value)) in fields.iter().zip(written) {
                let label = || Some(spelled.clone());
                scan.check(
                    || HiddenPlace::FieldName(label()),
                    name,
                    &[spelled.as_str()],
                    HiddenClass::All,
                );
                scan.check(
                    || HiddenPlace::FieldValue(label()),
                    value,
                    &[written_value.as_str()],
                    HiddenClass::All,
                );
            }
        }
        (Body::Multipart(parts), WrittenBody::Multipart(written)) => {
            for (part, written) in parts.iter().zip(written) {
                let name = part.name();
                let label = || Some(name.to_owned());
                // A multipart name is sent as written, so no variable can account for it.
                scan.check(
                    || HiddenPlace::FieldName(label()),
                    name,
                    &[],
                    HiddenClass::All,
                );
                let written_value = [written.value.as_str()];
                match (&written.path, part.value()) {
                    (Some(path), _) => scan.check(
                        || HiddenPlace::FieldFile(label()),
                        path,
                        &written_value,
                        HiddenClass::All,
                    ),
                    (None, PartValue::Text(value)) => scan.check(
                        || HiddenPlace::FieldValue(label()),
                        value,
                        &written_value,
                        HiddenClass::All,
                    ),
                    (None, _) => {}
                }
            }
        }
        _ => {}
    }
}

/// The send-time warnings a session kind reports for `request`, masked against `read`, what
/// scripts read, and `hidden`, whose short ASCII values do not count.
/// Which scripts and actions run is each session kind's own matter, and the HTTP wording
/// would be untrue for them, so those two warnings are left out.
pub(crate) fn session_warnings(
    request: &ResolvedRequest,
    read: &[String],
    hidden: &[String],
) -> Vec<Warning> {
    let mut warnings: Vec<Warning> = (request.warnings.iter())
        .filter(|w| !matches!(w, Warning::ScriptsNotRun | Warning::ActionsNotRun))
        .cloned()
        .collect();
    mask_hidden(&mut warnings, &label_secrets(read, hidden));
    warnings
}

/// Masks each hidden character warning against `secrets`; see `HiddenFinding::mask`. Two
/// that read the same once masked are listed once.
pub(crate) fn mask_hidden(warnings: &mut Vec<Warning>, secrets: &[String]) {
    let secrets = LabelMask::new(secrets);
    let mut at = 0;
    while at < warnings.len() {
        let (before, rest) = warnings.split_at_mut(at);
        let repeat = match &mut rest[0] {
            Warning::HiddenCharacter(finding) => {
                finding.mask(&secrets);
                before.contains(&rest[0])
            }
            _ => false,
        };
        if repeat {
            warnings.remove(at);
        } else {
            at += 1;
        }
    }
}

/// An internal form POST to a token endpoint: no redirects, no body files, the network settings
/// and timeout of the request the token is for. `template_url` is the URL as the settings wrote
/// it, so a refusal never names a value. `secrets` are the values to hide and to judge against
/// the host.
pub(crate) fn token_request(
    req: &RequestFile,
    ctx: &VarContext,
    template_url: &str,
    url: Url,
    headers: Vec<(String, String)>,
    form: Vec<(String, String)>,
    secrets: &[String],
) -> Result<ResolvedRequest, ResolveError> {
    let (vars, names) = ctx.lookup_for(req);
    let generator = RefCell::new(ctx.generator());
    let mut sensitive_values: Vec<String> = Vec::new();
    for secret in secrets {
        if !secret.is_empty() && !sensitive_values.contains(secret) {
            sensitive_values.push(secret.clone());
        }
    }
    let secret_host = secret_reaches_host(url.as_str(), &sensitive_values)
        || secret_in_parsed_host(&url, &sensitive_values);
    let url_text = with_scheme(template_url.to_owned());
    let parsed_url = Url::parse(&url_text).unwrap_or_else(|_| url.clone());
    let url = String::from(url);
    let network = resolve_network(
        req,
        ctx,
        (&vars, &generator),
        &names,
        &url,
        &mut sensitive_values,
    )?;
    // The token fetch is part of the request's own send, so it keeps the request's timeout and
    // certificate check; the host policy still limits a skipped check to loopback.
    let own = settings(req.document().get(&["settings"]), ctx.default_timeout());
    let ordinary = ordinary_values(req, ctx, &sensitive_values);
    let mut request = ResolvedRequest {
        method: "POST".to_owned(),
        template_host: template_host(&url_text).to_owned(),
        url_text,
        parsed_url,
        ordinary,
        url_mask: UrlMask::default(),
        url,
        headers,
        header_problem: None,
        body: Body::FormUrlEncoded(form),
        settings: Settings {
            timeout: own.timeout,
            follow_redirects: false,
            max_redirects: 0,
            forward_authorization_header: false,
            encode_url: false,
            omit_headers: Vec::new(),
            verify_tls: own.verify_tls,
            http_version: None,
            disable_cookies: false,
        },
        warnings: Vec::new(),
        sensitive_values,
        secret_host,
        files: Vec::new(),
        file_scope: ctx.file_scope(),
        network,
        send_auth: None,
        auth_secrets: Vec::new(),
        derived: Vec::new(),
        graphql: false,
    };
    request.trace_url();
    Ok(request)
}

/// Whether the parsed host contains a sensitive value, which catches a percent-encoded secret
/// that the URL parser decodes into the host.
fn secret_in_parsed_host(url: &Url, values: &[String]) -> bool {
    url.host_str().is_some_and(|host| {
        let host = host.to_lowercase();
        values
            .iter()
            .map(|v| url_normal(v))
            .any(|v| !v.is_empty() && host.contains(&v))
    })
}

/// A script send's body: text as given, or the bytes of a binary view.
pub(crate) enum ScriptBody {
    Text(String),
    Bytes(Vec<u8>),
}

/// A request a script sends, as its config gave it; never interpolated.
pub(crate) struct ScriptSend {
    pub(crate) method: String,
    pub(crate) url: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Option<ScriptBody>,
    pub(crate) timeout: Option<Duration>,
}

/// A script's send as a request: axios's redirect limit, no body files, and the network settings
/// `req`'s collection matches to the URL. `sensitive` are the values the script read, judged
/// against the host so a secret never chooses where a request goes.
pub(crate) fn script_request(
    send: ScriptSend,
    req: &RequestFile,
    ctx: &VarContext,
    sensitive: &[String],
) -> Result<ResolvedRequest, ResolveError> {
    let (vars, names) = ctx.lookup_for(req);
    let generator = RefCell::new(ctx.generator());
    let mut sensitive_values: Vec<String> = Vec::new();
    for secret in sensitive {
        if !secret.is_empty() && !sensitive_values.contains(secret) {
            sensitive_values.push(secret.clone());
        }
    }
    if send.url.trim_matches(URL_PADDING).is_empty() {
        return Err(ResolveError::EmptyUrl);
    }
    let url_text = with_scheme(send.url);
    // A script may have built the URL from a secret it read, so the error masks those first.
    let url = parse_url(&url_text).map_err(|err| match err {
        ResolveError::InvalidUrl { .. } => ResolveError::InvalidUrl {
            url: Redactor::new(&sensitive_values).cut_url(&url_text),
        },
        err => err,
    })?;
    let secret_host = secret_reaches_host(&url_text, &sensitive_values)
        || secret_in_parsed_host(&url, &sensitive_values);
    let parsed_url = url.clone();
    let url = String::from(url);
    let network = resolve_network(
        req,
        ctx,
        (&vars, &generator),
        &names,
        &url,
        &mut sensitive_values,
    )?;
    let mut headers = Vec::new();
    for (name, value) in send.headers {
        set_header(&mut headers, name, value);
    }
    let header_problem = first_header_problem(&headers, &[], &sensitive_values);
    let ordinary = ordinary_values(req, ctx, &sensitive_values);
    let mut request = ResolvedRequest {
        method: send.method.to_ascii_uppercase(),
        url,
        headers,
        header_problem,
        body: match send.body {
            None => Body::None,
            Some(ScriptBody::Text(text)) => Body::Text(text),
            Some(ScriptBody::Bytes(bytes)) => Body::Bytes(bytes),
        },
        settings: Settings {
            timeout: send.timeout,
            follow_redirects: true,
            max_redirects: 21,
            forward_authorization_header: false,
            encode_url: false,
            omit_headers: Vec::new(),
            verify_tls: None,
            http_version: None,
            disable_cookies: false,
        },
        warnings: Vec::new(),
        sensitive_values,
        secret_host,
        // The script's URL is runtime text, so a host holding a secret is never quoted in errors.
        url_text: url_text.clone(),
        parsed_url,
        ordinary,
        url_mask: UrlMask::default(),
        template_host: match secret_host {
            true => "<redacted>".to_owned(),
            false => template_host(&url_text).to_owned(),
        },
        files: Vec::new(),
        file_scope: ctx.file_scope(),
        network,
        send_auth: None,
        auth_secrets: Vec::new(),
        derived: Vec::new(),
        graphql: false,
    };
    request.trace_url();
    Ok(request)
}

// A bad proxy or host override fails every request of the collection, so its error says where
// to fix it rather than skipping the entry and sending somewhere the person did not intend.
fn set_in_collection(e: ResolveError) -> ResolveError {
    const WHERE: &str = " (set in the collection's Network settings, opencollection.yml)";
    match e {
        ResolveError::InvalidProxy { reason } => ResolveError::InvalidProxy {
            reason: reason + WHERE,
        },
        ResolveError::InvalidHostOverride {
            host,
            address,
            reason,
        } => ResolveError::InvalidHostOverride {
            host,
            address,
            reason: reason + WHERE,
        },
        other => other,
    }
}

/// The request's proxy and client certificate. It runs after the host judgement, so proxy
/// credentials and the passphrase join `sensitive` too late to make the request host look secret.
/// Only substitutions into the proxy's protocol, host and port mark the proxy.
fn resolve_network(
    req: &RequestFile,
    ctx: &VarContext,
    (vars, generator): (&Vars, &RefCell<Generator>),
    names: &BTreeSet<String>,
    url: &str,
    sensitive: &mut Vec<String>,
) -> Result<RequestNetwork, ResolveError> {
    let address = ctx.tracker(names.clone());
    let extras = ctx.tracker(names.clone());
    // Every text the send expands is kept as it came out, so the check can confirm its own
    // view of the settings matches what is actually used.
    let actual: RefCell<BTreeMap<String, String>> = RefCell::default();
    let expand = |tracker: &Tracker, text: &str| {
        let value = interpolate_tracked(text, vars, Some(tracker), generator)?;
        actual.borrow_mut().insert(text.to_owned(), value.clone());
        Ok::<String, ResolveError>(value)
    };
    let block = ctx.network();
    let mut secrets = Vec::new();
    let proxy = match &block.proxy {
        CollectionProxy::Inherit => RequestProxy::Inherit,
        CollectionProxy::Off => RequestProxy::Off,
        CollectionProxy::Custom(config) => {
            let mut proxy = ResolvedProxy::new(
                &expand(&address, &config.protocol)?,
                &expand(&address, &config.hostname)?,
                &expand(&address, &config.port)?,
            )
            .map_err(set_in_collection)?;
            if let Some(auth) = &config.auth {
                let username = expand(&extras, &auth.username)?;
                let password = expand(&extras, &auth.password)?;
                secrets.extend([username.clone(), password.clone()]);
                proxy = proxy.with_credentials(username, password);
            }
            let bypass = expand(&extras, &config.bypass)?;
            RequestProxy::Custom { proxy, bypass }
        }
    };
    // Disabled entries are skipped unexpanded; the first whose domain matches is the only one
    // whose paths and passphrase are expanded.
    let mut certificate = None;
    let mut chosen = None;
    let mut choice = DomainChoice::new(url);
    for (index, cert) in block
        .certificates
        .iter()
        .enumerate()
        .filter(|(_, c)| c.enabled)
    {
        let domain = expand(&extras, &cert.domain)?;
        if !choice.matches(&domain)? {
            continue;
        }
        // Certificates the caller passed in name files on its own authority, not the collection's.
        let scope = if ctx.is_option_certificate(index) {
            FileScope::new(ctx.root(), FileAccess::Anywhere)
        } else {
            ctx.file_scope()
        };
        let path = |written: &String| -> Result<CertPath, ResolveError> {
            let given = PathBuf::from(expand(&extras, written)?);
            Ok(CertPath {
                read: ctx.root().join(&given),
                written: written.clone(),
                given,
                scope: scope.clone(),
            })
        };
        let files = match &cert.kind {
            CertificateKind::Pem {
                certificate,
                private_key,
            } => CertificateFiles::Pem {
                certificate: path(certificate)?,
                private_key: path(private_key)?,
            },
            CertificateKind::Pkcs12 { file } => CertificateFiles::Pkcs12 { file: path(file)? },
        };
        let passphrase = expand(&extras, &cert.passphrase)?;
        secrets.push(passphrase.clone());
        certificate = Some(ResolvedCertificate::new(domain, files, passphrase));
        chosen = Some(index);
        break;
    }
    let host_overrides =
        resolve_host_overrides(&block.host_overrides, |text| expand(&extras, text))
            .map_err(set_in_collection)?;
    let address = address.into_values();
    let ordinary = ordinary_values(req, ctx, &address);
    let ordinary_proxy = address.iter().all(|value| ordinary.contains(value));
    let secret_in_proxy = !address.is_empty();
    let found = address.into_iter().chain(extras.into_values());
    for value in found.chain(secrets) {
        if !value.is_empty() && !sensitive.contains(&value) {
            sensitive.push(value);
        }
    }
    Ok(RequestNetwork {
        proxy,
        certificate,
        secret_in_proxy,
        ordinary_proxy,
        host_overrides,
        basis: Some(std::sync::Arc::new(NetworkBasis::new(
            ctx,
            vars,
            url,
            chosen,
            &actual.into_inner(),
        ))),
    })
}

/// URL text as WHATWG reads it, for comparison: ends trimmed of C0 controls and spaces, tabs
/// and newlines removed, lowercased.
fn url_normal(text: &str) -> String {
    text.trim_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect::<String>()
        .to_lowercase()
}

/// Where WHATWG finds the host in raw `url`: `(host, authority end)` as byte ranges, mirroring
/// its special-scheme rule that any run of `/` and `\` follows the colon. `None` with no authority.
pub(crate) fn host_bounds(url: &str) -> Option<(std::ops::Range<usize>, usize)> {
    let colon = url.find(':')?;
    let mut scheme = url[..colon].chars();
    let valid = scheme.next().is_some_and(|c| c.is_ascii_alphabetic())
        && scheme.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'));
    if !valid {
        return None;
    }
    let scheme = &url[..colon];
    let after = &url[colon + 1..];
    let file = scheme.eq_ignore_ascii_case("file");
    let special = file
        || ["http", "https", "ws", "wss", "ftp"]
            .iter()
            .any(|s| scheme.eq_ignore_ascii_case(s));
    let start = if special && !file {
        url.len() - after.trim_start_matches(['/', '\\']).len()
    } else {
        let mut chars = after.chars();
        let slash = |c: Option<char>| matches!(c, Some('/')) || (file && c == Some('\\'));
        if !(slash(chars.next()) && slash(chars.next())) {
            return None;
        }
        colon + 3
    };
    let delimiters: &[char] = if special {
        &['/', '?', '#', '\\']
    } else {
        &['/', '?', '#']
    };
    let end = url[start..]
        .find(delimiters)
        .map_or(url.len(), |i| start + i);
    // A file host has no userinfo; elsewhere the host follows the last `@`.
    let host_start = match url[start..end].rfind('@') {
        Some(at) if !file => start + at + 1,
        _ => start,
    };
    let host = &url[host_start..end];
    let host_end = if host.starts_with('[') {
        host.find(']').map_or(end, |i| host_start + i + 1)
    } else {
        host.find(':').map_or(end, |i| host_start + i)
    };
    Some((host_start..host_end, end))
}

/// Whether any occurrence of a non-empty sensitive value in `url` overlaps its host, so a value
/// cut by a delimiter still counts when only part of it lands in the host.
fn secret_reaches_host(url: &str, values: &[String]) -> bool {
    let url = url_normal(url);
    let Some((host, _)) = host_bounds(&url) else {
        return false;
    };
    values
        .iter()
        .map(|value| url_normal(value))
        .filter(|needle| !needle.is_empty())
        .any(|needle| {
            (0..host.end).any(|i| {
                url.is_char_boundary(i)
                    && url[i..].starts_with(&needle)
                    && i + needle.len() > host.start
            })
        })
}

/// The host as the template wrote it, for errors; the whole authority past any userinfo when
/// the host itself is empty (a path parameter may fill it).
fn template_host(url: &str) -> &str {
    match host_bounds(url) {
        Some((host, _)) if !host.is_empty() => &url[host],
        Some((host, end)) => &url[host.start..end],
        None => "",
    }
}

/// The oauth2 settings that apply to `req`, following the same inheritance as its auth.
/// `None` for any other auth, an unreadable flow or an auth error.
pub(crate) fn effective_oauth2(req: &RequestFile, ctx: &VarContext) -> Option<OAuth2Spec> {
    let defaults = ctx.defaults_for(req);
    let map = effective_auth(req.document().get(&[req.root_key(), "auth"]), &defaults).ok()??;
    if map.get("type").and_then(js::yaml_to_string).as_deref() != Some("oauth2") {
        return None;
    }
    OAuth2Spec::from_yaml(&Value::Mapping(map.clone()))
}

/// How one `auth` value reads before inheritance is followed.
enum AuthMode<'a> {
    None,
    Inherit,
    Apply(&'a Mapping),
}

/// Classifies an `auth` value; kinds Apinata cannot send are [`ResolveError::UnsupportedAuth`].
fn auth_mode(value: Option<&Value>) -> Result<AuthMode<'_>, ResolveError> {
    let unsupported = |kind: String| Err(ResolveError::UnsupportedAuth { kind });
    match value {
        None | Some(Value::Null) => Ok(AuthMode::None),
        Some(whole @ Value::Mapping(map)) => {
            let kind = map.get("type").and_then(js::yaml_to_string);
            match kind.as_deref() {
                Some(
                    "basic" | "bearer" | "apikey" | "digest" | "awsv4" | "oauth1" | "wsse" | "ntlm"
                    | "akamai-edgegrid" | "jwt" | "hawk" | "asap",
                ) => Ok(AuthMode::Apply(map)),
                // An oauth2 block without a known flow stays unsupported.
                Some("oauth2") if OAuth2Spec::from_yaml(whole).is_some() => {
                    Ok(AuthMode::Apply(map))
                }
                Some(other) => unsupported(other.to_owned()),
                None => unsupported("unknown".to_owned()),
            }
        }
        Some(other) => match js::yaml_to_string(other).as_deref() {
            Some("none") => Ok(AuthMode::None),
            Some("inherit") => Ok(AuthMode::Inherit),
            Some(kind) => unsupported(kind.to_owned()),
            None => unsupported("unknown".to_owned()),
        },
    }
}

/// The auth mapping that applies to a request whose own auth is `own`.
///
/// `inherit` takes the innermost folder with auth other than none or inherit, else the
/// collection's, where `inherit` also means none. Only the auth that applies is checked.
pub(crate) fn effective_auth<'a>(
    own: Option<&'a Value>,
    defaults: &Defaults<'a>,
) -> Result<Option<&'a Mapping>, ResolveError> {
    match auth_mode(own)? {
        AuthMode::None => return Ok(None),
        AuthMode::Apply(map) => return Ok(Some(map)),
        AuthMode::Inherit => {}
    }
    for folder in defaults.folders.iter().rev() {
        let auth = folder.get("auth");
        if is_pass_through(auth) {
            continue;
        }
        if let AuthMode::Apply(map) = auth_mode(auth)? {
            return Ok(Some(map));
        }
    }
    // At the collection level every pass-through form, a typeless mapping included, means none.
    let auth = defaults.collection.and_then(|block| block.get("auth"));
    if is_pass_through(auth) {
        return Ok(None);
    }
    match auth_mode(auth)? {
        AuthMode::Apply(map) => Ok(Some(map)),
        AuthMode::None | AuthMode::Inherit => Ok(None),
    }
}

/// The level an inherited auth comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AuthSource {
    /// The collection's `request.auth`, or no auth when it has none.
    Collection,
    /// The folder at this path.
    Folder(ItemPath),
}

/// The auth an item inherits and the level that supplies it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct InheritedAuth {
    auth: AuthSpec,
    source: AuthSource,
}

impl InheritedAuth {
    /// The inherited auth, with variables unresolved; `Unsupported` for a kind not modelled.
    pub fn auth(&self) -> &AuthSpec {
        &self.auth
    }

    /// The level that supplies the auth.
    pub fn source(&self) -> &AuthSource {
        &self.source
    }
}

impl Collection {
    /// The auth `item` (a request or a folder) gets from the levels above it, without
    /// resolving variables. Folders are skipped by the same pass-through rule as a send, and
    /// a collection without auth supplies `AuthSpec::None`. Never fails.
    pub fn inherited_auth(&self, item: &ItemPath) -> InheritedAuth {
        // Walk the folders innermost first; the root folder has no file and ends the walk.
        let mut level = item.parent();
        while let Some(path) = level.filter(|p| !p.is_root()) {
            let auth = self
                .folder(&path)
                .and_then(|f| f.document())
                .and_then(|doc| doc.get(&["request", "auth"]));
            if !is_pass_through(auth) {
                return InheritedAuth {
                    auth: AuthSpec::from_yaml(auth),
                    source: AuthSource::Folder(path),
                };
            }
            level = path.parent();
        }
        let auth = self.file().document().get(&["request", "auth"]);
        InheritedAuth {
            auth: if is_pass_through(auth) {
                AuthSpec::None
            } else {
                AuthSpec::from_yaml(auth)
            },
            source: AuthSource::Collection,
        }
    }
}

/// The level an inherited header comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HeaderSource {
    /// The collection's `request.headers`.
    Collection,
    /// The folder at this path.
    Folder(ItemPath),
}

/// One header an item inherits, with the level that supplies it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct InheritedHeader {
    name: String,
    value: String,
    source: HeaderSource,
    shadowed: bool,
}

impl InheritedHeader {
    /// The header name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The raw value, with variables unresolved.
    pub fn value(&self) -> &str {
        &self.value
    }

    /// The level that supplies the header.
    pub fn source(&self) -> &HeaderSource {
        &self.source
    }

    /// Whether an inner folder or one of the request's `own` rows replaces this header.
    pub fn overridden(&self, own: &[KeyValue]) -> bool {
        self.shadowed
            || own
                .iter()
                .any(|kv| kv.enabled && kv.name.eq_ignore_ascii_case(&self.name))
    }
}

impl Collection {
    /// The headers `item` inherits from the collection and its folders, outermost first.
    pub fn inherited_headers(&self, item: &ItemPath) -> Vec<InheritedHeader> {
        // Layers outermost first: the collection, then each folder down to the item's parent.
        let mut folders = Vec::new();
        let mut level = item.parent();
        while let Some(path) = level.filter(|p| !p.is_root()) {
            level = path.parent();
            folders.push(path);
        }
        let mut layers = vec![(
            HeaderSource::Collection,
            self.file().document().get(&["request", "headers"]),
        )];
        for path in folders.into_iter().rev() {
            let rows = self
                .folder(&path)
                .and_then(|f| f.document())
                .and_then(|doc| doc.get(&["request", "headers"]));
            layers.push((HeaderSource::Folder(path), rows));
        }
        let merged: Vec<(HeaderSource, Vec<(String, String)>)> = layers
            .into_iter()
            .map(|(source, rows)| {
                let mut merged = Vec::new();
                if let Some(rows) = rows {
                    merge_raw_headers(&mut merged, rows);
                }
                (source, merged)
            })
            .collect();
        // The send folds names that differ only in case, so a later row of any case shadows.
        let mut out = Vec::new();
        for (i, (source, rows)) in merged.iter().enumerate() {
            for (j, (name, value)) in rows.iter().enumerate() {
                let later = |n: &String| n.eq_ignore_ascii_case(name);
                let shadowed = rows[j + 1..].iter().any(|(n, _)| later(n))
                    || merged[i + 1..]
                        .iter()
                        .any(|(_, inner)| inner.iter().any(|(n, _)| later(n)));
                out.push(InheritedHeader {
                    name: name.clone(),
                    value: value.clone(),
                    source: source.clone(),
                    shadowed,
                });
            }
        }
        out
    }
}

/// Whether an inherited auth defers to the next level up (or, at the collection, means none):
/// missing, `none`, `inherit`, or a mapping without a `type`, which Bruno reads as mode none.
pub(crate) fn is_pass_through(auth: Option<&Value>) -> bool {
    match auth {
        None | Some(Value::Null) => true,
        Some(Value::Mapping(map)) => map.get("type").is_none(),
        Some(value) => matches!(
            js::yaml_to_string(value).as_deref(),
            Some("none" | "inherit")
        ),
    }
}

/// The enabled headers of the collection, folder and request levels, merged outermost first
/// and not interpolated.
pub(crate) fn raw_headers(req: &RequestFile, defaults: &Defaults<'_>) -> Vec<(String, String)> {
    let layers = defaults
        .collection
        .and_then(|block| block.get("headers"))
        .into_iter()
        .chain(
            defaults
                .folders
                .iter()
                .filter_map(|block| block.get("headers")),
        )
        .chain(req.document().get(&[req.root_key(), req.headers_key()]));
    let mut raw = Vec::new();
    for rows in layers {
        merge_raw_headers(&mut raw, rows);
    }
    raw
}

/// Adds one raw `headers` list to `headers` as Bruno's `mergeHeaders` does: names match
/// exactly, and a repeated name takes the new value in place. Disabled rows and empty names
/// are skipped.
fn merge_raw_headers(headers: &mut Vec<(String, String)>, rows: &Value) {
    let Value::Sequence(rows) = rows else {
        return;
    };
    for row in rows {
        if js::is_disabled(row) {
            continue;
        }
        let name = text(row.get("name"));
        if name.is_empty() {
            continue;
        }
        let value = text(row.get("value"));
        match headers.iter_mut().find(|(existing, _)| *existing == name) {
            Some(slot) => slot.1 = value,
            None => headers.push((name, value)),
        }
    }
}

/// Sets a header as axios does: an existing name, in any case, keeps its spelling and position
/// and takes the new value. Returns the index written.
fn set_header(headers: &mut Vec<(String, String)>, name: String, value: String) -> usize {
    match headers
        .iter()
        .position(|(existing, _)| existing.eq_ignore_ascii_case(&name))
    {
        Some(i) => {
            headers[i].1 = value;
            i
        }
        None => {
            headers.push((name, value));
            headers.len() - 1
        }
    }
}

/// The bearer or header apikey auth as a raw header, as `apply_auth` would set it before
/// interpolation; an apikey with an empty raw key or value sets none.
fn header_auth(auth: &Mapping) -> Option<(String, String)> {
    match auth.get("type").and_then(js::yaml_to_string).as_deref() {
        Some("bearer") => Some((
            "Authorization".to_owned(),
            format!("Bearer {}", text(auth.get("token"))),
        )),
        Some("apikey") => {
            let placement = auth.get("placement").and_then(js::yaml_to_string);
            let (key, value) = (text(auth.get("key")), text(auth.get("value")));
            (placement.as_deref() == Some("header") && !key.is_empty() && !value.is_empty())
                .then_some((key, value))
        }
        _ => None,
    }
}

/// What an oauth2 auth added to a resolve.
struct PlacedToken {
    /// The values to hide: the settings' secrets, then the token when one was placed.
    secrets: Vec<String>,
    /// Whether the placed token has expired.
    expired: bool,
    /// The token placed; `None` when placement was skipped.
    token: Option<String>,
    /// The settings as written and as expanded, to check for hidden characters.
    fields: Box<TokenFields>,
}

/// An oauth2 auth's settings as the file wrote them and as a token request sends them.
struct TokenFields {
    spec: OAuth2Spec,
    cfg: TokenConfig,
}

/// Puts the cached token of an oauth2 `auth` in the header or query parameter its settings
/// name, or returns `None` for any other auth. With [`TokenMode::Skip`] the settings are
/// still read, so their secrets are hidden, and no token is looked up.
fn place_oauth2_token(
    auth: &Mapping,
    req: &RequestFile,
    ctx: &VarContext,
    headers: &mut Vec<(String, String)>,
    url: &mut Url,
    mode: TokenMode,
) -> Result<Option<PlacedToken>, ResolveError> {
    if auth.get("type").and_then(js::yaml_to_string).as_deref() != Some("oauth2") {
        return Ok(None);
    }
    let Some(spec) = OAuth2Spec::from_yaml(&Value::Mapping(auth.clone())) else {
        return Err(ResolveError::UnsupportedAuth {
            kind: "oauth2".to_owned(),
        });
    };
    let mut cfg = TokenConfig::new(&spec, req, ctx).map_err(|e| match e {
        OAuth2Error::Resolve(e) => e,
        OAuth2Error::MissingField { field } => ResolveError::OAuth2MissingField { field },
        _ => ResolveError::UnsupportedAuth {
            kind: "oauth2".to_owned(),
        },
    })?;
    let secrets = std::mem::take(&mut cfg.secrets);
    if mode == TokenMode::Skip {
        return Ok(Some(PlacedToken {
            secrets,
            expired: false,
            token: None,
            fields: Box::new(TokenFields { spec, cfg }),
        }));
    }
    let no_token = || ResolveError::OAuth2NoToken {
        credentials_id: cfg.credentials_id.clone(),
    };
    let entry = ctx
        .oauth2_tokens()
        .lookup(&cfg.key(ctx), &cfg.fingerprint())
        .ok_or_else(no_token)?;
    let field = match cfg.source {
        TokenSource::IdToken => "id_token",
        _ => "access_token",
    };
    let token = entry
        .field(field)
        .filter(|t| !t.is_empty())
        .ok_or_else(no_token)?
        .to_owned();
    match &cfg.placement {
        TokenPlacement::Header { prefix } => {
            let value = format!("{prefix} {token}").trim().to_owned();
            set_header(headers, "Authorization".to_owned(), value);
        }
        TokenPlacement::Query { key } => set_query_param(url, key, &token),
        TokenPlacement::Unset => {
            set_header(headers, "Authorization".to_owned(), token.clone());
        }
    }
    let expired = entry.has_lapsed(SystemTime::now());
    let mut secrets = secrets;
    secrets.push(token.clone());
    Ok(Some(PlacedToken {
        secrets,
        expired,
        token: Some(token),
        fields: Box::new(TokenFields { spec, cfg }),
    }))
}

/// Signs the token of a jwt `auth` and puts it in the header or query parameter its settings
/// name. Returns the values to hide (the secret, inline key text and token) and the token, or
/// `None` for any other auth. Every field is expanded before any check, so a variable error wins.
/// The text of the key file the request wrote as `written`, which expanded to `path`. A path
/// outside the collection is `Err(Ok(..))` with the written path; a read failure `Err(Err(..))`.
fn read_key_file(
    files: &FileScope,
    written: &str,
    path: &str,
) -> Result<String, Result<ResolveError, std::io::Error>> {
    let bytes = files.read(Path::new(path)).map_err(|e| match e {
        FileReadError::Outside => Ok(ResolveError::FileOutsideCollection {
            path: PathBuf::from(written),
        }),
        FileReadError::Io(e) => Err(e),
    })?;
    String::from_utf8(bytes)
        .map_err(|e| Err(std::io::Error::new(std::io::ErrorKind::InvalidData, e)))
}

fn place_jwt_token(
    auth: &Mapping,
    scope: &Scope,
    files: &FileScope,
    headers: &mut Vec<(String, String)>,
    url: &mut Url,
) -> Result<Option<(Vec<String>, String)>, ResolveError> {
    if auth.get("type").and_then(js::yaml_to_string).as_deref() != Some("jwt") {
        return Ok(None);
    }
    let fail = |reason: String| ResolveError::Jwt { reason };
    let spec = JwtSpec::from_yaml(&Value::Mapping(auth.clone()));
    // Both families' keys are expanded even though one is used, so a check names every variable.
    let algorithm = scope.expand(spec.algorithm.as_str())?;
    let header_text = scope.expand(&spec.headers)?;
    let payload = scope.expand(&spec.payload)?;
    let expires = scope.expand(&spec.expires_in)?;
    let secret = scope.expand(&spec.secret)?;
    let private_key = match &spec.private_key {
        Some(key) => Some((key.kind, scope.expand(&key.value)?)),
        None => None,
    };
    let prefix = scope.expand(spec.header_prefix.as_deref().unwrap_or("Bearer"))?;
    let query_key = scope.expand(&spec.query_param_key)?;
    let mut secrets = Vec::new();
    if !secret.is_empty() {
        secrets.push(secret.clone());
    }
    if let Some((OAuth1KeyKind::Text, text)) = &private_key
        && !text.is_empty()
    {
        secrets.push(text.clone());
    }
    // Only the key the algorithm uses is decoded or opened, so a stale file is never read.
    let key = if JwtAlgorithm::parse(&algorithm).uses_secret() {
        let bytes = if spec.secret_base64 {
            STANDARD
                .decode(secret.trim())
                .or_else(|_| URL_SAFE_NO_PAD.decode(secret.trim()))
                .map_err(|_| fail("the secret is not valid base64".to_owned()))?
        } else {
            secret.into_bytes()
        };
        jwt_auth::Key::Secret(bytes)
    } else {
        let pem = match private_key {
            Some((_, value)) if value.is_empty() => String::new(),
            // Inline text may carry its line breaks as literal `\n`, as a one-line field must.
            Some((OAuth1KeyKind::Text, text)) => text.replace("\\n", "\n"),
            Some((_, path)) => {
                let written = spec.private_key.as_ref().map_or("", |k| k.value.as_str());
                read_key_file(files, written, &path).map_err(|e| {
                    e.unwrap_or_else(|e| {
                        fail(format!("cannot read the private key file `{written}`: {e}"))
                    })
                })?
            }
            None => String::new(),
        };
        jwt_auth::Key::Pem(pem)
    };
    let expires_in = match expires.trim() {
        "" => None,
        n => Some(
            n.parse::<u64>()
                .map_err(|_| fail("expiresIn is not a whole number of seconds".to_owned()))?,
        ),
    };
    let claims = jwt_auth::Claims {
        algorithm: &algorithm,
        headers: &header_text,
        payload: &payload,
        expires_in,
    };
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let token = jwt_auth::token(&claims, &key, now).map_err(fail)?;
    match &spec.placement {
        JwtPlacement::Header => {
            let value = format!("{prefix} {token}").trim().to_owned();
            set_header(headers, "Authorization".to_owned(), value);
        }
        JwtPlacement::Query => {
            let key = if query_key.is_empty() {
                "token"
            } else {
                &query_key
            };
            set_query_param(url, key, &token);
        }
        other => return Err(fail(format!("unknown placement `{}`", other.as_str()))),
    }
    secrets.push(token.clone());
    Ok(Some((secrets, token)))
}

/// Signs the token of an asap `auth` and sends it as `Authorization: Bearer`. Returns the
/// values to hide (the key as written and as PEM, and the token) and the token, or `None` for
/// any other auth. Every field is expanded before any check, so a variable error wins.
fn place_asap_token(
    auth: &Mapping,
    scope: &Scope,
    headers: &mut Vec<(String, String)>,
) -> Result<Option<(Vec<String>, String)>, ResolveError> {
    if auth.get("type").and_then(js::yaml_to_string).as_deref() != Some("asap") {
        return Ok(None);
    }
    let mut spec = AsapSpec::from_yaml(&Value::Mapping(auth.clone()));
    for value in [
        &mut spec.algorithm,
        &mut spec.issuer,
        &mut spec.audience,
        &mut spec.key_id,
        &mut spec.subject,
        &mut spec.expires_in,
        &mut spec.additional_claims,
        &mut spec.private_key,
    ] {
        *value = scope.expand(value)?;
    }
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let fields = jwt_auth::Asap {
        algorithm: &spec.algorithm,
        issuer: &spec.issuer,
        audience: &spec.audience,
        key_id: &spec.key_id,
        subject: &spec.subject,
        expires_in: &spec.expires_in,
        additional_claims: &spec.additional_claims,
        private_key: &spec.private_key,
    };
    let jti = uuid::Uuid::new_v4().to_string();
    let signed =
        jwt_auth::asap_token(&fields, now, &jti).map_err(|reason| ResolveError::Asap { reason })?;
    set_header(
        headers,
        "Authorization".to_owned(),
        format!("Bearer {}", signed.token),
    );
    let secrets = vec![spec.private_key, signed.pem, signed.token.clone()];
    Ok(Some((secrets, signed.token)))
}

/// An auth input that is sent encoded, kept as resolved and as written so it can be checked
/// for hidden characters. `field` names it in a warning; its text never appears in one.
struct AuthInput {
    field: &'static str,
    resolved: String,
    written: String,
}

/// Applies basic, bearer or apikey auth with its fields interpolated; bearer and header apikey
/// only when `with_headers`, since otherwise the headers already carry them. Returns the
/// inputs no header shows as typed: basic auth's two and a query apikey's two.
fn apply_auth(
    auth: &Mapping,
    scope: &Scope,
    headers: &mut Vec<(String, String)>,
    url: &mut Url,
    with_headers: bool,
) -> Result<Vec<AuthInput>, ResolveError> {
    let field = |key: &str| scope.expand(&text(auth.get(key)));
    let input = |field: &'static str, key: &str| -> Result<AuthInput, ResolveError> {
        let written = text(auth.get(key));
        Ok(AuthInput {
            field,
            resolved: scope.expand(&written)?,
            written,
        })
    };
    match auth.get("type").and_then(js::yaml_to_string).as_deref() {
        Some("basic") => {
            let username = input("username of basic auth", "username")?;
            let password = input("password of basic auth", "password")?;
            let credentials = format!("{}:{}", username.resolved, password.resolved);
            let value = format!("Basic {}", STANDARD.encode(credentials));
            set_header(headers, "Authorization".to_owned(), value);
            return Ok(vec![username, password]);
        }
        Some("bearer") if with_headers => {
            let value = format!("Bearer {}", field("token")?);
            set_header(headers, "Authorization".to_owned(), value);
        }
        Some("apikey") => {
            // Bruno tests the raw key, and axios drops a header whose raw value was empty; a key
            // that interpolates to empty names nothing either.
            if text(auth.get("key")).is_empty() {
                return Ok(Vec::new());
            }
            let placement = auth.get("placement").and_then(js::yaml_to_string);
            match placement.as_deref() {
                Some("header") if with_headers && !text(auth.get("value")).is_empty() => {
                    let key = field("key")?;
                    if !key.is_empty() {
                        set_header(headers, key, field("value")?);
                    }
                }
                Some("query") => {
                    let key = input("API key name", "key")?;
                    if !key.resolved.is_empty() {
                        let value = input("API key value", "value")?;
                        set_query_param(url, &key.resolved, &value.resolved);
                        return Ok(vec![key, value]);
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
    Ok(Vec::new())
}

/// The per-hop auth of a digest, awsv4, oauth1, wsse, ntlm, akamai-edgegrid or hawk `auth`, its fields
/// interpolated. Digest needs a non-blank username and password. SigV4 takes its keys from a
/// named profile when it can be read (pushing them to `secrets`), infers its scope from `url`'s
/// host, and is `None` with [`Warning::AwsV4Unsigned`] when a key or the service stays blank.
/// OAuth 1.0 and WSSE always sign, and NTLM carries its three fields as they are (blanks
/// included); EdgeGrid and Hawk fail with [`ResolveError::EdgeGrid`] and [`ResolveError::Hawk`]
/// when they cannot.
fn per_hop_auth(
    auth: &Mapping,
    scope: &Scope,
    url: &Url,
    ctx: &VarContext,
    warnings: &mut Vec<Warning>,
    secrets: &mut Vec<String>,
) -> Result<Option<SendAuth>, ResolveError> {
    let field = |key: &str| scope.expand(&text(auth.get(key)));
    let blank = |value: &str| value.trim().is_empty();
    match auth.get("type").and_then(js::yaml_to_string).as_deref() {
        Some("digest") => {
            let (username, password) = (field("username")?, field("password")?);
            Ok((!blank(&username) && !blank(&password))
                .then_some(SendAuth::Digest { username, password }))
        }
        Some("awsv4") => {
            let mut access_key_id = field("accessKeyId")?;
            let mut secret_access_key = field("secretAccessKey")?;
            let mut session_token = field("sessionToken")?;
            let (service, region) = (field("service")?, field("region")?);
            let profile = field("profileName")?;
            let mut profile_unavailable = false;
            if !blank(&profile) {
                match profile_keys(&ctx.aws_shared_files(), profile.trim()) {
                    Some((access, secret, token)) => {
                        secrets.extend([access.clone(), secret.clone(), token.clone()]);
                        (access_key_id, secret_access_key, session_token) = (access, secret, token);
                    }
                    None => profile_unavailable = true,
                }
            }
            // A blank service or region is inferred from the host, as the signer would.
            let given = |value: &str| {
                if blank(value) {
                    String::new()
                } else {
                    value.to_owned()
                }
            };
            let (service, region) = infer_scope(
                url.host_str().unwrap_or_default(),
                &given(&service),
                &given(&region),
            );
            let signed = !blank(&access_key_id) && !blank(&secret_access_key) && !blank(&service);
            // Pushed in variant order, which `warnings()` promises.
            if !signed {
                warnings.push(Warning::AwsV4Unsigned);
            }
            if profile_unavailable {
                warnings.push(Warning::AwsProfileUnavailable);
            }
            Ok(signed.then_some(SendAuth::AwsV4(SigV4 {
                access_key_id,
                secret_access_key,
                session_token,
                service,
                region,
            })))
        }
        Some("oauth1") => {
            let spec = OAuth1Spec::from_yaml(&Value::Mapping(auth.clone()));
            let signer = oauth1_signer(&spec, scope, &ctx.file_scope(), secrets)?;
            Ok(Some(SendAuth::OAuth1(Box::new(signer))))
        }
        Some("wsse") => {
            let (username, password) = (field("username")?, field("password")?);
            secrets.push(password.clone());
            Ok(Some(SendAuth::Wsse { username, password }))
        }
        Some("ntlm") => {
            let (username, password) = (field("username")?, field("password")?);
            let domain = field("domain")?;
            secrets.push(password.clone());
            Ok(Some(SendAuth::Ntlm {
                username,
                password,
                domain,
            }))
        }
        Some("akamai-edgegrid") => {
            // Every string is expanded before the signer's checks, so a variable error wins.
            let mut spec = EdgeGridSpec::from_yaml(&Value::Mapping(auth.clone()));
            for value in [
                &mut spec.access_token,
                &mut spec.client_token,
                &mut spec.client_secret,
                &mut spec.nonce,
                &mut spec.timestamp,
                &mut spec.base_url,
                &mut spec.headers_to_sign,
            ] {
                *value = scope.expand(value)?;
            }
            let signer = edgegrid::Signer::new(&spec, url)
                .map_err(|reason| ResolveError::EdgeGrid { reason })?;
            secrets.extend([spec.access_token, spec.client_token, spec.client_secret]);
            Ok(Some(SendAuth::EdgeGrid(Box::new(signer))))
        }
        Some("hawk") => {
            // Every string is expanded before the signer's checks, so a variable error wins.
            let mut spec = HawkSpec::from_yaml(&Value::Mapping(auth.clone()));
            for value in [
                &mut spec.auth_id,
                &mut spec.auth_key,
                &mut spec.algorithm,
                &mut spec.ext,
                &mut spec.app,
                &mut spec.dlg,
                &mut spec.nonce,
                &mut spec.timestamp,
            ] {
                *value = scope.expand(value)?;
            }
            let signer =
                hawk::Signer::new(&spec).map_err(|reason| ResolveError::Hawk { reason })?;
            secrets.push(spec.auth_key);
            Ok(Some(SendAuth::Hawk(Box::new(signer))))
        }
        _ => Ok(None),
    }
}

/// The signer for `spec`, every field interpolated. The secrets and inline key text are pushed
/// to `secrets`. Fails on an unknown method or placement, then on a missing or unreadable RSA key;
/// the key is read only for an RSA method, a relative file path under `root`.
fn oauth1_signer(
    spec: &OAuth1Spec,
    scope: &Scope,
    files: &FileScope,
    secrets: &mut Vec<String>,
) -> Result<oauth1::Signer, ResolveError> {
    let field = |value: &Option<String>| scope.expand(value.as_deref().unwrap_or_default());
    let fail = |reason: String| Err(ResolveError::OAuth1 { reason });
    let consumer_secret = field(&spec.consumer_secret)?;
    let token_secret = field(&spec.access_token_secret)?;
    secrets.extend([consumer_secret.clone(), token_secret.clone()]);
    let mut signer = oauth1::Signer {
        consumer_key: field(&spec.consumer_key)?,
        consumer_secret,
        token: field(&spec.access_token)?,
        token_secret,
        callback: field(&spec.callback_url)?,
        verifier: field(&spec.verifier)?,
        method: oauth1::SignatureMethod::HmacSha1,
        key: None,
        timestamp: field(&spec.timestamp)?,
        nonce: field(&spec.nonce)?,
        version: scope.expand(&spec.version)?,
        realm: field(&spec.realm)?,
        placement: oauth1::Placement::Header,
        include_body_hash: spec.include_body_hash,
    };
    use OAuth1SignatureMethod as M;
    use oauth1::SignatureMethod as S;
    signer.method =
        match OAuth1SignatureMethod::parse(&scope.expand(spec.signature_method.as_str())?) {
            M::HmacSha1 => S::HmacSha1,
            M::HmacSha256 => S::HmacSha256,
            M::HmacSha512 => S::HmacSha512,
            M::RsaSha1 => S::RsaSha1,
            M::RsaSha256 => S::RsaSha256,
            M::RsaSha512 => S::RsaSha512,
            M::Plaintext => S::Plaintext,
            other => return fail(format!("unknown signature method `{}`", other.as_str())),
        };
    signer.placement = match OAuth1Placement::parse(&scope.expand(spec.placement.as_str())?) {
        OAuth1Placement::Header => oauth1::Placement::Header,
        OAuth1Placement::Query => oauth1::Placement::Query,
        OAuth1Placement::Body => oauth1::Placement::Body,
        other => return fail(format!("unknown placement `{}`", other.as_str())),
    };
    secrets.extend(signer.sensitive_forms());
    if !signer.method.is_rsa() {
        return Ok(signer);
    }
    // Only RSA reads the key, so a stale one under another method is never expanded.
    let key = match &spec.private_key {
        Some(key) => Some((key.kind, scope.expand(&key.value)?)),
        None => None,
    };
    let pem = match key {
        Some((_, value)) if value.is_empty() => None,
        // Inline text may carry its line breaks as literal `\n`, as a one-line field must.
        Some((OAuth1KeyKind::Text, text)) => {
            secrets.push(text.clone());
            Some(text.replace("\\n", "\n"))
        }
        Some((_, path)) => {
            let written = spec.private_key.as_ref().map_or("", |k| k.value.as_str());
            match read_key_file(files, written, &path) {
                Ok(pem) => Some(pem),
                Err(Err(e)) => {
                    return fail(format!("cannot read the private key file `{written}`: {e}"));
                }
                Err(Ok(outside)) => return Err(outside),
            }
        }
        None => None,
    };
    let Some(pem) = pem else {
        return fail(format!("{} needs a private key", signer.method.name()));
    };
    use rsa::pkcs1::DecodeRsaPrivateKey;
    use rsa::pkcs8::DecodePrivateKey;
    let parsed = rsa::PrivateKey::from_pkcs8_pem(pem.trim())
        .or_else(|_| rsa::PrivateKey::from_pkcs1_pem(pem.trim()));
    match parsed {
        Ok(key) => signer.key = Some(key),
        Err(_) => {
            return fail(
                "the private key is not an RSA private key in PEM (PKCS#1 or PKCS#8)".to_owned(),
            );
        }
    }
    Ok(signer)
}

/// A scalar field as text; a missing or non-scalar field is empty.
fn text(value: Option<&Value>) -> String {
    value.and_then(js::yaml_to_string).unwrap_or_default()
}

/// A body whose kind is known to be sendable, with its fields still raw.
#[derive(Clone)]
enum BodySpec {
    None,
    Text {
        data: String,
        json: bool,
        content_type: &'static str,
    },
    Form(Value),
    Multipart(Value),
    /// The selected entry's raw `filePath` and `contentType`, if any entry is selected.
    File(Option<(String, String)>),
    /// The raw query and the decommented variables text, `{}` when that is empty.
    Graphql {
        query: String,
        variables: String,
    },
    /// A body a script gave a GraphQL request, as the script value: text is expanded, and an
    /// object has its `query` and `variables` text expanded and the variables text parsed.
    GraphqlData(serde_json::Value),
}

/// What a body was rendered from, kept for the hidden-character check.
enum WrittenBody {
    /// Nothing is checked: no body, or a file whose bytes are not read at resolve.
    None,
    /// The templates a text body was expanded from; a GraphQL body has two.
    Text([String; 2]),
    /// The name and value each form field was expanded from, one pair per field sent.
    Form(Vec<(String, String)>),
    /// One entry per multipart part sent.
    Multipart(Vec<WrittenPart>),
}

/// What one multipart part was rendered from.
struct WrittenPart {
    /// The text value or the file path as written.
    value: String,
    /// A file part's path as interpolated, before it is trimmed and joined to the root.
    path: Option<String>,
}

/// The `Content-Type` a body asks for.
enum ContentType {
    None,
    /// Sent unless the user set a `Content-Type` header.
    Default(&'static str),
    /// Replaces any user `Content-Type` value, even when empty.
    Forced(String),
}

/// Classifies `http.body`; kinds Apinata cannot send are [`ResolveError::UnsupportedBody`].
fn body_spec(body: Option<&Value>) -> Result<BodySpec, ResolveError> {
    let unsupported = |kind: &str| {
        Err(ResolveError::UnsupportedBody {
            kind: kind.to_owned(),
        })
    };
    let map = match body {
        None | Some(Value::Null) => return Ok(BodySpec::None),
        Some(Value::Sequence(_)) => return unsupported("variants"),
        Some(Value::Mapping(map)) => map,
        Some(_) => return unsupported("unknown"),
    };
    let data = map.get("data");
    let text_body = |json, content_type| BodySpec::Text {
        data: text(data),
        json,
        content_type,
    };
    match map.get("type").and_then(js::yaml_to_string).as_deref() {
        Some("json") if text(data).is_empty() => Ok(BodySpec::None),
        Some("json") => Ok(text_body(true, "application/json")),
        Some("text") => Ok(text_body(false, "text/plain")),
        Some("xml") => Ok(text_body(false, "application/xml")),
        Some("sparql") => Ok(text_body(false, "application/sparql-query")),
        Some("form-urlencoded") => Ok(BodySpec::Form(data.cloned().unwrap_or(Value::Null))),
        Some("multipart-form") => Ok(BodySpec::Multipart(data.cloned().unwrap_or(Value::Null))),
        Some("file") => Ok(BodySpec::File(selected_file(data))),
        Some(kind) => unsupported(kind),
        None => unsupported("unknown"),
    }
}

/// Reads `graphql.body`. Variables are decommented now, before scripts run, so a placeholder
/// inside a comment is never expanded. Empty raw text means `{}`, but text that decomments to
/// nothing stays empty and fails to parse.
fn graphql_spec(body: Option<&Value>) -> BodySpec {
    let field = |key| text(body.and_then(|b| b.get(key)));
    let raw = field("variables");
    BodySpec::Graphql {
        query: field("query"),
        variables: decomment(if raw.is_empty() { "{}" } else { &raw }),
    }
}

/// Sends a GraphQL body. Text is expanded like a text body; an object has its string `query`
/// and `variables` expanded separately, and the variables text parsed only after expansion.
fn render_graphql(
    data: serde_json::Value,
    scope: &Scope,
) -> Result<(Body, ContentType, WrittenBody), ResolveError> {
    let content_type = ContentType::Default("application/json");
    let mut written = [String::new(), String::new()];
    let mut object = match data {
        serde_json::Value::Object(object) => object,
        // Expanded, unlike the reference, so a literal `{{x}}` is never sent.
        serde_json::Value::String(text) => {
            let body = Body::Text(scope.expand(&text)?);
            written[0] = text;
            return Ok((body, content_type, WrittenBody::Text(written)));
        }
        serde_json::Value::Null => {
            return Ok((Body::Text(String::new()), content_type, WrittenBody::None));
        }
        other => {
            let body = Body::Text(js::stringify(&other));
            return Ok((body, content_type, WrittenBody::Text(written)));
        }
    };
    // Each text is swapped for what it expands to, and the text as written is kept.
    if let Some(serde_json::Value::String(query)) = object.get_mut("query") {
        let expanded = scope.expand(query)?;
        written[0] = std::mem::replace(query, expanded);
    }
    if let Some(serde_json::Value::String(variables)) = object.get("variables") {
        let expanded = scope.expand(variables)?;
        let parsed = serde_json::from_str(&expanded).map_err(|e| {
            let hidden =
                json_hidden_suffix(&expanded, 0..expanded.len(), &e, &scope.tracker.values());
            ResolveError::GraphqlVariables {
                message: format!("{e}{hidden}"),
            }
        })?;
        if let Some(serde_json::Value::String(was)) = object.insert("variables".to_owned(), parsed)
        {
            written[1] = was;
        }
    }
    let body = js::stringify(&serde_json::Value::Object(object));
    Ok((Body::Text(body), content_type, WrittenBody::Text(written)))
}

/// The first file entry marked `selected: true`, as its raw path and content type.
fn selected_file(data: Option<&Value>) -> Option<(String, String)> {
    let Some(Value::Sequence(rows)) = data else {
        return None;
    };
    rows.iter()
        .find(|row| matches!(row.get("selected"), Some(Value::Bool(true))))
        .map(|row| (text(row.get("filePath")), text(row.get("contentType"))))
}

/// Interpolates a body, returning it with its content type: a default the request's own
/// header overrides, or for a file body a type that replaces it.
///
/// JSON is decommented first, as bruno-cli does, so variable values are never decommented.
/// Relative multipart and file-mode paths are joined to `root`, and each is recorded in `files`.
/// What the body was rendered from comes back too, for the hidden-character check.
fn render_body(
    spec: BodySpec,
    scope: &Scope,
    root: &Path,
    files: &mut Vec<FileRef>,
) -> Result<(Body, ContentType, WrittenBody), ResolveError> {
    let unchecked = |body, content_type| Ok((body, content_type, WrittenBody::None));
    match spec {
        BodySpec::None => unchecked(Body::None, ContentType::None),
        BodySpec::Text {
            data,
            json,
            content_type,
        } => {
            let data = if json { decomment(&data) } else { data };
            let body = Body::Text(scope.expand(&data)?);
            let written = WrittenBody::Text([data, String::new()]);
            Ok((body, ContentType::Default(content_type), written))
        }
        BodySpec::Form(rows) => {
            let mut fields = Vec::new();
            let mut written = Vec::new();
            if let Value::Sequence(rows) = &rows {
                for row in rows {
                    if js::is_disabled(row) {
                        continue;
                    }
                    let spelled = text(row.get("name"));
                    let name = scope.expand(&spelled)?;
                    let written_value = text(row.get("value"));
                    fields.push((name, scope.expand(&written_value)?));
                    written.push((spelled, written_value));
                }
            }
            let content_type = "application/x-www-form-urlencoded";
            Ok((
                Body::FormUrlEncoded(fields),
                ContentType::Default(content_type),
                WrittenBody::Form(written),
            ))
        }
        BodySpec::Multipart(rows) => {
            let (parts, written) = multipart_parts(&rows, scope, root, files)?;
            let content_type = ContentType::Default("multipart/form-data");
            Ok((
                Body::Multipart(parts),
                content_type,
                WrittenBody::Multipart(written),
            ))
        }
        // Query and variables expand separately; the variables parse only after expansion.
        BodySpec::Graphql { query, variables } => {
            let data = serde_json::json!({ "query": query, "variables": variables });
            render_graphql(data, scope)
        }
        BodySpec::GraphqlData(data) => render_graphql(data, scope),
        BodySpec::File(None) => {
            unchecked(Body::None, ContentType::Default("application/octet-stream"))
        }
        // bruno-cli reads the path before interpolation, so only the type is interpolated.
        BodySpec::File(Some((path, content_type))) => {
            let content_type = scope.expand(&content_type)?;
            let body = if path.is_empty() {
                Body::None
            } else {
                files.push(FileRef {
                    path: root.join(&path),
                    given: PathBuf::from(&path),
                    written: PathBuf::from(&path),
                });
                Body::File {
                    path: root.join(path),
                    content_type: content_type.clone(),
                }
            };
            unchecked(body, ContentType::Forced(content_type))
        }
    }
}

/// The parts of a `multipart-form` body. Names and part content types are kept as written;
/// text values are JavaScript `String(v)`, so a list is one comma-joined part, and each item
/// of a file value is its own part. Values and paths are interpolated; other types are dropped.
/// What each part was rendered from comes back beside it.
fn multipart_parts(
    rows: &Value,
    scope: &Scope,
    root: &Path,
    files: &mut Vec<FileRef>,
) -> Result<(Vec<Part>, Vec<WrittenPart>), ResolveError> {
    let Value::Sequence(rows) = rows else {
        return Ok((Vec::new(), Vec::new()));
    };
    let mut parts = Vec::new();
    let mut rendered_from = Vec::new();
    for row in rows {
        if js::is_disabled(row) {
            continue;
        }
        let name = text(row.get("name"));
        let content_type = text(row.get("contentType"));
        let typed = |part: Part| {
            if content_type.is_empty() {
                part
            } else {
                part.with_content_type(content_type.as_str())
            }
        };
        let value = row.get("value").unwrap_or(&Value::Null);
        match text(row.get("type")).as_str() {
            "text" => {
                let value = js::yaml_js_string(value).unwrap_or_default();
                parts.push(typed(Part::text(&name, scope.expand(&value)?)));
                rendered_from.push(WrittenPart { value, path: None });
            }
            "file" => {
                // Bruno reads `value || []`: a falsy value means no files, and a truthy scalar,
                // on which Bruno would throw, is one path. Null list items are skipped likewise.
                let items = match value {
                    Value::Sequence(items) => items.as_slice(),
                    Value::Null | Value::Bool(false) => &[],
                    Value::String(s) if s.is_empty() => &[],
                    Value::Number(n) if n.as_f64().is_some_and(|n| n == 0.0 || n.is_nan()) => &[],
                    other => std::slice::from_ref(other),
                };
                for item in items.iter().filter(|item| !item.is_null()) {
                    let written = js::yaml_js_string(item).unwrap_or_default();
                    let expanded = scope.expand(&written)?;
                    let given = PathBuf::from(js::js_trim(&expanded));
                    let path = root.join(&given);
                    files.push(FileRef {
                        path: path.clone(),
                        given,
                        written: PathBuf::from(&written),
                    });
                    let part = Part::file(&name, path).with_written(written.as_str());
                    parts.push(typed(part));
                    rendered_from.push(WrittenPart {
                        value: written,
                        path: Some(expanded),
                    });
                }
            }
            _ => {}
        }
    }
    Ok((parts, rendered_from))
}

/// Whether `params` holds an entry of type `path`, enabled or not.
fn has_path_param(params: Option<&Value>) -> bool {
    matches!(params, Some(Value::Sequence(params)) if params.iter().any(|p| text(p.get("type")) == "path"))
}

/// Replaces whole `:name` path segments of `url` with their path param's interpolated value.
///
/// The first path param of that name decides: it must be enabled and interpolate to a
/// non-blank value, else the segment stays as written. The path ends at `?` or `#`. The
/// values filled in come back too, as the params table wrote them.
fn fill_path_params(
    url: &str,
    params: Option<&Value>,
    scope: &Scope,
) -> Result<(String, Vec<String>), ResolveError> {
    let Some(Value::Sequence(params)) = params else {
        return Ok((url.to_owned(), Vec::new()));
    };
    let mut filled = Vec::new();
    let path_start = match authority_span(url) {
        Some(span) => span.end,
        None => url.find('/').unwrap_or(url.len()),
    };
    let path_end = url[path_start..]
        .find(['?', '#'])
        .map_or(url.len(), |j| path_start + j);
    let mut segments = Vec::new();
    for segment in url[path_start..path_end].split('/') {
        let param = segment.strip_prefix(':').and_then(|name| {
            params
                .iter()
                .find(|p| text(p.get("type")) == "path" && text(p.get("name")) == name)
        });
        let param = param.filter(|p| !js::is_disabled(p));
        let value = match param {
            Some(p) => {
                let written = text(p.get("value"));
                Some((scope.expand(&written)?, written))
            }
            None => None,
        };
        match value {
            Some((value, written)) if !js::js_trim(&value).is_empty() => {
                segments.push(value);
                filled.push(written);
            }
            _ => segments.push(segment.to_owned()),
        }
    }
    let url = format!(
        "{}{}{}",
        &url[..path_start],
        segments.join("/"),
        &url[path_end..]
    );
    Ok((url, filled))
}

/// Reads the request's own `settings`; nothing is inherited from folders or the collection.
/// A timeout that is absent, `null` or `inherit` takes `default`.
fn settings(block: Option<&Value>, default: Option<Duration>) -> Settings {
    let get = |key: &str| block.and_then(|block| block.get(key));
    // A number above zero is milliseconds; zero, below or any other string means no limit.
    let timeout = match get("timeout") {
        None | Some(Value::Null) => default,
        Some(Value::String(s)) if s == "inherit" => default,
        Some(Value::Number(n)) => n
            .as_f64()
            .filter(|ms| *ms > 0.0)
            .and_then(|ms| Duration::try_from_secs_f64(ms / 1000.0).ok()),
        _ => None,
    };
    Settings {
        timeout,
        follow_redirects: to_bool(get("followRedirects")),
        max_redirects: to_max_redirects(get("maxRedirects")),
        forward_authorization_header: to_bool(get("forwardAuthorizationHeader")),
        encode_url: to_bool(get("encodeUrl")),
        omit_headers: omitted_names(block),
        verify_tls: match read_verify(get("verifySsl")).0 {
            TlsVerify::Inherit => None,
            TlsVerify::On => Some(true),
            TlsVerify::Off => Some(false),
        },
        http_version: read_http_version(get("httpVersion")).0,
        disable_cookies: read_disable_cookies(get("disableCookies")).0,
    }
}

/// Bruno's `toMaxRedirects`: a finite non-negative number, truncated; anything else is 5.
pub(crate) fn to_max_redirects(value: Option<&Value>) -> u32 {
    match value {
        Some(Value::Number(n)) => n
            .as_f64()
            .filter(|n| n.is_finite() && *n >= 0.0)
            .map_or(5, |n| n.trunc() as u32),
        _ => 5,
    }
}

/// Bruno's `toBool` with a true default: booleans and the strings `"true"` and `"false"`.
pub(crate) fn to_bool(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) if s == "false" => false,
        _ => true,
    }
}

/// The warnings for `req`: scripts or non-variable actions anywhere above or in it, and
/// `encodeUrl: false`.
fn warnings(req: &RequestFile, defaults: &Defaults<'_>, settings: &Settings) -> Vec<Warning> {
    let blocks: Vec<&Value> = defaults
        .collection
        .into_iter()
        .chain(defaults.folders.iter().copied())
        .chain(req.document().get(&["runtime"]))
        .collect();
    let mut warnings = Vec::new();
    if blocks
        .iter()
        .any(|block| is_non_empty(block.get("scripts")))
    {
        warnings.push(Warning::ScriptsNotRun);
    }
    if blocks
        .iter()
        .any(|block| has_other_actions(block.get("actions")))
    {
        warnings.push(Warning::ActionsNotRun);
    }
    if !settings.encode_url {
        warnings.push(Warning::EncodeUrlIgnored);
    }
    let own = req.document().get(&["settings"]);
    let key = |name: &str| own.and_then(|block| block.get(name));
    if read_verify(key("verifySsl")).1 {
        warnings.push(Warning::SettingIgnored("verifySsl"));
    }
    if read_http_version(key("httpVersion")).1 {
        warnings.push(Warning::SettingIgnored("httpVersion"));
    }
    if read_disable_cookies(key("disableCookies")).1 {
        warnings.push(Warning::SettingIgnored("disableCookies"));
    }
    warnings
}

/// Whether a `scripts` value holds anything.
fn is_non_empty(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Sequence(items)) => !items.is_empty(),
        Some(Value::Mapping(items)) => !items.is_empty(),
        _ => false,
    }
}

// Header, query and body values can carry secrets, so Debug shows names and sizes only, and a
// name may itself come from a secret, so the text is masked as well.
impl fmt::Debug for ResolvedRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut values = self.sensitive_values.clone();
        values.extend_from_slice(&self.auth_secrets);
        Redactor::fmt_debug(&values, &Unmasked(self), f)
    }
}

// The request's Debug fields before the names are masked.
struct Unmasked<'a>(&'a ResolvedRequest);

impl fmt::Debug for Unmasked<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Unmasked(this) = *self;
        let names = |pairs: &[(String, String)]| {
            pairs
                .iter()
                .map(|(name, _)| name.clone())
                .collect::<Vec<_>>()
        };
        // A sensitive value may sit in the path, which `redact_url` keeps, so hide the whole URL.
        let url = if this.sensitive_values.is_empty() {
            redact_url(&this.url)
        } else {
            "<redacted>".to_owned()
        };
        f.debug_struct("ResolvedRequest")
            .field("method", &this.method)
            .field("url", &url)
            .field("headers", &names(&this.headers))
            .field("body", &this.body)
            .field("settings", &this.settings)
            .field("warnings", &this.warnings)
            .field("sensitive_values", &this.sensitive_values.len())
            .field(
                "network",
                &network_summary(&this.network, &this.sensitive_values),
            )
            .finish()
    }
}

/// The network block for `Debug`: whole when nothing sensitive was substituted, else only the
/// proxy mode and whether a certificate was chosen, since any field may carry a secret.
fn network_summary(network: &RequestNetwork, sensitive: &[String]) -> String {
    if sensitive.is_empty() {
        return format!("{network:?}");
    }
    let mode = match network.proxy() {
        RequestProxy::Inherit => "Inherit",
        RequestProxy::Off => "Off",
        RequestProxy::Custom { .. } => "Custom",
    };
    format!("{mode}, certificate: {}", network.certificate().is_some())
}

// Bodies can carry secrets, so Debug shows only the size or the field names.
impl fmt::Debug for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Body::None => f.write_str("None"),
            Body::Text(text) => f.debug_struct("Text").field("bytes", &text.len()).finish(),
            Body::FormUrlEncoded(fields) => {
                let names: Vec<&str> = fields.iter().map(|(name, _)| name.as_str()).collect();
                f.debug_struct("FormUrlEncoded")
                    .field("fields", &names)
                    .finish()
            }
            Body::Multipart(parts) => f.debug_tuple("Multipart").field(parts).finish(),
            Body::File { .. } => f.write_str("File"),
            Body::Bytes(bytes) => f
                .debug_struct("Bytes")
                .field("bytes", &bytes.len())
                .finish(),
        }
    }
}

/// `url` with its userinfo, query values and valueless query parts replaced by `<redacted>`,
/// for Debug output.
pub(crate) fn redact_url(url: &str) -> String {
    let mut out = String::with_capacity(url.len());
    let mut kept = 0;
    for span in url_cuts(url) {
        out.push_str(&url[kept..span.start]);
        out.push_str(URL_CUT);
        kept = span.end;
    }
    out.push_str(&url[kept..]);
    out
}

/// What [`redact_url`] writes where it hides a part.
pub(crate) const URL_CUT: &str = "<redacted>";

/// The parts of `url` that [`redact_url`] hides, in order: the userinfo, each query value and
/// each valueless query part.
pub(crate) fn url_cuts(url: &str) -> Vec<std::ops::Range<usize>> {
    let mut cuts = Vec::new();
    let mut from = 0;
    // Userinfo is everything before an `@` inside the authority.
    if let Some(span) = authority_span(url) {
        if let Some(at) = url[span.clone()].rfind('@') {
            cuts.push(span.start..span.start + at);
        }
        from = span.end;
    }
    let Some(q) = url[from..].find('?').map(|q| from + q) else {
        return cuts;
    };
    let query_end = (url.find('#').filter(|h| *h > q)).unwrap_or(url.len());
    let mut start = q + 1;
    for param in url[start..query_end].split('&') {
        let end = start + param.len();
        match param.find('=') {
            Some(eq) => cuts.push(start + eq + 1..end),
            // A valueless part may itself be the secret, as in `?s3cret`.
            None if !param.is_empty() => cuts.push(start..end),
            None => {}
        }
        start = end + 1;
    }
    cuts
}

/// Prepends `http://` to a URL without an explicit scheme and applies Bruno's `encodeUrl` when
/// `encode`, as bruno-cli does, then parses it as a WHATWG URL the way axios's `new URL` would.
fn parse_url(url: &str) -> Result<Url, ResolveError> {
    Url::parse(url)
        .ok()
        .filter(|parsed| !crate::network::uds::dropped_port(url, parsed))
        .ok_or_else(|| ResolveError::InvalidUrl {
            url: redact_url(url),
        })
}

/// The enabled query params that `set_params` writes into the URL, as `(name, value)` text.
fn query_cells(params: &[Param]) -> Vec<(&str, &str)> {
    params
        .iter()
        .filter(|p| p.enabled && p.kind == ParamKind::Query && !js::js_trim(&p.name).is_empty())
        .map(|p| (p.name.as_str(), p.value.as_str()))
        .collect()
}

/// `mock` over `template` one piece at a time between the escapes at `spots`, returning the
/// mocked text and where each escape moved; a generated `{{$name}}` never holds a `%`, so the
/// pieces mock exactly as the whole would.
fn mock_around(template: &str, spots: &[usize], generator: &mut Generator) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(template.len());
    let mut moved = Vec::with_capacity(spots.len());
    let mut from = 0;
    for &spot in spots {
        out.push_str(&mock(&template[from..spot], generator));
        moved.push(out.len());
        from = spot;
    }
    out.push_str(&mock(&template[from..], generator));
    (out, moved)
}

/// Where the escapes at `spots` in `raw` land in its expansion `expanded`, as byte offsets
/// from the end, which path params and an added scheme leave unchanged.
/// Each text between escapes is expanded on its own; if that does not rebuild `expanded`
/// exactly, no escape is claimed and the whole query is encoded content-blind.
fn written_escapes(raw: &str, spots: &[usize], expanded: &str, vars: &Vars) -> Vec<usize> {
    let mut rebuilt = String::with_capacity(expanded.len());
    let mut marks = Vec::new();
    let mut from = 0;
    for &spot in spots {
        let Ok(piece) = interpolate(&raw[from..spot], vars) else {
            return Vec::new();
        };
        rebuilt.push_str(&piece);
        marks.push(rebuilt.len());
        rebuilt.push_str(&raw[spot..spot + 3]);
        from = spot + 3;
    }
    let Ok(piece) = interpolate(&raw[from..], vars) else {
        return Vec::new();
    };
    rebuilt.push_str(&piece);
    if rebuilt != expanded {
        return Vec::new();
    }
    marks.iter().map(|mark| expanded.len() - mark).collect()
}

/// The characters a pasted URL often carries at its ends; inner ones stay and fail to parse.
pub(crate) const URL_PADDING: [char; 4] = [' ', '\t', '\r', '\n'];

/// Drops padding from both ends of `url` in place.
fn trim_padding(url: &mut String) {
    let kept = url.trim_end_matches(URL_PADDING).len();
    url.truncate(kept);
    let lead = url.len() - url.trim_start_matches(URL_PADDING).len();
    url.drain(..lead);
}

/// Prefixes `http://` when `url` has no explicit scheme, as Bruno does before parsing. Padding
/// around the URL goes first, so the scheme test and the error text see what was meant. Bruno
/// itself leaves the ends alone; this is a deliberate superset.
pub(crate) fn with_scheme(mut url: String) -> String {
    trim_padding(&mut url);
    if has_explicit_scheme(&url) {
        url
    } else {
        format!("http://{url}")
    }
}

/// The handshake URL for a WebSocket item: `ws` and `wss` map to `http` and `https`, and a bare
/// host is cleartext only when it is exactly `localhost` or `127.0.0.1`, else TLS.
fn ws_scheme(mut url: String) -> Result<String, ResolveError> {
    trim_padding(&mut url);
    if !has_explicit_scheme(&url) {
        return Ok(bare_host_scheme(url));
    }
    let (scheme, rest) = url.split_once("://").unwrap_or_default();
    let mapped = match scheme.to_ascii_lowercase().as_str() {
        "ws" | "http" => "http",
        "wss" | "https" => "https",
        _ => {
            return Err(ResolveError::InvalidUrl {
                url: redact_url(&url),
            });
        }
    };
    Ok(format!("{mapped}://{rest}"))
}

/// The call URL for a gRPC item: `grpc` and `http` map to `http`, `grpcs` and `https` to
/// `https`, and a bare host follows the WebSocket rule. Unix socket and named pipe addresses
/// are refused by name before the scheme test, since `unix:/x` has no `://`.
fn grpc_scheme(mut url: String) -> Result<String, ResolveError> {
    trim_padding(&mut url);
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("unix:")
        || lower.starts_with(r"\\.\pipe\")
        || lower.starts_with("//./pipe/")
    {
        return Err(ResolveError::GrpcLocalSocket);
    }
    if !has_explicit_scheme(&url) {
        return Ok(bare_host_scheme(url));
    }
    let (scheme, rest) = url.split_once("://").unwrap_or_default();
    let mapped = match scheme.to_ascii_lowercase().as_str() {
        "grpc" | "http" => "http",
        "grpcs" | "https" => "https",
        _ => {
            return Err(ResolveError::InvalidUrl {
                url: redact_url(&url),
            });
        }
    };
    Ok(format!("{mapped}://{rest}"))
}

/// Prefixes a scheme-less `url` with `http` only when its host is exactly `localhost` (any
/// case) or `127.0.0.1`, else with `https`, so a bare remote host never goes out in cleartext.
fn bare_host_scheme(url: String) -> String {
    // A backslash ends the authority too: the URL parser reads it as `/` for these schemes.
    let authority = url.split(['/', '\\', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    // A bare IPv6 literal never matches, so it takes TLS: the safe side.
    let host = host.rsplit_once(':').map_or(host, |(name, _)| name);
    let local = host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1";
    format!("{}://{url}", if local { "http" } else { "https" })
}

/// Interpolates `text` as `req` would see it in a request, returning the expanded text and the
/// sensitive values it took.
pub(crate) fn expand_text(
    req: &RequestFile,
    ctx: &VarContext,
    text: &str,
) -> Result<(String, Vec<String>), ResolveError> {
    let (expanded, scope) = expand_in_scope(req, ctx, text)?;
    Ok((expanded, scope.tracker.into_values()))
}

/// `text` expanded as `req` would see it, with the scope that expanded it.
fn expand_in_scope(
    req: &RequestFile,
    ctx: &VarContext,
    text: &str,
) -> Result<(String, Scope), ResolveError> {
    let (vars, sensitive) = ctx.lookup_for(req);
    let scope = Scope {
        vars,
        tracker: ctx.tracker(sensitive),
        generator: RefCell::new(ctx.generator()),
    };
    let expanded = scope
        .expand(text)
        .map_err(|e| e.with_hint(|name| ctx.undefined_hint(req, name)))?;
    Ok((expanded, scope))
}

/// [`expand_text`], with the hidden characters of `class` in the expanded text reported as
/// warnings at `place`, masked against the sensitive values taken.
pub(crate) fn expand_text_checked(
    req: &RequestFile,
    ctx: &VarContext,
    text: &str,
    place: HiddenPlace,
    class: HiddenClass,
) -> Result<(String, Vec<String>, Vec<Warning>), ResolveError> {
    let (expanded, scope) = expand_in_scope(req, ctx, text)?;
    let Scope { vars, tracker, .. } = scope;
    let hidden = tracker.into_values();
    let mut scan = HiddenScan::new(&vars);
    scan.check(|| place, &expanded, &[text], class);
    let warnings = scan.finish(&hidden);
    Ok((expanded, hidden, warnings))
}

/// [`expand_text`], with the unmasked findings of `class` in the expanded text at `place`,
/// for a session to mask with every value it has learnt by the time the message is sent.
pub(crate) fn expand_text_found(
    req: &RequestFile,
    ctx: &VarContext,
    text: &str,
    place: HiddenPlace,
    class: HiddenClass,
) -> Result<(String, Vec<String>, Vec<HiddenFinding>), ResolveError> {
    let (expanded, scope) = expand_in_scope(req, ctx, text)?;
    let mut scan = HiddenScan::new(&scope.vars);
    scan.check(|| place, &expanded, &[text], class);
    Ok((expanded, scope.tracker.into_values(), scan.into_found()))
}

/// The findings of `class` in `text` at `place`, for text with no variables to name.
#[cfg(test)]
pub(crate) fn hidden_found(
    text: &str,
    place: HiddenPlace,
    class: HiddenClass,
) -> Vec<HiddenFinding> {
    let vars = Vars::new();
    let mut scan = HiddenScan::new(&vars);
    scan.check(|| place, text, &[text], class);
    scan.into_found()
}

/// Port of Bruno's `hasExplicitScheme`: a WHATWG scheme followed by `://`, so `localhost:8080`
/// has none.
fn has_explicit_scheme(url: &str) -> bool {
    authority_span(url).is_some()
}

/// `URLSearchParams.set`: the first `key` takes `value` and later ones are dropped, or the pair
/// is appended; the whole query is then re-serialized form-encoded.
fn set_query_param(url: &mut Url, key: &str, value: &str) {
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut found = false;
    for (name, old) in url.query_pairs().into_owned() {
        if name != key {
            pairs.push((name, old));
        } else if !found {
            found = true;
            pairs.push((name, value.to_owned()));
        }
    }
    if !found {
        pairs.push((key.to_owned(), value.to_owned()));
    }
    url.query_pairs_mut().clear().extend_pairs(pairs);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ContextOptions;

    // A request whose network has no basis cannot be judged, so a set check refuses it unsent.
    #[tokio::test]
    async fn a_request_with_no_network_basis_is_refused_under_a_check() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        let req = "info:\n  name: r\n  type: http\nhttp:\n  method: GET\n  url: \"http://127.0.0.1:9/\"\n";
        std::fs::write(dir.path().join("opencollection.yml"), root).unwrap();
        std::fs::write(dir.path().join("r.yml"), req).unwrap();
        let c = Collection::open(dir.path()).unwrap();
        let ctx = VarContext::new(&c, ContextOptions::new()).unwrap();
        let mut resolved = resolve(&c.tree().requests()[0], &ctx).unwrap();
        assert!(resolved.network.basis.is_some());
        resolved.network.basis = None;
        let check = crate::NetworkCheck::new(dir.path().join("ack.json"), |_| async {
            crate::NetworkAnswer::Send
        });
        let exec = crate::Executor::new(crate::ExecOptions::new().network_check(check)).unwrap();
        let err = exec.send(&resolved).await.unwrap_err();
        assert!(matches!(err, crate::ExecError::NetworkDeclined), "{err:?}");
    }

    // A script's bytes have no file, so every snippet reads them from a `body.bin` stand-in,
    // exactly as it would a file body at that path.
    #[test]
    fn code_for_a_bytes_body_reads_a_stand_in_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        let req = "info:\n  name: r\n  type: http\nhttp:\n  method: POST\n  url: \"http://127.0.0.1:9/\"\n";
        std::fs::write(dir.path().join("opencollection.yml"), root).unwrap();
        std::fs::write(dir.path().join("r.yml"), req).unwrap();
        let c = Collection::open(dir.path()).unwrap();
        let ctx = VarContext::new(&c, ContextOptions::new()).unwrap();
        let mut bytes = resolve(&c.tree().requests()[0], &ctx).unwrap();
        let mut file = bytes.clone();
        bytes.body = Body::Bytes(vec![0, 255]);
        file.body = Body::File {
            path: PathBuf::from("body.bin"),
            content_type: String::new(),
        };
        for target in crate::codegen::Target::ALL {
            let code = crate::codegen::generate(&bytes, *target);
            assert_eq!(code, crate::codegen::generate(&file, *target), "{target:?}");
            assert!(code.contains("body.bin"), "{target:?}: {code}");
        }
        assert_eq!(crate::to_curl(&bytes), crate::to_curl(&file));
        assert_eq!(format!("{:?}", bytes.body), "Bytes { bytes: 2 }");
    }

    // The OAuth 2 token fetch takes the timeout of the request it is for, default included.
    #[test]
    fn a_token_request_inherits_the_context_default() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        let req = "info:\n  name: r\n  type: http\nhttp:\n  method: GET\n  url: \"http://127.0.0.1:9/\"\n";
        std::fs::write(dir.path().join("opencollection.yml"), root).unwrap();
        std::fs::write(dir.path().join("r.yml"), req).unwrap();
        let c = Collection::open(dir.path()).unwrap();
        let ctx = VarContext::new(&c, ContextOptions::new())
            .unwrap()
            .with_default_timeout(Some(Duration::from_secs(3)));
        let url = Url::parse("http://127.0.0.1:9/token").unwrap();
        let token = token_request(
            &c.tree().requests()[0],
            &ctx,
            "http://127.0.0.1:9/token",
            url,
            Vec::new(),
            Vec::new(),
            &[],
        )
        .unwrap();
        assert_eq!(token.timeout(), Some(Duration::from_secs(3)));
    }

    // The three NTLM fields are interpolated into the send auth; blanks stay blank.
    #[test]
    fn ntlm_fields_are_interpolated_into_the_send_auth() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\nrequest:\n  variables:\n    - name: u\n      value: alice\n    - name: pw\n      value: s3cret\n    - name: d\n      value: CORP\n";
        let req = |auth: &str| {
            format!(
                "info:\n  name: r\n  type: http\nhttp:\n  method: GET\n  url: \"https://x.test/\"\n  auth:\n{auth}"
            )
        };
        std::fs::write(dir.path().join("opencollection.yml"), root).unwrap();
        std::fs::write(dir.path().join("a.yml"), req("    type: ntlm\n    username: \"{{u}}\"\n    password: \"{{pw}}\"\n    domain: \"{{d}}\"\n")).unwrap();
        std::fs::write(dir.path().join("b.yml"), req("    type: ntlm\n")).unwrap();
        let c = Collection::open(dir.path()).unwrap();
        let ctx = VarContext::new(&c, ContextOptions::new()).unwrap();
        let by = |name: &str| {
            c.tree()
                .requests()
                .iter()
                .find(|r| r.path().ends_with(name))
                .unwrap()
        };
        let a = resolve(by("a.yml"), &ctx).unwrap();
        assert!(
            matches!(a.send_auth(), Some(SendAuth::Ntlm { username, password, domain })
            if username == "alice" && password == "s3cret" && domain == "CORP")
        );
        let b = resolve(by("b.yml"), &ctx).unwrap();
        assert!(
            matches!(b.send_auth(), Some(SendAuth::Ntlm { username, password, domain })
            if username.is_empty() && password.is_empty() && domain.is_empty())
        );
    }
}
