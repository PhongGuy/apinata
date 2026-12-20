//! A secret field masked again by its eye shows nothing derived from its text, a lone
//! variable reference included: no tint, no tooltip, no list and no accessible value.

use crate::support;

use std::sync::Arc;

use apinata_app::auth_section::{AuthField, AuthSection};
use apinata_app::network_section::{CertField, NetworkSection};
use apinata_app::oauth2_editor::OAuth2Field;
use apinata_app::theme::{VarKind, var_tint};
use apinata_core::{
    AuthSpec, CollectionNetwork, CollectionProxy, OAuth2Flow, OAuth2Spec, ProxyAuth, ProxyConfig,
};
use gpui_kit::base::test_support::{snapshots, texts};
use gpui_kit::component::input::InputState;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, ElementId, Entity, InputEvent as _, Modifiers,
    MouseMoveEvent, Pixels, TestAppContext, point, px,
};
use support::*;

// A name and a value no label of the app holds, so a hit on either is the field's content.
const REFERENCE: &str = "{{zqref}}";
const OTHER: &str = "{{zqnope}}";
const VARS_ROOT: &str = "opencollection: 1.0.0\ninfo:\n  name: c\nrequest:\n  variables:\n    - name: zqref\n      value: zqvalue\n";

// A variable set that defines `zqref` and leaves `zqnope` undefined.
fn vars() -> (tempfile::TempDir, Arc<apinata_core::VariableSet>) {
    let dir = write_tree(&[
        ("opencollection.yml", VARS_ROOT),
        ("a.yml", &request("a", "x")),
    ]);
    let c = apinata_core::Collection::open(dir.path()).unwrap();
    let options = apinata_core::ContextOptions::new().process_env(Vec::<(String, String)>::new());
    let ctx = apinata_core::VarContext::new(&c, options).unwrap();
    let set = Arc::new(ctx.variables(c.request(&ip("a.yml")).unwrap()));
    (dir, set)
}

// The Auth section showing `spec`, with the variables loaded.
fn auth(
    cx: &mut TestAppContext,
    spec: AuthSpec,
) -> (tempfile::TempDir, AnyWindowHandle, Entity<AuthSection>) {
    let (dir, vars) = vars();
    let (win, host) = host_section(cx, AuthSection::new);
    let s = host.read_with(cx, |h, _| h.view.clone());
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| {
            s.load(&spec, w, cx);
            s.set_variables(Some(vars), cx);
        })
    })
    .unwrap();
    frame(cx, win);
    frame(cx, win);
    (dir, win, s)
}

fn bearer(token: &str) -> AuthSpec {
    AuthSpec::Bearer {
        token: token.into(),
    }
}

// What the frame already drawn shows of the input at `id`.
#[derive(Debug, PartialEq)]
struct Seen {
    masked: bool,
    // Quads in any variable tint inside the field.
    tints: usize,
    value: Option<String>,
    // Accessible or drawn text anywhere in the window that holds the reference or its value.
    told: Vec<String>,
    tooltip: bool,
    list: bool,
}

impl Seen {
    fn clean() -> Seen {
        Seen {
            masked: true,
            tints: 0,
            value: None,
            told: Vec::new(),
            tooltip: false,
            list: false,
        }
    }
}

