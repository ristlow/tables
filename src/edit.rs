//! Typing into a cell: the formula being written, pointing at cells to name them, and
//! completing function names.

use std::rc::Rc;

use rune::{Key, KeyEvent, TextEdit, Tx};

use crate::app::App;
use crate::engine::functions::{COMMON, FUNCTIONS, Function};
use crate::engine::parse::{self, Tok};
use crate::engine::refs::Reference;
use crate::engine::{Format, Pos, Rect};
use crate::grid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Cell,
    Bar,
    Picker,
}

pub struct Editing {
    pub pos: Pos,
    pub place: Place,
    /// Started by typing over the cell, so arrow keys finish the entry instead of moving the
    /// caret.
    pub fresh: bool,
    /// The last reference written by pointing: where it starts and its text. The next one
    /// replaces it while the caret is still at its end.
    pointed: Option<(usize, String)>,
    /// The cells `pointed` names, from the first one pressed.
    point: (Pos, Pos),
    /// The highlighted completion.
    pub pick: usize,
    /// Indices into the cell’s list that match what was typed.
    pub options: Rc<[usize]>,
}

impl Editing {
    pub fn active_option(&self) -> Option<String> {
        self.options
            .get(self.pick)
            .map(|i| format!("select-option-{i}"))
    }
}

impl Place {
    pub fn key(self) -> &'static str {
        match self {
            Self::Cell | Self::Picker => "cell-input",
            Self::Bar => "bar-input",
        }
    }
}

impl App {
    pub fn picking(&self) -> bool {
        self.editing
            .as_ref()
            .is_some_and(|e| e.place == Place::Picker)
    }

    /// The cell editor also filters choices. Only picking a row commits a value.
    pub fn open_picker(&mut self, p: Pos, query: &str, tx: &mut Tx) -> bool {
        self.settle(tx);
        if self.calc.choices(p).is_none() {
            return false;
        }
        self.select(p, p);
        self.begin_edit(Place::Picker, Some(query), tx);
        self.filter_choices(tx);
        true
    }

    pub fn filter_choices(&mut self, tx: &mut Tx) {
        let Some(e) = &mut self.editing else { return };
        if e.place != Place::Picker {
            return;
        }
        let Some(list) = self.calc.choices(e.pos) else {
            return;
        };
        let query = self.input.text.trim().to_lowercase();
        if query.is_empty() {
            e.options = (0..list.items.len()).collect();
            e.pick = list.selected.unwrap_or(0);
        } else {
            // Keep the list in source order. Prefer "Done" to "Not done" for a typed "done".
            let mut options = Vec::new();
            let (mut exact, mut prefix) = (None, None);
            for (i, item) in list.items.iter().enumerate() {
                let label = item.label().to_lowercase();
                if label == query {
                    exact.get_or_insert(options.len());
                }
                if label.starts_with(&query) {
                    prefix.get_or_insert(options.len());
                }
                if label.contains(&query) {
                    options.push(i);
                }
            }
            e.options = options.into();
            e.pick = exact.or(prefix).unwrap_or(0);
        }
        if e.pick == 0 {
            tx.scroll_to_instant("select-list", 0.0, 0.0);
        }
    }

    pub fn pick_choice(&mut self, index: usize, tx: &mut Tx) {
        let Some(e) = &self.editing else { return };
        let p = e.pos;
        let Some(item) = self
            .calc
            .choices(p)
            .and_then(|list| list.items.get(index))
            .cloned()
        else {
            return;
        };
        self.cancel_edit(tx);
        self.change(tx, |s| s.choose(p, Some(&item)));
    }

