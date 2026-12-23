//! A SELECT cell keeps the value picked, even if the source is later sorted or edited.

use std::collections::HashMap;
use std::rc::Rc;

use serde::{Deserialize, Serialize};

use super::eval::{Env, Res};
use super::parse::Expr;
use super::sheet::{Cell, Tint};
use super::value::{self, ErrorKind, Format, Value};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Choice {
    Text(String),
    Number(f64, Format),
    Bool(bool),
}

impl From<&str> for Choice {
    fn from(s: &str) -> Self {
        Self::Text(s.into())
    }
}

impl Choice {
    pub fn value(&self) -> Value {
        match self {
            Self::Text(s) => Value::text(s.as_str()),
            Self::Number(n, _) => Value::Num(*n),
            Self::Bool(b) => Value::Bool(*b),
        }
    }

    pub fn format(&self) -> Format {
        match self {
            Self::Number(_, format) => *format,
            _ => Format::Auto,
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Text(s) => s.clone(),
            _ => value::display(&self.value(), self.format(), None),
        }
    }

    fn matches(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Number(a, _), Self::Number(b, _)) => a == b,
            _ => self == other,
        }
    }
}

/// A formula filled down a column can share its list, but each row has its own pick.
pub struct Choices {
    pub items: Rc<[Choice]>,
    tints: Rc<[Option<Tint>]>,
    pub selected: Option<usize>,
    pub missing: bool,
}

impl Choices {
    pub fn tint(&self, index: usize) -> Option<Tint> {
        self.tints.get(index).copied().flatten()
    }

    pub fn same_options(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.items, &other.items)
            || (self.items.len() == other.items.len()
                && self
                    .items
                    .iter()
                    .zip(other.items.iter())
                    .all(|(a, b)| a.matches(b)))
    }

    pub fn picked(&self) -> Option<&Choice> {
        self.selected.map(|i| &self.items[i])
    }
}

/// Keep the positions used to skip duplicates until every row has found its pick.
#[derive(Default)]
struct Options {
    items: Rc<[Choice]>,
    tints: Rc<[Option<Tint>]>,
    texts: HashMap<Rc<str>, usize>,
    numbers: HashMap<u64, usize>,
    bools: HashMap<bool, usize>,
}

fn number_key(n: f64) -> u64 {
    if n == 0.0 { 0 } else { n.to_bits() }
}

impl Options {
    fn position(&self, choice: &Choice) -> Option<usize> {
        match choice {
            Choice::Text(s) => self.texts.get(s.as_str()),
            Choice::Number(n, _) => self.numbers.get(&number_key(*n)),
            Choice::Bool(b) => self.bools.get(b),
        }
        .copied()
    }

    /// A pasted label can also name a formatted number.
    fn by_label(&self, input: &Choice) -> Option<usize> {
        let label = input.label();
        self.items
            .iter()
            .position(|item| item.label() == label)
            .or_else(|| {
                let value = value::parse_literal(&label).0;
                self.items.iter().position(|item| item.value() == value)
            })
    }
}

/// Shared only for one recalculation. A filled-down list of references and literals
/// is the same in every row, but an expression like ROW() depends on its position.
#[derive(Default)]
pub struct Lists {
    shared: HashMap<Rc<str>, Res<Rc<Options>>>,
}

impl Lists {
    pub fn resolve(
        &mut self,
        env: &Env<'_>,
        cell: &Cell,
        args: &[Expr],
        input: Option<&Choice>,
    ) -> Res<Choices> {
        fn shareable(arg: &Expr) -> bool {
            match arg {
                Expr::Ref(_) | Expr::Str(_) | Expr::Num(_) | Expr::Bool(_) => true,
                Expr::Neg(e) | Expr::Plus(e) | Expr::Percent(e) => shareable(e),
                Expr::Binary(_, a, b) => shareable(a) && shareable(b),
                Expr::Call(name, args) => {
                    matches!(name.as_str(), "COLOR" | "BAR" | "IF" | "IFERROR" | "IFNA")
                        && args.iter().all(shareable)
                }
                _ => false,
            }
        }
        let list = if args.iter().all(shareable) {
            self.shared
                .entry(cell.input.clone())
                .or_insert_with(|| options(env, args))
                .clone()
        } else {
            options(env, args)
        };
        let picked = cell.choice.as_deref();
        let list = match list {
            Ok(list) => list,
            // A broken source mustn't erase a value already in use.
            Err(e) if e != ErrorKind::Circular && picked.is_some() => Rc::default(),
            Err(e) => return Err(e),
        };
        let selected = match input {
            Some(v) => list.position(v).or_else(|| list.by_label(v)),
            None => picked.and_then(|v| list.position(v)),
        };
        Ok(Choices {
            items: list.items.clone(),
            tints: list.tints.clone(),
            selected,
            missing: picked.is_some() && selected.is_none(),
        })
    }
}

/// Read each argument in order, and each range row by row. Compare typed values before
/// formatting so, for example, the number 7 and the text "007" remain distinct.
fn options(env: &Env<'_>, args: &[Expr]) -> Res<Rc<Options>> {
    let mut items = Vec::new();
    let mut tints = Vec::new();
    let mut list = Options::default();
    let mut add = |v: &Value, format, tint| {
        let next = items.len();
        let (index, item) = match v {
            Value::Text(s) if !s.trim().is_empty() => (
                list.texts.entry(s.clone()).or_insert(next),
                Choice::Text(s.to_string()),
            ),
            Value::Num(n) if n.is_finite() => (
                list.numbers.entry(number_key(*n)).or_insert(next),
                Choice::Number(*n, format),
            ),
            Value::Bool(b) => (list.bools.entry(*b).or_insert(next), Choice::Bool(*b)),
            _ => return,
        };
        if *index == next {
            items.push(item);
            tints.push(tint);
        }
    };
    for arg in args {
        match arg {
            Expr::Missing => {}
            Expr::Ref(r) => {
                let mut cells: Vec<_> = env.filled(r.rect()).collect();
                cells.sort_by_key(|(p, _)| (p.row, p.col));
                for (p, v) in cells {
                    // An error in one source cell isn't a choice. Still report cycles.
                    if let Value::Err(ErrorKind::Circular) = v {
                        return Err(ErrorKind::Circular);
                    }
                    let c = &env.values[&p];
                    let tint = c.tint.or_else(|| {
                        let style = env.sheet.style(p);
                        style.fill.or(style.color)
                    });
                    add(v, c.format, tint);
                }
            }
            _ => {
                let c = env.compute(arg);
                if let Value::Err(e) = c.value {
                    return Err(e);
                }
                add(&c.value, c.format, c.tint);
            }
        }
    }
    list.items = items.into();
    list.tints = tints.into();
    Ok(Rc::new(list))
}
