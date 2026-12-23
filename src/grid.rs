//! The grid: where cells are, what the pointer does to them, and how they draw.
//!
//! Only what's in view is built, and an empty cell builds nothing: the ruling is one set of lines
//! and the selection one box, however large the sheet.

use std::collections::HashMap;
use std::rc::Rc;

use rune::{
    Align, Color, ColorSpan, Cursor, Drag, El, Key, Phase, PointerPress, Shape, Spring, Tx, canvas,
    col, el, icon, text, text_input,
};
use rune_kit::{Kit, ScrollBar};

use crate::actions;
use crate::app::{App, Hold};
use crate::edit::Place;
use crate::engine::filters::Rows;
use crate::engine::{Calc, Format, HAlign, Pos, Rect, Sheet, Style, Value, col_name, parse, value};
use crate::theme::{Theme, cell_font, font, icons, text_width};

#[cfg(unix)]
pub mod screenshot;

pub const ROW_H: f32 = 26.0;
/// The strip of column letters.
pub const HEAD_H: f32 = 24.0;
/// The strip of row numbers.
pub const GUTTER: f32 = 44.0;
const PAD: f32 = 7.0;
const PICKER_W: f32 = 23.0;
pub const SCROLLER: &str = "grid-scroll";
/// Rows and columns drawn past each edge, so a small scroll rebuilds nothing.
const SPARE: u32 = 6;

/// A half-open range of sheet coordinates. Frozen columns are drawn separately.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Band {
    pub cols: (u32, u32),
    pub rows: (u32, u32),
}

fn col_x(sheet: &Sheet, col: u32) -> f32 {
    (0..col).map(|c| sheet.width(c)).sum()
}

fn col_at(sheet: &Sheet, x: f32) -> u32 {
    let mut edge = 0.0;
    for c in 0..sheet.cols() {
        edge += sheet.width(c);
        if x < edge {
            return c;
        }
    }
    sheet.cols() - 1
}

/// Pin only whole columns and keep room to work in the scrolling part of a narrow window.
fn frozen(app: &App) -> (u32, f32) {
    let sheet = app.sheet();
    let room = app.viewport[2] - GUTTER - crate::engine::sheet::DEFAULT_COL_WIDTH;
    let count = sheet.frozen.min(sheet.cols() - 1);
    let mut width = 0.0;
    for c in 0..count {
        let w = sheet.width(c);
        if width + w > room {
            return (c, width);
        }
        width += w;
    }
    (count, width)
}

/// The first row that scrolls. A header row is drawn with the column letters instead.
fn first_row(sheet: &Sheet) -> u32 {
    u32::from(sheet.header)
}

fn strip_height(sheet: &Sheet) -> f32 {
    HEAD_H + first_row(sheet) as f32 * ROW_H
}

fn row_index(app: &App, y: f32) -> u32 {
    ((y / ROW_H) as u32)
        .saturating_add(first_row(app.sheet()))
        .min(app.rows.len().saturating_sub(1))
}

/// Pad in visible rows, then translate the endpoints back to sheet rows.
fn visible(app: &App, spare: u32) -> Band {
    let sheet = app.sheet();
    let (fixed, width) = frozen(app);
    let [sx, sy] = app.scroll.get();
    let [_, _, w, h] = app.viewport;
    let first = first_row(sheet);
    let rows = if app.rows.len() <= first {
        (first, first)
    } else {
        let start = row_index(app, sy).saturating_sub(spare * 2).max(first);
        let end = row_index(app, sy + (h - strip_height(sheet)).max(0.0));
        (
            app.rows.at(start),
            app.rows.at((end + spare * 2).min(app.rows.len() - 1)) + 1,
        )
    };
    Band {
        cols: (
            col_at(sheet, sx + width)
                .saturating_sub(spare / 2)
                .max(fixed),
            (col_at(sheet, sx + (w - GUTTER).max(0.0)) + 1 + spare / 2).min(sheet.cols()),
        ),
        rows,
    }
}

pub fn band(app: &App) -> Band {
    visible(app, SPARE)
}

fn band_covers(app: &App) -> bool {
    // A final layout notification can arrive after the last table has closed.
    if !app.has_table() {
        return true;
    }
    let (v, b) = (visible(app, 0), app.band);
    b.cols.0 <= v.cols.0 && v.cols.1 <= b.cols.1 && b.rows.0 <= v.rows.0 && v.rows.1 <= b.rows.1
}

pub fn arrow(key: &Key) -> Option<(i32, i32)> {
    match key {
        Key::Left => Some((-1, 0)),
        Key::Right => Some((1, 0)),
        Key::Up => Some((0, -1)),
        Key::Down => Some((0, 1)),
        _ => None,
    }
}

pub fn step(app: &App, p: Pos, (dc, dr): (i32, i32)) -> Pos {
    let col = p.col.saturating_add_signed(dc).min(app.sheet().cols() - 1);
    if app.rows.len() == 0 {
        return Pos::new(col, p.row);
    }
    // A row hidden by the last edit already indexes the next visible row.
    let dr = if dr > 0 && !app.rows.visible(p.row) {
        dr - 1
    } else {
        dr
    };
    let index = app.rows.index(p.row).saturating_add_signed(dr);
    Pos::new(col, app.rows.at(index.min(app.rows.len() - 1)))
}

/// Scrolls just far enough to show a cell.
pub fn reveal(app: &mut App, p: Pos, tx: &mut Tx) {
    let sheet = app.sheet();
    let [sx, sy] = app.scroll.get();
    let [_, _, w, h] = app.viewport;
    let nudge = |at: f32, lo: f32, hi: f32, room: f32| {
        if lo < at || hi - lo > room {
            lo
        } else if hi > at + room {
            hi - room
        } else {
            at
        }
    };
    // Room past the cell for the fill handle, which hangs 6pt over its corner. The last row and
    // column have no handle, and nothing to scroll past.
    let hang = |at: u32, n: u32| if at + 1 < n { 6.0 } else { 0.0 };
    let (fixed, width) = frozen(app);
    let x = if p.col < fixed || matches!(app.hold, Some(Hold::Rows)) {
        sx
    } else {
        let x0 = col_x(sheet, p.col) - width;
        nudge(
            sx,
            x0,
            x0 + sheet.width(p.col) + hang(p.col, sheet.cols()),
            w - GUTTER - width,
        )
    };
    let index = app.rows.index(p.row);
    let y = match index.checked_sub(first_row(sheet)) {
        Some(r) if !matches!(app.hold, Some(Hold::Columns)) => nudge(
            sy,
            r as f32 * ROW_H,
            (r + 1) as f32 * ROW_H + hang(index, app.rows.len()),
            h - strip_height(sheet),
        ),
        _ => sy,
    };
    if [x, y] != [sx, sy] {
        app.scroll.set([x, y]);
        tx.scroll_to_instant(SCROLLER, x, y);
    }
    app.band = band(app);
}