    fn picker_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        let Some(e) = &mut self.editing else {
            return false;
        };
        if self.input.preedit().is_some() {
            return false;
        }
        let n = e.options.len();
        match ev.key {
            Key::Command('c' | 'x') if self.input.text.is_empty() => {
                let cmd = if ev.key == Key::Command('x') {
                    "cut"
                } else {
                    "copy"
                };
                return self.command(cmd, tx);
            }
            Key::Escape => self.cancel_edit(tx),
            Key::Function(2) => self.begin_edit(Place::Cell, None, tx),
            Key::Enter | Key::Tab => {
                if let Some(&i) = e.options.get(e.pick) {
                    self.pick_choice(i, tx);
                } else if ev.key == Key::Tab {
                    self.cancel_edit(tx);
                }
                if ev.key == Key::Tab {
                    self.next_col(ev.mods.shift, tx);
                }
            }
            Key::Up | Key::Down if n > 0 => {
                e.pick = (e.pick + if ev.key == Key::Up { n - 1 } else { 1 }) % n;
            }
            _ => return false,
        }
        true
    }

    /// Edits the active cell. `typed` replaces what it holds; `None` keeps it.
    pub fn begin_edit(&mut self, place: Place, typed: Option<&str>, tx: &mut Tx) {
        let pos = self.sel().active;
        self.popover = None;
        let text = typed.unwrap_or_else(|| self.sheet().input(pos)).to_string();
        let end = text.len();
        self.input = TextEdit::new(text);
        self.input.set_caret(end);
        self.doc_mut().sel = crate::store::Selection::cell(pos);
        self.editing = Some(Editing {
            pos,
            place,
            fresh: typed.is_some(),
            pointed: None,
            point: (pos, pos),
            pick: 0,
            options: Rc::default(),
        });
        grid::reveal(self, pos, tx);
        tx.focus(place.key(), false);
        tx.instant();
    }

    /// Keeps what was typed. Without an edit in progress, does nothing.
    pub fn commit(&mut self, tx: &mut Tx) {
        let Some(e) = self.editing.take() else { return };
        if e.place != Place::Picker {
            let text = if self.sheet().style(e.pos).format == Format::Text {
                self.input.text.clone()
            } else {
                tidy(&self.input.text)
            };
            if text != self.sheet().input(e.pos) {
                self.change(tx, |s| s.enter(e.pos, &text));
            }
        }
        tx.blur();
        tx.instant();
    }

    pub fn cancel_edit(&mut self, tx: &mut Tx) {
        self.editing = None;
        tx.blur();
        tx.instant();
    }

    fn caret(&self) -> usize {
        self.input.range().1
    }

    pub fn editing_formula(&self) -> bool {
        self.input.text.starts_with('=')
            && self.editing.as_ref().is_some_and(|e| {
                e.place != Place::Picker && self.sheet().style(e.pos).format != Format::Text
            })
    }

    /// Whether pressing a cell now names it in the formula rather than selecting it.
    pub fn can_point(&self) -> bool {
        let Some(e) = &self.editing else { return false };
        let (text, caret) = (&self.input.text, self.caret());
        let head = &text[..caret];
        if !self.editing_formula() || in_string(head) {
            return false;
        }
        if let Some((start, s)) = &e.pointed
            && caret == start + s.len()
            && text.get(*start..caret) == Some(s)
        {
            return true;
        }
        let before = head.trim_end().chars().next_back();
        let after = text[caret..].chars().next();
        before.is_some_and(|c| "=+-*/^&(,;<>:".contains(c))
            && !after.is_some_and(|c| c.is_alphanumeric() || c == '$')
    }

    /// Writes the cells from `a` to `b` at the caret, over the ones last pointed at.
    pub fn point_at(&mut self, a: Pos, b: Pos, tx: &mut Tx) {
        let Some(e) = &mut self.editing else { return };
        let caret = self.input.range().1;
        let start = match &e.pointed {
            Some((start, s)) if caret == start + s.len() => *start,
            _ => caret,
        };
        let text = Rect::new(a, b).to_string();
        self.input.set_selection(start, caret);
        self.input.insert(&text);
        e.pointed = Some((start, text));
        e.point = (a, b);
        tx.focus(e.place.key(), false);
    }

    /// Function names starting with the word at the caret.
    pub fn completions(&self) -> Vec<&'static Function> {
        let (head, tail) = self.input.text.split_at(self.caret());
        if !self.editing_formula() || in_string(head) {
            return Vec::new();
        }
        let word = word_before(head).to_ascii_uppercase();
        if word.is_empty()
            || !word.starts_with(|c: char| c.is_ascii_alphabetic())
            || tail.starts_with('(')
        {
            return Vec::new();
        }
        let mut found: Vec<_> = FUNCTIONS
            .iter()
            .filter(|f| f.name.starts_with(&word))
            .collect();
        found.sort_by_key(|f| {
            COMMON
                .iter()
                .position(|c| *c == f.name)
                .unwrap_or(COMMON.len())
        });
        found.truncate(7);
        found
    }

    /// The function whose arguments the caret is among.
    pub fn signature(&self) -> Option<&'static Function> {
        if !self.editing_formula() {
            return None;
        }
        let head = self.input.text.get(..self.caret())?.strip_prefix('=')?;
        let mut open: Vec<Option<String>> = Vec::new();
        let mut last = None;
        for t in parse::tokenize(head).0 {
            match t.tok {
                Tok::Open => open.push(last.take()),
                Tok::Close => {
                    open.pop();
                }
                Tok::Name(n) => {
                    last = Some(n);
                    continue;
                }
                _ => {}
            }
            last = None;
        }
        let name = open.into_iter().rev().flatten().next()?;
        FUNCTIONS.iter().find(|f| f.name == name)
    }

    pub fn complete(&mut self, f: &Function, tx: &mut Tx) {
        let caret = self.caret();
        let start = caret - word_before(&self.input.text[..caret]).len();
        self.input.set_selection(start, caret);
        self.input.insert(&format!("{}(", f.name));
        if let Some(e) = &mut self.editing {
            e.pick = 0;
            tx.focus(e.place.key(), false);
        }
    }

    /// Keys while a cell is being edited, before the text field sees them.
    pub fn edit_key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if self.picking() {
            return self.picker_key(ev, tx);
        }
        let options = self.completions();
        let can_point = self.can_point();
        let formula = self.editing_formula();
        let Some(e) = &mut self.editing else {
            return false;
        };
        let pick = e.pick.min(options.len().saturating_sub(1));
        let arrow = grid::arrow(&ev.key);
        match &ev.key {
            Key::Escape => self.cancel_edit(tx),
            Key::Enter | Key::Tab if !options.is_empty() && !ev.mods.shift => {
                self.complete(options[pick], tx)
            }
            Key::Enter => {
                let from = e.pos;
                self.commit(tx);
                self.next_row(from, ev.mods.shift, tx);
            }
            Key::Tab => {
                self.commit(tx);
                self.next_col(ev.mods.shift, tx);
            }
            Key::Down if !options.is_empty() => e.pick = (pick + 1) % options.len(),
            Key::Up if !options.is_empty() => e.pick = (pick + options.len() - 1) % options.len(),
            Key::Function(2) => e.fresh = !e.fresh,
            Key::Function(4) if formula => self.cycle_absolute(),
            _ if arrow.is_some()
                && e.fresh
                && e.place == Place::Cell
                && !ev.mods.cmd
                && !ev.mods.alt =>
            {
                let step = arrow.expect("checked by the guard");
                if can_point {
                    let continuing = e.pointed.is_some();
                    let (a, b) = if continuing { e.point } else { (e.pos, e.pos) };
                    let to = grid::step(self, b, step);
                    self.point_at(if ev.mods.shift && continuing { a } else { to }, to, tx);
                    grid::reveal(self, to, tx);
                } else if formula {
                    return false;
                } else {
                    let from = e.pos;
                    self.commit(tx);
                    let to = grid::step(self, from, step);
                    self.select(to, to);
                    self.tab_from = None;
                    grid::reveal(self, to, tx);
                }
            }
            _ => {
                e.pick = 0;
                return false;
            }
        }
        true
    }

    /// F4 steps the reference at the caret through `A1`, `$A$1`, `A$1`, `$A1`.
    fn cycle_absolute(&mut self) {
        let caret = self.caret();
        let found = parse::references(&self.input.text)
            .into_iter()
            .find(|(_, s)| s.start <= caret && caret <= s.end);
        let Some((mut r, span)) = found else { return };
        let next = |col: bool, row: bool| match (col, row) {
            (false, false) => (true, true),
            (true, true) => (false, true),
            (false, true) => (true, false),
            (true, false) => (false, false),
        };
        let abs = |r: &Reference| {
            (
                r.start.col.is_some_and(|a| a.abs),
                r.start.row.is_some_and(|a| a.abs),
            )
        };
        let (col, row) = next(abs(&r).0, abs(&r).1);
        for corner in [Some(&mut r.start), r.end.as_mut()].into_iter().flatten() {
            if let Some(a) = &mut corner.col {
                a.abs = col;
            }
            if let Some(a) = &mut corner.row {
                a.abs = row;
            }
        }
        self.input.set_selection(span.start, span.end);
        self.input.insert(&r.to_string());
    }
}

