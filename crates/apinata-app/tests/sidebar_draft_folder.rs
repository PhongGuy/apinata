//! A draft row under Unsaved names the folder its Save writes into, as a muted suffix shown only
//! where a readable part of it fits after the whole name; a draft at the collection root shows
//! none.

use crate::support;

use apinata_app::sidebar::marker_id;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AnyWindowHandle, AppContext as _, TestAppContext};
use support::*;

const LONG: &str = "A folder whose display name alone is far wider than the sidebar";

fn collection() -> tempfile::TempDir {
    write_tree(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", "http://x/0")),
        ("users/folder.yml", &folder("Users")),
        ("users/todos/folder.yml", &folder("Todos")),
        ("long/folder.yml", &folder(LONG)),
    ])
}

// Opens a draft under `parent` and returns its item path, read off the active tab.
fn draft_in(cx: &mut TestAppContext, s: &Started, parent: &str) -> String {
    let root = s.root.clone();
    s.ws.update(cx, |w, cx| w.new_draft(&root, ip(parent), cx));
    frame(cx, s.win);
    s.ws.read_with(cx, |w, _| {
        w.tabs()
            .active()
            .and_then(|e| e.item())
            .map(|p| p.as_str().to_owned())
    })
    .expect("a draft tab")
}

fn label(
    cx: &mut TestAppContext,
    win: AnyWindowHandle,
    id: gpui_kit::SharedString,
) -> Option<String> {
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        w.try_find(id).and_then(|e| e.label().map(str::to_owned))
    })
    .unwrap()
}

// The tooltip text shown after resting the pointer on the draft row at `path`, if any.
fn tooltip(cx: &mut TestAppContext, win: AnyWindowHandle, path: &str) -> Option<String> {
    frame(cx, win);
    cx.update_window(win, |_, w, cx| w.hover(row(path), cx))
        .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(800));
    frame(cx, win);
    cx.update_window(win, |_, w, _| {
        w.try_find(marker_id("draft-folder-tip", &row(path)))
            .map(|t| t.label().unwrap_or_default().to_owned())
    })
    .unwrap()
}

#[gpui_kit::test]
fn a_root_draft_shows_no_folder(cx: &mut TestAppContext) {
    let col = collection();
    let s = started(cx, &col);
    let draft = draft_in(cx, &s, "");
    assert!(shown(cx, s.win, row(&draft)));
    assert!(!shown(cx, s.win, marker_id("draft-folder", &row(&draft))));
    assert_eq!(tooltip(cx, s.win, &draft), None);
}

#[gpui_kit::test]
fn a_nested_draft_shows_its_folder_after_its_name(cx: &mut TestAppContext) {
    let col = collection();
    let s = started(cx, &col);
    save_width(cx, &s, 440.);
    let draft = draft_in(cx, &s, "users/todos");
    let folder = marker_id("draft-folder", &row(&draft));
    assert!(shown(cx, s.win, folder.clone()));
    cx.update_window(s.win, |_, w, _| {
        let name = w.find(marker_id("name", &row(&draft))).bounds();
        let hint = w.find(folder.clone()).bounds();
        assert!(hint.left() >= name.right(), "{hint:?} after {name:?}");
    })
    .unwrap();
    assert_eq!(
        tooltip(cx, s.win, &draft).as_deref(),
        Some("Saves into Users/Todos")
    );
}

#[gpui_kit::test]
fn a_draft_rows_accessible_name_includes_its_folder(cx: &mut TestAppContext) {
    let col = collection();
    let s = started(cx, &col);
    let root = draft_in(cx, &s, "");
    let nested = draft_in(cx, &s, "users/todos");
    let shown_name = s.ws.read_with(cx, |w, cx| {
        w.request(&s.root, &ip(&nested), cx).map(|v| v.name.clone())
    });
    let shown_name = shown_name.expect("the draft's view");
    assert_eq!(
        label(cx, s.win, row(&nested)),
        Some(format!("{shown_name}, saves into Users/Todos"))
    );
    assert_eq!(
        label(cx, s.win, row(&root)),
        None,
        "a root draft keeps its plain name"
    );
}

// Whether the folder of the draft row at `path` is drawn inside the row's one line.
fn folder_shows(cx: &mut TestAppContext, s: &Started, path: &str) -> bool {
    let line = bounds_of(cx, s.win, row(path));
    let id = marker_id("draft-folder", &row(path));
    let folder = bounds_of(cx, s.win, id.clone());
    let inside = folder.top() < line.bottom();
    let visible = cx
        .update_window(s.win, |_, w, _| w.find(id).visible())
        .unwrap();
    assert_eq!(visible, inside, "{path}: {folder:?} is clipped to {line:?}");
    inside
}

// Every row height and zoom keeps the folder either in the row's one line or out of sight.
#[gpui_kit::test]
fn density_and_zoom_never_draw_the_folder_below_its_row(cx: &mut TestAppContext) {
    use apinata_app::settings::Density;
    let col = collection();
    let s = started(cx, &col);
    let draft = draft_in(cx, &s, "users");
    for density in [Density::Compact, Density::Default, Density::Comfortable] {
        for zoom in [0.8, 1.0, 1.5] {
            set_prefs(cx, |p| {
                p.density = density;
                p.zoom = zoom;
            });
            let shows = [200., 600.].map(|width| {
                save_width(cx, &s, width);
                folder_shows(cx, &s, &draft)
            });
            assert_eq!(shows, [false, true], "{density:?} at {zoom}");
        }
    }
}