fn seen(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: &ElementId,
    state: &Entity<InputState>,
) -> Seen {
    let masked = state.read_with(cx, |i, _| i.presentation().is_masked());
    let id = id.clone();
    cx.update_window(win, |_, w, cx| {
        let b = w.find(id.clone()).bounds();
        let scale = w.scale_factor();
        let colors = VarKind::ALL.map(|kind| var_tint(kind, cx));
        let tints = (whole_quads(w).into_iter())
            .filter(|q| {
                let x = q.bounds.origin.x.0 / scale;
                let y = q.bounds.origin.y.0 / scale;
                (q.background.as_solid()).is_some_and(|c| colors.contains(&c))
                    && x >= f32::from(b.left()) - 0.5
                    && x <= f32::from(b.right())
                    && y >= f32::from(b.top()) - 0.5
                    && y <= f32::from(b.bottom())
            })
            .count();
        let telling = |s: &str| s.contains("zq") || s.contains("{{");
        let all = snapshots(w);
        let mut told: Vec<String> = (all.iter())
            .flat_map(|e| [e.label(), e.value(), e.description()])
            .flatten()
            .filter(|s| telling(s))
            .map(str::to_owned)
            .collect();
        told.extend(
            (texts(w).iter())
                .map(|t| t.text().to_owned())
                .filter(|s| telling(s)),
        );
        Seen {
            masked,
            tints,
            value: w.find(id.clone()).value().map(str::to_owned),
            told,
            tooltip: w.try_find("var-tooltip").is_some(),
            list: w.try_find("var-complete").is_some(),
        }
    })
    .unwrap()
}

// Presses the eye of the input at `id` and draws exactly one frame.
fn press_eye(cx: &mut TestAppContext, win: AnyWindowHandle, id: &ElementId) {
    let id = id.clone();
    cx.update_window(win, |_, w, cx| w.within(id).click("toggle-mask", cx))
        .unwrap();
    cx.update_window(win, |_, w, cx| w.render_frame(cx))
        .unwrap();
}

fn field_and_eye(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: &ElementId,
) -> (Bounds<Pixels>, Bounds<Pixels>) {
    let id = id.clone();
    cx.update_window(win, |_, w, _| {
        (
            w.find(id.clone()).bounds(),
            w.within(id).find("toggle-mask").bounds(),
        )
    })
    .unwrap()
}

// Moves the pointer over the text of the input at `id` and lets a tooltip open.
fn hover_text(cx: &mut TestAppContext, win: AnyWindowHandle, id: &ElementId) {
    let field = bounds_of(cx, win, id.clone());
    let at = point(field.left() + px(24.), field.center().y);
    cx.update_window(win, |_, w, cx| {
        let event = MouseMoveEvent {
            position: at,
            pressed_button: None,
            modifiers: Modifiers::default(),
        };
        w.dispatch_event(event.to_platform_input(), cx);
        w.render_frame(cx);
    })
    .unwrap();
    frame(cx, win);
}

// Replaces the text of the input at `id` as the keyboard would, then draws one frame.
fn retype(cx: &mut TestAppContext, win: AnyWindowHandle, id: &ElementId, text: &str) {
    let id = id.clone();
    cx.update_window(win, |_, w, cx| {
        w.click(id, cx);
        w.press(&key("a"), cx);
        w.press("backspace", cx);
        w.input(text, cx);
    })
    .unwrap();
    cx.update_window(win, |_, w, cx| w.render_frame(cx))
        .unwrap();
}

// The input at `id`, holding one reference, is masked by its eye: the very next frame and
// every later one show nothing of it, hovered or not, and neither it nor its eye moves.
fn assert_a_masked_reference_is_clean(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: impl Into<ElementId>,
    state: &Entity<InputState>,
) {
    let id = id.into();
    reveal_in_section(cx, win, id.clone());
    frame(cx, win);
    // Whether it starts shown is today's rule and not judged here; it is shown first.
    if state.read_with(cx, |i, _| i.presentation().is_masked()) {
        press_eye(cx, win, &id);
    }
    let shown = seen(cx, win, &id, state);
    assert!(!shown.masked, "{id:?}: not shown before the press");
    assert_eq!(shown.value.as_deref(), Some(REFERENCE), "{id:?}: shown");
    let before = field_and_eye(cx, win, &id);

    press_eye(cx, win, &id);
    assert_eq!(
        seen(cx, win, &id, state),
        Seen::clean(),
        "{id:?}: the frame after the press"
    );
    assert_eq!(
        field_and_eye(cx, win, &id),
        before,
        "{id:?}: moved when masked"
    );

    hover_text(cx, win, &id);
    assert_eq!(seen(cx, win, &id, state), Seen::clean(), "{id:?}: hovered");
    frame(cx, win);
    assert_eq!(seen(cx, win, &id, state), Seen::clean(), "{id:?}: settled");
}

