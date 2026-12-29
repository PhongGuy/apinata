//! A load run's figures over time: one set of points behind a switch between the chart and a
//! table that reads every value out.

use apinata_core::load_secs;

use gpui_kit::component::table::{Column, DataTable, TableDelegate, TableState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Size, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Div, Edges, Entity, Pixels, Role, SharedString, Stateful, TestSupportExt as _,
    Window, div, px,
};

use crate::load_chart::{self, ChartPoint};
use crate::scroll_follow::{FocusFollow, Followed};
use crate::{style, ui};

// The table's columns, left to right: the key the kit knows each by and its heading.
const COLUMNS: [(&str, &str); 6] = [
    ("time", "Time"),
    ("target", "Target"),
    ("active", "Active"),
    ("sent", "Sent"),
    ("errors", "Errors"),
    ("p95", "p95 (ms)"),
];

const NO_REPLIES: &str = "no replies";
const NOT_REACHED: &str = "not reached yet";

/// A load run's figures over time, as a chart or a table.
pub struct LoadFigures {
    mode: Mode,
    cut: bool,
    // Holds the points for both views, so the two can never disagree.
    table: Entity<TableState<Rows>>,
    follow: FocusFollow,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Chart,
    Table,
}

impl LoadFigures {
    /// An empty view on its chart; it draws nothing until [`LoadFigures::set`] gives it points.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rows = Rows {
            points: Vec::new(),
            selected: None,
            column_width: style::resolve(style::LOAD_COLUMN_WIDTH, window),
        };
        let table = cx.new(|cx| {
            TableState::new(rows, window, cx)
                .sortable(false)
                .col_movable(false)
                .col_resizable(false)
                .col_selectable(false)
        });
        // A row draws while the kit holds the table, so the delegate keeps its own copy.
        cx.observe(&table, |_, table, cx| {
            table.update(cx, |table, _| {
                table.delegate_mut().selected = table.selected_row();
            });
        })
        .detach();
        Self {
            mode: Mode::Chart,
            cut: false,
            table,
            follow: FocusFollow::default(),
        }
    }

    /// Reports the switch and the table to the scroll area around them, so Tab brings each
    /// into view.
    pub fn set_follow(&mut self, follow: FocusFollow) {
        self.follow = follow;
    }

    /// Shows `points`; `cut` says the run outlasted the buckets core keeps. Equal input is a
    /// no-op.
    pub fn set(&mut self, points: Vec<ChartPoint>, cut: bool, cx: &mut Context<Self>) {
        if self.cut == cut && self.table.read(cx).delegate().points == points {
            return;
        }
        self.cut = cut;
        self.table.update(cx, |table, cx| {
            // The kit keeps a selection past the last row, where the arrow keys seem dead.
            if table.selected_row().is_some_and(|ix| ix >= points.len()) {
                table.clear_selection(cx);
            }
            table.delegate_mut().points = points;
            table.refresh(cx);
            cx.notify();
        });
        cx.notify();
    }

    fn switch(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let this = cx.weak_entity();
        ui::segmented(
            "load-figures-mode",
            ["Chart", "Table"],
            usize::from(self.mode == Mode::Table),
            move |ix, _, cx| {
                let mode = if *ix == 0 { Mode::Chart } else { Mode::Table };
                // The view may be gone by the time a click lands; then nothing is left to switch.
                let _ = this.update(cx, |this, cx| {
                    this.mode = mode;
                    cx.notify();
                });
            },
        )
        .ids(["load-figures-chart", "load-figures-table"])
    }

    // The kit sizes its table in pixels, so both sizes are resolved here to follow the zoom.
    fn table(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let width = style::resolve(style::LOAD_COLUMN_WIDTH, window);
        self.table.update(cx, |table, cx| {
            if table.delegate().column_width != width {
                table.delegate_mut().column_width = width;
                table.refresh(cx);
            }
        });
        div()
            .id("load-points")
            .test_support()
            .w_full()
            .h(style::LOAD_TABLE_HEIGHT)
            .child(
                DataTable::new(&self.table)
                    .accessibility_label("Load figures over time")
                    .with_size(Size::Size(style::resolve(style::table_row(cx), window))),
            )
    }
}