/// Where in the grid a press began, which decides what dragging does.
#[derive(Clone, Copy, PartialEq)]
enum Zone {
    Body,
    /// The column letters, and the header row under them.
    Strip,
    Gutter,
    Corner,
}

/// The cell under a point in the window.
fn cell_at(app: &App, x: f32, y: f32, from: Zone) -> Pos {
    let sheet = app.sheet();
    let [vx, vy, ..] = app.viewport;
    let [sx, sy] = app.scroll.get();
    let top = strip_height(sheet);
    let (_, width) = frozen(app);
    let x = x - vx - GUTTER;
    let x = if (0.0..width).contains(&x) {
        x
    } else if x < 0.0 && sx > 0.0 {
        // A drag into the gutter can scroll all the way back to the first movable column.
        width + (x + sx).max(0.0)
    } else {
        x + sx
    };
    let row = if app.rows.len() == 0
        || (sheet.header && y - vy < top && (from == Zone::Strip || sy == 0.0))
    {
        0
    } else {
        app.rows.at(row_index(app, y - vy - top + sy))
    };
    Pos::new(col_at(sheet, x), row)
}

fn pointer(app: &mut App, d: &mut Drag, tx: &mut Tx, zone: Zone) {
    let [x, y] = d.window;
    let p = cell_at(app, x, y, zone);
    let (last_col, last_row) = (app.sheet().cols() - 1, app.sheet().rows() - 1);
    match d.phase {
        Phase::Down => {
            app.swipe.close();
            let letters = zone == Zone::Strip && y - app.viewport[1] < HEAD_H;
            if app.can_point() {
                app.hold = Some(Hold::Point(p));
                let (a, b) = match zone {
                    Zone::Gutter => (Pos::new(0, p.row), Pos::new(last_col, p.row)),
                    _ => (p, p),
                };
                app.point_at(a, b, tx);
                return;
            }
            app.settle(tx);
            app.tab_from = None;
            let from = app.sel().active;
            let extend = d.press_mods.shift;
            let hold = match zone {
                Zone::Corner => {
                    app.select(Pos::new(0, 0), Pos::new(last_col, last_row));
                    return;
                }
                Zone::Gutter => {
                    app.select(
                        Pos::new(0, if extend { from.row } else { p.row }),
                        Pos::new(last_col, p.row),
                    );
                    Hold::Rows
                }
                Zone::Strip if letters => {
                    app.select(
                        Pos::new(if extend { from.col } else { p.col }, 0),
                        Pos::new(p.col, last_row),
                    );
                    Hold::Columns
                }
                _ => {
                    app.select(if extend { from } else { p }, p);
                    if d.clicks == 2 {
                        app.begin_edit(Place::Cell, None, tx);
                        return;
                    }
                    Hold::Select
                }
            };
            app.hold = Some(hold);
        }
        Phase::Move => {
            let active = app.sel().active;
            match app.hold {
                Some(Hold::Select) => app.select(active, p),
                Some(Hold::Columns) => {
                    app.select(Pos::new(active.col, 0), Pos::new(p.col, last_row))
                }
                Some(Hold::Rows) => app.select(Pos::new(0, active.row), Pos::new(last_col, p.row)),
                Some(Hold::Point(a)) if a != p || app.can_point() => app.point_at(a, p, tx),
                _ => return,
            }
            follow(app, d, p, tx);
        }
        Phase::Up => {
            // Wait for release so a drag from an empty dropdown still selects a range.
            if app.hold.take() == Some(Hold::Select)
                && !d.cancelled
                && d.clicks == 1
                && !d.press_mods.shift
                && app.sel().rect() == Rect::cell(p)
                && app
                    .calc
                    .choices(p)
                    .is_some_and(|list| list.selected.is_none() && !list.missing)
            {
                app.open_picker(p, "", tx);
            }
        }
    }
}

/// Keeps scrolling while a drag is held past the grid's edge.
fn follow(app: &mut App, d: &Drag, p: Pos, tx: &mut Tx) {
    let [x, y, w, h] = app.viewport;
    let [px, py] = d.window;
    let across = px < x + GUTTER || px > x + w;
    let down = py < y + strip_height(app.sheet()) || py > y + h;
    let outside = match app.hold {
        Some(Hold::Columns) => across,
        Some(Hold::Rows) => down,
        _ => across || down,
    };
    if outside {
        reveal(app, p, tx);
        tx.drag_repeat_after(std::time::Duration::from_millis(40));
    }
}

/// The block the fill handle would cover with the pointer over `p`: the source grown along
/// whichever axis the pointer is furthest along.
fn fill_target(src: Rect, p: Pos) -> Rect {
    let past = |at: u32, lo: u32, hi: u32| {
        if at < lo {
            lo - at
        } else {
            at.saturating_sub(hi)
        }
    };
    let down = past(p.row, src.min.row, src.max.row);
    let across = past(p.col, src.min.col, src.max.col);
    if down == 0 && across == 0 {
        src
    } else if down >= across {
        Rect::new(
            Pos::new(src.min.col, src.min.row.min(p.row)),
            Pos::new(src.max.col, src.max.row.max(p.row)),
        )
    } else {
        Rect::new(
            Pos::new(src.min.col.min(p.col), src.min.row),
            Pos::new(src.max.col.max(p.col), src.max.row),
        )
    }
}

fn fill_drag(app: &mut App, d: &mut Drag, tx: &mut Tx) {
    let src = app.sel().rect();
    let p = cell_at(app, d.window[0], d.window[1], Zone::Body);
    match d.phase {
        Phase::Down => app.hold = Some(Hold::Fill(src)),
        Phase::Move => {
            app.hold = Some(Hold::Fill(fill_target(src, p)));
            follow(app, d, p, tx);
        }
        Phase::Up => {
            if let Some(Hold::Fill(dst)) = app.hold.take()
                && dst != src
                && !d.cancelled
            {
                app.fill_selection(src, dst, tx);
                app.select(dst.min, dst.max);
            }
        }
    }
}

fn resize(app: &mut App, d: &mut Drag, tx: &mut Tx, col: u32) {
    match d.phase {
        Phase::Down if d.clicks == 2 => {
            let w = fitted_width(app, col);
            app.change(tx, |s| s.set_width(col, w));
        }
        Phase::Down => {
            app.hold = Some(Hold::Resize {
                col,
                from: app.sheet().width(col),
            })
        }
        Phase::Move => {
            if let Some(Hold::Resize { from, .. }) = app.hold {
                app.doc_mut().sheet.set_width(col, from + d.dx);
                app.band = band(app);
                tx.instant();
            }
        }
        Phase::Up => {
            // The drag changed the width as it went; replay it as one change to undo.
            if let Some(Hold::Resize { from, .. }) = app.hold.take() {
                let to = app.sheet().width(col);
                if to != from {
                    app.doc_mut().sheet.set_width(col, from);
                    app.change(tx, |s| s.set_width(col, to));
                }
                tx.instant();
            }
        }
    }
}