#[gpui_kit::test]
fn a_masked_reference_in_the_bearer_token_is_clean(cx: &mut TestAppContext) {
    let (_dir, win, s) = auth(cx, bearer(REFERENCE));
    let token = s.read_with(cx, |s, _| s.input(AuthField::Token).clone());
    // The premise: shown, the lone reference carries its tint.
    let id = ElementId::from("auth-token");
    let shown = seen(cx, win, &id, &token);
    assert!(!shown.masked);
    assert_eq!(shown.tints, 1, "a shown reference is tinted");
    assert_a_masked_reference_is_clean(cx, win, "auth-token", &token);
}

#[gpui_kit::test]
fn a_masked_reference_in_the_oauth2_client_secret_is_clean(cx: &mut TestAppContext) {
    let mut spec = OAuth2Spec::new(OAuth2Flow::Password);
    spec.client_secret = REFERENCE.into();
    let (_dir, win, s) = auth(cx, AuthSpec::OAuth2(spec));
    let id = OAuth2Field::ClientSecret.id();
    let secret = s.read_with(cx, |s, cx| {
        s.oauth2().read(cx).input(OAuth2Field::ClientSecret).clone()
    });
    assert_eq!(
        seen(cx, win, &ElementId::from(id), &secret).tints,
        1,
        "a shown reference is tinted"
    );
    assert_a_masked_reference_is_clean(cx, win, id, &secret);
}

fn network(
    cx: &mut TestAppContext,
    network: CollectionNetwork,
) -> (AnyWindowHandle, Entity<NetworkSection>) {
    let (win, host) = host_section(cx, |w, cx| {
        NetworkSection::new(std::path::PathBuf::from("/c"), w, cx)
    });
    let s = host.read_with(cx, |h, _| h.view.clone());
    cx.update_window(win, |_, w, cx| {
        s.update(cx, |s, cx| s.load(&network, w, cx))
    })
    .unwrap();
    frame(cx, win);
    (win, s)
}

#[gpui_kit::test]
fn a_masked_reference_in_the_proxy_password_is_clean(cx: &mut TestAppContext) {
    let mut proxy = ProxyConfig::new("http", "proxy.local", "3128");
    proxy.auth = Some(ProxyAuth::new("u", REFERENCE));
    let mut settings = CollectionNetwork::default();
    settings.proxy = CollectionProxy::Custom(proxy);
    let (win, _s) = network(cx, settings);
    let id = ElementId::from("proxy-password");
    cx.update_window(win, |_, w, cx| w.click(id.clone(), cx))
        .unwrap();
    let password = focused(cx, win);
    assert_a_masked_reference_is_clean(cx, win, id, &password);
}

#[gpui_kit::test]
fn a_masked_reference_in_a_certificate_passphrase_is_clean(cx: &mut TestAppContext) {
    let mut cert = apinata_core::ClientCertificate::pem("a.test", "c.pem", "k.pem");
    cert.passphrase = REFERENCE.into();
    let mut settings = CollectionNetwork::default();
    settings.certificates = vec![cert];
    let (win, s) = network(cx, settings);
    let passphrase = s
        .read_with(cx, |s, _| s.cert_input(0, CertField::Passphrase).cloned())
        .expect("a row");
    assert_a_masked_reference_is_clean(cx, win, ("cert-passphrase", 0usize), &passphrase);
}

// The input that has the focus.
fn focused(cx: &mut TestAppContext, win: AnyWindowHandle) -> Entity<InputState> {
    use gpui_kit::component::WindowExt as _;
    cx.update_window(win, |_, w, cx| w.focused_input(cx))
        .unwrap()
        .and_then(|input| input.as_input().cloned())
        .expect("a focused input")
}

