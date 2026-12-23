//! Cell values, what typed text means, and how values are written out.

use std::cmp::Ordering;
use std::rc::Rc;

use serde::{Deserialize, Serialize};

use super::date;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Div0,
    Value,
    SelectEmpty,
    SelectNested,
    Checkbox,
    Color,
    Bar,
    Ref,
    Name,
    Num,
    NA,
    Circular,
    Parse,
}

impl ErrorKind {
    /// The distinct spellings that can appear in a formula.
    pub const LITERALS: [Self; 8] = [
        Self::Div0,
        Self::Value,
        Self::Ref,
        Self::Name,
        Self::Num,
        Self::NA,
        Self::Circular,
        Self::Parse,
    ];

    pub fn text(self) -> &'static str {
        match self {
            Self::Div0 => "#DIV/0!",
            Self::Value
            | Self::SelectEmpty
            | Self::SelectNested
            | Self::Checkbox
            | Self::Color
            | Self::Bar => "#VALUE!",
            Self::Ref => "#REF!",
            Self::Name => "#NAME?",
            Self::Num => "#NUM!",
            Self::NA => "#N/A",
            Self::Circular => "#CIRC!",
            Self::Parse => "#ERROR!",
        }
    }

    pub fn explain(self) -> &'static str {
        match self {
            Self::Div0 => "This formula divides by zero.",
            Self::Value => "A value in this formula is the wrong type.",
            Self::SelectEmpty => "SELECT needs at least one option.",
            Self::SelectNested => "SELECT must be the whole formula.",
            Self::Checkbox => "CHECKBOX() takes no arguments and must be the whole formula.",
            Self::Color => "COLOR needs a value and a color like “Blue” or “#0000FF”.",
            Self::Bar => "BAR needs a value and a maximum.",
            Self::Ref => "This formula refers to a cell that no longer exists.",
            Self::Name => "This formula uses a name Tables doesn’t know.",
            Self::Num => "This formula’s result isn’t a valid number.",
            Self::NA => "No match was found.",
            Self::Circular => "This formula refers to itself.",
            Self::Parse => "This formula isn’t complete.",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Empty,
    Num(f64),
    Text(Rc<str>),
    Bool(bool),
    Err(ErrorKind),
    /// Numbers drawn as a small line.
    Spark(Rc<[f64]>),
}

impl Value {
    pub fn text(s: impl Into<Rc<str>>) -> Self {
        Self::Text(s.into())
    }

    pub fn num(n: f64) -> Self {
        if n.is_finite() {
            Self::Num(n)
        } else {
            Self::Err(ErrorKind::Num)
        }
    }

    pub fn as_num(&self) -> Result<f64, ErrorKind> {
        match self {
            Self::Empty => Ok(0.0),
            Self::Num(n) => Ok(*n),
            Self::Bool(b) => Ok(f64::from(u8::from(*b))),
            Self::Err(e) => Err(*e),
            Self::Text(s) => match parse_literal(s).0 {
                Self::Num(n) => Ok(n),
                _ => Err(ErrorKind::Value),
            },
            Self::Spark(_) => Err(ErrorKind::Value),
        }
    }

    pub fn as_bool(&self) -> Result<bool, ErrorKind> {
        match self {
            Self::Empty => Ok(false),
            Self::Num(n) => Ok(*n != 0.0),
            Self::Bool(b) => Ok(*b),
            Self::Err(e) => Err(*e),
            Self::Text(s) if s.eq_ignore_ascii_case("true") => Ok(true),
            Self::Text(s) if s.eq_ignore_ascii_case("false") => Ok(false),
            Self::Text(_) | Self::Spark(_) => Err(ErrorKind::Value),
        }
    }

    pub fn as_text(&self) -> Result<Rc<str>, ErrorKind> {
        match self {
            Self::Empty => Ok("".into()),
            Self::Num(n) => Ok(general(*n, 15).into()),
            Self::Bool(b) => Ok(if *b { "TRUE" } else { "FALSE" }.into()),
            Self::Text(s) => Ok(s.clone()),
            Self::Spark(ns) => Ok(blocks(ns).into()),
            Self::Err(e) => Err(*e),
        }
    }

