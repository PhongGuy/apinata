//! Dropping sidebar rows on the empty space below the tree.

use crate::support;

use apinata_app::sidebar::drop::{SpaceDrop, space_drop};
use apinata_app::snapshot::{DiskState, Row, RowKind};
use support::*;

fn item(path: &str, kind: RowKind) -> Row {
    Row {
        path: ip(path),
        kind,
        name: path.to_owned(),
        depth: path.matches('/').count(),
        dirty: false,
        disk: DiskState::Present,
        unsupported: None,
        orderable: true,
    }
}

fn rows() -> Vec<Row> {
    use RowKind::*;
    vec![
        item("f", Folder),
        item("f/x.yml", Request),
        item("f/z.yml", Request),
        item("g", Folder),
        item("g/deep", Folder),
        item("a.yml", Request),
        item("w.yml", Opaque),
        item("b.yml", Request),
    ]
}

fn without_order(path: &str) -> Vec<Row> {
    let mut rows = rows();
    let row = rows.iter_mut().find(|r| r.path == ip(path)).unwrap();
    row.orderable = false;
    rows
}

fn dropped(items: &[&str], rows: &[Row]) -> Option<SpaceDrop> {
    let items: Vec<_> = items.iter().map(|p| ip(p)).collect();
    space_drop(&items, rows)
}

fn moves(items: &[&str], after: Option<&str>) -> Option<SpaceDrop> {
    Some(SpaceDrop {
        items: items.iter().map(|p| ip(p)).collect(),
        after: after.map(ip),
    })
}

#[test]
fn an_item_lands_after_the_last_of_its_kind() {
    for path in ["f/x.yml", "a.yml", "w.yml"] {
        assert_eq!(dropped(&[path], &rows()), moves(&[path], Some("b.yml")));
    }
    for path in ["g/deep", "f"] {
        assert_eq!(dropped(&[path], &rows()), moves(&[path], Some("g")));
    }
    // With no request at the top level, the first one lands below the folders.
    let folders = &rows()[..5];
    assert_eq!(
        dropped(&["f/x.yml"], folders),
        moves(&["f/x.yml"], Some("g"))
    );
}

#[test]
fn what_is_already_last_goes_nowhere() {
    for items in [&["b.yml"][..], &["g"], &["b.yml", "w.yml"], &["g", "b.yml"]] {
        assert_eq!(dropped(items, &rows()), None, "{items:?}");
    }
    let got = dropped(&["g", "a.yml"], &rows());
    assert_eq!(got, moves(&["a.yml"], Some("b.yml")), "only g is there");
}

#[test]
fn a_set_goes_in_sidebar_order_and_a_mixed_one_has_no_single_place() {
    let got = dropped(&["b.yml", "a.yml", "f/z.yml", "f/x.yml"], &rows());
    let all = ["f/x.yml", "f/z.yml", "a.yml", "b.yml"];
    assert_eq!(got, moves(&all, Some("b.yml")));
    let got = dropped(&["a.yml", "f"], &rows());
    assert_eq!(got, moves(&["f", "a.yml"], None));
}

#[test]
fn a_row_without_an_order_is_no_place_and_does_not_move_at_the_top_level() {
    let last = without_order("b.yml");
    assert_eq!(dropped(&["b.yml"], &last), None);
    assert_eq!(
        dropped(&["w.yml"], &last),
        None,
        "the last that has an order"
    );
    assert_eq!(dropped(&["a.yml"], &last), moves(&["a.yml"], None));
    let middle = without_order("w.yml");
    let got = dropped(&["a.yml"], &middle);
    assert_eq!(got, moves(&["a.yml"], Some("b.yml")));
    let nested = without_order("f/x.yml");
    assert_eq!(dropped(&["f/x.yml"], &nested), moves(&["f/x.yml"], None));
}

#[test]
fn an_item_no_longer_listed_is_left_out() {
    assert_eq!(dropped(&["gone.yml"], &rows()), None);
    let got = dropped(&["f/gone.yml", "f/x.yml"], &rows());
    assert_eq!(got, moves(&["f/x.yml"], Some("b.yml")));
}
