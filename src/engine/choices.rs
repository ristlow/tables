//! A SELECT cell keeps the value picked, even if the source is later sorted or edited.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use serde::{Deserialize, Serialize};

use super::eval::{Arg, Env, Res};
use super::parse::Expr;
use super::sheet::Cell;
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
    pub selected: Option<usize>,
    pub missing: bool,
}

impl Choices {
    fn new(items: Rc<[Choice]>, picked: Option<&Choice>) -> Self {
        let selected = picked.and_then(|v| items.iter().position(|item| item.matches(v)));
        Self {
            items,
            selected,
            missing: picked.is_some() && selected.is_none(),
        }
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

    /// Prefer the exact type when text and a number or boolean look alike.
    /// A pasted label can also name a formatted number.
    pub fn find(&self, input: &Choice) -> Option<usize> {
        if let Some(i) = self.items.iter().position(|item| item.matches(input)) {
            return Some(i);
        }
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
    shared: HashMap<Rc<str>, Res<Rc<[Choice]>>>,
}

impl Lists {
    pub fn resolve(&mut self, env: &Env<'_>, cell: &Cell, args: &[Expr]) -> Res<Choices> {
        let share = args.iter().all(|arg| {
            matches!(
                arg,
                Expr::Ref(_) | Expr::Str(_) | Expr::Num(_) | Expr::Bool(_)
            )
        });
        let items = if share {
            self.shared
                .entry(cell.input.clone())
                .or_insert_with(|| options(env, args))
                .clone()
        } else {
            options(env, args)
        };
        let picked = cell.choice.as_deref();
        let items = match items {
            Ok(items) => items,
            // A broken source mustn't erase a value already in use.
            Err(e) if e != ErrorKind::Circular && picked.is_some() => Rc::default(),
            Err(e) => return Err(e),
        };
        Ok(Choices::new(items, picked))
    }
}

/// Read each argument in order, and each range row by row. Compare typed values before
/// formatting so, for example, the number 7 and the text "007" remain distinct.
fn options(env: &Env<'_>, args: &[Expr]) -> Res<Rc<[Choice]>> {
    let mut items = Vec::new();
    let mut texts = HashSet::new();
    let mut numbers = HashSet::new();
    let mut bools = HashSet::new();
    let mut add = |v: &Value, format| {
        let item = match v {
            Value::Text(s) if !s.trim().is_empty() && texts.insert(s.clone()) => {
                Choice::Text(s.to_string())
            }
            Value::Num(n)
                if n.is_finite() && numbers.insert(if *n == 0.0 { 0 } else { n.to_bits() }) =>
            {
                Choice::Number(*n, format)
            }
            Value::Bool(b) if bools.insert(*b) => Choice::Bool(*b),
            _ => return,
        };
        items.push(item);
    };
    for arg in args {
        match env.arg(arg) {
            Arg::Missing => {}
            Arg::Val(Value::Err(e)) => return Err(e),
            Arg::Val(Value::Num(n)) if !n.is_finite() => return Err(ErrorKind::Num),
            Arg::Val(v) => add(&v, env.format_of(arg)),
            Arg::Range(r) => {
                let mut cells: Vec<_> = env.filled(r).collect();
                cells.sort_by_key(|(p, _)| (p.row, p.col));
                for (p, v) in cells {
                    // An error in one source cell isn't a choice. Still report cycles.
                    if let Value::Err(ErrorKind::Circular) = v {
                        return Err(ErrorKind::Circular);
                    }
                    add(v, env.values[&p].format);
                }
            }
        }
    }
    Ok(items.into())
}