fn fitted_width(app: &App, col: u32) -> f32 {
    let sheet = app.sheet();
    let all = Rect::new(Pos::new(col, 0), Pos::new(col, sheet.rows()));
    let widest = sheet
        .filled(all)
        .into_iter()
        .map(|p| {
            let w = text_width(&app.calc.display(sheet, p), sheet.style(p).bold);
            if app.calc.bar(p).is_some() {
                w.max(34.0) + 56.0
            } else if app.calc.choices(p).is_some() {
                w.max(text_width("Select…", false)) + PICKER_W - PAD
            } else {
                w
            }
        })
        .fold(0.0, f32::max);
    if widest == 0.0 {
        crate::engine::sheet::DEFAULT_COL_WIDTH
    } else {
        widest + 2.0 * PAD + 4.0
    }
}

fn context_menu(app: &mut App, at: PointerPress, tx: &mut Tx, zone: Zone) {
    let p = cell_at(app, at.x, at.y, zone);
    app.settle(tx);
    let sheet = app.sheet();
    let last = Pos::new(sheet.cols() - 1, sheet.rows() - 1);
    let letters = zone == Zone::Strip && at.y - app.viewport[1] < HEAD_H;
    if !app.sel().rect().contains(p) {
        match zone {
            Zone::Gutter => app.select(Pos::new(0, p.row), Pos::new(last.col, p.row)),
            _ if letters => app.select(Pos::new(p.col, 0), Pos::new(p.col, last.row)),
            _ => app.select(p, p),
        }
    }
    tx.popup_menu(actions::cell_menu(app), at, |s: &mut App, id, tx| {
        if let Some(id) = id {
            s.command(id, tx);
        }
    });
}

/// The formula bar, cell editor and both grid layers share the same reference colours.
#[derive(Default)]
pub struct References {
    ranges: Vec<(Rect, Color)>,
    pub(crate) spans: Rc<[ColorSpan]>,
}

impl References {
    pub fn new(app: &App, t: &Theme) -> Self {
        if !app.editing_formula() {
            return Self::default();
        }
        let mut ranges = Vec::new();
        let mut colors = HashMap::new();
        let spans = parse::references(&app.input.text)
            .into_iter()
            .map(|(reference, bytes)| {
                // A1 and $A$1 point to the same cell. Outline it only once.
                let r = reference.rect();
                let color = *colors.entry((r.min, r.max)).or_insert_with(|| {
                    let color = t.reference(ranges.len());
                    ranges.push((app.sheet().trim(clamp(app, r)), color));
                    color
                });
                ColorSpan::new(bytes.start as u32, bytes.end as u32, color)
            })
            .collect();
        Self { ranges, spans }
    }

    pub fn highlight(&self, field: El) -> El {
        if self.spans.is_empty() {
            field
        } else {
            field.color_spans_shared(self.spans.clone())
        }
    }
}

/// One intersection of scrolling or frozen columns with the body or header row.
#[derive(Clone, Copy)]
struct Layer<'a> {
    cols: (u32, u32),
    frozen: u32,
    rows: (u32, u32),
    order: &'a Rows,
    /// The first visible row index and the y it starts at.
    origin: (u32, f32),
    refs: &'a References,
}

impl Layer<'_> {
    fn pinned(&self) -> bool {
        self.cols.0 < self.frozen
    }

    fn y(&self, row: u32) -> f32 {
        (self.order.index(row) as f32 - self.origin.0 as f32) * ROW_H + self.origin.1
    }
}

fn boxed(app: &App, layer: Layer, r: Rect) -> El {
    let sheet = app.sheet();
    let x = col_x(sheet, r.min.col);
    let w = col_x(sheet, r.max.col + 1) - x;
    // Keep the top border above the visible rows when a range starts in the pinned row.
    let top = layer.y(r.min.row).max(layer.y(layer.rows.0) - ROW_H);
    el().absolute(x, top)
        .size(w, layer.y(r.max.row + 1) - top)
        .inert()
}

/// A selection or reference spanning only hidden rows has no outline.
fn meets(layer: Layer, r: Rect) -> bool {
    r.min.col < layer.cols.1
        && r.max.col >= layer.cols.0
        && layer.order.index(r.min.row.max(layer.rows.0))
            < layer.order.index((r.max.row + 1).min(layer.rows.1))
}

