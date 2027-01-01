//! The Auth section: a mode picker over the inputs of the modes the editor models.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use apinata_core::{
    ApiKeyPlacement, AsapSpec, AuthSource, AuthSpec, Collection, EdgeGridSpec, HawkSpec,
    InheritedAuth, JwtSpec, OAuth1Spec, OAuth2Flow, OAuth2Spec, VariableSet,
};
use gpui_kit::component::IndexPath;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{SelectEvent, SelectState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ElementId, Entity, EventEmitter, SharedString, Subscription, TestSupportExt, Window, div,
};

use crate::command::{Edit, MOVE_SLOT};
use crate::hidden_tokens::HiddenTokens as _;
use crate::jwt_editor::{JwtEdit, JwtEditor, JwtMoveSecret};
use crate::kv_table::set_text;
use crate::oauth1_editor::{OAuth1Edit, OAuth1Editor, OAuth1MoveSecret};
use crate::oauth2_editor::{OAuth2Edit, OAuth2Editor, OAuth2MoveSecrets};
use crate::secret_storage::SecretStorage;
use crate::section::SectionEdit;
use crate::snapshot::DotenvNames;
use crate::ui::SolidRing as _;
use crate::ui::{IdItem, IdSelect};
use crate::var_tokens::VarField;
use crate::{style, ui};

/// An auth mode the editor models, in picker order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs)]
pub enum AuthMode {
    None,
    Inherit,
    Basic,
    Bearer,
    Jwt,
    ApiKey,
    Digest,
    Ntlm,
    AwsV4,
    Wsse,
    EdgeGrid,
    Hawk,
    Asap,
    OAuth1,
    OAuth2,
}

impl AuthMode {
    /// Every mode, in picker order.
    pub const ALL: [AuthMode; 15] = [
        AuthMode::None,
        AuthMode::Inherit,
        AuthMode::Basic,
        AuthMode::Bearer,
        AuthMode::Jwt,
        AuthMode::ApiKey,
        AuthMode::Digest,
        AuthMode::Ntlm,
        AuthMode::AwsV4,
        AuthMode::Wsse,
        AuthMode::EdgeGrid,
        AuthMode::Hawk,
        AuthMode::Asap,
        AuthMode::OAuth1,
        AuthMode::OAuth2,
    ];

    /// The picker's label.
    pub fn label(self) -> &'static str {
        match self {
            AuthMode::None => "No Auth",
            AuthMode::Inherit => "Inherit",
            AuthMode::Basic => "Basic Auth",
            AuthMode::Bearer => "Bearer Token",
            AuthMode::Jwt => "JWT Bearer",
            AuthMode::ApiKey => "API Key",
            AuthMode::Digest => "Digest Auth",
            AuthMode::Ntlm => "NTLM",
            AuthMode::AwsV4 => "AWS Sig v4",
            AuthMode::Wsse => "WSSE",
            AuthMode::EdgeGrid => "Akamai EdgeGrid",
            AuthMode::Hawk => "Hawk",
            AuthMode::Asap => "Atlassian ASAP",
            AuthMode::OAuth1 => "OAuth 1.0",
            AuthMode::OAuth2 => "OAuth 2.0",
        }
    }

    /// The stable key the mode's select row is found by, as the file names the mode.
    pub fn key(self) -> &'static str {
        match self {
            AuthMode::None => "none",
            AuthMode::Inherit => "inherit",
            AuthMode::Basic => "basic",
            AuthMode::Bearer => "bearer",
            AuthMode::Jwt => "jwt",
            AuthMode::ApiKey => "apikey",
            AuthMode::Digest => "digest",
            AuthMode::Ntlm => "ntlm",
            AuthMode::AwsV4 => "awsv4",
            AuthMode::Wsse => "wsse",
            AuthMode::EdgeGrid => "edgegrid",
            AuthMode::Hawk => "hawk",
            AuthMode::Asap => "asap",
            AuthMode::OAuth1 => "oauth1",
            AuthMode::OAuth2 => "oauth2",
        }
    }

    /// The mode of `auth`; `None` for a mode the editor does not model.
    pub fn of(auth: &AuthSpec) -> Option<AuthMode> {
        Some(match auth {
            AuthSpec::None => AuthMode::None,
            AuthSpec::Inherit => AuthMode::Inherit,
            AuthSpec::Basic { .. } => AuthMode::Basic,
            AuthSpec::Bearer { .. } => AuthMode::Bearer,
            AuthSpec::Jwt(_) => AuthMode::Jwt,
            AuthSpec::ApiKey { .. } => AuthMode::ApiKey,
            AuthSpec::Digest { .. } => AuthMode::Digest,
            AuthSpec::Ntlm { .. } => AuthMode::Ntlm,
            AuthSpec::AwsV4 { .. } => AuthMode::AwsV4,
            AuthSpec::Wsse { .. } => AuthMode::Wsse,
            AuthSpec::EdgeGrid(_) => AuthMode::EdgeGrid,
            AuthSpec::Hawk(_) => AuthMode::Hawk,
            AuthSpec::Asap(_) => AuthMode::Asap,
            AuthSpec::OAuth1(_) => AuthMode::OAuth1,
            AuthSpec::OAuth2(_) => AuthMode::OAuth2,
            _ => return None,
        })
    }

    fn empty(self) -> AuthSpec {
        match self {
            AuthMode::None => AuthSpec::None,
            AuthMode::Inherit => AuthSpec::Inherit,
            AuthMode::Basic => AuthSpec::Basic {
                username: String::new(),
                password: String::new(),
            },
            AuthMode::Bearer => AuthSpec::Bearer {
                token: String::new(),
            },
            AuthMode::Jwt => AuthSpec::Jwt(JwtSpec::default()),
            AuthMode::ApiKey => AuthSpec::ApiKey {
                key: String::new(),
                value: String::new(),
                placement: ApiKeyPlacement::Header,
            },
            AuthMode::Digest => AuthSpec::Digest {
                username: String::new(),
                password: String::new(),
            },
            AuthMode::Ntlm => AuthSpec::Ntlm {
                username: String::new(),
                password: String::new(),
                domain: String::new(),
            },
            AuthMode::AwsV4 => AuthSpec::AwsV4 {
                access_key_id: String::new(),
                secret_access_key: String::new(),
                session_token: String::new(),
                service: String::new(),
                region: String::new(),
                profile_name: String::new(),
            },
            AuthMode::Wsse => AuthSpec::Wsse {
                username: String::new(),
                password: String::new(),
            },
            AuthMode::EdgeGrid => AuthSpec::EdgeGrid(EdgeGridSpec::default()),
            AuthMode::Hawk => AuthSpec::Hawk(HawkSpec::default()),
            AuthMode::Asap => AuthSpec::Asap(AsapSpec::default()),
            AuthMode::OAuth1 => AuthSpec::OAuth1(OAuth1Spec::default()),
            AuthMode::OAuth2 => AuthSpec::OAuth2(OAuth2Spec::new(OAuth2Flow::AuthorizationCode)),
        }
    }
}

/// One of the section's text inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum AuthField {
    Username,
    Password,
    Domain,
    Token,
    Key,
    Value,
    AccessKeyId,
    SecretAccessKey,
    SessionToken,
    Service,
    Region,
    ProfileName,
    AccessToken,
    ClientToken,
    ClientSecret,
    BaseUrl,
    Nonce,
    Timestamp,
    HeadersToSign,
    MaxBodySize,
    HawkAuthId,
    HawkAuthKey,
    HawkExt,
    HawkApp,
    HawkDlg,
    HawkNonce,
    HawkTimestamp,
    AsapIssuer,
    AsapAudience,
    AsapKeyId,
    AsapSubject,
    AsapExpiresIn,
    AsapAdditionalClaims,
    AsapPrivateKey,
}

/// The level whose auth the section edits; it picks the No Auth wording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(missing_docs)]
pub enum AuthScope {
    #[default]
    Request,
    Folder,
    Collection,
}

impl AuthScope {
    // Folder and collection auth is what their requests inherit, so their wording names them.
    fn no_auth_text(self) -> &'static str {
        match self {
            AuthScope::Request => "This request sends no auth.",
            AuthScope::Folder => "Requests that inherit from this folder send no auth.",
            AuthScope::Collection => "Requests that inherit from the collection send no auth.",
        }
    }
}

// The AWS Sig v4 inputs in `AuthField` order: label, element id, and whether it is masked.
const AWS_FIELDS: [(&str, &str, bool); 6] = [
    ("Access key ID", "auth-aws-access-key-id", false),
    ("Secret access key", "auth-aws-secret-access-key", true),
    ("Session token", "auth-aws-session-token", true),
    ("Service", "auth-aws-service", false),
    ("Region", "auth-aws-region", false),
    ("Profile name", "auth-aws-profile-name", false),
];