// Text around a reference is a literal: it is masked and gets no tint, shown or not.
#[gpui_kit::test]
fn text_around_a_reference_is_never_tinted(cx: &mut TestAppContext) {
    let (_dir, win, s) = auth(cx, bearer("Bearer {{zqref}}"));
    let token = s.read_with(cx, |s, _| s.input(AuthField::Token).clone());
    let id = ElementId::from("auth-token");
    assert_eq!(seen(cx, win, &id, &token), Seen::clean());
    hover_text(cx, win, &id);
    assert_eq!(seen(cx, win, &id, &token), Seen::clean(), "hovered");
    press_eye(cx, win, &id);
    let shown = seen(cx, win, &id, &token);
    assert_eq!((shown.masked, shown.tints), (false, 0), "shown by the eye");
    assert!(!shown.tooltip && !shown.list);
}

// An undefined reference is marked while shown; masked by the eye its mark goes too, and
// an open `{{` or a literal typed over it brings no tint, mark or list back.
#[gpui_kit::test]
fn a_masked_undefined_reference_and_typing_over_it_show_nothing(cx: &mut TestAppContext) {
    let (_dir, win, s) = auth(cx, bearer(OTHER));
    let token = s.read_with(cx, |s, _| s.input(AuthField::Token).clone());
    let id = ElementId::from("auth-token");
    let shown = seen(cx, win, &id, &token);
    assert_eq!((shown.masked, shown.tints), (false, 1), "shown and marked");
    press_eye(cx, win, &id);
    assert_eq!(seen(cx, win, &id, &token), Seen::clean(), "masked");
    hover_text(cx, win, &id);
    assert_eq!(seen(cx, win, &id, &token), Seen::clean(), "hovered");
    for text in ["{{zq", "zqliteral"] {
        retype(cx, win, &id, text);
        assert_eq!(seen(cx, win, &id, &token), Seen::clean(), "typed {text}");
        hover_text(cx, win, &id);
        assert_eq!(seen(cx, win, &id, &token), Seen::clean(), "{text} hovered");
    }
}

// A shown reference that turns into a literal is masked in the frame the text changes, with
// no tint left over; turned back and masked by the eye it is clean again.
#[gpui_kit::test]
fn a_reference_turned_literal_leaves_no_tint_behind(cx: &mut TestAppContext) {
    let (_dir, win, s) = auth(cx, bearer(REFERENCE));
    let token = s.read_with(cx, |s, _| s.input(AuthField::Token).clone());
    let id = ElementId::from("auth-token");
    assert_eq!(seen(cx, win, &id, &token).tints, 1);
    retype(cx, win, &id, "zqliteral");
    assert_eq!(seen(cx, win, &id, &token), Seen::clean(), "a literal");
    retype(cx, win, &id, REFERENCE);
    frame(cx, win);
    if !token.read_with(cx, |i, _| i.presentation().is_masked()) {
        press_eye(cx, win, &id);
    }
    assert_eq!(
        seen(cx, win, &id, &token),
        Seen::clean(),
        "a reference again"
    );
}

// A secret row of the environment table is masked whatever it holds, a reference included.
#[gpui_kit::test]
fn a_reference_in_a_secret_environment_value_is_clean(cx: &mut TestAppContext) {
    const DEV: &str =
        "name: dev\nvariables:\n  - name: host\n    value: x\n  - secret: true\n    name: token\n";
    let col = write_tree(&[("opencollection.yml", ROOT), ("environments/dev.yml", DEV)]);
    let (_state, ws, root) = open_dir(cx, &col);
    let (win, _ed) = env_editor(cx, &ws, &root);
    let id = ElementId::from(("env-value", 1usize));
    retype(cx, win, &id, REFERENCE);
    let value = focused(cx, win);
    assert_eq!(seen(cx, win, &id, &value), Seen::clean(), "typed");
    hover_text(cx, win, &id);
    assert_eq!(seen(cx, win, &id, &value), Seen::clean(), "hovered");
    retype(cx, win, &id, OTHER);
    assert_eq!(seen(cx, win, &id, &value), Seen::clean(), "undefined");
}