/// Fills, text, ruling, selection and editor for one layer.
fn layer(app: &App, t: &Theme, hair: f32, layer: Layer) -> Vec<El> {
    let sheet = app.sheet();
    let Layer {
        cols, rows, order, ..
    } = layer;
    let (x0, x1) = (col_x(sheet, cols.0), col_x(sheet, cols.1));
    let (y0, y1) = (layer.y(layer.rows.0), layer.y(layer.rows.1));
    let mut out = Vec::new();

    for row in order.range(rows.0, rows.1) {
        out.push(
            el().absolute(x0, layer.y(row + 1) - hair)
                .size(x1 - x0, hair)
                .fill(t.line),
        );
    }
    let mut x = x0;
    for c in cols.0..cols.1 {
        x += sheet.width(c);
        out.push(el().absolute(x - hair, y0).size(hair, y1 - y0).fill(t.line));
    }

    let editing = app.editing.as_ref().map(|e| e.pos);
    let can_point = app.can_point();
    let mut texts = Vec::new();
    let mut x = x0;
    let contiguous = order.index(rows.1) - order.index(rows.0) == rows.1 - rows.0;
    for c in cols.0..cols.1 {
        let w = sheet.width(c);
        // A sparse filter can span thousands of filled but hidden cells between two matches.
        // Keep the ordinary, contiguous case a single tree lookup per column.
        let mut all = sheet
            .cells()
            .range(Pos::new(c, rows.0)..Pos::new(c, rows.1));
        let mut matches = order
            .range(rows.0, rows.1)
            .filter_map(|row| sheet.cells().get_key_value(&Pos::new(c, row)));
        let cells: &mut dyn Iterator<Item = _> = if contiguous { &mut all } else { &mut matches };
        for (p, cell) in cells {
            let y = layer.y(p.row);
            let fill = if editing == Some(*p) {
                cell.style.fill
            } else {
                displayed_style(&app.calc, *p, cell.style).fill
            };
            if let Some(tint) = fill {
                out.push(
                    el().absolute(x - hair, y - hair)
                        .size(w + hair, ROW_H + hair)
                        .fill(t.fill(tint)),
                );
            }
            if !cell.input.is_empty() && editing != Some(*p) {
                texts.push(CellText::new(sheet, &app.calc, editing, *p, x).view(t, y));
                if let Some(checked) = app.calc.checkbox(*p)
                    && !can_point
                {
                    let p = *p;
                    texts.push(
                        el().key(format!("check-{p}"))
                            .role("checkbox")
                            .label(format!("Checkbox in {p}"))
                            .checked(checked)
                            .absolute(x + (w - 24.0) / 2.0, y + 1.0)
                            .size(24.0, 24.0)
                            .radius(5.0)
                            .hover(t.hover)
                            .press(t.press)
                            .on_press(move |s: &mut App, tx: &mut Tx| {
                                s.settle(tx);
                                s.select(p, p);
                                s.toggle_checkbox(p, tx);
                            }),
                    );
                }
                if let Some(list) = app.calc.choices(*p)
                    && !can_point
                {
                    let p = *p;
                    let help = if list.missing {
                        "Selection no longer in list"
                    } else {
                        "Choose a value"
                    };
                    if cell.choice.is_none() {
                        texts.push(placeholder(sheet, p, x, y));
                    }
                    texts.push(
                        picker_button(t, p, x + w, y, help)
                            .expanded(false)
                            .on_press(move |s: &mut App, tx: &mut Tx| {
                                s.open_picker(p, "", tx);
                            }),
                    );
                }
            }
        }
        x += w;
    }
    // Long text entered left of the view can still run into it, up to the frozen divider.
    if cols.0 > layer.frozen {
        for row in order.range(rows.0, rows.1) {
            let before = sheet
                .cells()
                .range(Pos::new(layer.frozen, row)..Pos::new(cols.0, row))
                .next_back()
                .is_some();
            if before
                && sheet.input(Pos::new(cols.0, row)).is_empty()
                && let Some(p) = (layer.frozen..cols.0)
                    .rev()
                    .map(|c| Pos::new(c, row))
                    .find(|p| !sheet.input(*p).is_empty())
                && editing != Some(p)
            {
                texts.push(
                    CellText::new(sheet, &app.calc, editing, p, col_x(sheet, p.col))
                        .view(t, layer.y(row)),
                );
            }
        }
    }
    out.extend(texts);
    if layer.pinned() {
        out.push(el().absolute(x1 - 1.0, y0).size(1.0, y1 - y0).fill(t.edge));
    }
    let marks = marks(app, t, layer);
    if sheet.header && layer.rows.0 == 0 {
        // Clip a range that continues into the scrolling rows, leaving the editor free
        // to cast its shadow past the divider. Draw the divider under the selection.
        out.push(
            el().absolute(0.0, 0.0)
                .size(x1, y1)
                .clip_soft(0.0)
                .inert()
                .child(
                    el().absolute(x0, y1 - hair)
                        .size(x1 - x0, hair)
                        .fill(t.edge),
                )
                .children(marks),
        );
    } else {
        out.extend(marks);
    }
    if layer.pinned() {
        // Text and ranges stop at the divider. Let the editor and handle extend past it.
        out = vec![
            el().absolute(0.0, 0.0)
                .size(x1, y1)
                .clip_fade_x(0.0)
                .children(out),
        ];
    }
    if let Some(p) = handle_corner(app)
        && (cols.0..cols.1).contains(&p.col)
    {
        let at = (col_x(sheet, p.col + 1), layer.y(p.row + 1));
        if sheet.header && p.row == 0 && rows.0 > 0 {
            // The bottom of a handle on the header stays pinned under its divider.
            out.push(
                fill_handle(t, at)
                    .key("fill-handle-below")
                    .sticky_top(strip_height(sheet) - 7.5),
            );
        } else if sheet.header && p.row == 0 {
            out.push(
                el().absolute(at.0 - 8.0, at.1 - 8.0)
                    .size(14.0, 8.0)
                    .clip_soft(0.0)
                    .child(
                        fill_handle(t, (8.0, 8.0))
                            .key("fill-handle")
                            .label("Fill handle"),
                    ),
            );
        } else if (rows.0..rows.1).contains(&p.row) {
            out.push(fill_handle(t, at).key("fill-handle").label("Fill handle"));
        }
    }
    if let Some(e) = &app.editing
        && (e.pos.col < layer.frozen) == layer.pinned()
        && (rows.0..rows.1).contains(&e.pos.row)
        && order.visible(e.pos.row)
    {
        out.push(editor(app, t, layer, e.pos, e.place));
        if e.place == Place::Picker {
            let p = e.pos;
            let (x, y) = (col_x(sheet, p.col), layer.y(p.row));
            if app.input.text.is_empty() && sheet.cell(p).is_some_and(|c| c.choice.is_none()) {
                out.push(placeholder(sheet, p, x, y));
            }
            out.push(
                picker_button(t, p, x + sheet.width(p.col), y, "Close options")
                    .expanded(true)
                    .center()
                    .child(icon(&icons::CHEVRON, 16.0).color(t.muted))
                    .on_press(App::cancel_edit),
            );
        }
    }
    out
}

fn picker_button(t: &Theme, p: Pos, right: f32, y: f32, help: &'static str) -> El {
    el().key(format!("pick-{p}"))
        .role("button")
        .label(format!("{help} for {p}"))
        .help(help)
        .has_popup(rune::HasPopup::Listbox)
        .absolute(right - PICKER_W, y + 3.0)
        .size(20.0, 20.0)
        .radius(5.0)
        .hover(t.hover)
        .press(t.press)
}

/// Keep the same pointer target over the empty placeholder after the first click.
/// Rune can then recognize the second click while the editor has keyboard focus.
fn placeholder(sheet: &Sheet, p: Pos, x: f32, y: f32) -> El {
    let zone = if sheet.header && p.row == 0 {
        Zone::Strip
    } else {
        Zone::Body
    };
    el().key(format!("placeholder-{p}"))
        .absolute(x, y)
        .size(sheet.width(p.col) - PICKER_W, ROW_H)
        .cursor(Cursor::Text)
        .on_drag(move |s: &mut App, d: &mut Drag, tx: &mut Tx| pointer(s, d, tx, zone))
}

/// Apply computed colours at paint time. A bar takes the colour on its track
/// instead of filling the cell. Fixed fills need contrasting text.
fn displayed_style(calc: &Calc, p: Pos, mut style: Style) -> Style {
    if let Some(tint) = calc.tint(p) {
        if calc.bar(p).is_some() {
            style.color = Some(tint);
        } else {
            style.fill = Some(tint);
            style.color = tint.fixed().is_none().then_some(tint);
        }
    }
    style
}

/// An owned snapshot can also be painted on the agent's thread.
#[derive(Clone)]
enum Drawing {
    Spark(Vec<f64>),
    Checkbox(bool),
    Bar(f64),
}

/// The same text, alignment and room to spill into for the window and a screenshot.
#[derive(Clone)]
struct CellText {
    p: Pos,
    shown: String,
    style: Style,
    align: HAlign,
    error: bool,
    /// A picker reserves the end of the cell for a chevron or a warning.
    picker: Option<bool>,
    drawing: Option<Drawing>,
    x: f32,
    w: f32,
}