// The `AuthField` of each `AWS_FIELDS` row.
const AWS_AUTH_FIELDS: [AuthField; 6] = [
    AuthField::AccessKeyId,
    AuthField::SecretAccessKey,
    AuthField::SessionToken,
    AuthField::Service,
    AuthField::Region,
    AuthField::ProfileName,
];

// The `AuthField` of each `EDGEGRID_FIELDS` row.
const EDGEGRID_AUTH_FIELDS: [AuthField; 7] = [
    AuthField::AccessToken,
    AuthField::ClientToken,
    AuthField::ClientSecret,
    AuthField::BaseUrl,
    AuthField::Nonce,
    AuthField::Timestamp,
    AuthField::HeadersToSign,
];

// The EdgeGrid inputs in `AuthField` order: label, element id, and whether it is masked.
const EDGEGRID_FIELDS: [(&str, &str, bool); 7] = [
    ("Access token", "auth-eg-access-token", true),
    ("Client token", "auth-eg-client-token", true),
    ("Client secret", "auth-eg-client-secret", true),
    ("Base URL", "auth-eg-base-url", false),
    ("Nonce", "auth-eg-nonce", false),
    ("Timestamp", "auth-eg-timestamp", false),
    ("Headers to sign", "auth-eg-headers-to-sign", false),
];

// The `AuthField` of each `HAWK_FIELDS` row.
const HAWK_AUTH_FIELDS: [AuthField; 7] = [
    AuthField::HawkAuthId,
    AuthField::HawkAuthKey,
    AuthField::HawkExt,
    AuthField::HawkApp,
    AuthField::HawkDlg,
    AuthField::HawkNonce,
    AuthField::HawkTimestamp,
];

// The Hawk inputs in `AuthField` order: label, element id, and whether it is masked. The
// algorithm select sits after the first two rows.
const HAWK_FIELDS: [(&str, &str, bool); 7] = [
    ("Auth ID", "auth-hawk-auth-id", false),
    ("Auth key", "auth-hawk-auth-key", true),
    ("Ext", "auth-hawk-ext", false),
    ("App", "auth-hawk-app", false),
    ("Delegation", "auth-hawk-dlg", false),
    ("Nonce", "auth-hawk-nonce", false),
    ("Timestamp", "auth-hawk-timestamp", false),
];

// The Hawk algorithms the picker offers: the spelling written to the file and the label.
const HAWK_ALGORITHMS: [(&str, &str); 2] = [("sha256", "SHA-256"), ("sha1", "SHA-1")];

// The `AuthField` of each `ASAP_FIELDS` row.
const ASAP_AUTH_FIELDS: [AuthField; 7] = [
    AuthField::AsapIssuer,
    AuthField::AsapAudience,
    AuthField::AsapKeyId,
    AuthField::AsapSubject,
    AuthField::AsapExpiresIn,
    AuthField::AsapAdditionalClaims,
    AuthField::AsapPrivateKey,
];

// The ASAP inputs in `AuthField` order: label, element id, and whether it is masked. The
// algorithm select sits above them.
const ASAP_FIELDS: [(&str, &str, bool); 7] = [
    ("Issuer", "auth-asap-issuer", false),
    ("Audience", "auth-asap-audience", false),
    ("Key ID", "auth-asap-key-id", false),
    ("Subject", "auth-asap-subject", false),
    ("Expires in (seconds)", "auth-asap-expires-in", false),
    ("Additional claims", "auth-asap-additional-claims", false),
    ("Private key", "auth-asap-private-key", true),
];

// The ASAP algorithms the picker offers, each written to the file as shown.
const ASAP_ALGORITHMS: [&str; 9] = [
    "RS256", "RS384", "RS512", "PS256", "PS384", "PS512", "ES256", "ES384", "ES512",
];

// The mode select's rows, each found by its mode's key.
fn mode_rows(modes: &[AuthMode]) -> Vec<IdItem> {
    modes
        .iter()
        .map(|m| IdItem::new("auth-mode", m.key(), m.label()))
        .collect()
}

const PLACEMENTS: [(ApiKeyPlacement, &str); 2] = [
    (ApiKeyPlacement::Header, "Header"),
    (ApiKeyPlacement::Query, "Query Params"),
];

/// The decoded claims shown under the Bearer field; never holds the token's own text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JwtView {
    /// The header as pretty JSON.
    pub header: String,
    /// The payload as pretty JSON.
    pub payload: String,
    /// The expiry line, marked "expired" once past.
    pub expiry: String,
}

/// A token's Unix-seconds time as "2030-01-02 03:04:05 UTC", or the number when out of range.
pub fn jwt_date(at: i64) -> String {
    jiff::Timestamp::from_second(at).map_or_else(
        |_| at.to_string(),
        |d| d.strftime("%Y-%m-%d %H:%M:%S UTC").to_string(),
    )
}

impl JwtView {
    // The clock is read here, once per decode, and handed to core.
    fn of(jwt: &apinata_core::DecodedJwt) -> JwtView {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        let expiry = match jwt.expiry(now) {
            apinata_core::Expiry::Absent => "No expiry".to_owned(),
            apinata_core::Expiry::Valid { expires_at } => {
                format!("Expires {}", jwt_date(expires_at))
            }
            apinata_core::Expiry::Expired { expires_at } => {
                format!("Expires {} (expired)", jwt_date(expires_at))
            }
            _ => String::new(),
        };
        JwtView {
            header: jwt.header.clone(),
            payload: jwt.payload.clone(),
            expiry,
        }
    }
}