impl Render for LoadFigures {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let points = &self.table.read(cx).delegate().points;
        let Some(end) = points.last().map(|p| p.end) else {
            return div().into_any_element();
        };
        let body = match self.mode {
            Mode::Chart => load_chart::charts(points, cx),
            Mode::Table => {
                let table = self.table(window, cx);
                Followed::new("load-points-follow", &self.follow, table).into_any_element()
            }
        };
        let note = self.cut.then(|| cut_note(&load_secs(end), cx));
        v_flex()
            .id("load-figures")
            .test_support()
            .w_full()
            .gap_2()
            .child(Followed::new(
                "load-figures-mode-follow",
                &self.follow,
                self.switch(cx),
            ))
            .child(body)
            .children(note)
            .into_any_element()
    }
}

fn cut_note(end: &str, cx: &App) -> impl IntoElement + use<> {
    let text = SharedString::from(format!(
        "The figures over time stop at {end}. The report covers the whole run."
    ));
    div()
        .id("load-figures-cut")
        .test_support()
        .role(Role::Label)
        .aria_label(text.clone())
        // Screen readers name a `Label` node by its value.
        .aria_value(text.clone())
        .text_size(style::TEXT_SMALL)
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

// The table's data: one row per point, oldest first.
struct Rows {
    points: Vec<ChartPoint>,
    selected: Option<usize>,
    column_width: Pixels,
}

impl Rows {
    // What a cell shows, in the order of `COLUMNS`; `None` while its bucket is only planned.
    fn cell(&self, row_ix: usize, col_ix: usize) -> Option<SharedString> {
        let point = self.points.get(row_ix)?;
        let seen = point.seen.as_ref();
        let text = match col_ix {
            0 => load_secs(point.end),
            1 => point.target.to_string(),
            2 => seen?.active.to_string(),
            3 => seen?.sent.to_string(),
            4 => format!("{:.1}%", seen?.error_pct),
            5 => seen?
                .p95_ms
                .map_or_else(|| NO_REPLIES.to_owned(), |ms| format!("{ms:.1}")),
            _ => return None,
        };
        Some(text.into())
    }
}

impl TableDelegate for Rows {
    fn columns_count(&self, _: &App) -> usize {
        COLUMNS.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.points.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let (key, name) = COLUMNS[col_ix];
        // The kit's own padding above and below ignores the zoom, so `render_td` pads instead.
        let paddings = Edges {
            top: px(0.),
            bottom: px(0.),
            ..Size::default().table_cell_padding()
        };
        let column = Column::new(key, name)
            .width(self.column_width)
            .paddings(paddings);
        // Figures line up on their last digit; the time leads the row.
        if col_ix == 0 {
            column
        } else {
            column.text_right()
        }
    }

    // The kit's tint alone is too faint to find the selected row by, so a bar leads it.
    fn render_tr(
        &mut self,
        row_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        let bar = div()
            .absolute()
            .left_0()
            .top_0()
            .h_full()
            .w(style::LOAD_ROW_BAR_WIDTH)
            .bg(cx.theme().table_active_border);
        div()
            .id(("row", row_ix))
            .relative()
            .when(self.selected == Some(row_ix), |row| row.child(bar))
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let text = div()
            .id(("load-text", row_ix * COLUMNS.len() + col_ix))
            .test_support()
            .children(self.cell(row_ix, col_ix));
        div().w_full().pt(style::kv_view_pad_y(cx)).child(text)
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _: &App) -> Option<SharedString> {
        self.points.get(row_ix)?;
        Some(
            self.cell(row_ix, col_ix)
                .unwrap_or_else(|| NOT_REACHED.into()),
        )
    }

    fn row_label(&self, row_ix: usize, _: &App) -> Option<SharedString> {
        let point = self.points.get(row_ix)?;
        let mut text = format!("{}: target {}", load_secs(point.end), point.target);
        let rest = match &point.seen {
            None => NOT_REACHED.to_owned(),
            Some(seen) => {
                let p95 = seen
                    .p95_ms
                    .map_or_else(|| NO_REPLIES.to_owned(), |ms| format!("p95 {ms:.1} ms"));
                format!(
                    "active {}, sent {}, errors {:.1}%, {p95}",
                    seen.active, seen.sent, seen.error_pct
                )
            }
        };
        text.push_str(", ");
        text.push_str(&rest);
        Some(text.into())
    }
}