impl CellText {
    fn new(sheet: &Sheet, calc: &Calc, editing: Option<Pos>, p: Pos, x: f32) -> Self {
        let w = sheet.width(p.col);
        let style = displayed_style(calc, p, sheet.style(p));
        let computed = calc.values().get(&p);
        let value = computed.map_or(&Value::Empty, |c| &c.value);
        let mut shown = calc.display(sheet, p);
        let picker = calc.choices(p).map(|list| list.missing);
        let align = style.align.unwrap_or(match value {
            Value::Num(_) => HAlign::Right,
            Value::Bool(_) | Value::Err(_) => HAlign::Center,
            _ => HAlign::Left,
        });
        let drawing = match value {
            Value::Spark(ns) => Some(Drawing::Spark(ns.to_vec())),
            Value::Bool(_) => calc.checkbox(p).map(Drawing::Checkbox),
            Value::Num(_) => calc.bar(p).map(Drawing::Bar),
            _ => None,
        };
        let need = if matches!(drawing, Some(Drawing::Spark(_) | Drawing::Checkbox(_))) {
            0.0
        } else {
            text_width(&shown, style.bold)
        };
        let room = w - PAD - if picker.is_some() { PICKER_W } else { PAD };
        let (mut x, mut w) = (x, w);
        if let Value::Num(n) = value {
            if need > room {
                shown = squeeze(
                    *n,
                    computed.map_or(Format::Auto, |c| c.format),
                    style.decimals,
                    room,
                    style.bold,
                );
            }
        } else if need > room && align != HAlign::Center && picker.is_none() {
            // Text runs on over empty neighbours.
            let free = |c: u32| {
                let q = Pos::new(c, p.row);
                sheet.input(q).is_empty() && editing != Some(q)
            };
            let mut c = p.col;
            while need > w - 2.0 * PAD {
                if align == HAlign::Right {
                    if c == 0 || !free(c - 1) {
                        break;
                    }
                    c -= 1;
                    x -= sheet.width(c);
                } else {
                    c += 1;
                    if c >= sheet.cols() || !free(c) {
                        break;
                    }
                }
                w += sheet.width(c);
            }
        }
        Self {
            p,
            shown,
            style,
            align,
            error: matches!(value, Value::Err(_)),
            picker,
            drawing,
            x,
            w,
        }
    }

    fn view(self, t: &Theme, y: f32) -> El {
        let Self {
            p,
            shown,
            style,
            align,
            error,
            picker,
            drawing,
            x,
            w,
        } = self;
        let ink = match (error, style.color) {
            (true, _) => t.danger,
            (_, Some(tint)) => t.ink(tint),
            _ => t.text_on(style.fill),
        };
        if let Some(Drawing::Checkbox(checked)) = drawing {
            let face = el().size(15.0, 15.0).center().radius(4.0);
            let face = if checked {
                face.fill(t.accent)
                    .child(icon(&icons::CHECK, 14.0).color(t.on_accent))
            } else {
                face.fill(t.bg).border(1.0, t.faint)
            };
            return el()
                .key(p.to_string())
                .label(shown)
                .absolute(x, y)
                .size(w, ROW_H)
                .center()
                .inert()
                .child(face);
        }
        if let Some(Drawing::Bar(ratio)) = drawing {
            let color = style.color.map_or(t.accent, |c| t.ink(c));
            let label = if style.color.is_some_and(|c| c.fixed().is_some()) {
                t.text_on(style.fill)
            } else {
                ink
            };
            let mut e = el()
                .key(p.to_string())
                .label(shown.clone())
                .absolute(x, y)
                .size(w, ROW_H)
                .inert();
            // Always leave the actual value readable, even above 100% or in narrow columns.
            let room = w - 2.0 * PAD - text_width(&shown, style.bold).max(34.0) - 5.0;
            if room >= 12.0 {
                e = e.child(
                    el().absolute(PAD, 10.0)
                        .size(room, 6.0)
                        .radius(2.0)
                        .fill(t.text_on(style.fill).alpha(0.10))
                        .child(
                            el().size(room * ratio.clamp(0.0, 1.0) as f32, 6.0)
                                .radius(2.0)
                                .fill(color),
                        ),
                );
            }
            return e.child(
                text(shown)
                    .font(cell_font(style.bold, style.italic))
                    .color(label)
                    .size(w, ROW_H)
                    .px(PAD)
                    .align(Align::End)
                    .align_y(Align::Center)
                    .truncate(),
            );
        }
        if let Some(Drawing::Spark(ns)) = drawing {
            let ink = if style.color.is_none() && style.fill.is_none() {
                t.accent
            } else {
                ink
            };
            return canvas(spark(&ns, w, ink))
                .key(p.to_string())
                .label(shown)
                .absolute(x, y)
                .size(w, ROW_H)
                .inert();
        }
        let empty = picker.is_some() && shown.is_empty();
        let muted = if style.fill.is_some() {
            t.text_on(style.fill).alpha(0.65)
        } else {
            t.muted
        };
        let e = text(if empty { "Select…".into() } else { shown })
            .key(p.to_string())
            .font(cell_font(style.bold, style.italic))
            .color(if empty { muted } else { ink })
            .align(match align {
                HAlign::Left => Align::Start,
                HAlign::Center => Align::Center,
                HAlign::Right => Align::End,
            })
            .align_y(Align::Center)
            .truncate_fade();
        if let Some(missing) = picker {
            let (glyph, color) = if missing {
                (&icons::WARNING, t.warning)
            } else {
                (&icons::CHEVRON, muted)
            };
            el().absolute(x, y)
                .size(w, ROW_H)
                .inert()
                .child(e.size(w, ROW_H).pl(PAD).pr(PICKER_W))
                .child(
                    icon(glyph, 16.0)
                        .absolute(w - PICKER_W + 2.0, 5.0)
                        .color(color),
                )
        } else {
            e.absolute(x, y).size(w, ROW_H).px(PAD).inert()
        }
    }
}

/// A line through `ns` across a cell `w` wide, flat when there is only one.
fn spark(ns: &[f64], w: f32, ink: Color) -> Shape {
    const MARGIN: f32 = 6.0;
    let (left, right) = (PAD, (w - PAD).max(PAD));
    let step = (right - left) / (ns.len().max(2) - 1) as f32;
    let mut points: Vec<[f32; 2]> = (value::heights(ns).into_iter().enumerate())
        .map(|(i, h)| {
            let y = MARGIN + (ROW_H - 2.0 * MARGIN) * (1.0 - h as f32);
            [left + step * i as f32, y]
        })
        .collect();
    if let [[_, y]] = points[..] {
        points.push([right, y]);
    }
    Shape::new().stroke(points, 1.5, ink)
}

