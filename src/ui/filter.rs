//! Filter one column by its values. Several columns narrow the same set of rows.

use std::collections::HashSet;

use super::*;
use crate::engine::{
    col_name,
    filters::{Filter, Test},
};
use rune::{Key, TextEdit};

struct OptionRow {
    label: String,
    tint: Option<Tint>,
    filter: Filter,
}

pub(crate) struct Menu {
    col: u32,
    anchor: String,
    options: Vec<OptionRow>,
    search: TextEdit,
    matches: Vec<usize>,
    pick: usize,
}

impl Menu {
    fn new(app: &App, col: u32, anchor: String) -> Self {
        let sheet = app.sheet();
        let mut options = Vec::new();
        let mut seen = HashSet::new();
        let (mut numbers, mut percent) = (false, false);
        for row in sheet.data_rows() {
            let p = Pos::new(col, row);
            let v = app.calc.value(p);
            let filter = Filter::from_value(&v);
            // Keep the first occurrence and distinguish a number from text with the same label.
            let key = match &filter {
                Filter::Text(s) => (0, 0, s.as_str()),
                Filter::Number(n) => (1, if *n == 0.0 { 0 } else { n.to_bits() }, ""),
                Filter::Bool(b) => (2, u64::from(*b), ""),
                Filter::Test { is } => (3, *is as u64, ""),
            };
            if !seen.insert((key.0, key.1, key.2.to_owned())) {
                continue;
            }
            let label = match &filter {
                Filter::Test { is: Test::Blank } => "Blanks".into(),
                Filter::Test { is: Test::Error } => "Errors".into(),
                Filter::Bool(b) if app.calc.checkbox(p).is_some() => {
                    if *b {
                        "Checked".into()
                    } else {
                        "Unchecked".into()
                    }
                }
                Filter::Number(_) => {
                    numbers = true;
                    percent |= app.calc.values()[&p].format == Format::Percent;
                    app.calc.display(sheet, p)
                }
                Filter::Text(s) if !matches!(value::parse_literal(s).0, Value::Text(_)) => {
                    format!("“{s}”")
                }
                _ => app.calc.display(sheet, p),
            };
            options.push(OptionRow {
                label,
                filter,
                tint: app.calc.tint(p),
            });
        }
        let mut test = |is, label: &str| {
            options.insert(
                0,
                OptionRow {
                    label: label.to_string(),
                    tint: None,
                    filter: Filter::Test { is },
                },
            )
        };
        if numbers {
            test(Test::Positive, "Greater than zero");
            test(Test::Negative, "Less than zero");
        }
        if percent {
            test(Test::AboveOne, "Above 100%");
        }
        let pick = options
            .iter()
            .position(|o| sheet.filters.get(&col) == Some(&o.filter))
            .unwrap_or(0);
        Self {
            col,
            anchor,
            matches: (0..options.len()).collect(),
            options,
            search: TextEdit::new(""),
            pick,
        }
    }

    fn picked(&self) -> Option<&OptionRow> {
        self.matches.get(self.pick).map(|&i| &self.options[i])
    }
}

impl App {
    pub fn open_filter(&mut self, col: u32, tx: &mut Tx) {
        self.show_filter(col, format!("filter-{col}"), tx);
    }

    pub fn show_filter(&mut self, col: u32, anchor: String, tx: &mut Tx) {
        self.settle(tx);
        self.filter = Some(Menu::new(self, col, anchor));
        self.popover = Some(Popover::Filter);
        tx.focus("filter-search", false);
    }

    fn apply_filter(&mut self, filter: Option<Filter>, tx: &mut Tx) {
        let Some(menu) = self.filter.take() else {
            return;
        };
        self.popover = None;
        tx.blur();
        self.change(tx, |s| {
            if let Some(filter) = filter {
                s.filters.insert(menu.col, filter);
            } else {
                s.filters.remove(&menu.col);
            }
        });
        grid::reveal(self, self.sel().active, tx);
    }
}