// The default panel has no room for a folder, so the draft's name keeps the width it has on a
// root draft's row, down to the panel's own edge.
#[gpui_kit::test]
fn the_default_panel_shows_the_whole_name_and_no_folder(cx: &mut TestAppContext) {
    let col = collection();
    let s = started(cx, &col);
    let root = draft_in(cx, &s, "");
    let plain = bounds_of(cx, s.win, marker_id("name", &row(&root)));
    for parent in ["users", "users/todos", "long"] {
        let draft = draft_in(cx, &s, parent);
        let name = bounds_of(cx, s.win, marker_id("name", &row(&draft)));
        assert!(
            name.size.width + gpui_kit::px(1.) >= plain.size.width,
            "{parent}: name {name:?} squeezed below {plain:?}"
        );
        assert!(!folder_shows(cx, &s, &draft), "{parent}: no sliver of it");
    }
}

// Where there is room, a long folder fills what the name leaves and is cut inside the panel.
#[gpui_kit::test]
fn a_long_folder_is_cut_at_the_edge_of_a_wide_panel(cx: &mut TestAppContext) {
    let col = collection();
    let s = started(cx, &col);
    save_width(cx, &s, 440.);
    let draft = draft_in(cx, &s, "long");
    let sidebar = bounds_of(cx, s.win, "sidebar");
    let name = bounds_of(cx, s.win, marker_id("name", &row(&draft)));
    let folder = bounds_of(cx, s.win, marker_id("draft-folder", &row(&draft)));
    assert!(folder_shows(cx, &s, &draft));
    assert!(folder.left() >= name.right(), "{folder:?} over {name:?}");
    assert!(
        folder.right() <= sidebar.right(),
        "{folder:?} past {sidebar:?}"
    );
}

// At every width the folder either has a readable part in the row or is not in it at all.
#[gpui_kit::test]
fn no_width_shows_a_sliver_of_the_folder(cx: &mut TestAppContext) {
    let col = collection();
    let s = started(cx, &col);
    let short = draft_in(cx, &s, "users");
    let long = draft_in(cx, &s, "long");
    let mut seen = [false; 2];
    for region in (200..=600).step_by(8) {
        save_width(cx, &s, region as f32);
        let rem = cx.update_window(s.win, |_, w, _| w.rem_size()).unwrap();
        for draft in [&short, &long] {
            let shows = folder_shows(cx, &s, draft);
            seen[usize::from(shows)] = true;
            if shows {
                let name = bounds_of(cx, s.win, marker_id("name", &row(draft)));
                let folder = bounds_of(cx, s.win, marker_id("draft-folder", &row(draft)));
                assert!(
                    folder.size.width + gpui_kit::px(1.) >= rem * 3. || draft == &short,
                    "{region}: {folder:?}"
                );
                assert!(folder.left() + gpui_kit::px(1.) >= name.right(), "{region}");
            }
        }
    }
    assert_eq!(seen, [true, true], "both kinds of width were tried");
}

// Draws the sidebar afresh at the saved width `region`.
fn save_width(cx: &mut TestAppContext, s: &Started, region: f32) {
    s.ws.update(cx, |w, cx| {
        w.session().update(cx, |p, cx| {
            p.update(cx, |st| st.sidebar_width = Some(region))
        })
    });
    cx.update_window(s.win, |_, w, _| w.refresh()).unwrap();
    frame(cx, s.win);
    frame(cx, s.win);
}

#[gpui_kit::test]
fn a_folder_stands_one_space_after_the_name_where_there_is_room(cx: &mut TestAppContext) {
    let col = collection();
    let s = started(cx, &col);
    save_width(cx, &s, 440.);
    let draft = draft_in(cx, &s, "users");
    let name = bounds_of(cx, s.win, marker_id("name", &row(&draft)));
    let folder = bounds_of(cx, s.win, marker_id("draft-folder", &row(&draft)));
    let (text, gap) = cx
        .update_window(s.win, |_, w, _| {
            let rem = w.rem_size();
            let run = w.text_style().to_run("Users".len());
            let size = gpui_kit::rems(0.75).to_pixels(rem);
            let line = (w.text_system()).shape_line("Users".into(), size, &[run], None);
            (line.width, apinata_app::style::SPACE_1.to_pixels(rem))
        })
        .unwrap();
    // The folder's box starts at the name and holds the space, then the whole text.
    let start = folder.left() - name.right();
    assert!(start.abs() < gpui_kit::px(0.6), "{folder:?} after {name:?}");
    let space = folder.size.width - text;
    assert!(
        (space - gap).abs() < gpui_kit::px(1.),
        "{space:?} of {gap:?}"
    );
}

// In the narrowest panel the folder is not in the row; the tooltip and the row's spoken name
// still say where Save writes.
#[gpui_kit::test]
fn a_folder_with_no_room_is_still_told_by_tooltip_and_name(cx: &mut TestAppContext) {
    let col = collection();
    let s = started(cx, &col);
    save_width(cx, &s, 100.);
    let draft = draft_in(cx, &s, "long");
    assert!(!folder_shows(cx, &s, &draft));
    let told = label(cx, s.win, row(&draft)).expect("a spoken name");
    assert!(told.ends_with(&format!(", saves into {LONG}")), "{told}");
    assert_eq!(
        tooltip(cx, s.win, &draft),
        Some(format!("Saves into {LONG}"))
    );
}
