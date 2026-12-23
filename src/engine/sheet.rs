//! A sheet's contents, and the edits people make to them.
//!
//! `Sheet` is cheap to clone: its cells sit behind an `Rc` that an edit copies on first write, so
//! undo keeps whole sheets instead of inverse operations.

use std::cell::Cell as StdCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use serde::{Deserialize, Serialize};

use super::choices::{Choice, Choices, Lists};
use super::date;
use super::eval::{Computed, Env, Values, Widget};
use super::filters::Rows;
use super::parse::{self, Expr};
use super::refs::{MAX_COLS, MAX_ROWS, Pos, Rect, Splice};
use super::tailwind::{HUES, STEPS};
use super::value::{self, ErrorKind, Format, Value};

/// A cell's colour, saved by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Tint {
    // Palette entries rather than fixed colours, so a table reads well in light and dark.
    Gray,
    Red,
    Orange,
    Yellow,
    Green,
    Teal,
    Blue,
    Purple,
    Pink,
    // Fixed colours, the same in light and dark.
    Black,
    White,
    Rgb(u32),
    /// A Tailwind colour, by its place in [`HUES`] and [`STEPS`].
    Shade {
        hue: u8,
        step: u8,
    },
}

impl Tint {
    /// The ones that suit both light and dark.
    pub const ALL: [Self; 9] = [
        Self::Gray,
        Self::Red,
        Self::Orange,
        Self::Yellow,
        Self::Green,
        Self::Teal,
        Self::Blue,
        Self::Purple,
        Self::Pink,
    ];

    /// Every Tailwind shade, one step at a time across the hues.
    pub fn shades() -> impl Iterator<Item = Self> {
        (0..STEPS.len() as u8)
            .flat_map(|step| (0..HUES.len() as u8).map(move |hue| Self::Shade { hue, step }))
    }

    pub fn name(self) -> String {
        match self {
            Self::Rgb(rgb) => format!("#{rgb:06X}"),
            Self::Shade { hue, step } => {
                format!("{} {}", HUES[hue as usize].0, STEPS[step as usize])
            }
            named => format!("{named:?}"),
        }
    }

    /// The sRGB of a colour that is the same in light and dark.
    pub fn fixed(self) -> Option<u32> {
        match self {
            Self::Black => Some(0x00_0000),
            Self::White => Some(0xFF_FFFF),
            Self::Rgb(rgb) => Some(rgb),
            Self::Shade { hue, step } => Some(HUES[hue as usize].1[step as usize]),
            _ => None,
        }
    }
}

impl From<Tint> for String {
    fn from(t: Tint) -> Self {
        t.name()
    }
}

impl TryFrom<String> for Tint {
    type Error = String;

