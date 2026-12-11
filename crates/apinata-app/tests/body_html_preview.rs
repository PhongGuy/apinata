//! HTML Preview: an HTML body laid out by the kit's renderer from the format menu, with links
//! that open nothing and images that load only from data: URLs.

use crate::support;
use crate::support::Opened as _;

use std::sync::Arc;

use apinata_app::body_view::BodyView;
use apinata_app::html_preview;
use apinata_app::image_guard::Refusal;
use apinata_core::{Outcome, RequestResult, Response};
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AnyWindowHandle, AppContext, Entity, ImageSource, RenderImage, SharedString, SharedUri,
    TestAppContext, WeakEntity, WindowOptions, point, px,
};
use html_preview::PreviewImages;
use support::*;

fn typed(content_type: &str, body: &str) -> Arc<RequestResult> {
    let r = Response::new(200)
        .with_header("content-type", content_type)
        .with_body(body.as_bytes().to_vec(), body);
    Arc::new(RequestResult::from_parts(
        ip("a.yml"),
        "a",
        Outcome::Passed,
        Some(r),
        Vec::new(),
    ))
}

fn host(cx: &mut TestAppContext, r: Arc<RequestResult>) -> (AnyWindowHandle, Entity<BodyView>) {
    support::init(cx);
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, |w, cx| {
                cx.new(|cx| BodyView::new(w, cx))
            })
        })
        .opened(cx)
        .unwrap();
    cx.update_window(win, |_, w, cx| {
        view.update(cx, |v, cx| v.show(Some(r), w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    frame(cx, win);
    (win, view)
}

const PAGE: &str = "<html><head><style>p{color:red}</style><script>alert(1)</script></head>\
    <body><h1>Title</h1><p>Hello</p><ul><li>one</li></ul></body></html>";

#[gpui_kit::test]
fn preview_is_offered_for_html_only(cx: &mut TestAppContext) {
    let (win, _view) = host(cx, typed("text/html", PAGE));
    let entries = format_entries(cx, win);
    assert!(entries.iter().any(|e| e == "Preview"), "{entries:?}");

    let (win, _view) = host(cx, typed("application/json", r#"{"a":1}"#));
    let entries = format_entries(cx, win);
    assert!(!entries.iter().any(|e| e == "Preview"), "{entries:?}");
}

#[gpui_kit::test]
fn preview_replaces_the_editor_until_raw_is_chosen(cx: &mut TestAppContext) {
    let (win, view) = host(cx, typed("text/html", PAGE));
    assert!(present(cx, win, "body-editor"));
    choose_format(cx, win, "Preview");
    assert!(cx.update(|cx| view.read(cx).previewing()));
    assert!(present(cx, win, "body-html-preview"));
    assert!(!present(cx, win, "body-editor"));
    let html = cx.update(|cx| view.read(cx).preview_markdown()).unwrap();
    assert!(html.starts_with("# Title\n\nHello\n\n- one"), "{html}");
    assert!(!html.contains("alert") && !html.contains("color"), "{html}");

    choose_format(cx, win, "Raw");
    assert!(!cx.update(|cx| view.read(cx).previewing()));
    assert!(present(cx, win, "body-editor"));
    assert!(!present(cx, win, "body-html-preview"));
}

#[gpui_kit::test]
fn preview_stays_on_for_the_next_html_body_only(cx: &mut TestAppContext) {
    let (win, view) = host(cx, typed("text/html", PAGE));
    choose_format(cx, win, "Preview");
    let json = typed("application/json", r#"{"a":1}"#);
    cx.update_window(win, |_, w, cx| {
        view.update(cx, |v, cx| v.show(Some(json), w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    assert!(!cx.update(|cx| view.read(cx).previewing()));
    assert!(present(cx, win, "body-editor"));

    let html = typed("text/html", PAGE);
    cx.update_window(win, |_, w, cx| {
        view.update(cx, |v, cx| v.show(Some(html), w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.update(|cx| view.read(cx).previewing()));
}

#[gpui_kit::test]
fn a_locked_preview_shows_the_source_until_unlocked(cx: &mut TestAppContext) {
    let (win, view) = host(cx, typed("text/html", PAGE));
    choose_format(cx, win, "Preview");
    let show = |cx: &mut TestAppContext, locked: bool| {
        cx.update_window(win, |_, w, cx| {
            view.update(cx, |v, cx| {
                v.set_preview_locked(locked);
                v.show(Some(typed("text/html", PAGE)), w, cx)
            })
        })
        .unwrap();
        cx.run_until_parked();
        frame(cx, win);
    };
    show(cx, true);
    assert!(!cx.update(|cx| view.read(cx).previewing()));
    assert!(present(cx, win, "body-editor"));
    assert!(cx.update(|cx| view.read(cx).preview_markdown()).is_none());
    choose_format(cx, win, "Preview");
    assert!(!cx.update(|cx| view.read(cx).previewing()));

    show(cx, false);
    assert!(cx.update(|cx| view.read(cx).previewing()));
}

#[test]
fn a_remote_or_file_image_is_never_handed_to_the_loader() {
    for uri in [
        "http://127.0.0.1:9/p.png",
        "https://example.invalid/p.png",
        "file:///etc/passwd",
        "p.png",
    ] {
        let source = html_preview::image_source(
            &WeakEntity::new_invalid(),
            &SharedUri::from(uri.to_string()),
        );
        assert!(
            !matches!(source, ImageSource::Resource(_)),
            "{uri} would be fetched"
        );
    }
}

#[test]
fn a_data_image_is_never_handed_to_gpui_as_raw_bytes() {
    // The eight-byte PNG signature, base64.
    let uri = SharedUri::from("data:image/png;base64,iVBORw0KGgo=".to_string());
    assert!(matches!(
        html_preview::image_source(&WeakEntity::new_invalid(), &uri),
        ImageSource::Custom(_)
    ));
}

// A data: GIF whose logical screen is `w` x `h` holding one 1x1 frame.
fn data_gif(w: u16, h: u16) -> String {
    use base64::Engine as _;
    let mut gif = b"GIF89a".to_vec();
    gif.extend_from_slice(&w.to_le_bytes());
    gif.extend_from_slice(&h.to_le_bytes());
    gif.extend_from_slice(&[0x80, 0, 0, 0, 0, 0, 255, 255, 255]);
    gif.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 0x01, 0, 0x3B]);
    let data = base64::engine::general_purpose::STANDARD.encode(gif);
    format!("data:image/gif;base64,{data}")
}

#[test]
fn a_data_gif_declaring_a_huge_canvas_is_refused_before_decoding() {
    // The refusal comes from the header, so nothing large is allocated either way.
    assert_eq!(
        html_preview::load_data_image(&data_gif(65535, 65535)).err(),
        Some(Refusal::TooLarge {
            width: 65535,
            height: 65535
        })
    );
    assert_eq!(
        html_preview::load_data_image(&data_gif(2, 2))
            .map(|i| i.frame_count())
            .ok(),
        Some(1)
    );
}

#[test]
fn a_data_image_over_the_payload_cap_is_refused_unread() {
    let data = "A".repeat(html_preview::MAX_DATA_IMAGE_BYTES + 4);
    let uri = format!("data:image/png;base64,{data}");
    assert_eq!(
        html_preview::load_data_image(&uri).err(),
        Some(Refusal::Oversized)
    );
}

// A window showing the preview of `markdown` while `shown`. It keeps only a weak handle on
// the preview's image store, so the store lives exactly as long as the preview renders. A
// `budget` gives the store a smaller byte budget than the app's.
struct Shown {
    markdown: SharedString,
    shown: bool,
    budget: Option<u64>,
    images: WeakEntity<PreviewImages>,
}

impl gpui_kit::Render for Shown {
    fn render(
        &mut self,
        window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        use gpui_kit::{ParentElement as _, Styled as _};
        let root = gpui_kit::div().size_full();
        if !self.shown {
            return root;
        }
        let images = match self.budget {
            Some(bytes) => window.use_keyed_state("imgs", cx, |_, cx| {
                PreviewImages::new(cx).with_budget(bytes)
            }),
            None => html_preview::images("imgs", window, cx),
        };
        self.images = images.downgrade();
        root.child(
            html_preview::view("page", self.markdown.clone(), &images, window, cx).size_full(),
        )
    }
}

fn gifs(sizes: &[u16]) -> SharedString {
    let md: Vec<String> = sizes
        .iter()
        .map(|&n| format!("![](<{}>)", data_gif(n, n)))
        .collect();
    md.join("\n\n").into()
}

fn show_images(
    cx: &mut TestAppContext,
    markdown: SharedString,
    budget: Option<u64>,
) -> (Entity<Shown>, AnyWindowHandle) {
    support::init(cx);
    let (win, view) = cx
        .update(|cx| {
            gpui_kit::open_window(WindowOptions::default(), cx, move |_, cx| {
                cx.new(|_| Shown {
                    markdown,
                    shown: true,
                    budget,
                    images: WeakEntity::new_invalid(),
                })
            })
        })
        .opened(cx)
        .unwrap();
    settle(cx, win);
    (view, win)
}

// Draws until every image load has landed and been drawn.
fn settle(cx: &mut TestAppContext, win: AnyWindowHandle) {
    for _ in 0..3 {
        frame(cx, win);
    }
}

fn held(cx: &mut TestAppContext, view: &Entity<Shown>) -> Vec<std::sync::Weak<RenderImage>> {
    cx.update(|cx| {
        let images = view
            .read(cx)
            .images
            .upgrade()
            .expect("the preview is shown");
        images
            .read(cx)
            .images()
            .iter()
            .map(Arc::downgrade)
            .collect()
    })
}

#[gpui_kit::test]
fn closing_the_preview_releases_its_decoded_images(cx: &mut TestAppContext) {
    let (view, win) = show_images(cx, gifs(&[2, 3]), None);
    let held = held(cx, &view);
    assert_eq!(held.len(), 2);

    cx.update(|cx| {
        view.update(cx, |v, cx| {
            v.shown = false;
            cx.notify();
        })
    });
    settle(cx, win);
    assert!(cx.update(|cx| view.read(cx).images.upgrade().is_none()));
    assert!(
        held.iter().all(|i| i.upgrade().is_none()),
        "a decoded image outlived its preview"
    );
}

#[gpui_kit::test]
fn a_new_page_releases_the_old_pages_images(cx: &mut TestAppContext) {
    let (view, win) = show_images(cx, gifs(&[2, 3]), None);
    let old = held(cx, &view);
    assert_eq!(old.len(), 2);

    cx.update(|cx| {
        view.update(cx, |v, cx| {
            v.markdown = gifs(&[4]);
            cx.notify();
        })
    });
    settle(cx, win);
    assert!(
        old.iter().all(|i| i.upgrade().is_none()),
        "the old page's images stayed"
    );
    assert_eq!(held(cx, &view).len(), 1);
}

// The decoded bytes of `data_gif(n, n)`.
fn decoded(n: u16) -> u64 {
    let image = html_preview::load_data_image(&data_gif(n, n)).unwrap();
    image.as_bytes(0).unwrap().len() as u64
}

fn store<R>(cx: &mut TestAppContext, view: &Entity<Shown>, f: impl Fn(&PreviewImages) -> R) -> R {
    cx.update(|cx| {
        let images = view
            .read(cx)
            .images
            .upgrade()
            .expect("the preview is shown");
        f(images.read(cx))
    })
}

fn redraw(cx: &mut TestAppContext, view: &Entity<Shown>, win: AnyWindowHandle) {
    cx.update(|cx| view.update(cx, |_, cx| cx.notify()));
    settle(cx, win);
}

#[gpui_kit::test]
fn a_pages_images_share_one_byte_budget(cx: &mut TestAppContext) {
    // A budget one byte short of both images, so whichever reserves second is refused.
    let budget = decoded(2) + decoded(3) - 1;
    let (view, _win) = show_images(cx, gifs(&[2, 3]), Some(budget));
    assert_eq!(held(cx, &view).len(), 1);
    let bytes = store(cx, &view, PreviewImages::bytes);
    assert!(bytes > 0 && bytes <= budget, "{bytes} of {budget}");
}

#[gpui_kit::test]
fn an_image_refused_for_the_budget_is_not_decoded_again(cx: &mut TestAppContext) {
    let budget = decoded(2) + decoded(3) - 1;
    let (view, win) = show_images(cx, gifs(&[2, 3]), Some(budget));
    assert_eq!(store(cx, &view, PreviewImages::decodes), 2);
    redraw(cx, &view, win);
    redraw(cx, &view, win);
    assert_eq!(store(cx, &view, PreviewImages::decodes), 2);
    assert_eq!(held(cx, &view).len(), 1);
}

#[gpui_kit::test]
fn closing_the_preview_takes_its_textures_out_of_the_atlas(cx: &mut TestAppContext) {
    let (view, win) = show_images(cx, gifs(&[2]), None);
    let image = store(cx, &view, |images| images.images().remove(0));
    let in_atlas = |cx: &mut TestAppContext| {
        cx.update_window(win, |_, w, _| w.has_image_atlas_entry(&image))
            .unwrap()
    };
    assert!(in_atlas(cx), "the shown image was never painted");

    cx.update(|cx| {
        view.update(cx, |v, cx| {
            v.shown = false;
            cx.notify();
        })
    });
    settle(cx, win);
    assert!(
        !in_atlas(cx),
        "the closed preview's texture stayed in the atlas"
    );
}

// A bare window laying out Markdown `page` with `view`, under the text selection layer the
// app's root mounts, so link clicks are handled as in the app. The preview writes no links
// itself; this guards the view should one ever appear.
struct Page {
    markdown: gpui_kit::SharedString,
    kit_default: bool,
}

impl gpui_kit::Render for Page {
    fn render(
        &mut self,
        window: &mut gpui_kit::Window,
        cx: &mut gpui_kit::Context<Self>,
    ) -> impl gpui_kit::IntoElement {
        use gpui_kit::{ParentElement as _, Styled as _};
        let page = if self.kit_default {
            gpui_kit::component::text::TextView::markdown("page", self.markdown.clone())
        } else {
            let images = html_preview::images("page-images", window, cx);
            html_preview::view("page", self.markdown.clone(), &images, window, cx)
        };
        gpui_kit::div()
            .size_full()
            .child(gpui_kit::base::TextSelectionLayer)
            .child(page)
    }
}

fn click_first_line(cx: &mut TestAppContext, kit_default: bool) -> Option<String> {
    support::init(cx);
    let markdown = format!("[{}](file:///etc/passwd)", "x".repeat(80));
    let (_view, vcx) = cx.add_window_view(|_, _| Page {
        markdown: markdown.into(),
        kit_default,
    });
    vcx.run_until_parked();
    vcx.simulate_click(point(px(16.), px(8.)), gpui_kit::Modifiers::none());
    vcx.run_until_parked();
    vcx.opened_url()
}

#[gpui_kit::test]
fn the_kit_alone_would_open_a_page_link(cx: &mut TestAppContext) {
    // The control for the test below: the same click with the kit's default handler opens it.
    assert_eq!(
        click_first_line(cx, true).as_deref(),
        Some("file:///etc/passwd")
    );
}

#[gpui_kit::test]
fn a_page_link_in_the_preview_opens_nothing(cx: &mut TestAppContext) {
    assert_eq!(click_first_line(cx, false), None);
}

// The kit's Markdown parse options, with raw HTML left on so escaping alone is what keeps
// HTML out of the tree.
fn kit_options() -> markdown::ParseOptions {
    let mut options = markdown::ParseOptions::gfm();
    options.constructs.math_text = true;
    options.constructs.math_flow = true;
    options
}

// The depth of the Markdown tree `md` parses to, walked without recursion, and whether any
// node in it is raw HTML.
fn mdast_depth(md: &str) -> (usize, bool) {
    let root = markdown::to_mdast(md, &kit_options()).unwrap();
    let (mut deepest, mut html) = (0, false);
    let mut stack = vec![(&root, 1usize)];
    while let Some((node, depth)) = stack.pop() {
        deepest = deepest.max(depth);
        html |= matches!(node, markdown::mdast::Node::Html(_));
        for child in node.children().into_iter().flatten() {
            stack.push((child, depth + 1));
        }
    }
    (deepest, html)
}

// Pages built to nest past any bound: each tag the tree builder keeps open, foreign content,
// a comment closed by `--!>`, tags joined across a removed script, and formatting elements
// the adoption agency rebuilds one level deeper each round, and a line ending or control
// character in preformatted text inside a quote or list item, followed by quote markers.
fn hostile_pages() -> Vec<(String, String)> {
    let reconstruct: String = (0..10_000).map(|n| format!("<b><i id={n}></b>x")).collect();
    let breaks = [
        "&#10;",
        "&#13;",
        "&#13;&#10;",
        "\r",
        "\0",
        "\u{b}",
        "\u{c}",
        "\u{85}",
        "\u{2028}",
        "\u{2029}",
    ];
    let wraps = [
        ("<blockquote>", "</blockquote>"),
        ("<ul><li>", "</li></ul>"),
    ];
    let controls = breaks.iter().flat_map(|b| {
        wraps.iter().map(move |(open, close)| {
            let page = format!("{open}<pre>x{b}{}</pre>{close}", ">".repeat(50_000));
            (format!("pre {b:?} in {open}"), page)
        })
    });
    let pages = vec![
        ("divs", "<div>".repeat(50_000)),
        ("optgroup", "<optgroup>".repeat(25_000)),
        ("rt", "<rt>".repeat(60_000)),
        ("dd li", "<dd><li>".repeat(30_000)),
        ("svg td", format!("<svg>{}", "<td>".repeat(60_000))),
        ("math tr", format!("<math>{}", "<tr>".repeat(60_000))),
        ("comment", format!("<!-- --!>{}-->", "<div>".repeat(50_000))),
        ("joined", "<<script></script>div>".repeat(10_000)),
        ("reconstruct", reconstruct),
        (
            "rebuilt script",
            "<<script></script>script>alert(1)</script>".repeat(1_000),
        ),
    ];
    let pages = pages
        .into_iter()
        .map(|(name, page)| (name.to_owned(), page));
    pages.chain(controls).collect()
}

// The page as the preview shows it; every page here parses without a panic.
fn prepare(html: &str) -> html_preview::Page {
    html_preview::prepare(html, &|t| t.to_owned()).expect("the page parses")
}

const SECRET: &str = "s&k<\u{e9}-9";
const SPACED: &str = "pa ss";
// Secrets holding characters the preview draws differently or not at all.
const NO_BREAK: &str = "hunter\u{a0}22";
const EMOJI: &str = "k\u{2764}\u{fe0f}y";
const LINE: &str = "lf\nkey9";
const SECRETS: [&str; 5] = [SECRET, SPACED, NO_BREAK, EMOJI, LINE];
// How the secrets draw on screen once the preview redraws their characters.
const DRAWN: [&str; 7] = [
    SECRET,
    SPACED,
    "hunter 22",
    "k\u{2764}y",
    "lf key9",
    "lfkey9",
    "k\u{2764}\u{fe0f}y",
];

// Every secret with the forms the preview shows it as, longest first, as the app's redactor
// holds them.
fn needles() -> Vec<String> {
    let mut needles: Vec<String> = SECRETS
        .iter()
        .flat_map(|s| {
            let mut forms = html_preview::shown_forms(s);
            forms.push((*s).to_owned());
            forms
        })
        .map(|f| f.trim_matches([' ', '\t', '\n', '\r', '\x0c']).to_owned())
        .filter(|f| !f.is_empty())
        .collect();
    needles.sort_by_key(|n| std::cmp::Reverse(n.len()));
    needles
}

// The page as the preview shows it with `SECRET` and `SPACED` masked, its Markdown escapes
// taken out.
fn redacted(html: &str) -> String {
    let needles = needles();
    let redact = |t: &str| {
        let mut t = t.to_owned();
        for n in &needles {
            t = t.replace(n.as_str(), "[redacted]");
        }
        t
    };
    let page = html_preview::prepare(html, &redact).expect("the page parses");
    page.markdown.replace('\\', "")
}

// Spellings no escaper writes, which the parser still decodes to the secret.
#[test]
fn a_secret_the_parser_decodes_is_masked_in_text() {
    for spelling in [
        "s&ampk&lt&eacute-9",
        "s&#38k&#60\u{e9}-9",
        "s&#x26k&#x3c&eacute;-9",
        "s&amp;k&#x3C\u{e9}-9",
        "s&AMPk&LT&#233-9",
        "s&#0038;k&#060;&#00233;-9",
    ] {
        let md = redacted(&format!("<p>a {spelling} b</p>"));
        assert_eq!(md, "a [redacted] b\n", "{spelling}");
    }
}

#[test]
fn a_secret_the_parser_decodes_is_masked_in_an_image_alt() {
    let md = redacted(r#"<img alt="s&#38k&#x3c&eacute;-9" src="http://127.0.0.1:9/p.png">"#);
    assert_eq!(md, "[redacted]\n");
}

// A shown image drops control characters from its alt, so a line feed inside the secret
// leaves it whole on screen.
#[test]
fn a_secret_whole_once_a_data_image_alt_drops_controls_is_masked() {
    let md = redacted(
        r#"<img alt="s&amp;k&#10;&lt;&eacute;-9" src="data:image/png;base64,iVBORw0KGgo=">"#,
    );
    assert_eq!(md, "![[redacted]](data:image/png;base64,iVBORw0KGgo=)\n");
}

// Whitespace runs show as one space, so any run inside a secret with a space still shows it.
#[test]
fn a_secret_whole_once_whitespace_collapses_is_masked() {
    for spelling in ["pa\nss", "pa&#9;ss", "pa  ss", "pa\r\n ss"] {
        let md = redacted(&format!("<p>a {spelling} b</p>"));
        assert_eq!(md, "a [redacted] b\n", "{spelling}");
        let md = redacted(&format!("<p>a <code>{spelling}</code> b</p>"));
        assert_eq!(md, "a `[redacted]` b\n", "{spelling}");
    }
}

// A comment or processing instruction leaves no gap in the preview, so the text either side
// of it is matched as one.
#[test]
fn a_secret_split_by_a_comment_is_masked() {
    for split in ["<!-- x -->", "<?x?>"] {
        let md = redacted(&format!("<p>s&amp;k{split}&lt;&eacute;-9</p>"));
        assert_eq!(md, "[redacted]\n", "{split}");
    }
}

// Markup the preview shows as nothing, or as the text either side run together, put inside
// the secret at a split point: an element around its middle, or something before its middle.
const SPLITS: &[(&str, &str)] = &[
    ("<b>", "</b>"),
    ("<i>", "</i>"),
    ("<a href=\"http://127.0.0.1:9/\">", "</a>"),
    ("<code>", "</code>"),
    ("<span>", "</span>"),
    ("<img src=\"http://127.0.0.1:9/p.png\" alt=\"", "\">"),
    ("<span></span>", ""),
    ("<wbr>", ""),
    ("<script>x</script>", ""),
    ("<template>x</template>", ""),
    ("<svg><text>x</text></svg>", ""),
    ("<img alt=\"\" src=\"http://127.0.0.1:9/p.png\">", ""),
    ("\u{200b}", ""),
    ("&shy;", ""),
    ("&#x2060;", ""),
    ("&#xFEFF;", ""),
    ("&#x34F;", ""),
    ("&#x2065;", ""),
    ("&#xE0041;", ""),
];

// The secret as the source spells it with `open` and `close` around its middle.
fn split_secret(open: &str, close: &str) -> String {
    format!("s&amp;k{open}&lt;&eacute;{close}-9")
}

// A secret is masked as it shows on screen, whatever markup splits it in the source.
#[test]
fn a_secret_split_by_markup_or_invisible_characters_is_masked() {
    for (open, close) in SPLITS {
        let secret = split_secret(open, close);
        let md = redacted(&format!("<p>a {secret} b</p>"));
        assert_eq!(md, "a [redacted] b\n", "{open}{close}");
        for page in [
            format!("<h2>a {secret} b</h2>"),
            format!("<table><tr><td>a {secret} b</td></tr></table>"),
            format!("<pre>a {secret} b</pre>"),
            format!("<ul><li><i>a</i> {secret} b</li></ul>"),
        ] {
            let md = redacted(&page);
            let shown = md.replace(['*', '`'], "");
            assert!(!shown.contains(SECRET), "{page}: {md}");
            // An image in a code block shows nothing, so that split leaves no secret to mask.
            let masked = md.contains("[redacted]") || !md.contains("<\u{e9}");
            assert!(masked, "{page}: {md}");
        }
    }
}

// A table cell shows a line break as a space, so a secret with a space split by one shows whole.
#[test]
fn a_secret_split_by_a_break_in_a_table_cell_is_masked() {
    let md = redacted("<table><tr><td>pa<br>ss</td></tr></table>");
    assert!(!md.contains("pa ss"), "{md}");
    assert!(md.contains("[redacted]"), "{md}");
}

#[test]
fn a_secret_with_a_no_break_space_is_masked() {
    let md = redacted("<p>a pa&nbsp;ss b</p>");
    assert_eq!(md, "a [redacted] b\n");
}

// A secret holding a no-break space or a variation selector is masked in the form the page
// sent it, before the preview draws those as a space or as nothing.
#[test]
fn a_secret_holding_characters_the_preview_redraws_is_masked() {
    for spelling in [
        "hunter&nbsp;22",
        "k&#x2764;&#xFE0F;y",
        "hunter<b>&nbsp;</b>22",
    ] {
        let md = redacted(&format!("<p>a {spelling} b</p>"));
        assert_eq!(md, "a [redacted] b\n", "{spelling}");
        let md = redacted(&format!("<pre>a {spelling} b</pre>"));
        assert_eq!(md, "```\na [redacted] b\n```\n", "{spelling}");
        let md = redacted(&format!("<p>a <code>{spelling}</code> b</p>"));
        assert_eq!(md, "a `[redacted]` b\n", "{spelling}");
    }
    let md = redacted(r#"<img alt="hunter&nbsp;22" src="data:image/png;base64,iVBORw0KGgo=">"#);
    assert_eq!(md, "![[redacted]](data:image/png;base64,iVBORw0KGgo=)\n");
}

// A page may keep a secret's own redrawn characters and still put an invisible one inside it;
// every such spelling is masked in every place text shows.
#[test]
fn a_secret_with_an_invisible_character_anywhere_is_masked() {
    let escape = |t: &str| {
        t.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('"', "&quot;")
            .replace('\n', "&#10;")
    };
    for secret in SECRETS {
        let cuts: Vec<usize> = secret.char_indices().map(|(i, _)| i).skip(1).collect();
        for splitter in [
            '\u{200b}', '\u{ad}', '\u{2060}', '\u{feff}', '\u{34f}', '\u{fe0f}',
        ] {
            for &cut in &cuts {
                let spelled = escape(&format!("{}{splitter}{}", &secret[..cut], &secret[cut..]));
                for page in [
                    format!("<p>a {spelled} b</p>"),
                    format!("<h1>a {spelled} b</h1>"),
                    format!("<table><tr><td>a {spelled} b</td></tr></table>"),
                    format!("<pre>a {spelled} b</pre>"),
                    format!("<p>a <code>{spelled}</code> b</p>"),
                    format!("<img alt=\"{spelled}\" src=\"data:image/png;base64,iVBORw0KGgo=\">"),
                ] {
                    let md = redacted(&page).replace(['*', '`'], "");
                    let shown = DRAWN.iter().find(|n| md.contains(*n));
                    assert!(shown.is_none(), "{page:?} shows {shown:?}: {md:?}");
                }
            }
        }
    }
}

// A shown image's alt drops its line breaks, so a secret holding one shows whole.
#[test]
fn a_secret_with_a_line_break_in_a_data_image_alt_is_masked() {
    let md = redacted(r#"<img alt="lf&#10;key9" src="data:image/png;base64,iVBORw0KGgo=">"#);
    assert_eq!(md, "![[redacted]](data:image/png;base64,iVBORw0KGgo=)\n");
}

// A bidi override can draw reversed text as the secret, so none reaches the screen.
#[test]
fn bidi_overrides_are_left_out_of_the_preview() {
    let md = redacted("<p>a &#x202E;9-\u{e9}&lt;k&amp;s&#x202C; b</p>");
    assert!(
        !md.contains('\u{202e}') && !md.contains('\u{202c}'),
        "{md:?}"
    );
}

// Only the block a split secret shows in loses its styling; the others keep theirs.
#[test]
fn a_block_without_a_split_secret_keeps_its_styling() {
    let secret = split_secret("<b>", "</b>");
    let md = redacted(&format!("<p><b>x</b> y</p><p>{secret}</p>"));
    assert_eq!(md, "**x** y\n\n[redacted]\n");
}

const CHILD: &str = "APINATA_HTML_PREVIEW_CHILD";

#[test]
fn hostile_pages_preview_within_a_shallow_tree() {
    // A stack overflow aborts the whole process, so the pages run in a re-run of this test,
    // on a small stack; a regression fails here instead of taking the binary down.
    if std::env::var_os(CHILD).is_some() {
        let worker = std::thread::Builder::new().stack_size(1 << 20);
        let checked = worker.spawn(|| {
            for (name, page) in hostile_pages() {
                let page = prepare(&page);
                let (depth, html) = mdast_depth(&page.markdown);
                assert!(depth <= 24, "{name}: the preview tree is {depth} deep");
                assert!(!html, "{name}: raw HTML reached the preview");
                assert!(!page.markdown.contains("alert(1)"), "{name}");
            }
        });
        checked.unwrap().join().unwrap();
        return;
    }
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "body_html_preview::hostile_pages_preview_within_a_shallow_tree",
            "--test-threads=1",
        ])
        .env(CHILD, "1")
        .output()
        .expect("the test binary re-runs");
    assert!(
        child.status.success(),
        "{}{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
}

#[test]
fn a_page_the_adoption_agency_deepens_stops_at_the_depth_bound() {
    // The adoption agency moves children under an element before attaching it, so a depth
    // kept per node goes stale; the parse must still stop near the depth bound.
    let page = prepare(&"<b><div><span></b>".repeat(20_000));
    assert!(page.cut);
    assert!(
        page.nodes < html_preview::MAX_NODES / 10,
        "{} nodes",
        page.nodes
    );
}

#[test]
fn a_page_past_a_bound_is_cut() {
    let page = prepare(&"<br>".repeat(html_preview::MAX_NODES + 1_000));
    assert!(page.cut);
    let deep = "<div>".repeat(html_preview::MAX_DEPTH + 10);
    assert!(prepare(&deep).cut);
    assert!(!prepare(&"<div>".repeat(100)).cut);
    assert!(!prepare("<p>short</p>").cut);
}

#[test]
fn script_style_and_title_text_is_left_out() {
    let page = "<title>T</title><h1>a<script>alert(1)</script>b<STYLE>p{}</style>c</h1>\
        <span><script src=x></script></span><p>d</p><script>never closed";
    assert_eq!(prepare(page).markdown, "# abc\n\nd\n");
}

#[test]
fn page_text_is_escaped_so_it_makes_no_markup() {
    let page = "<p>*not* <b>bold</b> # [x](y) &lt;i&gt; $5 | `c` www.example.com</p>";
    let md = prepare(page).markdown;
    let root = markdown::to_mdast(&md, &kit_options()).unwrap();
    let mut kinds = Vec::new();
    let mut stack = vec![&root];
    while let Some(node) = stack.pop() {
        kinds.push(
            format!("{node:?}")
                .split([' ', '('])
                .next()
                .unwrap()
                .to_owned(),
        );
        stack.extend(node.children().into_iter().flatten());
    }
    kinds.sort();
    kinds.dedup();
    assert_eq!(kinds, ["Paragraph", "Root", "Strong", "Text"], "{md}");
}

#[test]
fn headings_lists_tables_and_code_keep_their_shape() {
    let page = "<h2>Users</h2><ul><li>one</li><li>two<ol><li>inner</li></ol></li></ul>\
        <blockquote><p>quoted</p></blockquote>\
        <table><tr><th>Name</th><th>Role</th></tr><tr><td>Ada</td><td><i>admin</i></td></tr></table>\
        <pre>let x = 1;\n  y</pre><p>a <code>c</code> b</p>";
    assert_eq!(
        prepare(page).markdown,
        "## Users\n\n- one\n\n- two\n\n  1. inner\n\n> quoted\n\n\
         | Name | Role |\n| --- | --- |\n| Ada | *admin* |\n\n\
         ```\nlet x = 1;\n  y\n```\n\na `c` b\n"
    );
}

#[test]
fn only_a_raster_data_image_is_kept_as_an_image() {
    let page = concat!(
        r#"<img src="data:image/png;base64,iVBORw0KGgo=" alt="dot">"#,
        r#"<img src="http://127.0.0.1:9/p.png" alt="remote"><img src="data:image/svg+xml,x" alt="svg">"#
    );
    assert_eq!(
        prepare(page).markdown,
        "![dot](data:image/png;base64,iVBORw0KGgo=)remotesvg\n"
    );
}

#[test]
fn an_svg_data_image_is_not_decoded() {
    for uri in [
        "data:image/svg+xml;base64,PHN2Zy8+",
        "data:image/svg+xml,%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%2F%3E",
        "data:image/tiff;base64,SUkqAA==",
    ] {
        assert_eq!(
            html_preview::load_data_image(uri).err(),
            Some(Refusal::Undecodable),
            "{uri} was decoded"
        );
    }
}

#[gpui_kit::test]
fn a_page_past_the_node_bound_previews_its_start_with_a_note(cx: &mut TestAppContext) {
    // Short lines, in Raw, so the body is in the editor and Preview is offered.
    let line = "<br>".repeat(60);
    let page = vec![line; html_preview::MAX_NODES / 60 + 20].join("\n");
    let (win, view) = host(cx, typed("text/html", &page));
    cx.update_window(win, |_, w, cx| {
        view.update(cx, |v, cx| {
            v.set_mode(apinata_app::body_view::BodyMode::Raw, w, cx)
        })
    })
    .unwrap();
    cx.run_until_parked();
    choose_format(cx, win, "Preview");
    assert!(present(cx, win, "body-html-preview"));
    let note = cx
        .update_window(win, |_, w, _| {
            w.find("body-banner").label().map(str::to_owned)
        })
        .unwrap();
    assert_eq!(
        note.as_deref(),
        Some(apinata_app::body_view::PREVIEW_CUT_NOTE)
    );
}

#[gpui_kit::test]
fn the_find_bar_closes_when_a_body_lands_in_the_preview(cx: &mut TestAppContext) {
    let (win, view) = host(cx, typed("text/html", PAGE));
    choose_format(cx, win, "Preview");
    let json = typed("application/json", r#"{"a":1}"#);
    cx.update_window(win, |_, w, cx| {
        view.update(cx, |v, cx| {
            v.show(Some(json), w, cx);
        })
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(win, |_, w, cx| view.update(cx, |v, cx| v.open_find(w, cx)))
        .unwrap();
    assert!(cx.update(|cx| view.read(cx).find_open()));
    let html = typed("text/html", PAGE);
    cx.update_window(win, |_, w, cx| {
        view.update(cx, |v, cx| v.show(Some(html), w, cx))
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.update(|cx| view.read(cx).previewing()));
    assert!(!cx.update(|cx| view.read(cx).find_open()));
}

// Masks `needle` wherever it occurs ignoring ASCII case, as the app's redactor matches.
fn masking_ignoring_case(needle: &'static str) -> impl Fn(&str) -> String {
    move |t: &str| {
        let lower = t.to_ascii_lowercase();
        let mut out = String::new();
        let mut at = 0;
        while let Some(found) = lower[at..].find(needle) {
            out.push_str(&t[at..at + found]);
            out.push_str("[redacted]");
            at += found + needle.len();
        }
        out.push_str(&t[at..]);
        out
    }
}

// The bytes `body` packed as a PNG data: URL.
fn png_uri(body: &[u8]) -> String {
    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.encode(body);
    format!("data:image/png;base64,{data}")
}

// The in-app preview draws an image as pixels, so a short secret matching a chunk name
// inside its bytes, as `text` matches `tEXt`, must not hide it.
#[test]
fn the_in_app_preview_keeps_an_image_whose_bytes_match_a_secret() {
    let uri = png_uri(b"\x89PNG\r\n\x1a\n\0\0\0\x05tEXtk\0v");
    let redact = masking_ignoring_case("text");
    assert_eq!(redact(&uri), uri, "the URL itself holds no secret");
    let page = html_preview::prepare(&format!(r#"<img alt="logo" src="{uri}">"#), &redact)
        .expect("the page parses");
    assert_eq!(page.markdown, format!("![logo]({uri})\n"));
}

// The browser copy can be saved and read back, so a secret in an image's decoded bytes drops
// the image even when its base64 never spells the secret's own base64.
#[test]
fn the_browser_copy_drops_an_image_whose_bytes_hold_a_secret() {
    let uri = png_uri(b"\x89PNG xs3cret-value");
    let redact = masking_ignoring_case("s3cret-value");
    assert_eq!(redact(&uri), uri, "the URL itself holds no secret");
    let html = format!(r#"<p>a <img alt="logo" src="{uri}"></p>"#);
    let page = html_preview::prepare_for_browser(&html, &redact).expect("the page parses");
    assert_eq!(
        page.markdown,
        format!("a logo {}\n", escaped(html_preview::SECRET_IMAGE_NOTE))
    );
    // The in-app preview draws the same image, whose bytes it never shows.
    let page = html_preview::prepare(&html, &redact).expect("the page parses");
    assert_eq!(page.markdown, format!("a ![logo]({uri})\n"));
}

// The note as the preview writes it in Markdown, each punctuation mark escaped.
fn escaped(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            (c.is_ascii_punctuation().then_some('\\'))
                .into_iter()
                .chain([c])
        })
        .collect()
}

// A large image's base64 that spells a short secret by chance, as random bytes do.
const SPELLS_TEST: &str = "data:image/png;base64,iVBORw0KGgoAAAAtestAAAAA";

// The app masks the body before the preview reads it, so an image whose base64 spelled a
// secret arrives broken; the preview says why it is missing instead of showing only its alt.
#[test]
fn an_image_hidden_by_a_secret_in_the_masked_body_says_why() {
    let mask = apinata_core::SecretMask::new(&["test".to_owned()]);
    let html = format!(r#"<p>a <img alt="logo" src="{SPELLS_TEST}"> b</p>"#);
    let masked = mask.redact(&html);
    assert!(
        masked.contains("[redacted]"),
        "the mask rewrote the URL: {masked}"
    );
    let page = html_preview::prepare(&masked, &|t| mask.redact(t)).expect("the page parses");
    let note = escaped(html_preview::SECRET_IMAGE_NOTE);
    assert_eq!(page.markdown, format!("a logo {note} b\n"));
    assert!(
        !page.markdown.to_ascii_lowercase().contains("test"),
        "{}",
        page.markdown
    );
}

// Laid out from the unmasked body with a masking closure, the image is hidden the same way.
#[test]
fn an_image_whose_url_holds_a_secret_says_why_from_the_raw_body() {
    let html = format!(r#"<img alt="logo" src="{SPELLS_TEST}">"#);
    let page = html_preview::prepare(&html, &masking_ignoring_case("test")).expect("parses");
    let note = escaped(html_preview::SECRET_IMAGE_NOTE);
    assert_eq!(page.markdown, format!("logo {note}\n"));
}

// An image with no alt still says why it is missing.
#[test]
fn an_image_hidden_by_a_secret_without_alt_shows_the_note_alone() {
    let html = format!(r#"<p><img src="{SPELLS_TEST}"></p>"#);
    let page = html_preview::prepare(&html, &masking_ignoring_case("test")).expect("parses");
    let note = escaped(html_preview::SECRET_IMAGE_NOTE);
    assert_eq!(page.markdown, format!("{note}\n"));
}

// In a table cell the note stays inside its cell.
#[test]
fn the_note_keeps_to_a_table_cell() {
    let redact = masking_ignoring_case("test");
    let note = escaped(html_preview::SECRET_IMAGE_NOTE);
    let cell = format!(
        r#"<table><tr><th>h</th></tr><tr><td><img alt="logo" src="{SPELLS_TEST}"></td></tr></table>"#
    );
    let md = html_preview::prepare(&cell, &redact)
        .expect("parses")
        .markdown;
    assert!(md.contains(&format!("| logo {note} |")), "{md}");
}

// Images the preview would not draw even without a secret: one over the size cap, one whose
// payload never decodes, and one inside code.
fn never_drawn_pages() -> Vec<(&'static str, String)> {
    let mut big = "A".repeat(html_preview::MAX_DATA_IMAGE_BYTES);
    big.push_str("test");
    vec![
        (
            "oversized",
            format!(r#"<p>a <img alt="logo" src="data:image/png;base64,{big}"></p>"#),
        ),
        (
            "undecodable",
            r#"<p>a <img alt="logo" src="data:image/png;base64,!!!!test"></p>"#.to_owned(),
        ),
        (
            "in code",
            format!(r#"<p><code>a <img alt="logo" src="{SPELLS_TEST}"></code></p>"#),
        ),
    ]
}

// An image the preview never draws is not hidden by a secret, so it gets no note, from the
// raw body or from the body the app masked.
#[test]
fn an_image_never_drawn_gets_no_note_even_when_it_matches_a_secret() {
    let redact = masking_ignoring_case("test");
    let mut noted = Vec::new();
    for (label, html) in never_drawn_pages() {
        let raw = html_preview::prepare(&html, &redact)
            .expect("parses")
            .markdown;
        let masked = html_preview::prepare(&redact(&html), &redact)
            .expect("parses")
            .markdown;
        if raw.contains("image hidden") || masked.contains("image hidden") {
            noted.push(label);
        }
    }
    assert!(noted.is_empty(), "noted: {noted:?}");
}

// A kept preview is locked when masking changes its layout; an image that was never drawn
// lays out the same masked or not, so it does not lock the preview.
#[test]
fn an_image_never_drawn_lays_out_the_same_masked_or_not() {
    let redact = masking_ignoring_case("test");
    let mut changed = Vec::new();
    for (label, html) in never_drawn_pages() {
        let masked = html_preview::prepare(&html, &redact)
            .expect("parses")
            .markdown;
        let plain = html_preview::prepare(&html, &|t| t.to_owned())
            .expect("parses")
            .markdown;
        if masked != plain {
            changed.push(label);
        }
    }
    assert!(changed.is_empty(), "changed: {changed:?}");
}

// An image that matches no secret shows as before, with no note.
#[test]
fn an_image_matching_no_secret_shows_without_a_note() {
    let html = format!(r#"<img alt="logo" src="{SPELLS_TEST}">"#);
    let page = html_preview::prepare(&html, &masking_ignoring_case("s3cret")).expect("parses");
    assert_eq!(page.markdown, format!("![logo]({SPELLS_TEST})\n"));
}

// Only a raster data: image the preview would have drawn earns the note; an image it never
// draws, or an undecodable one, keeps its plain alt with or without a secret around.
#[test]
fn an_image_the_preview_never_draws_gets_no_note() {
    let redact = masking_ignoring_case("test");
    for src in [
        "http://127.0.0.1:9/test.png",
        "data:image/svg+xml;base64,PHN2Zz4test",
        "data:image/png;base64,!!!!",
    ] {
        let html = format!(r#"<img alt="logo" src="{src}">"#);
        let page = html_preview::prepare(&html, &redact).expect("parses");
        assert_eq!(page.markdown, "logo\n", "{src}");
    }
}