/// Quotes inside a string are doubled, so an odd count before the caret leaves it open.
fn in_string(head: &str) -> bool {
    head.matches('"').count() % 2 == 1
}

fn word_before(text: &str) -> &str {
    let start = text
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_ascii_alphanumeric() || *c == '.')
        .last()
        .map_or(text.len(), |(i, _)| i);
    &text[start..]
}

/// Capitalizes a formula's names and references, and closes parentheses left open at its end.
pub fn tidy(input: &str) -> String {
    let Some(body) = input.strip_prefix('=').filter(|b| !b.trim().is_empty()) else {
        return input.into();
    };
    let (tokens, complete) = parse::tokenize(body);
    if !complete {
        return input.into();
    }
    let mut out = String::from("=");
    let mut last = 0;
    let mut open = 0usize;
    for t in tokens {
        out.push_str(&body[last..t.span.start]);
        last = t.span.end;
        match &t.tok {
            Tok::Ref(r) => out.push_str(&r.to_string()),
            Tok::Name(n) => out.push_str(n),
            _ => out.push_str(&body[t.span]),
        }
        match t.tok {
            Tok::Open => open += 1,
            Tok::Close => open = open.saturating_sub(1),
            _ => {}
        }
    }
    out.push_str(&body[last..]);
    out.extend(std::iter::repeat_n(')', open));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finished_formulas_are_tidied() {
        assert_eq!(tidy("=sum(a1:b2"), "=SUM(A1:B2)");
        assert_eq!(
            tidy("=if(a1>1, \"yes (ok\", round(b$2"),
            "=IF(A1>1, \"yes (ok\", ROUND(B$2))"
        );
        assert_eq!(tidy("=\"open"), "=\"open");
        assert_eq!(tidy("sum(a1"), "sum(a1");
    }
}