    /// Reads a name, a Tailwind class's ending such as `sky-400`, or `#RRGGBB`.
    fn try_from(s: String) -> Result<Self, String> {
        let place = |i: Option<usize>| i.map(|i| i as u8);
        let found = if let Some(hex) = s.strip_prefix('#') {
            (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
                .then(|| Self::Rgb(u32::from_str_radix(hex, 16).unwrap()))
        } else if let Some((hue, step)) = s.split_once([' ', '-']) {
            let hue = place(HUES.iter().position(|h| h.0.eq_ignore_ascii_case(hue)));
            let step = place(STEPS.iter().position(|n| step.parse() == Ok(*n)));
            hue.zip(step).map(|(hue, step)| Self::Shade { hue, step })
        } else {
            (Self::ALL.into_iter().chain([Self::Black, Self::White]))
                .find(|t| t.name().eq_ignore_ascii_case(&s))
        };
        found.ok_or_else(|| format!("{s:?} isn’t a color. Use Green, Sky 400 or #RRGGBB."))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Comparison {
    Less,
    LessEqual,
    Equal,
    NotEqual,
    GreaterEqual,
    Greater,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    pub comparison: Comparison,
    pub value: f64,
    pub tint: Tint,
}

impl Condition {
    fn matches(self, value: &Value) -> bool {
        if !self.value.is_finite() || !matches!(value, Value::Num(n) if n.is_finite()) {
            return false;
        }
        let order = value.compare(&Value::Num(self.value));
        match self.comparison {
            Comparison::Less => order.is_lt(),
            Comparison::LessEqual => order.is_le(),
            Comparison::Equal => order.is_eq(),
            Comparison::NotEqual => order.is_ne(),
            Comparison::GreaterEqual => order.is_ge(),
            Comparison::Greater => order.is_gt(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Style {
    #[serde(skip_serializing_if = "is_default")]
    pub bold: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub italic: bool,
    #[serde(skip_serializing_if = "is_default")]
    pub align: Option<HAlign>,
    #[serde(skip_serializing_if = "is_default")]
    pub color: Option<Tint>,
    #[serde(skip_serializing_if = "is_default")]
    pub fill: Option<Tint>,
    #[serde(skip_serializing_if = "is_default")]
    pub condition: Option<Condition>,
    #[serde(skip_serializing_if = "is_default")]
    pub format: Format,
    #[serde(skip_serializing_if = "is_default")]
    pub decimals: Option<u8>,
}

fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub input: Rc<str>,
    pub style: Style,
    /// Kept separate so the formula bar always shows the control's formula.
    pub choice: Option<Rc<Choice>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Control {
    Select,
    Checkbox,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            input: "".into(),
            style: Style::default(),
            choice: None,
        }
    }
}

impl Cell {
    fn is_blank(&self) -> bool {
        self.input.is_empty() && self.style == Style::default()
    }

    pub fn is_formula(&self) -> bool {
        self.style.format != Format::Text && self.input.len() > 1 && self.input.starts_with('=')
    }

    fn control(&self) -> Option<Control> {
        if !self.is_formula() {
            return None;
        }
        let expr = parse::parse(&self.input[1..]).ok()?;
        if expr.is_checkbox() {
            Some(Control::Checkbox)
        } else {
            expr.choices().map(|_| Control::Select)
        }
    }

    pub fn is_checkbox(&self) -> bool {
        self.control() == Some(Control::Checkbox)
    }
}

pub const DEFAULT_COL_WIDTH: f32 = 104.0;
const START_COLS: u32 = 26;
const START_ROWS: u32 = 200;

#[derive(Clone, Debug, PartialEq)]
pub struct Sheet {
    cells: Rc<BTreeMap<Pos, Cell>>,
    widths: Rc<BTreeMap<u32, f32>>,
    /// The first row stays in view while the rest scrolls, and sorting leaves it alone.
    pub header: bool,
    /// Leading columns kept in view while scrolling horizontally.
    pub frozen: u32,
    pub filters: BTreeMap<u32, super::filters::Filter>,
    cols: u32,
    rows: u32,
}

impl Default for Sheet {
    fn default() -> Self {
        Self {
            cells: Rc::default(),
            widths: Rc::default(),
            header: false,
            frozen: 0,
            filters: BTreeMap::new(),
            cols: START_COLS,
            rows: START_ROWS,
        }
    }
}

impl Sheet {
    pub fn cols(&self) -> u32 {
        self.cols
    }

    pub fn rows(&self) -> u32 {
        self.rows
    }

    pub fn cells(&self) -> &BTreeMap<Pos, Cell> {
        &self.cells
    }

    pub fn cell(&self, p: Pos) -> Option<&Cell> {
        self.cells.get(&p)
    }

    pub fn input(&self, p: Pos) -> &str {
        self.cells.get(&p).map_or("", |c| &c.input)
    }

    pub fn style(&self, p: Pos) -> Style {
        self.cells.get(&p).map_or_else(Style::default, |c| c.style)
    }

    pub fn width(&self, col: u32) -> f32 {
        self.widths.get(&col).copied().unwrap_or(DEFAULT_COL_WIDTH)
    }

    pub fn widths(&self) -> &BTreeMap<u32, f32> {
        &self.widths
    }

    pub fn set_width(&mut self, col: u32, width: f32) {
        Rc::make_mut(&mut self.widths).insert(col, width.clamp(32.0, 800.0).round());
    }

    /// One past the last column and row that hold anything.
    pub fn used(&self) -> (u32, u32) {
        let cols = self.cells.last_key_value().map_or(0, |(p, _)| p.col + 1);
        let rows = self.cells.keys().map(|p| p.row + 1).max().unwrap_or(0);
        (cols, rows)
    }

    /// Room to keep going past the last thing entered.
    fn grow(&mut self) {
        let (cols, rows) = self.used();
        self.cols = self.cols.max(cols + 4).min(MAX_COLS);
        self.rows = self.rows.max(rows + 50).min(MAX_ROWS);
    }

    pub fn put(&mut self, p: Pos, cell: Cell) {
        if p.col >= MAX_COLS || p.row >= MAX_ROWS {
            return;
        }
        let cells = Rc::make_mut(&mut self.cells);
        if cell.is_blank() {
            cells.remove(&p);
        } else {
            cells.insert(p, cell);
        }
        if p.col + 1 >= self.cols || p.row + 1 >= self.rows {
            self.grow();
        }
    }

    /// Enters text as if typed: `$5` and `10%` also set how the cell shows its number.
    pub fn enter(&mut self, p: Pos, input: &str) {
        let mut cell = self.cells.get(&p).cloned().unwrap_or_default();
        let mut input = input.to_string();
        if cell.style.format != Format::Text && !input.starts_with('=') {
            let (value, format) = value::parse_literal(&input);
            if cell.style.format == Format::Percent
                && format == Format::Auto
                && matches!(value, Value::Num(_))
            {
                input.push('%');
            }
            if cell.style.format == Format::Auto
                || (format == Format::Date && cell.style.format != Format::Date)
            {
                cell.style.format = format;
            }
        }
        // Only a boolean pick could belong to either kind of control.
        let previous = cell.choice.as_deref().map(|picked| match picked {
            Choice::Bool(_) if cell.is_checkbox() => Control::Checkbox,
            _ => Control::Select,
        });
        cell.input = input.into();
        if previous.is_some() && previous != cell.control() {
            cell.choice = None;
        }
        self.put(p, cell);
    }

    pub fn choose(&mut self, p: Pos, choice: Option<&Choice>) {
        if let Some(cell) = Rc::make_mut(&mut self.cells).get_mut(&p) {
            cell.choice = choice.cloned().map(Rc::new);
        }
    }

    pub fn clear(&mut self, r: Rect) {
        for p in self.filled(r) {
            let cell = Cell {
                input: "".into(),
                style: self.style(p),
                choice: None,
            };
            self.put(p, cell);
        }
    }

    /// Positions in a rect that hold a cell.
    pub fn filled(&self, r: Rect) -> Vec<Pos> {
        (r.min.col..=r.max.col)
            .flat_map(|c| {
                self.cells
                    .range(Pos::new(c, r.min.row)..=Pos::new(c, r.max.row))
                    .map(|(p, _)| *p)
            })
            .collect()
    }

    /// Changes the style of every cell in a rect. A rect running to the sheet's edge stops at the
    /// part in use, so colouring a column doesn't create a cell in every row.
    pub fn restyle(&mut self, r: Rect, f: impl Fn(&mut Style)) {
        for p in self.trim(r).iter() {
            let mut cell = self.cells.get(&p).cloned().unwrap_or_default();
            f(&mut cell.style);
            self.put(p, cell);
        }
    }

    /// Whole-column and whole-row selections cut to the part in use.
    pub fn trim(&self, r: Rect) -> Rect {
        self.trim_from(r, 0)
    }

    /// A filtered column selection starts at the first visible row.
    pub fn trim_from(&self, mut r: Rect, first_row: u32) -> Rect {
        let (cols, rows) = self.used();
        if r.min.row == first_row && r.max.row + 1 >= self.rows {
            r.max.row = rows.saturating_sub(1).max(first_row);
        }
        if r.min.col == 0 && r.max.col + 1 >= self.cols {
            r.max.col = cols.max(1) - 1;
        }
        r
    }

    /// Inserts or deletes whole rows or columns, and every formula follows the cells it named.
    pub fn splice(&mut self, edit: Splice) {
        let old = std::mem::take(Rc::make_mut(&mut self.cells));
        let cells = old
            .into_iter()
            .filter_map(|(p, mut c)| {
                let p = edit.moved_pos(p)?;
                if c.is_formula() {
                    c.input = parse::splice_input(&c.input, edit).into();
                }
                (p.col < MAX_COLS && p.row < MAX_ROWS).then_some((p, c))
            })
            .collect();
        self.cells = Rc::new(cells);
        if edit.cols {
            self.filters = std::mem::take(&mut self.filters)
                .into_iter()
                .filter_map(|(c, f)| Some((edit.moved(c)?, f)))
                .filter(|(c, _)| *c < MAX_COLS)
                .collect();
            if edit.at < self.frozen {
                self.frozen = edit.moved(self.frozen).unwrap_or(edit.at).min(MAX_COLS - 1);
            }
            self.widths = Rc::new(
                self.widths
                    .iter()
                    .filter_map(|(c, w)| Some((edit.moved(*c)?, *w)))
                    .collect(),
            );
        }
        let resize = |n: u32, min: u32, max: u32| {
            (i64::from(n) + edit.count).clamp(i64::from(min), i64::from(max)) as u32
        };
        if edit.cols {
            self.cols = resize(self.cols, START_COLS, MAX_COLS);
        } else {
            self.rows = resize(self.rows, START_ROWS, MAX_ROWS);
        }
        self.grow();
    }

    /// A closing total aggregates rows above it. A lookup can read the same range.
    fn is_total(&self, p: Pos) -> bool {
        fn totals(expr: &Expr, row: u32) -> bool {
            match expr {
                Expr::Call(name, _) if name == "SELECT" => false,
                Expr::Call(name, args) => {
                    const AGGREGATES: &[&str] = &[
                        "SUM",
                        "SUMIF",
                        "SUMIFS",
                        "SUMPRODUCT",
                        "PRODUCT",
                        "COUNT",
                        "COUNTA",
                        "COUNTBLANK",
                        "COUNTIF",
                        "COUNTIFS",
                        "AVERAGE",
                        "AVERAGEIF",
                        "AVERAGEIFS",
                        "MEDIAN",
                        "MODE",
                        "MIN",
                        "MINIFS",
                        "MAX",
                        "MAXIFS",
                        "STDEV",
                        "VAR",
                    ];
                    let mut above = None;
                    args.iter().any(|arg| match arg {
                        Expr::Ref(r) => {
                            let r = r.rect();
                            if r.max.row >= row || !AGGREGATES.contains(&name.as_str()) {
                                return false;
                            }
                            // Insert Total may name separate rows, as in SUM(C2,C4).
                            // Don't count a criteria argument as a second row.
                            r.rows() > 1
                                || (matches!(
                                    name.as_str(),
                                    "SUM" | "COUNT" | "AVERAGE" | "MIN" | "MAX"
                                ) && above.replace(r.min).is_some_and(|prev| {
                                    prev.col == r.min.col && prev.row != r.min.row
                                }))
                        }
                        _ => totals(arg, row),
                    })
                }
                Expr::Binary(_, a, b) => totals(a, row) || totals(b, row),
                Expr::Neg(a) | Expr::Plus(a) | Expr::Percent(a) => totals(a, row),
                _ => false,
            }
        }
        self.cell(p)
            .filter(|cell| cell.is_formula())
            .is_some_and(|cell| {
                parse::parse(&cell.input[1..]).is_ok_and(|expr| totals(&expr, p.row))
            })
    }

    /// The part of a selection a sort reorders: its filled rows, without the header or a total
    /// that closes them.
    pub fn sort_within(&self, r: Rect) -> Option<Rect> {
        let mut r = self.trim(r);
        if self.header && r.min.row == 0 {
            r.min.row = 1;
        }
        let filled = self.filled(r);
        r.max.row = (filled.iter().filter(|p| !self.input(**p).is_empty()))
            .map(|p| p.row)
            .max()?;
        self.sortable_rows(r)
    }

    /// The sort or filter column may only hold a label like “Sum”.
    fn closes_with_total(&self, r: Rect) -> bool {
        let mut repeated = false;
        let mut other = false;
        for col in r.min.col..=r.max.col {
            let p = Pos::new(col, r.max.row);
            if self.is_total(p) {
                if !self.is_total(Pos::new(col, p.row - 1)) {
                    return true;
                }
                repeated = true;
            } else if !self.input(p).is_empty() {
                other = true;
            }
        }
        // A filtered subtotal can sit just below the grand total. Repeated
        // formulas alongside data, on the other hand, belong to their rows.
        repeated && !other
    }

    fn trim_totals(&self, mut r: Rect) -> Rect {
        while r.max.row > r.min.row && self.closes_with_total(r) {
            r.max.row -= 1;
        }
        r
    }

    fn sortable_rows(&self, r: Rect) -> Option<Rect> {
        let r = self.trim_totals(r);
        (r.max.row > r.min.row).then_some(r)
    }

    /// The rows to offer in filters, excluding a header and any closing totals.
    pub fn data_rows(&self) -> std::ops::Range<u32> {
        let (cols, end) = self.used();
        let start = u32::from(self.header).min(end);
        if end == start {
            return start..end;
        }
        let r = Rect::new(Pos::new(0, start), Pos::new(cols - 1, end - 1));
        start..self.trim_totals(r).max.row + 1
    }

    /// The rows a sort by `at`'s column would reorder: the run of filled cells around it, leaving
    /// out the header and any total beneath.
    pub fn sort_region(&self, at: Pos) -> Option<Rect> {
        let first = u32::from(self.header);
        let sortable = |row: u32| {
            let p = Pos::new(at.col, row);
            !self.input(p).is_empty() && !self.is_total(p)
        };
        if at.row < first || !sortable(at.row) {
            return None;
        }
        let mut lo = at.row;
        while lo > first && sortable(lo - 1) {
            lo -= 1;
        }
        let mut hi = at.row;
        while sortable(hi + 1) {
            hi += 1;
        }
        let cols = self.used().0;
        self.sortable_rows(Rect::new(Pos::new(0, lo), Pos::new(cols - 1, hi)))
            .filter(|r| r.contains(at))
    }

    /// Moves the cells and shifts relative references by the distance each row travels.
    pub fn sort(&mut self, order: &RowOrder) {
        let old = self.cells.clone();
        for from in order.region.iter() {
            let to = order.moved_pos(from);
            if from == to {
                continue;
            }
            let mut cell = old.get(&from).cloned().unwrap_or_default();
            if cell.is_formula() {
                cell.input =
                    parse::shift_input(&cell.input, 0, i64::from(to.row) - i64::from(from.row))
                        .into();
            }
            self.put(to, cell);
        }
    }

    /// Extends `src` over `dst` (which contains it) as dragging the fill handle does: formulas
    /// shift, sequences continue, and anything else repeats.
    pub fn fill(&mut self, src: Rect, dst: Rect) {
        self.fill_visible(src, dst, &Rows::default());
    }

    pub fn fill_visible(&mut self, src: Rect, dst: Rect, rows: &Rows) {
        // Sequences advance by visible steps. References shift by the actual distance.
        let vertical = dst.min.col == src.min.col && dst.max.col == src.max.col;
        let lanes = if vertical {
            src.min.col..=src.max.col
        } else {
            src.min.row..=src.max.row
        };
        for lane in lanes {
            if !vertical && !rows.visible(lane) {
                continue;
            }
            let at = |i: u32| {
                if vertical {
                    Pos::new(lane, rows.at(i))
                } else {
                    Pos::new(i, lane)
                }
            };
            let span = |r: Rect| {
                if vertical {
                    (
                        rows.index(r.min.row),
                        rows.index(r.max.row + 1).saturating_sub(1),
                    )
                } else {
                    (r.min.col, r.max.col)
                }
            };
            let ((s0, s1), (d0, d1)) = (span(src), span(dst));
            if vertical && rows.index(src.min.row) == rows.index(src.max.row + 1) {
                return;
            }
            let cells: Vec<Cell> = (s0..=s1)
                .map(|i| self.cells.get(&at(i)).cloned().unwrap_or_default())
                .collect();
            let series = Series::detect(&cells);
            let n = i64::from(s1 - s0 + 1);
            for i in (d0..=d1).filter(|i| !(s0..=s1).contains(i)) {
                let offset = i64::from(i) - i64::from(s0);
                let from = offset.rem_euclid(n);
                let mut cell = cells[from as usize].clone();
                if cell.is_formula() {
                    let source = at(s0 + from as u32);
                    let dc = i64::from(at(i).col) - i64::from(source.col);
                    let dr = i64::from(at(i).row) - i64::from(source.row);
                    cell.input = parse::shift_input(&cell.input, dc, dr).into();
                } else if let Some(s) = &series {
                    cell.input = s.at(offset, cell.style.format).into();
                }
                self.put(at(i), cell);
            }
        }
    }
}

/// A run the fill handle can continue.
enum Series {
    Numbers {
        start: f64,
        step: f64,
    },
    /// `Week 1`, `Week 2`, …
    Numbered {
        prefix: String,
        start: i64,
        step: i64,
    },
    /// Month and weekday names, in the list and at the length typed.
    Names {
        list: &'static [&'static str],
        short: bool,
        start: i64,
        step: i64,
    },
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

impl Series {
    fn detect(cells: &[Cell]) -> Option<Self> {
        if cells
            .iter()
            .any(|c| c.is_formula() || c.style.format == Format::Text)
        {
            return None;
        }
        let literals: Vec<(Value, Format)> = cells
            .iter()
            .map(|c| value::parse_literal(&c.input))
            .collect();
        let nums: Vec<f64> = literals
            .iter()
            .filter_map(|(v, _)| {
                if let Value::Num(n) = v {
                    Some(*n)
                } else {
                    None
                }
            })
            .collect();
        if nums.len() == cells.len() {
            let start = nums[0];
            return match nums.len() {
                // One number repeats; one date counts on.
                1 => (literals[0].1 == Format::Date).then_some(Self::Numbers { start, step: 1.0 }),
                _ => {
                    let step = nums[1] - nums[0];
                    let even = nums
                        .windows(2)
                        .all(|w| (w[1] - w[0] - step).abs() < 1e-9 * step.abs().max(1.0));
                    even.then_some(Self::Numbers { start, step })
                }
            };
        }
        let step_of = |ns: &[i64]| match ns {
            [_] => Some(1),
            [a, b, ..] if ns.windows(2).all(|w| w[1] - w[0] == b - a) => Some(b - a),
            _ => None,
        };
        for list in [&MONTHS[..], &WEEKDAYS[..]] {
            for short in [false, true] {
                let find = |c: &Cell| {
                    let i = list.iter().position(|n| {
                        c.input
                            .eq_ignore_ascii_case(if short { &n[..3] } else { n })
                    })?;
                    Some(i as i64)
                };
                if let Some(ns) = cells.iter().map(find).collect::<Option<Vec<_>>>()
                    && let Some(step) = step_of(&ns)
                {
                    return Some(Self::Names {
                        list,
                        short,
                        start: ns[0],
                        step,
                    });
                }
            }
        }
        let split = |c: &Cell| {
            let digits = c.input.bytes().rev().take_while(u8::is_ascii_digit).count();
            let (prefix, n) = c.input.split_at(c.input.len() - digits);
            (!prefix.is_empty() && (1..=9).contains(&digits))
                .then(|| Some((prefix.to_string(), n.parse().ok()?)))?
        };
        let parts: Vec<(String, i64)> = cells.iter().map(split).collect::<Option<_>>()?;
        let ns: Vec<i64> = parts.iter().map(|p| p.1).collect();
        let prefix = parts[0].0.clone();
        parts.iter().all(|p| p.0 == prefix).then_some(())?;
        Some(Self::Numbered {
            prefix,
            start: ns[0],
            step: step_of(&ns)?,
        })
    }

    fn at(&self, i: i64, format: Format) -> String {
        match self {
            Self::Numbers { start, step } => {
                let n = start + step * i as f64;
                match format {
                    Format::Date => date::display(n).unwrap_or_else(|| value::general(n, 15)),
                    Format::Percent => format!("{}%", value::general(n * 100.0, 12)),
                    _ => value::general(n, 12),
                }
            }
            Self::Numbered {
                prefix,
                start,
                step,
            } => format!("{prefix}{}", (start + step * i).max(0)),
            Self::Names {
                list,
                short,
                start,
                step,
            } => {
                let name = list[(start + step * i).rem_euclid(list.len() as i64) as usize];
                if *short {
                    name[..3].into()
                } else {
                    name.into()
                }
            }
        }
    }
}

/// A sort's destination for each original row. Only cells in the sorted columns move.
pub struct RowOrder {
    region: Rect,
    destination: Vec<u32>,
}

impl RowOrder {
    pub fn moved_pos(&self, p: Pos) -> Pos {
        if self.region.contains(p) {
            Pos::new(
                p.col,
                self.destination[(p.row - self.region.min.row) as usize],
            )
        } else {
            p
        }
    }
}

/// Picks in a paste or an agent write. The same edit can change the source list,
/// so check these on the draft sheet, in formula dependency order.
#[derive(Default)]
pub struct Picks {
    values: BTreeMap<Pos, Choice>,
    formulas: BTreeMap<Pos, String>,
}

impl Picks {
    pub fn enter(&mut self, sheet: &mut Sheet, p: Pos, input: &str) {
        self.write(sheet, p, input, input);
    }

    /// An agent can supply a typed choice alongside the text we'd enter in an ordinary cell.
    pub fn write(&mut self, sheet: &mut Sheet, p: Pos, input: &str, value: impl Into<Choice>) {
        if !self.pick(sheet, p, value) {
            sheet.enter(p, input);
        } else if input.starts_with('=') {
            self.formulas.insert(p, input.into());
        }
    }

    /// Returns false for an ordinary cell, where copying also brings the style.
    pub fn pick(&mut self, sheet: &mut Sheet, p: Pos, input: impl Into<Choice>) -> bool {
        let Some(control) = sheet.cell(p).and_then(Cell::control) else {
            return false;
        };
        let input = input.into();
        if matches!(&input, Choice::Text(s) if s.is_empty()) {
            sheet.choose(p, None);
        } else if control == Control::Checkbox
            && let Value::Bool(checked) = value::parse_literal(&input.label()).0
        {
            sheet.choose(p, Some(&Choice::Bool(checked)));
        } else {
            // Invalid checkbox input has no matching list and is rejected in apply.
            self.values.insert(p, input);
        }
        true
    }

    pub fn apply(
        mut self,
        sheet: &mut Sheet,
        now: f64,
    ) -> Result<(), (Pos, String, Option<Choices>)> {
        if self.values.is_empty() {
            return Ok(());
        }
        let mut calc = Calc::default();
        calc.run_with(sheet, now, &self.values);
        // A label like "=A1" is a choice first. Only unmatched formulas replace the
        // dropdown. Recheck other picks if one of their source cells changed.
        let count = self.values.len();
        for (p, formula) in self.formulas {
            if calc.choices(p).and_then(Choices::picked).is_none() {
                sheet.enter(p, &formula);
                self.values.remove(&p);
            }
        }
        if self.values.len() < count && !self.values.is_empty() {
            calc.run_with(sheet, now, &self.values);
        }
        for (p, input) in self.values {
            let Some(item) = calc.choices(p).and_then(Choices::picked) else {
                // The rejected edit may be the only place this list exists.
                return Err((p, input.label(), calc.choices.remove(&p)));
            };
            sheet.choose(p, Some(item));
        }
        Ok(())
    }
}

/// Computes a sheet's values, keeping parsed formulas between runs.
#[derive(Default)]
pub struct Calc {
    values: Values,
    choices: BTreeMap<Pos, Choices>,
    parsed: HashMap<Rc<str>, Rc<Formula>>,
    seed: StdCell<u64>,
}

struct Formula {
    expr: Expr,
    reads: Vec<Rect>,
}

impl Formula {
    fn new(input: &str) -> Self {
        let expr = parse::parse(&input[1..]).unwrap_or_else(Expr::Err);
        let mut reads = Vec::new();
        expr.each_ref(&mut |r| reads.push(r.rect()));
        Self { expr, reads }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Open,
    Done,
}

impl Calc {
    pub fn checkbox(&self, p: Pos) -> Option<bool> {
        let c = self.values.get(&p)?;
        match (&c.widget, &c.value) {
            (Widget::Checkbox, Value::Bool(checked)) => Some(*checked),
            _ => None,
        }
    }

    pub fn bar(&self, p: Pos) -> Option<f64> {
        let c = self.values.get(&p)?;
        match (&c.widget, &c.value) {
            (Widget::Bar, Value::Num(ratio)) => Some(*ratio),
            _ => None,
        }
    }

    /// The calculated color. The cell's manual fill and text color stay independent.
    pub fn tint(&self, p: Pos) -> Option<Tint> {
        self.values.get(&p)?.tint
    }

    pub fn choices(&self, p: Pos) -> Option<&Choices> {
        self.choices.get(&p)
    }

    /// List outdated selections for an agent after an edit anywhere in the table.
    #[cfg(unix)]
    pub fn missing_choices(&self) -> impl Iterator<Item = Pos> {
        self.choices
            .iter()
            .filter_map(|(&p, list)| list.missing.then_some(p))
    }

    /// Order rows by one column's current values. Empty cells always sort last.
    #[cfg(any(unix, test))]
    pub fn sort_order(&self, region: Rect, col: u32, descending: bool) -> RowOrder {
        self.sort_visible(region, col, descending, &Rows::default())
    }

    pub fn sort_visible(
        &self,
        region: Rect,
        col: u32,
        descending: bool,
        visible: &Rows,
    ) -> RowOrder {
        let slots = || visible.range(region.min.row, region.max.row + 1);
        let mut rows: Vec<_> = slots()
            .map(|row| {
                let p = Pos::new(col, row);
                let value = self.values.get(&p).map_or(&Value::Empty, |c| &c.value);
                (row, value, self.choices(p))
            })
            .collect();
        // Decide once for the whole column. Comparing some pairs by value and others
        // by list position would give an inconsistent order for mixed columns.
        let by_choice = rows
            .iter()
            .find_map(|&(_, _, list)| list)
            .is_some_and(|first| {
                rows.iter().all(|&(_, value, list)| match list {
                    Some(list) => first.same_options(list),
                    None => *value == Value::Empty,
                })
            });
        rows.sort_by(|&(_, a, left), &(_, b, right)| {
            // Outdated picks follow the listed options, then blanks, in either direction.
            let group = |v: &Value, list: Option<&Choices>| {
                (
                    *v == Value::Empty,
                    by_choice && list.is_some_and(|l| l.missing),
                )
            };
            group(a, left).cmp(&group(b, right)).then_with(|| {
                let order = match (left, right) {
                    (Some(l), Some(r)) if by_choice && !l.missing => l.selected.cmp(&r.selected),
                    _ => a.compare(b),
                };
                if descending { order.reverse() } else { order }
            })
        });
        let mut destination: Vec<_> = (region.min.row..=region.max.row).collect();
        for (to, (from, _, _)) in slots().zip(rows) {
            destination[(from - region.min.row) as usize] = to;
        }
        RowOrder {
            region,
            destination,
        }
    }

    pub fn values(&self) -> &Values {
        &self.values
    }

    pub fn value(&self, p: Pos) -> Value {
        self.values
            .get(&p)
            .map_or(Value::Empty, |c| c.value.clone())
    }

    /// Recomputes everything. `now` is the local date and time as a serial.
    ///
    /// Formulas run after the ones they read, off an explicit stack: a column of ten thousand
    /// running totals is ten thousand deep, more than a browser's call stack holds.
    pub fn run(&mut self, sheet: &Sheet, now: f64) {
        self.run_with(sheet, now, &BTreeMap::new());
    }

    fn run_with(&mut self, sheet: &Sheet, now: f64, picks: &BTreeMap<Pos, Choice>) {
        self.seed.set(
            self.seed
                .get()
                .wrapping_add(now.to_bits())
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                | 1,
        );
        let mut formulas: BTreeMap<Pos, Rc<Formula>> = BTreeMap::new();
        let mut parsed = HashMap::with_capacity(self.parsed.len());
        let mut lists = Lists::default();
        self.choices.clear();
        self.values.clear();
        for (p, cell) in sheet.cells() {
            if cell.is_formula() {
                let f = parsed.entry(cell.input.clone()).or_insert_with(|| {
                    self.parsed
                        .get(&cell.input)
                        .cloned()
                        .unwrap_or_else(|| Rc::new(Formula::new(&cell.input)))
                });
                formulas.insert(*p, f.clone());
            } else if !cell.input.is_empty() {
                let value = if cell.style.format == Format::Text {
                    Value::text(cell.input.clone())
                } else {
                    value::parse_literal(&cell.input).0
                };
                self.finish(*p, Computed::new(value, Format::Auto), cell.style);
            }
        }
        self.parsed = parsed;

        let used = sheet.used();
        let mut marks: HashMap<Pos, Mark> = HashMap::with_capacity(formulas.len());
        let mut stack: Vec<Pos> = Vec::new();
        for &root in formulas.keys() {
            stack.push(root);
            while let Some(&p) = stack.last() {
                match marks.get(&p) {
                    Some(Mark::Done) => {
                        stack.pop();
                        continue;
                    }
                    Some(Mark::Open) => {}
                    None => {
                        marks.insert(p, Mark::Open);
                        let depth = stack.len();
                        let mut circular = false;
                        for r in &formulas[&p].reads {
                            for q in reads_in(&formulas, *r, used) {
                                match marks.get(&q) {
                                    Some(Mark::Open) => circular = true,
                                    Some(Mark::Done) => {}
                                    None => stack.push(q),
                                }
                            }
                        }
                        if circular {
                            stack.truncate(depth);
                            self.finish(p, Computed::error(ErrorKind::Circular), sheet.style(p));
                            marks.insert(p, Mark::Done);
                            stack.pop();
                            continue;
                        }
                        if stack.len() > depth {
                            continue;
                        }
                    }
                }
                let env = Env {
                    values: &self.values,
                    sheet,
                    used,
                    at: p,
                    now,
                    seed: &self.seed,
                };
                let expr = &formulas[&p].expr;
                let cell = &sheet.cells()[&p];
                if expr.is_checkbox() {
                    let checked = matches!(cell.choice.as_deref(), Some(Choice::Bool(true)));
                    let mut result = Computed::new(Value::Bool(checked), Format::Auto);
                    result.widget = Widget::Checkbox;
                    self.finish(p, result, cell.style);
                } else if let Some(args) = expr.choices() {
                    match lists.resolve(&env, cell, args, picks.get(&p)) {
                        Ok(list) => {
                            // Leave an unpicked cell out of the values map so it counts as blank.
                            let item = list.picked().or(cell.choice.as_deref());
                            if let Some(item) = item {
                                let mut result = Computed::new(item.value(), item.format());
                                result.tint = list.selected.and_then(|i| list.tint(i));
                                self.finish(p, result, cell.style);
                            }
                            self.choices.insert(p, list);
                        }
                        Err(e) => self.finish(p, Computed::error(e), cell.style),
                    }
                } else {
                    self.finish(p, env.compute(expr).zero_if_empty(), cell.style);
                }
                marks.insert(p, Mark::Done);
                stack.pop();
            }
        }
    }

    fn finish(&mut self, p: Pos, mut result: Computed, style: Style) {
        if style.format != Format::Auto {
            result.format = style.format;
        }
        if let Some(rule) = style.condition
            && rule.matches(&result.value)
        {
            result.tint = Some(rule.tint);
        }
        self.values.insert(p, result);
    }

    /// What a cell shows.
    pub fn display(&self, sheet: &Sheet, p: Pos) -> String {
        self.values.get(&p).map_or_else(String::new, |c| {
            value::display(&c.value, c.format, sheet.style(p).decimals)
        })
    }

    pub fn summary_where(&self, r: Rect, include: impl Fn(u32) -> bool) -> Summary {
        let mut s = Summary::default();
        for c in r.min.col..=r.max.col {
            for (p, v) in self
                .values
                .range(Pos::new(c, r.min.row)..=Pos::new(c, r.max.row))
            {
                if !include(p.row) {
                    continue;
                }
                match v.value {
                    Value::Num(n) => {
                        s.sum += n;
                        s.numbers += 1;
                        if s.format == Format::Auto {
                            s.format = v.format;
                        }
                    }
                    Value::Empty => continue,
                    _ => {}
                }
                s.filled += 1;
            }
        }
        s
    }
}

/// The formulas inside a rect.
fn reads_in(
    formulas: &BTreeMap<Pos, Rc<Formula>>,
    r: Rect,
    used: (u32, u32),
) -> impl Iterator<Item = Pos> {
    let last = r.max.col.min(used.0.max(1) - 1);
    (r.min.col..=last).flat_map(move |c| {
        formulas
            .range(Pos::new(c, r.min.row)..=Pos::new(c, r.max.row))
            .map(|(p, _)| *p)
    })
}

/// Totals of a selection.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Summary {
    pub sum: f64,
    pub numbers: usize,
    pub filled: usize,
    pub format: Format,
}