    /// Spreadsheet order: numbers, then text (ignoring case), then booleans. An empty cell
    /// compares as the other side's zero.
    pub fn compare(&self, other: &Self) -> Ordering {
        let rank = |v: &Self| match v {
            Self::Num(_) => 0,
            Self::Text(_) => 1,
            Self::Bool(_) => 2,
            Self::Spark(_) => 3,
            Self::Err(_) => 4,
            Self::Empty => 5,
        };
        match (self, other) {
            (Self::Num(a), Self::Num(b)) => {
                // 0.1 + 0.2 equals 0.3 to someone reading a table.
                if (a - b).abs() <= a.abs().max(b.abs()) * 1e-15 {
                    Ordering::Equal
                } else {
                    a.total_cmp(b)
                }
            }
            (Self::Text(a), Self::Text(b)) => a.to_lowercase().cmp(&b.to_lowercase()),
            (Self::Bool(a), Self::Bool(b)) => a.cmp(b),
            (Self::Empty, Self::Empty) => Ordering::Equal,
            (Self::Empty, Self::Num(_)) => Self::Num(0.0).compare(other),
            (Self::Empty, Self::Text(_)) => Self::text("").compare(other),
            (Self::Empty, Self::Bool(_)) => Self::Bool(false).compare(other),
            (_, Self::Empty) => other.compare(self).reverse(),
            _ => rank(self).cmp(&rank(other)),
        }
    }
}

/// How a number is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Format {
    #[default]
    Auto,
    Number,
    Currency,
    Percent,
    Date,
    Text,
}

/// What typed text means: `$1,200` is a number shown as currency, `12%` is 0.12 as a percentage.
pub fn parse_literal(input: &str) -> (Value, Format) {
    let s = input.trim();
    if s.is_empty() {
        return (
            if input.is_empty() {
                Value::Empty
            } else {
                Value::text(input)
            },
            Format::Auto,
        );
    }
    if let Some(text) = input.strip_prefix('\'') {
        return (Value::text(text), Format::Auto);
    }
    if s.eq_ignore_ascii_case("true") || s.eq_ignore_ascii_case("false") {
        return (Value::Bool(s.eq_ignore_ascii_case("true")), Format::Auto);
    }
    let (neg, rest) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let (currency, rest) = match rest.strip_prefix('$') {
        Some(rest) => (true, rest),
        None => (false, rest),
    };
    let (neg, rest) = match rest.strip_prefix('-') {
        Some(rest) if currency && !neg => (true, rest),
        _ => (neg, rest),
    };
    let (percent, digits) = match rest.strip_suffix('%') {
        Some(d) if !currency => (true, d.trim_end()),
        _ => (false, rest),
    };
    if let Some(n) = parse_number(digits) {
        let n = if neg { -n } else { n };
        let n = if percent { n / 100.0 } else { n };
        let format = match (currency, percent) {
            (true, _) => Format::Currency,
            (_, true) => Format::Percent,
            _ if digits.contains(',') => Format::Number,
            _ => Format::Auto,
        };
        return (Value::Num(n), format);
    }
    if let Some(serial) = date::parse(s) {
        return (Value::Num(serial), Format::Date);
    }
    (Value::text(input), Format::Auto)
}

/// A plain or comma-grouped decimal. `1,2` and `inf` are not numbers.
fn parse_number(s: &str) -> Option<f64> {
    if !s.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b',' | b'e' | b'E' | b'+' | b'-'))
    {
        return None;
    }
    let n: f64 = if s.contains(',') {
        let whole = s.split('.').next()?;
        let mut groups = whole.split(',');
        let first = groups.next()?;
        if first.is_empty() || first.len() > 3 || groups.any(|g| g.len() != 3) {
            return None;
        }
        s.replace(',', "").parse().ok()?
    } else {
        s.parse().ok()?
    };
    n.is_finite().then_some(n)
}