/// A number too wide for its column, with fewer decimals until it fits, or `###`.
fn squeeze(n: f64, format: Format, decimals: Option<u8>, room: f32, bold: bool) -> String {
    if format == Format::Auto && decimals.is_none() {
        for digits in (1..10).rev() {
            let s = value::general(n, digits);
            let whole = s
                .trim_start_matches('-')
                .split('.')
                .next()
                .map_or(0, str::len);
            if whole > digits {
                break;
            }
            if text_width(&s, bold) <= room {
                return s;
            }
        }
    }
    let shown = value::display(&Value::Num(n), format, decimals);
    // The width is an estimate, so allow a little over before giving up on the number.
    if text_width(&shown, bold) <= room + 5.0 {
        shown
    } else {
        "###".into()
    }
}

/// The selection, the fill preview, the copied block, and references in the open formula.
fn marks(app: &App, t: &Theme, layer: Layer) -> Vec<El> {
    let mut out = Vec::new();
    let sel = app.sel();
    let r = sel.rect();
    if let Some(c) = &app.clip
        && c.doc == app.doc().id
        && meets(layer, c.rect)
    {
        out.push(
            boxed(app, layer, c.rect)
                .key("copied")
                .border(1.0, t.accent.alpha(0.55)),
        );
    }
    if let Some(e) = &app.editing {
        for (i, &(r, c)) in layer.refs.ranges.iter().enumerate() {
            if meets(layer, r) {
                out.push(
                    boxed(app, layer, r)
                        .key(format!("ref-{i}"))
                        .fill(c.alpha(0.08))
                        .border(1.0, c),
                );
            }
        }
        if e.place == Place::Bar && meets(layer, Rect::cell(e.pos)) {
            out.push(
                boxed(app, layer, Rect::cell(e.pos))
                    .key("selection")
                    .border(1.0, t.accent),
            );
        }
        return out;
    }
    if meets(layer, r) {
        if !r.is_single() {
            out.push(
                boxed(app, layer, r)
                    .key("range")
                    .fill(t.accent.alpha(if t.dark { 0.16 } else { 0.09 })),
            );
            if meets(layer, Rect::cell(sel.active)) {
                let one = boxed(app, layer, Rect::cell(sel.active));
                out.push(one.key("active").border(1.0, t.accent.alpha(0.6)));
            }
        }
        out.push(boxed(app, layer, r).key("selection").border(1.0, t.accent));
    }
    if let Some(Hold::Fill(dst)) = app.hold
        && meets(layer, dst)
    {
        out.push(
            boxed(app, layer, dst)
                .key("fill")
                .fill(t.accent.alpha(0.06))
                .border(1.0, t.accent),
        );
    }
    out
}

/// Where the fill handle goes: the selection's bottom-right cell, unless a cell is open or the
/// selection reaches the last row or column.
fn handle_corner(app: &App) -> Option<Pos> {
    let r = app.sel().rect();
    let whole = r.max.row + 1 == app.sheet().rows() || r.max.col + 1 == app.sheet().cols();
    (app.editing.is_none() && !whole && app.rows.visible(r.max.row)).then_some(r.max)
}

/// A small dot in a larger target, centred on the selection's bottom-right corner at `(x, y)`.
fn fill_handle(t: &Theme, (x, y): (f32, f32)) -> El {
    el().absolute(x - 7.5, y - 7.5)
        .size(14.0, 14.0)
        .center()
        .cursor(Cursor::Crosshair)
        .on_drag(fill_drag)
        .child(
            el().size(8.0, 8.0)
                .radius(4.0)
                .fill(t.accent)
                .border(1.5, t.bg),
        )
}

fn clamp(app: &App, r: Rect) -> Rect {
    let last = Pos::new(app.sheet().cols() - 1, app.sheet().rows() - 1);
    let cut = |p: Pos| Pos::new(p.col.min(last.col), p.row.min(last.row));
    Rect {
        min: cut(r.min),
        max: cut(r.max),
    }
}

fn editor(app: &App, t: &Theme, layer: Layer, p: Pos, place: Place) -> El {
    let sheet = app.sheet();
    let style = sheet.style(p);
    let (x, y, w) = (col_x(sheet, p.col), layer.y(p.row), sheet.width(p.col));
    // Typing in the cell covers its fill.
    let fill = style.fill.filter(|_| place == Place::Bar);
    let ink = style.color.map_or(t.text_on(fill), |c| t.ink(c));
    if place == Place::Bar {
        let shown = text(app.input.text.clone())
            .font(cell_font(style.bold, style.italic))
            .color(ink);
        return layer
            .refs
            .highlight(shown)
            .truncate_fade()
            .align_y(Align::Center)
            .absolute(x, y)
            .size(w, ROW_H)
            .px(PAD)
            .inert();
    }
    // The filter scrolls inside the cell so its arrow stays put.
    let w = if place == Place::Picker {
        w
    } else {
        let sx = if layer.pinned() {
            0.0
        } else {
            app.scroll.get()[0]
        };
        let edge = sx + app.viewport[2] - GUTTER - 8.0;
        let want = text_width(&app.input.text, style.bold) + 2.0 * PAD + 16.0;
        want.min(edge - x).max(w)
    };
    let mut field = text_input(&app.input, cell_font(style.bold, style.italic))
        .key(Place::Cell.key())
        .label(format!("Edit {p}"))
        .single_line()
        .color(ink)
        .caret(t.accent, t.accent.alpha(0.25))
        .align_y(Align::Center)
        .no_focus_ring()
        .grow(1.0)
        .h_full()
        .px(PAD)
        .on_edit(|s: &mut App| &mut s.input)
        .on_input_key(App::edit_key);
    if place == Place::Picker
        && let Some(e) = &app.editing
    {
        let shown = app.calc.display(sheet, p);
        field = field
            .pr(PICKER_W)
            .role("combobox")
            .label(format!("Filter options for {p}"))
            .has_popup(rune::HasPopup::Listbox)
            .auto_complete(rune::AutoComplete::List)
            .controls("choices")
            .placeholder(
                if shown.is_empty() {
                    "Select…".into()
                } else {
                    shown
                },
                t.muted,
            )
            .expanded(true)
            .on_input_paste(|s: &mut App, content, tx| {
                if !s.input.text.is_empty() {
                    return false;
                }
                s.paste(content.text(), tx);
                true
            })
            .on_input_change(App::filter_choices);
        if let Some(key) = e.active_option() {
            field = field.active_descendant(key);
        }
    }
    el().key("editor")
        .absolute(x, y)
        .size(w, ROW_H)
        .fill(t.bg)
        .border(1.0, t.accent)
        .shadow(2.0, 10.0, t.shadow)
        .child(layer.refs.highlight(field))
}