/// Edits a request's auth. Each mode remembers its last value for the life of the view, so
/// switching back restores it; secrets are typed into masked inputs.
pub struct AuthSection {
    mode: Option<AuthMode>,
    unsupported: Option<String>,
    // What Inherit says it inherits; `None` keeps the generic text.
    inherited: Option<SharedString>,
    modes: Vec<AuthMode>,
    scope: AuthScope,
    select: Entity<IdSelect>,
    placement_select: Entity<IdSelect>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    domain: Entity<InputState>,
    token: Entity<InputState>,
    key: Entity<InputState>,
    value: Entity<InputState>,
    // The AWS Sig v4 inputs, in `AWS_FIELDS` order.
    aws: [Entity<InputState>; 6],
    // The EdgeGrid inputs, in `EDGEGRID_FIELDS` order.
    edgegrid: [Entity<InputState>; 7],
    // The Hawk inputs, in `HAWK_FIELDS` order.
    hawk: [Entity<InputState>; 7],
    // The Hawk algorithm and payload-hash flag last loaded or picked; every Hawk edit carries
    // them, so a spelling the picker does not offer survives an unrelated edit.
    hawk_algorithm: String,
    hawk_payload_hash: bool,
    hawk_select: Entity<IdSelect>,
    // The ASAP inputs, in `ASAP_FIELDS` order.
    asap: [Entity<InputState>; 7],
    // The ASAP algorithm last loaded or picked; every ASAP edit carries it, so a spelling the
    // picker does not offer survives an unrelated edit.
    asap_algorithm: String,
    asap_select: Entity<IdSelect>,
    // The EdgeGrid Max Body Size last loaded or validly typed; every EdgeGrid edit carries it.
    edgegrid_max: Option<f64>,
    // Its input has its own subscription, so a refused parse never reaches `emit`.
    max_body_size: Entity<InputState>,
    // Set while the Max Body Size text is not a number; the note shows until it parses.
    max_refused: bool,
    oauth1: Entity<OAuth1Editor>,
    oauth2: Entity<OAuth2Editor>,
    jwt_auth: Entity<JwtEditor>,
    // The `.env` names stored or held for the target, for the secret fields' hints.
    dotenv: DotenvNames,
    // The API key placement last set or loaded; the base each API key edit builds on.
    placement: ApiKeyPlacement,
    memory: HashMap<AuthMode, AuthSpec>,
    // Counts loads, so an edit can tell whether one came between its sending and delivery.
    loads: u64,
    vars: Option<Arc<VariableSet>>,
    // The Bearer token decoded when it last changed; render never decodes.
    jwt: Option<JwtView>,
    masks: ui::SecretMasks,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SectionEdit> for AuthSection {}

impl AuthSection {
    /// A section showing No Auth.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rows = mode_rows(&AuthMode::ALL);
        let select = cx.new(|cx| SelectState::new(rows, Some(IndexPath::new(0)), window, cx));
        let places = ui::id_items("auth-placement", PLACEMENTS.iter().map(|(_, l)| *l));
        let placement_select =
            cx.new(|cx| SelectState::new(places, Some(IndexPath::new(0)), window, cx));
        let mut input = |masked| crate::hidden_tokens::input_or_secret(masked, window, cx, |s| s);
        let (username, password, domain, token, key, value) = (
            input(false),
            input(true),
            input(false),
            input(true),
            input(false),
            input(true),
        );
        let aws = AWS_FIELDS.map(|(_, _, masked)| input(masked));
        let edgegrid = EDGEGRID_FIELDS.map(|(_, _, masked)| input(masked));
        let hawk = HAWK_FIELDS.map(|(_, _, masked)| input(masked));
        let asap = ASAP_FIELDS.map(|(_, _, masked)| input(masked));
        let max_body_size = input(false);
        // Fields whose format is not obvious show a short example while empty.
        let hints = [
            (&username, "jdoe"),
            (&key, "X-API-Key"),
            (&domain, "CORP"),
            (&aws[0], "AKIAIOSFODNN7EXAMPLE"),
            (&aws[3], "execute-api"),
            (&aws[4], "us-east-1"),
            (&aws[5], "default"),
            (&edgegrid[3], "https://akab-xxxx.luna.akamaiapis.net"),
            (&edgegrid[4], "Generated when sent"),
            (&edgegrid[5], "Generated when sent"),
            (&edgegrid[6], "X-Header-One, X-Header-Two"),
            (&max_body_size, "131072"),
            (&hawk[5], "Generated when sent"),
            (&hawk[6], "Generated when sent"),
            (&asap[3], "Same as issuer"),
            (&asap[4], "3600"),
            (&asap[5], "{\"scope\": \"read\"}"),
        ];
        for (state, hint) in hints {
            state.update(cx, |s, cx| s.set_placeholder(hint, window, cx));
        }
        let algorithms = HAWK_ALGORITHMS
            .iter()
            .map(|(key, label)| IdItem::new("auth-hawk-algorithm", key, *label))
            .collect();
        let hawk_select =
            cx.new(|cx| SelectState::new(algorithms, Some(IndexPath::new(0)), window, cx));
        let asap_rows = ASAP_ALGORITHMS
            .iter()
            .map(|alg| IdItem::new("auth-asap-algorithm", alg, *alg))
            .collect();
        let asap_select =
            cx.new(|cx| SelectState::new(asap_rows, Some(IndexPath::new(0)), window, cx));
        let oauth1 = cx.new(|cx| OAuth1Editor::new(window, cx));
        let oauth2 = cx.new(|cx| OAuth2Editor::new(window, cx));
        let jwt_auth = cx.new(|cx| JwtEditor::new(window, cx));
        let mut subs = vec![
            cx.subscribe(&jwt_auth, |this, _, JwtEdit(spec, stamp), cx| {
                if this.mode == Some(AuthMode::Jwt) {
                    this.emit_stamped(AuthSpec::Jwt(spec.clone()), *stamp, cx);
                }
            }),
            cx.subscribe(&jwt_auth, |this, _, JwtMoveSecret(spec), cx| {
                if this.mode == Some(AuthMode::Jwt) {
                    let edit = Edit::MoveToSecret {
                        slotted: Box::new(AuthSpec::Jwt(spec.clone())),
                        pinned: None,
                    };
                    cx.emit(SectionEdit::new(edit).after_loads(this.loads));
                }
            }),
            cx.subscribe(&oauth1, |this, _, OAuth1Edit(spec, stamp), cx| {
                if this.mode == Some(AuthMode::OAuth1) {
                    this.emit_stamped(AuthSpec::OAuth1(spec.clone()), *stamp, cx);
                }
            }),
            // The editor's edit goes out while it is shown, and is remembered for switching back.
            cx.subscribe(&oauth2, |this, _, OAuth2Edit(spec, stamp), cx| {
                if this.mode == Some(AuthMode::OAuth2) {
                    this.emit_stamped(AuthSpec::OAuth2(spec.clone()), *stamp, cx);
                }
            }),
            cx.subscribe(&oauth1, |this, _, OAuth1MoveSecret(spec), cx| {
                if this.mode == Some(AuthMode::OAuth1) {
                    let edit = Edit::MoveToSecret {
                        slotted: Box::new(AuthSpec::OAuth1(spec.clone())),
                        pinned: None,
                    };
                    cx.emit(SectionEdit::new(edit).after_loads(this.loads));
                }
            }),
            cx.subscribe(&oauth2, |this, _, _: &OAuth2MoveSecrets, cx| {
                if this.mode == Some(AuthMode::OAuth2) {
                    cx.emit(SectionEdit::new(Edit::MoveAuthSecrets));
                }
            }),
            cx.subscribe_in(
                &select,
                window,
                |this, _, event: &SelectEvent<Vec<IdItem>>, window, cx| {
                    if let SelectEvent::Confirm(Some(label)) = event
                        && let Some(mode) = this
                            .modes
                            .iter()
                            .copied()
                            .find(|m| m.label() == label.as_ref())
                    {
                        this.set_mode(mode, window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &hawk_select,
                window,
                |this, _, event: &SelectEvent<Vec<IdItem>>, window, cx| {
                    if let SelectEvent::Confirm(Some(label)) = event
                        && let Some((key, _)) =
                            HAWK_ALGORITHMS.iter().find(|(_, l)| *l == label.as_ref())
                        && this.hawk_algorithm != *key
                    {
                        this.set_hawk_algorithm(key, window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &asap_select,
                window,
                |this, _, event: &SelectEvent<Vec<IdItem>>, window, cx| {
                    if let SelectEvent::Confirm(Some(label)) = event
                        && let Some(alg) = ASAP_ALGORITHMS.iter().find(|a| **a == label.as_ref())
                        && this.asap_algorithm != *alg
                    {
                        this.set_asap_algorithm(alg, window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &placement_select,
                window,
                |this, _, event: &SelectEvent<Vec<IdItem>>, window, cx| {
                    if let SelectEvent::Confirm(Some(label)) = event
                        && let Some((p, _)) = PLACEMENTS.iter().find(|(_, l)| *l == label.as_ref())
                    {
                        this.set_placement(*p, window, cx);
                    }
                },
            ),
        ];
        // Any keystroke sends the whole spec of the shown mode, rebuilt from the inputs.
        for state in [&username, &password, &domain, &token, &key, &value]
            .into_iter()
            .chain(&aws)
            .chain(&edgegrid)
            .chain(&hawk)
            .chain(&asap)
        {
            subs.push(cx.subscribe(state, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change)
                    && let Some(auth) = this.current(cx)
                {
                    this.emit(auth, cx);
                }
            }));
        }
        // The decoded claims follow the Bearer text as it is typed.
        subs.push(cx.subscribe(&token, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.refresh_jwt(cx);
            }
        }));
        // A Max Body Size edit is sent only when it parses; otherwise it is only flagged.
        subs.push(
            cx.subscribe(&max_body_size, |this, state, event: &InputEvent, cx| {
                if !matches!(event, InputEvent::Change) {
                    return;
                }
                match parse_max_body_size(&state.read(cx).value()) {
                    Some(max) => {
                        this.max_refused = false;
                        this.edgegrid_max = max;
                        if let Some(auth) = this.current(cx) {
                            this.emit(auth, cx);
                        }
                    }
                    None => this.max_refused = true,
                }
                cx.notify();
            }),
        );
        AuthSection {
            mode: Some(AuthMode::None),
            unsupported: None,
            inherited: None,
            modes: AuthMode::ALL.to_vec(),
            scope: AuthScope::default(),
            select,
            placement_select,
            username,
            password,
            domain,
            token,
            key,
            value,
            aws,
            edgegrid,
            edgegrid_max: None,
            hawk,
            hawk_algorithm: HawkSpec::default().algorithm,
            hawk_payload_hash: false,
            hawk_select,
            asap,
            asap_algorithm: AsapSpec::default().algorithm,
            asap_select,
            max_body_size,
            max_refused: false,
            oauth1,
            oauth2,
            jwt_auth,
            dotenv: DotenvNames::default(),
            placement: ApiKeyPlacement::Header,
            memory: HashMap::new(),
            loads: 0,
            vars: None,
            jwt: None,
            masks: ui::SecretMasks::default(),
            _subs: subs,
        }
    }

    /// Shows `auth` from a snapshot without emitting an edit; a mode the picker does not
    /// offer is shown read-only, as an unmodelled one is.
    pub fn load(&mut self, auth: &AuthSpec, window: &mut Window, cx: &mut Context<Self>) {
        self.loads += 1;
        // A sub-editor's event is delivered after its emit, maybe after this load, so each edit
        // carries the count from when it was sent.
        let loads = self.loads;
        self.oauth1.update(cx, |e, _| e.set_stamp(loads));
        self.oauth2.update(cx, |e, _| e.set_stamp(loads));
        self.jwt_auth.update(cx, |e, _| e.set_stamp(loads));
        match AuthMode::of(auth) {
            Some(mode) if self.modes.contains(&mode) => {
                self.show(mode, auth, window, cx);
                // The editor may skip the echo of its own edit; remember what it shows, which
                // still holds the other grants' fields.
                let shown = match mode {
                    AuthMode::OAuth2 => AuthSpec::OAuth2(self.oauth2.read(cx).spec(cx)),
                    _ => auth.clone(),
                };
                self.memory.insert(mode, shown);
            }
            modelled => {
                self.mode = None;
                self.unsupported = Some(match (modelled, auth) {
                    (Some(mode), _) => mode.label().into(),
                    (None, AuthSpec::Unsupported { mode }) => mode.clone(),
                    _ => "unknown".into(),
                });
                self.select
                    .update(cx, |s, cx| s.set_selected_index(None, window, cx));
                cx.notify();
            }
        }
    }

    /// Sets the level whose auth this is; only the No Auth wording changes.
    pub fn set_scope(&mut self, scope: AuthScope, cx: &mut Context<Self>) {
        self.scope = scope;
        self.share_place(cx);
        cx.notify();
    }

    // The secret fields' place, as this section and its OAuth editors show it.
    fn place(&self) -> SecretPlace {
        SecretPlace {
            scope: self.scope,
            dotenv: self.dotenv.clone(),
            destination: SecretDestination::SecretOrDotenv,
        }
    }

    fn share_place(&mut self, cx: &mut Context<Self>) {
        let place = self.place();
        self.oauth1
            .update(cx, |e, cx| e.set_place(place.clone(), cx));
        self.jwt_auth
            .update(cx, |e, cx| e.set_place(place.clone(), cx));
        self.oauth2.update(cx, |e, cx| e.set_place(place, cx));
    }

    // The action that moves `field`'s literal to a secret.
    fn mover(&self, field: AuthField, cx: &Context<Self>) -> MoveToSecret {
        let this = cx.entity().downgrade();
        Rc::new(move |_, cx| {
            this.update(cx, |s, cx| s.move_to_secret(field, cx)).ok();
        })
    }

    /// Moves `field`'s literal value to a secret: the draft refers to it at once and the
    /// value is kept when the target is saved.
    pub fn move_to_secret(&mut self, field: AuthField, cx: &mut Context<Self>) {
        let Some(mut auth) = self.current(cx) else {
            return;
        };
        let text = self.input(field).read(cx).value().to_string();
        apinata_core::import::replace_auth_secret(&mut auth, &text, MOVE_SLOT);
        let edit = Edit::MoveToSecret {
            slotted: Box::new(auth),
            pinned: None,
        };
        cx.emit(SectionEdit::new(edit).after_loads(self.loads));
    }

    /// Offers only `modes` in the picker, in the order given; a shown mode left out of
    /// them turns read-only.
    pub fn set_modes(&mut self, modes: &[AuthMode], window: &mut Window, cx: &mut Context<Self>) {
        self.modes = modes.to_vec();
        self.select
            .update(cx, |s, cx| s.set_items(mode_rows(modes), window, cx));
        match self.mode {
            Some(mode) if modes.contains(&mode) => {
                let label: SharedString = mode.label().into();
                self.select
                    .update(cx, |s, cx| s.set_selected_value(&label, window, cx));
            }
            Some(mode) => {
                let auth = self
                    .memory
                    .get(&mode)
                    .cloned()
                    .unwrap_or_else(|| mode.empty());
                self.load(&auth, window, cx);
            }
            None => {}
        }
        cx.notify();
    }

    /// The modes the picker offers; [`AuthMode::ALL`] until [`AuthSection::set_modes`].
    pub fn modes(&self) -> &[AuthMode] {
        &self.modes
    }

    /// Sets the text Inherit shows, as `inherit_text` builds it; `None` shows the generic text.
    pub fn set_inherited(&mut self, text: Option<SharedString>, cx: &mut Context<Self>) {
        if self.inherited != text {
            self.inherited = text;
            cx.notify();
        }
    }

    /// The mode shown; `None` while the auth's mode is not modelled.
    pub fn mode(&self) -> Option<AuthMode> {
        self.mode
    }

    /// The mode picker's placeholder while an unsupported mode is shown, naming that mode;
    /// `None` while a modelled mode is shown.
    pub fn mode_placeholder(&self) -> Option<String> {
        match (self.mode, &self.unsupported) {
            (None, Some(kind)) => Some(format!("{kind} (read-only)")),
            _ => None,
        }
    }

    /// Switches to `mode`, sending its remembered value or else its empty value; a type with
    /// no username and password of its own takes the ones shown.
    pub fn set_mode(&mut self, mode: AuthMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.mode == Some(mode) {
            return;
        }
        let mut auth = self
            .memory
            .get(&mode)
            .cloned()
            .unwrap_or_else(|| mode.empty());
        // Basic, Digest, WSSE and NTLM share these fields, so switching never seems to drop
        // what was typed; the type left keeps its own copy in memory.
        if let Some(mut shown) = self.current(cx)
            && let Some((user, pass)) = credentials(&mut shown)
            && let Some((to_user, to_pass)) = credentials(&mut auth)
            && to_user.is_empty()
            && to_pass.is_empty()
        {
            *to_user = std::mem::take(user);
            *to_pass = std::mem::take(pass);
        }
        self.show(mode, &auth, window, cx);
        self.emit(auth, cx);
    }

    /// Sets where the API key goes, sending an edit while the API Key mode is shown.
    pub fn set_placement(
        &mut self,
        placement: ApiKeyPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_placement(placement, window, cx);
        if self.mode == Some(AuthMode::ApiKey)
            && let Some(auth) = self.current(cx)
        {
            self.emit(auth, cx);
        }
    }

    /// Sets the `.env` names stored or held for the target, for the OAuth 2.0 secret badges.
    pub fn set_dotenv(&mut self, names: DotenvNames, cx: &mut Context<Self>) {
        if self.dotenv != names {
            self.dotenv = names.clone();
            self.share_place(cx);
            cx.notify();
        }
        self.oauth2.update(cx, |e, cx| e.set_dotenv(names, cx));
    }

    /// Tint and explain placeholders in the unmasked fields (username, API key name); the
    /// masked fields never show them.
    pub fn set_variables(&mut self, vars: Option<Arc<VariableSet>>, cx: &mut Context<Self>) {
        self.oauth1
            .update(cx, |e, cx| e.set_variables(vars.clone(), cx));
        self.oauth2
            .update(cx, |e, cx| e.set_variables(vars.clone(), cx));
        self.jwt_auth
            .update(cx, |e, cx| e.set_variables(vars.clone(), cx));
        self.vars = vars;
        self.refresh_jwt(cx);
        cx.notify();
    }

    /// The decoded claims of the Bearer token, when it is a JWT.
    pub fn jwt_view(&self) -> Option<JwtView> {
        self.jwt.clone()
    }

    // Decodes the Bearer text, through the variables when it names any. Only the claims are
    // kept; the expanded text is dropped inside core.
    fn refresh_jwt(&mut self, cx: &mut Context<Self>) {
        let text = self.token.read(cx).value().to_string();
        let decoded = if self.mode != Some(AuthMode::Bearer) {
            None
        } else if text.contains("{{") {
            self.vars.as_ref().and_then(|v| v.decode_jwt(&text).ok())
        } else {
            apinata_core::decode_jwt(&text).ok()
        };
        self.jwt = decoded.as_ref().map(JwtView::of);
        cx.notify();
    }

    /// Ends the typing run of every auth input's own undo, as at a save or a reload.
    pub fn end_typing(&self, window: &mut Window, cx: &mut App) {
        let own = [
            &self.username,
            &self.password,
            &self.domain,
            &self.token,
            &self.key,
        ];
        let fields = own.into_iter().chain([&self.value, &self.max_body_size]);
        let typed = fields.chain(&self.aws).chain(&self.edgegrid);
        for input in typed.chain(&self.hawk).chain(&self.asap) {
            crate::ui::end_input_run(input, window, cx);
        }
        self.oauth1.update(cx, |o, cx| o.end_typing(window, cx));
        self.oauth2.update(cx, |o, cx| o.end_typing(window, cx));
        self.jwt_auth.update(cx, |o, cx| o.end_typing(window, cx));
    }

    /// The input behind `field`.
    pub fn input(&self, field: AuthField) -> &Entity<InputState> {
        match field {
            AuthField::Username => &self.username,
            AuthField::Password => &self.password,
            AuthField::Domain => &self.domain,
            AuthField::Token => &self.token,
            AuthField::Key => &self.key,
            AuthField::Value => &self.value,
            AuthField::AccessKeyId => &self.aws[0],
            AuthField::SecretAccessKey => &self.aws[1],
            AuthField::SessionToken => &self.aws[2],
            AuthField::Service => &self.aws[3],
            AuthField::Region => &self.aws[4],
            AuthField::ProfileName => &self.aws[5],
            AuthField::AccessToken => &self.edgegrid[0],
            AuthField::ClientToken => &self.edgegrid[1],
            AuthField::ClientSecret => &self.edgegrid[2],
            AuthField::BaseUrl => &self.edgegrid[3],
            AuthField::Nonce => &self.edgegrid[4],
            AuthField::Timestamp => &self.edgegrid[5],
            AuthField::HeadersToSign => &self.edgegrid[6],
            AuthField::MaxBodySize => &self.max_body_size,
            AuthField::HawkAuthId => &self.hawk[0],
            AuthField::HawkAuthKey => &self.hawk[1],
            AuthField::HawkExt => &self.hawk[2],
            AuthField::HawkApp => &self.hawk[3],
            AuthField::HawkDlg => &self.hawk[4],
            AuthField::HawkNonce => &self.hawk[5],
            AuthField::HawkTimestamp => &self.hawk[6],
            AuthField::AsapIssuer => &self.asap[0],
            AuthField::AsapAudience => &self.asap[1],
            AuthField::AsapKeyId => &self.asap[2],
            AuthField::AsapSubject => &self.asap[3],
            AuthField::AsapExpiresIn => &self.asap[4],
            AuthField::AsapAdditionalClaims => &self.asap[5],
            AuthField::AsapPrivateKey => &self.asap[6],
        }
    }

    // The masked fields of every type but OAuth 2.0, whose editor drops its own.
    fn secret_inputs(&self, cx: &App) -> Vec<Entity<InputState>> {
        let masked = |inputs: &[Entity<InputState>], fields: &[(&str, &str, bool)]| {
            (inputs.iter().zip(fields))
                .filter(|(_, (_, _, masked))| *masked)
                .map(|(input, _)| input.clone())
                .collect::<Vec<_>>()
        };
        [
            vec![
                self.password.clone(),
                self.token.clone(),
                self.value.clone(),
            ],
            masked(&self.aws, &AWS_FIELDS),
            masked(&self.edgegrid, &EDGEGRID_FIELDS),
            masked(&self.hawk, &HAWK_FIELDS),
            masked(&self.asap, &ASAP_FIELDS),
            self.oauth1.read(cx).secret_inputs(),
            self.jwt_auth.read(cx).secret_inputs(),
        ]
        .concat()
    }

    /// Whether an OAuth 2.0 secret is typed but not yet committed.
    pub fn holds_pending(&self, cx: &App) -> bool {
        self.mode == Some(AuthMode::OAuth2) && self.oauth2.read(cx).has_pending_secrets(cx)
    }

    /// The OAuth 2.0 edit a secret typed but not yet committed still owes, so a save or
    /// send can send it first; None when the mode is another or nothing is pending.
    pub fn take_pending(&mut self, cx: &mut Context<Self>) -> Option<Edit> {
        if self.mode != Some(AuthMode::OAuth2) {
            return None;
        }
        let spec = self.oauth2.update(cx, |e, cx| e.take_pending_secrets(cx))?;
        let auth = AuthSpec::OAuth2(spec);
        self.memory.insert(AuthMode::OAuth2, auth.clone());
        Some(Edit::Auth(auth))
    }

    /// Drops an OAuth 2.0 secret typed but not yet committed, as a discard does, and what undo
    /// could bring back in any type's secret fields.
    pub fn drop_pending(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for input in self.secret_inputs(cx) {
            ui::forget_undo(&input, window, cx);
        }
        self.oauth2
            .update(cx, |e, cx| e.drop_pending_secrets(window, cx));
    }

    /// Shows `notice` in the OAuth 2.0 editor, the only mode whose edits warn or refuse.
    pub fn set_notice(&mut self, notice: Option<String>, cx: &mut Context<Self>) {
        self.oauth2.update(cx, |e, cx| e.set_notice(notice, cx));
    }

    /// The OAuth 1.0 editor, shown under [`AuthMode::OAuth1`].
    pub fn oauth1(&self) -> &Entity<OAuth1Editor> {
        &self.oauth1
    }

    /// The JWT Bearer editor, shown under [`AuthMode::Jwt`].
    pub fn jwt_editor(&self) -> &Entity<JwtEditor> {
        &self.jwt_auth
    }

    /// The OAuth 2.0 editor, shown under [`AuthMode::OAuth2`].
    pub fn oauth2(&self) -> &Entity<OAuth2Editor> {
        &self.oauth2
    }

    // The spec of the shown mode as the inputs and placement describe it.
    fn current(&self, cx: &App) -> Option<AuthSpec> {
        let text = |field| self.input(field).read(cx).value().to_string();
        Some(match self.mode? {
            AuthMode::None => AuthSpec::None,
            AuthMode::Inherit => AuthSpec::Inherit,
            AuthMode::Basic => AuthSpec::Basic {
                username: text(AuthField::Username),
                password: text(AuthField::Password),
            },
            AuthMode::Bearer => AuthSpec::Bearer {
                token: text(AuthField::Token),
            },
            AuthMode::ApiKey => AuthSpec::ApiKey {
                key: text(AuthField::Key),
                value: text(AuthField::Value),
                placement: self.placement,
            },
            AuthMode::Digest => AuthSpec::Digest {
                username: text(AuthField::Username),
                password: text(AuthField::Password),
            },
            AuthMode::AwsV4 => AuthSpec::AwsV4 {
                access_key_id: text(AuthField::AccessKeyId),
                secret_access_key: text(AuthField::SecretAccessKey),
                session_token: text(AuthField::SessionToken),
                service: text(AuthField::Service),
                region: text(AuthField::Region),
                profile_name: text(AuthField::ProfileName),
            },
            AuthMode::Wsse => AuthSpec::Wsse {
                username: text(AuthField::Username),
                password: text(AuthField::Password),
            },
            AuthMode::Ntlm => AuthSpec::Ntlm {
                username: text(AuthField::Username),
                password: text(AuthField::Password),
                domain: text(AuthField::Domain),
            },
            AuthMode::EdgeGrid => {
                let mut spec = EdgeGridSpec::default();
                spec.access_token = text(AuthField::AccessToken);
                spec.client_token = text(AuthField::ClientToken);
                spec.client_secret = text(AuthField::ClientSecret);
                spec.base_url = text(AuthField::BaseUrl);
                spec.nonce = text(AuthField::Nonce);
                spec.timestamp = text(AuthField::Timestamp);
                spec.headers_to_sign = text(AuthField::HeadersToSign);
                spec.max_body_size = self.edgegrid_max;
                AuthSpec::EdgeGrid(spec)
            }
            AuthMode::Hawk => {
                let mut spec = HawkSpec::default();
                spec.auth_id = text(AuthField::HawkAuthId);
                spec.auth_key = text(AuthField::HawkAuthKey);
                spec.algorithm = self.hawk_algorithm.clone();
                spec.ext = text(AuthField::HawkExt);
                spec.app = text(AuthField::HawkApp);
                spec.dlg = text(AuthField::HawkDlg);
                spec.nonce = text(AuthField::HawkNonce);
                spec.timestamp = text(AuthField::HawkTimestamp);
                spec.include_payload_hash = self.hawk_payload_hash;
                AuthSpec::Hawk(spec)
            }
            AuthMode::Asap => {
                let mut spec = AsapSpec::default();
                spec.algorithm = self.asap_algorithm.clone();
                spec.issuer = text(AuthField::AsapIssuer);
                spec.audience = text(AuthField::AsapAudience);
                spec.key_id = text(AuthField::AsapKeyId);
                spec.subject = text(AuthField::AsapSubject);
                spec.expires_in = text(AuthField::AsapExpiresIn);
                spec.additional_claims = text(AuthField::AsapAdditionalClaims);
                spec.private_key = text(AuthField::AsapPrivateKey);
                AuthSpec::Asap(spec)
            }
            AuthMode::OAuth1 => AuthSpec::OAuth1(self.oauth1.read(cx).spec(cx)),
            AuthMode::OAuth2 => AuthSpec::OAuth2(self.oauth2.read(cx).spec(cx)),
            AuthMode::Jwt => AuthSpec::Jwt(self.jwt_auth.read(cx).spec(cx)),
        })
    }

    // Puts `auth` on screen under `mode`. Inputs change only when their text differs, so an
    // echo of the user's own typing leaves the caret alone.
    fn show(
        &mut self,
        mode: AuthMode,
        auth: &AuthSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Types share inputs, so a reveal never carries over to another type's values.
        if self.mode != Some(mode) {
            self.masks.forget();
        }
        self.mode = Some(mode);
        self.unsupported = None;
        let label: SharedString = mode.label().into();
        self.select
            .update(cx, |s, cx| s.set_selected_value(&label, window, cx));
        match auth {
            AuthSpec::Basic { username, password }
            | AuthSpec::Digest { username, password }
            | AuthSpec::Wsse { username, password } => {
                set_text(&self.username, username, window, cx);
                self.masks.fill(&self.password, password, window, cx);
            }
            AuthSpec::Ntlm {
                username,
                password,
                domain,
            } => {
                set_text(&self.username, username, window, cx);
                self.masks.fill(&self.password, password, window, cx);
                set_text(&self.domain, domain, window, cx);
            }
            AuthSpec::Bearer { token } => self.masks.fill(&self.token, token, window, cx),
            AuthSpec::ApiKey {
                key,
                value,
                placement,
            } => {
                set_text(&self.key, key, window, cx);
                self.masks.fill(&self.value, value, window, cx);
                self.show_placement(*placement, window, cx);
            }
            AuthSpec::AwsV4 {
                access_key_id,
                secret_access_key,
                session_token,
                service,
                region,
                profile_name,
            } => {
                let values = [
                    access_key_id,
                    secret_access_key,
                    session_token,
                    service,
                    region,
                    profile_name,
                ];
                for (state, value) in self.aws.iter().zip(values) {
                    self.masks.fill(state, value, window, cx);
                }
            }
            AuthSpec::EdgeGrid(e) => {
                let values = [
                    &e.access_token,
                    &e.client_token,
                    &e.client_secret,
                    &e.base_url,
                    &e.nonce,
                    &e.timestamp,
                    &e.headers_to_sign,
                ];
                for (state, value) in self.edgegrid.iter().zip(values) {
                    self.masks.fill(state, value, window, cx);
                }
                self.edgegrid_max = e.max_body_size;
                self.max_refused = false;
                // An echo whose text already parses to the value keeps the user's spelling.
                let shown = parse_max_body_size(&self.max_body_size.read(cx).value());
                if shown != Some(e.max_body_size) {
                    let text = e.max_body_size.map(js_number).unwrap_or_default();
                    set_text(&self.max_body_size, &text, window, cx);
                }
            }
            AuthSpec::Hawk(h) => {
                let values = [
                    &h.auth_id,
                    &h.auth_key,
                    &h.ext,
                    &h.app,
                    &h.dlg,
                    &h.nonce,
                    &h.timestamp,
                ];
                for (state, value) in self.hawk.iter().zip(values) {
                    self.masks.fill(state, value, window, cx);
                }
                self.hawk_payload_hash = h.include_payload_hash;
                self.show_hawk_algorithm(&h.algorithm, window, cx);
            }
            AuthSpec::Asap(a) => {
                let values = [
                    &a.issuer,
                    &a.audience,
                    &a.key_id,
                    &a.subject,
                    &a.expires_in,
                    &a.additional_claims,
                    &a.private_key,
                ];
                for (state, value) in self.asap.iter().zip(values) {
                    self.masks.fill(state, value, window, cx);
                }
                self.show_asap_algorithm(&a.algorithm, window, cx);
            }
            AuthSpec::OAuth1(o) => self.oauth1.update(cx, |e, cx| e.load(o, window, cx)),
            AuthSpec::OAuth2(o) => self.oauth2.update(cx, |e, cx| e.load(o, window, cx)),
            AuthSpec::Jwt(j) => self.jwt_auth.update(cx, |e, cx| e.load(j, window, cx)),
            _ => {}
        }
        self.refresh_jwt(cx);
        cx.notify();
    }

    /// Sets the ASAP algorithm spelling, sending an edit while ASAP is shown.
    pub fn set_asap_algorithm(
        &mut self,
        algorithm: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_asap_algorithm(algorithm, window, cx);
        if self.mode == Some(AuthMode::Asap)
            && let Some(auth) = self.current(cx)
        {
            self.emit(auth, cx);
        }
    }

    // Selects the algorithm's row; a spelling the picker does not offer clears the selection
    // and is shown as the placeholder instead.
    fn show_asap_algorithm(
        &mut self,
        algorithm: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.asap_algorithm = algorithm.to_owned();
        let row = ASAP_ALGORITHMS.iter().position(|a| *a == algorithm);
        self.asap_select.update(cx, |s, cx| {
            s.set_selected_index(row.map(IndexPath::new), window, cx)
        });
        cx.notify();
    }

    /// Sets the Hawk algorithm spelling, sending an edit while Hawk is shown.
    pub fn set_hawk_algorithm(
        &mut self,
        algorithm: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_hawk_algorithm(algorithm, window, cx);
        self.emit_hawk(cx);
    }

    /// Sets whether Hawk signs the payload hash, sending an edit while Hawk is shown.
    pub fn set_hawk_payload_hash(&mut self, on: bool, cx: &mut Context<Self>) {
        self.hawk_payload_hash = on;
        self.emit_hawk(cx);
        cx.notify();
    }

    fn emit_hawk(&mut self, cx: &mut Context<Self>) {
        if self.mode == Some(AuthMode::Hawk)
            && let Some(auth) = self.current(cx)
        {
            self.emit(auth, cx);
        }
    }

    // Selects the algorithm's row; a spelling the picker does not offer clears the selection
    // and is shown as the placeholder instead.
    fn show_hawk_algorithm(
        &mut self,
        algorithm: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hawk_algorithm = algorithm.to_owned();
        let row = HAWK_ALGORITHMS
            .iter()
            .position(|(key, _)| *key == algorithm);
        self.hawk_select.update(cx, |s, cx| {
            s.set_selected_index(row.map(IndexPath::new), window, cx)
        });
        cx.notify();
    }

    fn show_placement(
        &mut self,
        placement: ApiKeyPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.placement = placement;
        if let Some((_, label)) = PLACEMENTS.iter().find(|(p, _)| *p == placement) {
            let label: SharedString = (*label).into();
            self.placement_select
                .update(cx, |s, cx| s.set_selected_value(&label, window, cx));
        }
        cx.notify();
    }

    // A table of inputs, `fields` naming each; plain ones tint placeholders, masked secrets
    // tint a lone reference.
    fn table_fields(
        &self,
        table: &[(&'static str, &'static str, bool)],
        states: &[Entity<InputState>],
        fields: &[AuthField],
        vars: Option<Arc<VariableSet>>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let place = self.place();
        v_flex()
            .gap_2()
            .children(table.iter().zip(states).zip(fields).map(
                |((&(label, id, masked), state), &f)| {
                    if masked {
                        let mover = Some(self.mover(f, cx));
                        secret_field(label, id, state, vars.clone(), &place, mover, cx)
                            .into_any_element()
                    } else {
                        field(label, id, state, vars.clone(), cx).into_any_element()
                    }
                },
            ))
    }

    /// Whether `edit`, which this section sent, was built from a spec a load has since
    /// replaced: a load came after it and the mode shown or the spec remembered for it is no
    /// longer the one sent. Without a load between, a handler's first of two edits never lags.
    pub fn lags(&self, edit: &SectionEdit) -> bool {
        if edit.loads == self.loads {
            return false;
        }
        let Edit::Auth(sent) = &edit.edit else {
            return false;
        };
        let Some(mode) = AuthMode::of(sent) else {
            return false;
        };
        self.mode != Some(mode) || self.memory.get(&mode) != Some(sent)
    }

    fn emit(&mut self, auth: AuthSpec, cx: &mut Context<Self>) {
        if let Some(mode) = AuthMode::of(&auth) {
            self.memory.insert(mode, auth.clone());
        }
        cx.emit(SectionEdit::new(Edit::Auth(auth)).after_loads(self.loads));
    }

    // A sub-editor's edit sent before a load that has run since keeps its send-time stamp and
    // leaves the memory to that load, so `lags` sees the spec the load replaced it with.
    fn emit_stamped(&mut self, auth: AuthSpec, loads: u64, cx: &mut Context<Self>) {
        if loads == self.loads {
            return self.emit(auth, cx);
        }
        cx.emit(SectionEdit::new(Edit::Auth(auth)).after_loads(loads));
    }
}

// The username and password of a type that has them.
fn credentials(auth: &mut AuthSpec) -> Option<(&mut String, &mut String)> {
    match auth {
        AuthSpec::Basic { username, password }
        | AuthSpec::Digest { username, password }
        | AuthSpec::Wsse { username, password }
        | AuthSpec::Ntlm {
            username, password, ..
        } => Some((username, password)),
        _ => None,
    }
}

/// JavaScript `String(n)`, so a loaded 1e300 reads `1e+300` and a non-finite one `Infinity`.
fn js_number(n: f64) -> String {
    ryu_js::Buffer::new().format(n).to_owned()
}

// Max Body Size text as a value: blank clears it, a finite number sets it, anything else
// is refused (`None`).
fn parse_max_body_size(text: &str) -> Option<Option<f64>> {
    let text = text.trim();
    if text.is_empty() {
        return Some(None);
    }
    text.parse::<f64>().ok().filter(|n| n.is_finite()).map(Some)
}

// The read-only decoded token: header, payload, then the expiry line.
fn jwt_block(jwt: &JwtView, cx: &App) -> impl IntoElement {
    let muted = cx.theme().muted_foreground;
    ui::form_row(
        "auth-jwt-row",
        "Decoded",
        v_flex()
            .id("auth-jwt")
            .test_support()
            .gap_1()
            .w(style::WIDE_INPUT_WIDTH)
            .max_w_full()
            .max_h(style::JWT_BLOCK_MAX_HEIGHT)
            .overflow_y_scroll()
            .text_xs()
            .font_family(cx.theme().mono_font_family.clone())
            .child(div().id("auth-jwt-header").child(jwt.header.clone()))
            .child(div().id("auth-jwt-payload").child(jwt.payload.clone()))
            .child(
                div()
                    .id("auth-jwt-expiry")
                    .text_color(muted)
                    .child(jwt.expiry.clone()),
            ),
    )
}

// A labelled input row; with `vars` its placeholders are tinted and explained.
pub(crate) fn field(
    label: &'static str,
    id: &'static str,
    state: &Entity<InputState>,
    vars: Option<Arc<VariableSet>>,
    cx: &App,
) -> impl IntoElement {
    ui::form_row(
        SharedString::from(format!("{id}-row")),
        label,
        var_input(id, state, vars, false, cx),
    )
}

/// Like `field`, but marked as a blank required field (the danger icon and ring) when `invalid`.
pub(crate) fn checked_field(
    label: &'static str,
    id: &'static str,
    state: &Entity<InputState>,
    vars: Option<Arc<VariableSet>>,
    invalid: bool,
    window: &Window,
    cx: &App,
) -> ui::FormRow {
    let input = ui::missing_input(
        Input::new(state)
            .hidden_tokens()
            .id(id)
            .w_full()
            .bg(ui::field_fill(false, cx)),
        div().w_full(),
        state,
        invalid,
        (
            SharedString::from(format!("{id}-danger-ring")).into(),
            SharedString::from(format!("{id}-invalid-icon")).into(),
        ),
        window,
        cx,
    );
    let field = VarField::new(SharedString::from(format!("{id}-vars")), state, input, vars)
        .w(style::WIDE_INPUT_WIDTH)
        .max_w_full();
    ui::form_row(SharedString::from(format!("{id}-row")), label, field)
}

/// What a secret field needs to say where its value lives: the level whose file holds a
/// literal, and the `.env` names known for the target.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SecretPlace {
    /// The level whose file a literal is written in.
    pub scope: AuthScope,
    /// The `.env` names stored or held for the target.
    pub dotenv: DotenvNames,
    /// Where "Move to a secret" puts the value.
    pub destination: SecretDestination,
}

/// Where a secret field's "Move to a secret" puts the value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SecretDestination {
    /// A secret of the environment, or `.env` when no environment can keep it.
    #[default]
    SecretOrDotenv,
    /// Always the collection's `.env`, for settings no environment applies to.
    DotenvOnly,
}

impl SecretDestination {
    /// The move button's tooltip.
    pub fn move_tip(self) -> &'static str {
        match self {
            SecretDestination::SecretOrDotenv => MOVE_TIP,
            SecretDestination::DotenvOnly => MOVE_TIP_DOTENV,
        }
    }
}

/// Moves a secret field's literal value to a secret.
pub(crate) type MoveToSecret = Rc<dyn Fn(&mut Window, &mut App)>;

/// The one secret field every auth and network secret uses: a masked input, with variables
/// (tint only) only while its text is one reference, and beside it where the value lives. A
/// literal written in a file offers "Move to a secret" when `on_move` is given.
pub(crate) fn secret_field(
    label: &'static str,
    id: &'static str,
    state: &Entity<InputState>,
    vars: Option<Arc<VariableSet>>,
    place: &SecretPlace,
    on_move: Option<MoveToSecret>,
    cx: &App,
) -> ui::FormRow {
    let text = state.read(cx).value().to_string();
    secret_field_placing(label, id, state, &text, vars, place, on_move, cx)
}

/// [`secret_field`] whose hint places `placed` rather than the typed text, for a field that
/// commits on Enter or blur and so keeps its value where the last committed text put it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn secret_field_placing(
    label: &'static str,
    id: &'static str,
    state: &Entity<InputState>,
    placed: &str,
    vars: Option<Arc<VariableSet>>,
    place: &SecretPlace,
    on_move: Option<MoveToSecret>,
    cx: &App,
) -> ui::FormRow {
    let text = state.read(cx).value().to_string();
    let hint = secret_hint(
        SharedString::from(format!("{id}-storage")).into(),
        SharedString::from(format!("{id}-move")).into(),
        placed,
        vars.as_deref(),
        place,
        on_move,
        cx,
    );
    let vars = vars.filter(|_| ui::is_variable_reference(&text));
    let input = var_input(id, state, vars, true, cx).tint_only();
    // The hint sits beside the input, which gives up width for it, so a form keeps its
    // height; only a slot too narrow for both wraps the hint below.
    ui::form_row(
        SharedString::from(format!("{id}-row")),
        label,
        h_flex()
            .w_full()
            .flex_wrap()
            .items_center()
            .gap_x(style::SPACE_2)
            .child(
                div()
                    .flex_1()
                    .min_w(style::SECRET_INPUT_MIN_WIDTH)
                    .max_w(style::WIDE_INPUT_WIDTH)
                    .child(input),
            )
            .children(hint),
    )
}

/// The small line naming where a secret field's value `text` lives, with the move action
/// when `on_move` is given and the value is a literal written in a file; None when there is
/// nothing to place. A field laid out in a grid shows it under its row.
pub(crate) fn secret_hint(
    id: ElementId,
    move_id: ElementId,
    text: &str,
    vars: Option<&VariableSet>,
    place: &SecretPlace,
    on_move: Option<MoveToSecret>,
    cx: &App,
) -> Option<impl IntoElement + use<>> {
    let storage = SecretStorage::of(text, place.scope, vars, &place.dotenv)?;
    let on_move = on_move.filter(|_| storage.movable(text));
    let tip = place.destination.move_tip();
    Some(
        h_flex()
            .id(id)
            .test_support()
            .aria_label(storage.text())
            .gap(style::SPACE_2)
            .items_center()
            .flex_none()
            .whitespace_nowrap()
            .text_size(style::TEXT_SMALL)
            .text_color(cx.theme().muted_foreground)
            .child(storage.text())
            .when_some(on_move, |line, on_move| {
                line.child(
                    Button::new(move_id)
                        .solid_ring(cx)
                        .label("Move to a secret")
                        .small()
                        .flex_none()
                        .tooltip(tip)
                        .on_click(move |_, window, cx| on_move(window, cx)),
                )
            }),
    )
}

/// Where "Move to a secret" puts the value.
const MOVE_TIP: &str = "When you save, the value is kept as a secret of the environment, in \
     your keychain; with no environment to keep it, it goes to this collection's .env file, \
     which is kept out of git.";

/// Where "Move to a secret" puts a value no environment applies to.
const MOVE_TIP_DOTENV: &str =
    "When you save, the value goes to this collection's .env file, which is kept out of git.";

// The wide input `id` wrapped in its `VarField`; a secret one has the eye that reveals it.
fn var_input(
    id: &'static str,
    state: &Entity<InputState>,
    vars: Option<Arc<VariableSet>>,
    secret: bool,
    cx: &App,
) -> VarField {
    // A secret draws the same marks as any field; while it is masked there are none to draw.
    let input = ui::padded_input(
        Input::new(state)
            .id(id)
            .w_full()
            .bg(ui::field_fill(false, cx))
            .map(|input| match secret {
                true => input.secret_marks(id, state, cx),
                false => input.hidden_tokens().unmarked_badge(id, state, cx),
            }),
        state,
    );
    VarField::new(SharedString::from(format!("{id}-vars")), state, input, vars)
        .w(style::WIDE_INPUT_WIDTH)
        .max_w_full()
}

/// The picker label for `auth`, or the written mode when the editor does not model it.
pub fn auth_label(auth: &AuthSpec) -> &str {
    match (AuthMode::of(auth), auth) {
        (Some(mode), _) => mode.label(),
        (None, AuthSpec::Unsupported { mode }) => mode.as_str(),
        (None, _) => "unknown",
    }
}

// The inherited auth's label and the level it comes from: `Bearer Token from the collection`.
fn inherited_words(inherited: &InheritedAuth, collection: &Collection) -> String {
    let label = auth_label(inherited.auth());
    match inherited.source() {
        AuthSource::Folder(path) => {
            let name = collection
                .folder(path)
                .map_or(path.file_name(), |f| f.name());
            format!("{label} from folder \"{name}\"")
        }
        _ => format!("{label} from the collection"),
    }
}

/// The Inherit text for `inherited`: the inherited mode's picker label, or the written mode
/// when the editor does not model it, and the collection or the folder by its name.
pub fn inherit_text(inherited: &InheritedAuth, collection: &Collection) -> String {
    format!("Inherits {}.", inherited_words(inherited, collection))
}

// The masked inputs, re-checked every render so a lone reference shows while typed.
const SECRET_FIELDS: [AuthField; 10] = [
    AuthField::Password,
    AuthField::Token,
    AuthField::Value,
    AuthField::SecretAccessKey,
    AuthField::SessionToken,
    AuthField::AccessToken,
    AuthField::ClientToken,
    AuthField::ClientSecret,
    AuthField::HawkAuthKey,
    AuthField::AsapPrivateKey,
];

impl Render for AuthSection {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for f in SECRET_FIELDS {
            let input = self.input(f).clone();
            self.masks.apply(&input, window, cx);
        }
        let vars = self.vars.clone();
        let place = self.place();
        let content = match (self.mode, &self.unsupported) {
            (None, kind) => div()
                .id("auth-unsupported")
                .test_support()
                .child(format!(
                    "This auth mode ({}) is not editable here; it is kept as written.",
                    kind.as_deref().unwrap_or("unknown")
                ))
                .into_any_element(),
            (Some(AuthMode::None), _) => div()
                .id("auth-none")
                .aria_label(self.scope.no_auth_text())
                .test_support()
                .child(self.scope.no_auth_text())
                .into_any_element(),
            (Some(AuthMode::Inherit), _) => {
                let text = self
                    .inherited
                    .clone()
                    .unwrap_or_else(|| "Auth is inherited from the folder or collection.".into());
                div()
                    .id("auth-inherit")
                    .aria_label(text.clone())
                    .test_support()
                    .child(text)
                    .into_any_element()
            }
            (Some(AuthMode::Basic | AuthMode::Digest | AuthMode::Wsse), _) => v_flex()
                .gap_2()
                .child(field(
                    "Username",
                    "auth-username",
                    &self.username,
                    vars.clone(),
                    cx,
                ))
                .child(secret_field(
                    "Password",
                    "auth-password",
                    &self.password,
                    vars.clone(),
                    &place,
                    Some(self.mover(AuthField::Password, cx)),
                    cx,
                ))
                .into_any_element(),
            (Some(AuthMode::Ntlm), _) => v_flex()
                .gap_2()
                .child(field(
                    "Username",
                    "auth-username",
                    &self.username,
                    vars.clone(),
                    cx,
                ))
                .child(secret_field(
                    "Password",
                    "auth-password",
                    &self.password,
                    vars.clone(),
                    &place,
                    Some(self.mover(AuthField::Password, cx)),
                    cx,
                ))
                .child(field("Domain", "auth-domain", &self.domain, vars, cx))
                // A final 401 through a proxy that switched connections looks like a wrong
                // password, so the form says up front how to avoid it.
                .child(ui::form_note(
                    "auth-ntlm-proxy-note",
                    "When you go through a proxy, use an https address. Over plain http, sign-in \
                     can fail as if the password were wrong.",
                ))
                .into_any_element(),
            (Some(AuthMode::Bearer), _) => v_flex()
                .gap_2()
                .child(secret_field(
                    "Token",
                    "auth-token",
                    &self.token,
                    vars,
                    &place,
                    Some(self.mover(AuthField::Token, cx)),
                    cx,
                ))
                .children(self.jwt.as_ref().map(|j| jwt_block(j, cx)))
                .into_any_element(),
            (Some(AuthMode::ApiKey), _) => v_flex()
                .gap_2()
                .child(field("Key", "auth-key", &self.key, vars.clone(), cx))
                .child(secret_field(
                    "Value",
                    "auth-value",
                    &self.value,
                    vars,
                    &place,
                    Some(self.mover(AuthField::Value, cx)),
                    cx,
                ))
                .child(ui::form_row(
                    "auth-placement-row",
                    "Add to",
                    div()
                        .w(style::MODE_SELECT_WIDTH)
                        .max_w_full()
                        .child(ui::select_field(&self.placement_select).id("auth-placement")),
                ))
                .into_any_element(),
            (Some(AuthMode::AwsV4), _) => self
                .table_fields(&AWS_FIELDS, &self.aws, &AWS_AUTH_FIELDS, vars, cx)
                .into_any_element(),
            (Some(AuthMode::EdgeGrid), _) => v_flex()
                .gap_2()
                .child(self.table_fields(
                    &EDGEGRID_FIELDS,
                    &self.edgegrid,
                    &EDGEGRID_AUTH_FIELDS,
                    vars,
                    cx,
                ))
                .child(field(
                    "Max body size",
                    "auth-eg-max-body-size",
                    &self.max_body_size,
                    None,
                    cx,
                ))
                .when(self.max_refused, |v| {
                    v.child(ui::form_note(
                        "auth-eg-max-body-size-error",
                        "Max body size must be a number; the last valid value is kept.",
                    ))
                })
                .into_any_element(),
            (Some(AuthMode::Hawk), _) => {
                let known = HAWK_ALGORITHMS
                    .iter()
                    .any(|(key, _)| *key == self.hawk_algorithm);
                let unknown = (!known).then(|| self.hawk_algorithm.clone());
                v_flex()
                    .gap_2()
                    .child(self.table_fields(
                        &HAWK_FIELDS[..2],
                        &self.hawk[..2],
                        &HAWK_AUTH_FIELDS[..2],
                        vars.clone(),
                        cx,
                    ))
                    .child(ui::form_row(
                        "auth-hawk-algorithm-row",
                        "Algorithm",
                        div().w(style::MODE_SELECT_WIDTH).max_w_full().child(
                            ui::select_field(&self.hawk_select)
                                .id("auth-hawk-algorithm")
                                .when_some(unknown, |s, p| s.placeholder(p)),
                        ),
                    ))
                    .child(self.table_fields(
                        &HAWK_FIELDS[2..],
                        &self.hawk[2..],
                        &HAWK_AUTH_FIELDS[2..],
                        vars,
                        cx,
                    ))
                    .child(ui::form_row(
                        "auth-hawk-include-payload-hash-row",
                        "",
                        ui::checkbox("auth-hawk-include-payload-hash", self.hawk_payload_hash)
                            .label("Include payload hash")
                            .on_click(
                                cx.listener(|t, on: &bool, _, cx| t.set_hawk_payload_hash(*on, cx)),
                            ),
                    ))
                    .into_any_element()
            }
            (Some(AuthMode::Asap), _) => {
                let known = ASAP_ALGORITHMS.contains(&self.asap_algorithm.as_str());
                let unknown = (!known).then(|| self.asap_algorithm.clone());
                v_flex()
                    .gap_2()
                    .child(ui::form_row(
                        "auth-asap-algorithm-row",
                        "Algorithm",
                        div().w(style::MODE_SELECT_WIDTH).max_w_full().child(
                            ui::select_field(&self.asap_select)
                                .id("auth-asap-algorithm")
                                .when_some(unknown, |s, p| s.placeholder(p)),
                        ),
                    ))
                    .child(self.table_fields(&ASAP_FIELDS, &self.asap, &ASAP_AUTH_FIELDS, vars, cx))
                    .into_any_element()
            }
            (Some(AuthMode::OAuth1), _) => self.oauth1.clone().into_any_element(),
            (Some(AuthMode::OAuth2), _) => self.oauth2.clone().into_any_element(),
            (Some(AuthMode::Jwt), _) => self.jwt_auth.clone().into_any_element(),
        };
        v_flex()
            .size_full()
            .gap_2()
            .child(
                div().w(style::MODE_SELECT_WIDTH).max_w_full().child(
                    ui::select_field(&self.select)
                        .id("auth-mode")
                        .menu_max_h(ui::menu_fits(AuthMode::ALL.len()))
                        .when_some(self.mode_placeholder(), |s, p| s.placeholder(p)),
                ),
            )
            .child(content)
    }
}