/// The shortest reading of `n` in at most `digits` significant digits, hiding binary rounding
/// noise such as `0.30000000000000004`.
pub fn general(n: f64, digits: usize) -> String {
    if n == 0.0 {
        return "0".into();
    }
    let exp = n.abs().log10().floor() as i32;
    if !(-7..15).contains(&exp) {
        let s = format!("{n:.*e}", digits.min(6) - 1);
        let (mantissa, exp) = s.split_once('e').unwrap_or((&s, "0"));
        let mantissa = if mantissa.contains('.') {
            mantissa.trim_end_matches('0').trim_end_matches('.')
        } else {
            mantissa
        };
        return format!("{mantissa}E{exp}");
    }
    let places = (digits as i32 - 1 - exp).clamp(0, 15) as usize;
    let s = format!("{n:.places$}");
    let s = if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.')
    } else {
        &s
    };
    if s == "-0" { "0".into() } else { s.into() }
}

/// `n` with exactly `places` decimals and thousands separators. Halves round away from zero, as
/// spreadsheets do.
pub fn grouped(n: f64, places: usize) -> String {
    let s = format!("{:.places$}", round_half_up(n, places as i32).abs());
    let (whole, frac) = s.split_once('.').unwrap_or((&s, ""));
    let mut out = String::with_capacity(s.len() + whole.len() / 3 + 1);
    if n < 0.0 && s.bytes().any(|b| matches!(b, b'1'..=b'9')) {
        out.push('-');
    }
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if !frac.is_empty() {
        out.push('.');
        out.push_str(frac);
    }
    out
}

/// Rounds halves away from zero at `places` decimals, treating `1.005` as the decimal it was
/// typed as rather than the binary fraction just below it.
pub fn round_half_up(n: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places.abs());
    let scaled = if places >= 0 { n * scale } else { n / scale };
    if !scaled.is_finite() || scaled.abs() >= 1e15 {
        return n;
    }
    let nudged = scaled + scaled.signum() * scaled.abs().max(1.0) * 1e-15 * 2.0;
    let r = nudged.round();
    if places >= 0 { r / scale } else { r * scale }
}

/// How high each number is between the lowest, 0, and the highest, 1. Equal numbers are halfway.
pub fn heights(ns: &[f64]) -> Vec<f64> {
    let lo = ns.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = ns.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    // Halved, since the distance between two numbers can be more than a number holds.
    let span = hi / 2.0 - lo / 2.0;
    ns.iter()
        .map(|n| {
            if span > 0.0 {
                (n / 2.0 - lo / 2.0) / span
            } else {
                0.5
            }
        })
        .collect()
}

/// A line of numbers where only text can go, such as a CSV file: `▁▃█`.
fn blocks(ns: &[f64]) -> String {
    const BLOCKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    (heights(ns).into_iter())
        .map(|h| BLOCKS[(h * 7.0).round() as usize])
        .collect()
}

/// The value as its cell shows it.
pub fn display(v: &Value, format: Format, decimals: Option<u8>) -> String {
    let n = match v {
        Value::Empty => return String::new(),
        Value::Num(n) => *n,
        Value::Text(s) => return s.to_string(),
        Value::Bool(b) => return if *b { "TRUE" } else { "FALSE" }.into(),
        Value::Err(e) => return e.text().into(),
        Value::Spark(ns) => return blocks(ns),
    };
    let places = |default: usize| decimals.map_or(default, usize::from);
    match format {
        Format::Auto | Format::Text => match decimals {
            Some(d) => {
                let s = grouped(n, usize::from(d));
                s.replace(',', "")
            }
            None => general(n, 10),
        },
        // Typed `1,234.5` keeps its own decimals until the user picks a number of places.
        Format::Number => match decimals {
            Some(d) => grouped(n, usize::from(d)),
            None => {
                let g = general(n, 12);
                if g.contains('E') {
                    g
                } else {
                    grouped(n, g.split_once('.').map_or(0, |(_, f)| f.len().min(6)))
                }
            }
        },
        Format::Currency => {
            let s = grouped(n, places(2));
            match s.strip_prefix('-') {
                Some(s) => format!("-${s}"),
                None => format!("${s}"),
            }
        }
        Format::Percent => {
            let p = n * 100.0;
            match decimals {
                Some(d) => format!("{}%", grouped(p, usize::from(d))),
                None => {
                    let r = round_half_up(p, 2);
                    format!("{}%", general(r, 12))
                }
            }
        }
        Format::Date => date::display(n).unwrap_or_else(|| general(n, 10)),
    }
}