fn letters(app: &App, t: &Theme, cols: (u32, u32)) -> Vec<El> {
    let sheet = app.sheet();
    let sel = app.sel().rect();
    let mut out = Vec::new();
    let mut x = col_x(sheet, cols.0);
    for c in cols.0..cols.1 {
        let w = sheet.width(c);
        let on = (sel.min.col..=sel.max.col).contains(&c);
        let mut letter = el()
            .key(format!("col-{c}"))
            .label(format!("Column {}", col_name(c)))
            .absolute(x, 0.0)
            .size(w, HEAD_H)
            .hover_group()
            .child(heading(t, on, col_name(c)).size(w, HEAD_H));
        x += w;
        // Leave the central label for column selection and the last 5pt for resizing.
        let filtered = sheet.filters.contains_key(&c);
        if w >= 56.0
            && (filtered
                || sheet
                    .cells()
                    .range(Pos::new(c, 0)..Pos::new(c + 1, 0))
                    .next()
                    .is_some())
        {
            let label = if filtered {
                format!("Edit filter for column {}", col_name(c))
            } else {
                format!("Filter column {}", col_name(c))
            };
            let button = el()
                .key(format!("filter-{c}"))
                .role("button")
                .label(label.clone())
                .help(label)
                .focusable(true)
                .has_popup(rune::HasPopup::Dialog)
                .absolute(w - 26.0, 2.0)
                .size(20.0, 20.0)
                .radius(5.0)
                .center()
                .child(icon(&icons::FILTER, 14.0).color(if filtered {
                    t.on_accent
                } else {
                    t.muted
                }))
                .on_press(move |s: &mut App, tx: &mut Tx| s.open_filter(c, tx));
            letter = letter.child(if filtered {
                button
                    .fill(t.accent)
                    .hover(t.accent.alpha(0.9))
                    .press(t.accent.alpha(0.8))
            } else {
                let button = button.hover(t.hover).press(t.press);
                if on {
                    button
                } else {
                    button.group_opacity(0.0, 1.0)
                }
            });
        }
        out.push(letter);
        out.push(
            el().key(format!("resize-{c}"))
                .absolute(x - 5.0, 0.0)
                .size(9.0, HEAD_H)
                .center()
                .cursor(Cursor::ResizeColumn)
                .hover_group()
                .on_drag(move |s: &mut App, d: &mut Drag, tx: &mut Tx| resize(s, d, tx, c))
                .child(
                    el().size(2.0, HEAD_H - 8.0)
                        .radius(1.0)
                        .fill(t.accent)
                        .group_opacity(0.0, 1.0),
                ),
        );
    }
    out
}

fn heading(t: &Theme, on: bool, label: String) -> El {
    let (ink, weight) = if on {
        (t.accent, 600.0)
    } else {
        (t.muted, 500.0)
    };
    let e = text(label)
        .font(font(11.0, weight))
        .color(ink)
        .align(Align::Center)
        .align_y(Align::Center);
    if on {
        e.fill(t.accent.alpha(if t.dark { 0.18 } else { 0.10 }))
    } else {
        e
    }
}