pub(super) fn panel_view(app: &App, t: &Theme, kit: &Kit) -> El {
    let Some(menu) = app.filter.as_ref() else {
        return el();
    };
    let column = menu.col;
    let active = app.sheet().filters.get(&column);
    let name = if app.sheet().header {
        app.calc.display(app.sheet(), Pos::new(column, 0))
    } else {
        String::new()
    };
    let title = if name.is_empty() {
        format!("Filter column {}", col_name(column))
    } else {
        format!("Filter {name}")
    };
    let search = text_input(&menu.search, font(13.0, 400.0))
        .key("filter-search")
        .label("Search values")
        .placeholder("Search values", t.muted)
        .single_line()
        .color(t.text)
        .caret(t.accent, t.accent.alpha(0.25))
        .align_y(Align::Center)
        .no_focus_ring()
        .h(28.0)
        .px(8.0)
        .w_full()
        .radius(6.0)
        .fill(t.field)
        .on_edit(|s: &mut App| &mut s.filter.as_mut().unwrap().search)
        .on_input_change(|s: &mut App, tx| {
            let Some(m) = &mut s.filter else { return };
            let query = m.search.text.trim().to_lowercase();
            m.matches = m
                .options
                .iter()
                .enumerate()
                .filter_map(|(i, o)| o.label.to_lowercase().contains(&query).then_some(i))
                .collect();
            m.pick = m
                .matches
                .iter()
                .position(|&i| m.options[i].label.to_lowercase() == query)
                .unwrap_or(0);
            if m.pick == 0 {
                tx.scroll_to_instant("filter-list", 0.0, 0.0);
            }
        })
        .on_input_key(|s: &mut App, ev, tx| {
            let Some(m) = &mut s.filter else { return false };
            let n = m.matches.len();
            match ev.key {
                Key::Escape => {
                    s.popover = None;
                    s.filter = None;
                    tx.blur();
                }
                Key::Up if n > 0 => m.pick = (m.pick + n - 1) % n,
                Key::Down if n > 0 => m.pick = (m.pick + 1) % n,
                Key::Enter => {
                    if let Some(row) = m.picked() {
                        let filter = row.filter.clone();
                        s.apply_filter(Some(filter), tx);
                    }
                }
                _ => return false,
            }
            true
        });
    let count = menu.matches.len();
    let mut list = col()
        .w(214.0)
        .padding(6.0)
        .gap(4.0)
        .child(
            text(title)
                .truncate()
                .px(7.0)
                .py(4.0)
                .font(font(12.0, 600.0))
                .color(t.muted),
        )
        .child(search);
    if active.is_some() {
        list = list.child(
            suggestion(t, "Clear Filter", false, None, None)
                .key("clear-filter")
                .on_press(|s: &mut App, tx: &mut Tx| s.apply_filter(None, tx)),
        );
    }
    let theme = *t;
    let options = if count == 0 {
        text("No matches")
            .px(8.0)
            .py(6.0)
            .font(font(12.0, 400.0))
            .color(t.muted)
    } else {
        let rows = col()
            .key("filter-rows")
            .w_full()
            .growth(GrowthSpec::default())
            .virtual_rows(
                count,
                SUGGESTION_H,
                |_: &App, i| format!("filter-option-{i}").into(),
                move |s: &App, i| {
                    let Some(m) = &s.filter else { return el() };
                    let Some(&j) = m.matches.get(i) else {
                        return el();
                    };
                    let o = &m.options[j];
                    let selected = s.sheet().filters.get(&m.col) == Some(&o.filter);
                    let filter = o.filter.clone();
                    let mut row = suggestion(&theme, &o.label, i == m.pick, None, o.tint)
                        .focus_selected(selected)
                        .on_press(move |s: &mut App, tx: &mut Tx| {
                            s.apply_filter(Some(filter.clone()), tx)
                        });
                    if selected {
                        row = row.child(icon(&icons::CHECK, 16.0).color(if i == m.pick {
                            theme.on_accent
                        } else {
                            theme.accent
                        }));
                    }
                    row
                },
            )
            .reveal_selected(true)
            .virtual_selected_row(Some(&format!("filter-option-{}", menu.pick)));
        col()
            .key("filter-list")
            .w_full()
            .h(count.min(7) as f32 * SUGGESTION_H)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(rows)
            .scroll_bar(kit)
    };
    panel(t)
        .key("filter-panel")
        .role("dialog")
        .label("Filter rows")
        .anchored(&menu.anchor, Side::Bottom, Align::Center, 6.0)
        .preserve_focus_on_press(true)
        .instant_changes()
        .child(list.child(options))
}
