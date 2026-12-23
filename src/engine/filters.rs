//! A filter changes which rows are on screen. Formulas still use sheet coordinates.

use std::rc::Rc;

use serde::{Deserialize, Serialize};

use super::{Calc, Pos, Rect, Sheet, Value};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Filter {
    Text(String),
    Number(f64),
    Bool(bool),
    Test { is: Test },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Test {
    Blank,
    Error,
    Negative,
    Positive,
    AboveOne,
}

impl Filter {
    pub fn from_value(v: &Value) -> Self {
        match v {
            Value::Num(n) => Self::Number(*n),
            Value::Bool(b) => Self::Bool(*b),
            Value::Text(s) => Self::Text(s.to_string()),
            Value::Spark(_) => Self::Text(v.as_text().unwrap_or_default().to_string()),
            Value::Empty => Self::Test { is: Test::Blank },
            Value::Err(_) => Self::Test { is: Test::Error },
        }
    }

    fn accepts(&self, v: &Value) -> bool {
        match (self, v) {
            (Self::Bool(a), Value::Bool(b)) => a == b,
            (Self::Number(a), Value::Num(b)) => a == b,
            (Self::Text(a), Value::Text(b)) => a == b.as_ref(),
            (Self::Text(_), Value::Spark(_)) => *self == Self::from_value(v),
            (Self::Test { is: Test::Blank }, Value::Empty)
            | (Self::Test { is: Test::Error }, Value::Err(_)) => true,
            (Self::Test { is: Test::Negative }, Value::Num(n)) => *n < 0.0,
            (Self::Test { is: Test::Positive }, Value::Num(n)) => *n > 0.0,
            (Self::Test { is: Test::AboveOne }, Value::Num(n)) => *n > 1.0,
            _ => false,
        }
    }
}

/// Map between visible row indices and sheet rows. Keep only the filtered part,
/// so an unfiltered table allocates nothing and new rows below it stay writable.
#[derive(Clone, Default)]
pub struct Rows {
    shown: Rc<[u32]>,
    end: u32,
    total: u32,
    pub data_count: u32,
}

impl Rows {
    pub fn new(sheet: &Sheet, calc: &Calc) -> Self {
        let total = sheet.rows();
        if sheet.filters.is_empty() {
            return Self {
                total,
                ..Self::default()
            };
        }
        let end = sheet.used().1.min(total);
        let data = sheet.data_rows();
        let shown: Rc<[_]> = (0..data.end)
            .filter(|&row| {
                (sheet.header && row == 0)
                    || sheet.filters.iter().all(|(&col, filter)| {
                        let v = calc.values().get(&Pos::new(col, row));
                        filter.accepts(v.map_or(&Value::Empty, |c| &c.value))
                    })
            })
            .collect();
        Self {
            shown,
            end,
            total,
            data_count: data.len() as u32,
        }
    }

    pub fn len(&self) -> u32 {
        self.index(self.total)
    }

    pub fn visible(&self, row: u32) -> bool {
        row >= self.end || self.shown.binary_search(&row).is_ok()
    }

    /// The number of visible rows before this one.
    pub fn index(&self, row: u32) -> u32 {
        if row >= self.end {
            self.shown.len() as u32 + (row - self.end)
        } else {
            self.shown.partition_point(|&r| r < row) as u32
        }
    }

    pub fn at(&self, index: u32) -> u32 {
        self.shown
            .get(index as usize)
            .copied()
            .unwrap_or_else(|| self.end + (index - self.shown.len() as u32))
    }

    pub fn range(&self, start: u32, end: u32) -> impl DoubleEndedIterator<Item = u32> + '_ {
        (self.index(start)..self.index(end)).map(|i| self.at(i))
    }

    pub fn count(&self, r: Rect) -> u32 {
        self.index(r.max.row + 1) - self.index(r.min.row)
    }

    /// Split a selection where rows have been filtered out. Each run can use the
    /// ordinary clear, format and splice operations without touching a hidden row.
    pub fn blocks(&self, r: Rect) -> Vec<Rect> {
        if self.count(r) == r.rows() {
            return vec![r];
        }
        let mut blocks: Vec<Rect> = Vec::new();
        for row in self.range(r.min.row, r.max.row + 1) {
            if let Some(last) = blocks.last_mut()
                && last.max.row + 1 == row
            {
                last.max.row = row;
            } else {
                blocks.push(Rect::new(
                    Pos::new(r.min.col, row),
                    Pos::new(r.max.col, row),
                ));
            }
        }
        blocks
    }

    pub fn nearest(&self, row: u32) -> u32 {
        self.at(self.index(row).min(self.len().saturating_sub(1)))
            .min(self.total.saturating_sub(1))
    }
}