pub fn view(app: &App, t: &Theme, kit: &Kit, hair: f32, refs: &References) -> El {
    let sheet = app.sheet();
    let sel = app.sel().rect();
    let (width, top) = (col_x(sheet, sheet.cols()), strip_height(sheet));
    let height = app.rows.len().saturating_sub(first_row(sheet)) as f32 * ROW_H;
    let (fixed, fixed_width) = frozen(app);
    let rule = |x: f32, y: f32, w: f32, h: f32, c: Color| el().absolute(x, y).size(w, h).fill(c);

    let mut rows = el().key("rows").size(GUTTER + width, height);
    let mut head = el()
        .key("head")
        .size(GUTTER + width, top)
        .fill(if sheet.header { t.bg } else { t.header })
        .sticky_top(0.0)
        .child(rule(0.0, 0.0, GUTTER + width, HEAD_H, t.header));

    // Both panes share the sheet coordinate system. Rune moves the pinned pane and
    // its hit targets together, even on scroll frames that don't rebuild the view.
    let scrolling = (app.band.cols.0.max(fixed), app.band.cols.1);
    let pinned = (fixed > 0).then_some(((0, fixed), fixed_width));
    for (cols, w) in std::iter::once((scrolling, width)).chain(pinned) {
        let body = Layer {
            cols,
            frozen: fixed,
            rows: app.band.rows,
            order: &app.rows,
            origin: (first_row(sheet), 0.0),
            refs,
        };
        let mut cells = el()
            .absolute(GUTTER, 0.0)
            .size(w, height)
            .cursor(Cursor::Default)
            .on_drag(|s: &mut App, d: &mut Drag, tx: &mut Tx| pointer(s, d, tx, Zone::Body))
            .on_secondary_press(|s: &mut App, at, tx| context_menu(s, at, tx, Zone::Body));
        let mut strip = el()
            .absolute(GUTTER, 0.0)
            .size(w, top)
            .on_drag(|s: &mut App, d: &mut Drag, tx: &mut Tx| pointer(s, d, tx, Zone::Strip))
            .on_secondary_press(|s: &mut App, at, tx| context_menu(s, at, tx, Zone::Strip));
        if body.pinned() {
            cells = cells.key("frozen-cells").sticky_left(GUTTER).fill(t.bg);
            strip = strip
                .key("frozen-strip")
                .sticky_left(GUTTER)
                .fill(t.bg)
                .child(rule(0.0, 0.0, w, HEAD_H, t.header))
                .child(rule(w - 1.0, 0.0, 1.0, HEAD_H, t.edge));
        } else {
            cells = cells.key("cells").role("grid").label("Cells");
            strip = strip.key("strip");
        }
        rows = rows.child(cells.children(layer(app, t, hair, body)));
        strip =
            strip
                .children(letters(app, t, cols))
                .child(rule(0.0, HEAD_H - hair, w, hair, t.edge));
        if sheet.header {
            let header = Layer {
                rows: (0, 1),
                origin: (0, HEAD_H),
                ..body
            };
            strip = strip.children(layer(app, t, hair, header));
        }
        head = head.child(strip);
    }

    let numbers = app.rows.range(app.band.rows.0, app.band.rows.1).map(|r| {
        let y = (app.rows.index(r) - first_row(sheet)) as f32 * ROW_H;
        let on = (sel.min.row..=sel.max.row).contains(&r);
        heading(t, on, (r + 1).to_string())
            .key(format!("row-{r}"))
            .label(format!("Row {}", r + 1))
            .absolute(0.0, y)
            .size(GUTTER, ROW_H)
    });
    let gutter = el()
        .key("gutter")
        .size(GUTTER, height)
        .fill(t.header)
        .sticky_left(0.0)
        .on_drag(|s: &mut App, d: &mut Drag, tx: &mut Tx| pointer(s, d, tx, Zone::Gutter))
        .on_secondary_press(|s: &mut App, at, tx| context_menu(s, at, tx, Zone::Gutter))
        .children(numbers)
        .child(rule(GUTTER - hair, 0.0, hair, height, t.edge));

    let mut corner = el()
        .key("corner")
        .label("Select all")
        .size(GUTTER, top)
        .fill(t.header)
        .sticky_left(0.0)
        .on_drag(|s: &mut App, d: &mut Drag, tx: &mut Tx| pointer(s, d, tx, Zone::Corner))
        .child(rule(GUTTER - hair, 0.0, hair, top, t.edge));
    if sheet.header {
        let on = sel.min.row == 0;
        corner = corner
            .child(
                heading(t, on, "1".into())
                    .absolute(0.0, HEAD_H)
                    .size(GUTTER, ROW_H),
            )
            .child(rule(0.0, HEAD_H - hair, GUTTER, hair, t.edge));
    }
    corner = corner.child(rule(0.0, top - hair, GUTTER, hair, t.edge));

    let content = col()
        .key("sheet")
        .w(GUTTER + width)
        .h(top + height)
        .child(head.child(corner))
        .child(rows.child(gutter))
        .on_layout_tx(|s: &mut App, _, tx| {
            if band_covers(s) {
                tx.live_only();
            } else {
                s.band = band(s);
                tx.instant();
            }
        })
        // Nothing in the sheet moves or fades: every change lands in the next frame.
        .instant_changes()
        .motion(Spring::NONE);

    let scroll = app.scroll.clone();
    col()
        .key(SCROLLER)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll_xy()
        .on_scroll_offset(move |at| scroll.set([at.offset[0].max(0.0), at.offset[1].max(0.0)]))
        .on_layout_tx(move |s: &mut App, r, tx| {
            let same = s.viewport == r;
            let toolbar = (s.viewport[2] >= 600.0) == (r[2] >= 600.0);
            s.viewport = r;
            if same || !s.has_table() || (toolbar && fixed == frozen(s).0 && band_covers(s)) {
                tx.live_only();
            } else {
                s.band = band(s);
            }
        })
        .child(content)
        .scroll_bars_xy(kit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::filters::Filter;
    use rune::{Env, prefs::Prefs};

    fn filtered() -> App {
        let mut app = App::with(Prefs::memory());
        let mut sheet = Sheet::default();
        sheet.header = true;
        sheet.frozen = 2;
        sheet.set_width(0, 90.0);
        sheet.enter(Pos::new(0, 0), "Group");
        sheet.enter(Pos::new(0, 2), "keep");
        sheet.enter(Pos::new(0, 5), "hide");
        sheet.enter(Pos::new(0, 500), "keep");
        sheet.enter(Pos::new(6, 500), "other");
        sheet.enter(Pos::new(8, 500), "42");
        sheet.filters.insert(0, Filter::Text("keep".into()));
        app.doc_mut().sheet = sheet;
        app.recalc();
        app.band = band(&app);
        app
    }

    #[test]
    fn movement_and_overscan_skip_hidden_rows() {
        let mut app = filtered();
        assert_eq!(step(&app, Pos::new(0, 0), (0, 2)), Pos::new(0, 500));
        assert_eq!(step(&app, Pos::new(0, 500), (0, -1)), Pos::new(0, 2));
        assert_eq!(step(&app, Pos::new(0, 5), (0, 1)), Pos::new(0, 500));
        assert_eq!(app.band.rows.0, 2);
        assert!(app.band.rows.1 > 500);
        app.doc_mut().sheet.header = false;
        app.recalc();
        assert_eq!(step(&app, Pos::new(0, 2), (0, -1)), Pos::new(0, 2));
        assert_eq!(cell_at(&app, GUTTER, HEAD_H, Zone::Body), Pos::new(0, 2));
        app.viewport[2] = GUTTER + 220.0;
        assert_eq!(frozen(&app), (1, 90.0));
        app.viewport[2] = GUTTER + 150.0;
        assert_eq!(frozen(&app), (0, 0.0));
    }

    #[test]
    fn frozen_columns_follow_filtered_rows_across_both_scroll_axes() {
        let mut rt = crate::build(filtered).headless_runtime((1180.0, 760.0), Env::new(false, 2.0));
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        let label = rt.find("col-0").unwrap();
        let button = rt.find("filter-0").unwrap();
        let sx = col_x(rt.state.sheet(), 8) - col_x(rt.state.sheet(), 2);
        rt.update(|_, tx| tx.scroll_to_instant(SCROLLER, sx, ROW_H));
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.find("col-0"), Some(label));
        assert_eq!(rt.find("filter-0"), Some(button));
        assert!(rt.find("row-5").is_none());
        assert!(rt.find("A6").is_none());
        assert!(rt.find("cells/A501").is_none());
        let pinned = rt.find("A501").unwrap();
        let moving = rt.find("I501").unwrap();
        assert_eq!(pinned, (label.0, label.1 + (HEAD_H + 3.0 * ROW_H) / 2.0));
        assert_eq!(pinned.1, moving.1);
        assert_eq!(
            cell_at(&rt.state, moving.0, moving.1, Zone::Body),
            Pos::new(8, 500)
        );
        rt.click("A501");
        assert_eq!(rt.state.sel().active, Pos::new(0, 500));
        rt.update(|s, tx| s.begin_edit(Place::Cell, None, tx));
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.find("editor"), Some(pinned));
        assert_eq!(rt.state.scroll.get(), [sx, ROW_H]);
        // G's unfiltered button sits directly beneath A's filtered button.
        assert_eq!(rt.find("filter-6"), Some(button));
        rt.click("filter-0");
        rt.frame(1.0 / 60.0);
        assert!(rt.find("clear-filter").is_some());
        rt.update(|s, tx| reveal(s, Pos::new(2, 500), tx));
        assert_eq!(rt.state.scroll.get(), [0.0, ROW_H]);
    }

    #[test]
    fn the_frozen_divider_leaves_both_drag_targets_usable() {
        let mut rt = crate::build(filtered).headless_runtime((1180.0, 760.0), Env::new(false, 2.0));
        rt.update(|s, tx| {
            s.change(tx, |sheet| {
                sheet.filters.clear();
                sheet.enter(Pos::new(1, 0), "Monday");
            });
            s.select(Pos::new(1, 0), Pos::new(1, 0));
            tx.scroll_to_instant(SCROLLER, 550.0, 0.0);
        });
        for _ in 0..3 {
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(rt.state.scroll.get()[0], 550.0);
        let mut drag = |key: &str, offset: f32, dx: f32, dy: f32| {
            let (x, y) = rt.find(key).unwrap();
            let (x, y) = (x + offset, y + offset);
            rt.pointer_move(x, y);
            rt.pointer_down(x, y);
            rt.frame(1.0 / 60.0);
            rt.pointer_move(x + dx, y + dy);
            rt.frame(1.0 / 60.0);
            rt.pointer_up(x + dx, y + dy);
            rt.frame(1.0 / 60.0);
        };
        drag("resize-1", 0.0, 25.0, 0.0);
        // The part of the handle hanging outside both the header and the pinned pane.
        drag("fill-handle-below", 3.0, -20.0, 1.5 * ROW_H);
        assert_eq!(
            rt.state.sheet().width(1),
            crate::engine::sheet::DEFAULT_COL_WIDTH + 25.0
        );
        assert_eq!(rt.state.sheet().input(Pos::new(1, 2)), "Wednesday");
    }
}
