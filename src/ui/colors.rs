//! Formula colour links and the numeric rule editor share the toolbar's palette.

use std::ops::Range;

use rune::{Link, LinkPaint, Span, TextEdit};

use super::*;
use crate::engine::parse::{self, Tok};
use crate::engine::sheet::{Comparison, Condition};

struct Literal<'a> {
    span: Range<usize>,
    tint: Tint,
    /// A literal SELECT option, including its quotes to distinguish "1" from 1.
    option: Option<&'a str>,
}

/// Only strings supplying COLOR's second argument are colours. Follow IF's two
/// result arms, never its test. The tokenizer also handles doubled quotes and
/// incomplete formulas, and keeps offsets in bytes even after non-ASCII text.
fn literals(input: &str) -> Vec<Literal<'_>> {
    if !input.starts_with('=') || !input.contains('"') {
        return Vec::new();
    }
    struct Call<'a> {
        name: &'a str,
        open: usize,
        arg: usize,
    }
    let tokens = parse::tokenize(input).0;
    let mut calls = Vec::new();
    let mut colors = Vec::new();
    for (i, token) in tokens.iter().enumerate().skip(1) {
        match &token.tok {
            Tok::Open => {
                let name = match &tokens[i - 1].tok {
                    Tok::Name(n) => n.as_str(),
                    _ => "",
                };
                calls.push(Call {
                    name,
                    open: i,
                    arg: 0,
                });
            }
            Tok::Close => {
                calls.pop();
            }
            Tok::Comma => {
                if let Some(call) = calls.last_mut() {
                    call.arg += 1;
                }
            }
            Tok::Str(s)
                if matches!(tokens[i - 1].tok, Tok::Comma | Tok::Open)
                    && tokens
                        .get(i + 1)
                        .is_none_or(|t| matches!(t.tok, Tok::Close | Tok::Comma)) =>
            {
                let color = calls
                    .iter()
                    .rev()
                    .find(|c| !matches!((c.name, c.arg), ("IF", 1 | 2) | ("", 0)));
                let Some(call) = color.filter(|c| c.name == "COLOR" && c.arg == 1) else {
                    continue;
                };
                let Ok(tint) = Tint::try_from(s.clone()) else {
                    continue;
                };
                let value = &tokens[call.open + 1];
                let option = (calls.len() == 2
                    && calls[0].name == "SELECT"
                    && call.open + 3 == i
                    && matches!(value.tok, Tok::Str(_) | Tok::Num(_) | Tok::Name(_)))
                .then(|| &input[value.span.clone()]);
                colors.push(Literal {
                    span: token.span.clone(),
                    tint,
                    option,
                });
            }
            _ => {}
        }
    }
    colors
}

pub(super) fn formula(app: &App, t: &Theme, refs: &grid::References, shown: &str, field: El) -> El {
    let editing = app.editing.is_some() && !app.picking();
    let colors = if app.style().format == Format::Text || (editing && app.input.preedit().is_some())
    {
        Vec::new()
    } else {
        literals(shown)
    };
    if colors.is_empty() {
        return refs.highlight(field.truncate_fade().h(32.0));
    }

    let mut spans: Vec<_> = refs.spans.iter().map(|s| s.to_span()).collect();
    for c in &colors {
        let span = Span::new(c.span.start, c.span.end).bold();
        spans.push(if c.tint.fixed().is_some() {
            span.bg(t.fill(c.tint), 1.0).color(t.text_on(Some(c.tint)))
        } else {
            span.color(t.ink(c.tint))
        });
    }
    let mut field = field.spans(spans);
    for (i, c) in colors.iter().enumerate() {
        let label = match c.option {
            Some(option) => format!("Change color for {option}, {}", c.tint.name()),
            None => format!("Change formula color, {}", c.tint.name()),
        };
        field = field.link(
            Link::new(c.span.clone(), format!("formula-color-{i}"))
                .role("button")
                .label(&label)
                .help(label)
                .hover(LinkPaint::new().bg(t.hover))
                .focused(LinkPaint::new().ring(t.accent, 1.0)),
        );
    }
    let field = field.on_link(|s: &mut App, key, tx| {
        let Some(index) = key
            .strip_prefix("formula-color-")
            .and_then(|i| i.parse().ok())
        else {
            return;
        };
        if s.picking() {
            s.cancel_edit(tx);
        }
        let input = if s.editing.is_some() {
            &s.input.text
        } else {
            s.sheet().input(s.sel().active)
        };
        if let Some(literal) = literals(input).get(index)
            && let Some(anchor) = tx.link_rect()
        {
            s.popover = Some(Popover::FormulaColor {
                index,
                tint: literal.tint,
                anchor,
            });
            (s.more_colors, s.over_color) = (false, None);
        }
    });
    if editing {
        return field.truncate_fade().h(32.0);
    }
    // Keep every option reachable even for lists longer than the bar.
    col()
        .max_h(84.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            field
                .w_full()
                .wrap_anywhere()
                .min_h(32.0)
                .py(6.0)
                .no_wrap_ranges(colors.into_iter().map(|c| c.span)),
        )
}

pub(super) fn dismiss(app: &mut App, tx: &mut Tx) {
    if let Some(Popover::FormulaColor { .. }) = app.popover
        && let Some(e) = &app.editing
    {
        tx.focus(e.place.key(), false);
    }
    app.popover = None;
    (app.more_colors, app.over_color) = (false, None);
}

pub(super) fn pick(app: &mut App, p: Popover, tint: Option<Tint>, tx: &mut Tx) {
    match (p, tint) {
        (Popover::FormulaColor { index, .. }, Some(tint)) => {
            recolor(app, index, tint, tx);
            dismiss(app, tx);
        }
        (Popover::Conditional { comparison, .. }, Some(tint)) => {
            app.popover = Some(Popover::Conditional { comparison, tint });
            (app.more_colors, app.over_color) = (false, None);
        }
        (Popover::TextColor | Popover::Fill, _) => app.tint(p == Popover::Fill, tint, tx),
        _ => {}
    }
}

fn recolor(app: &mut App, index: usize, tint: Tint, tx: &mut Tx) {
    let replacement = format!(r#""{}""#, tint.name());
    if app.editing.is_some() {
        // Keep the draft in the same editor so Escape still cancels it.
        if let Some(c) = literals(&app.input.text).get(index) {
            app.input.set_selection(c.span.start, c.span.end);
            app.input.insert(&replacement);
        }
        return;
    }

    let active = app.sel().active;
    let source = app.sheet().input(active);
    let Some(target) = literals(source).into_iter().nth(index) else {
        return;
    };
    let mut edits = Vec::new();
    for pos in app.sheet().filled(app.sel().rect()) {
        if !app.rows.visible(pos.row) || !app.sheet().cell(pos).is_some_and(Cell::is_formula) {
            continue;
        }
        let input = app.sheet().input(pos);
        let span = if input == source {
            target.span.clone()
        } else if let Some(option) = target.option {
            // Lists can have different orders. Never change a different option
            // just because it's in the same slot or uses the same colour.
            let Some(c) = literals(input)
                .into_iter()
                .find(|c| c.option == Some(option))
            else {
                continue;
            };
            c.span
        } else {
            let dc = i64::from(pos.col) - i64::from(active.col);
            let dr = i64::from(pos.row) - i64::from(active.row);
            if parse::shift_input(source, dc, dr) != input {
                continue;
            }
            let Some(c) = literals(input).into_iter().nth(index) else {
                continue;
            };
            c.span
        };
        if input[span.clone()] != replacement {
            let mut next = input.to_owned();
            next.replace_range(span, &replacement);
            edits.push((pos, next));
        }
    }
    app.change(tx, |sheet| {
        for (pos, input) in edits {
            sheet.enter(pos, &input);
        }
    });
}

impl App {
    pub(crate) fn edit_condition(&mut self, tx: &mut Tx) {
        let rule = self.style().condition.or_else(|| {
            self.sheet()
                .filled(self.sel().rect())
                .into_iter()
                .filter(|p| self.rows.visible(p.row))
                .find_map(|p| self.sheet().style(p).condition)
        });
        let Condition {
            comparison,
            tint,
            value,
        } = rule.unwrap_or(Condition {
            comparison: Comparison::Less,
            value: 0.0,
            tint: Tint::Red,
        });
        self.threshold = TextEdit::new(value.to_string());
        self.popover = Some(Popover::Conditional { comparison, tint });
        (self.more_colors, self.over_color) = (false, None);
        tx.focus("condition-value", true);
    }

    fn apply_condition(&mut self, tx: &mut Tx) {
        let Some(Popover::Conditional { comparison, tint }) = self.popover else {
            return;
        };
        let Some(value) = threshold(&self.threshold.text) else {
            tx.focus("condition-value", true);
            return;
        };
        let rule = Condition {
            comparison,
            tint,
            value,
        };
        self.restyle(tx, |st| st.condition = Some(rule));
        dismiss(self, tx);
    }
}

fn threshold(input: &str) -> Option<f64> {
    // Accept the same numbers, including currency and percentages, as cells.
    match value::parse_literal(input) {
        (Value::Num(n), format) if n.is_finite() && format != Format::Date => Some(n),
        _ => None,
    }
}

pub(super) fn conditional(app: &App, t: &Theme, p: Popover, comparison: Comparison) -> El {
    use Comparison::*;
    let comparisons = [
        (Less, "lt", "<", "Less than"),
        (LessEqual, "le", "≤", "Less than or equal to"),
        (Equal, "eq", "=", "Equal to"),
        (NotEqual, "ne", "≠", "Not equal to"),
        (GreaterEqual, "ge", "≥", "Greater than or equal to"),
        (Greater, "gt", ">", "Greater than"),
    ];
    let operators = row()
        .role("radiogroup")
        .label("Comparison")
        .focus_group()
        .tab_always(true)
        .radius(7.0)
        .fill(t.field)
        .padding(2.0)
        .children(comparisons.map(|(op, key, symbol, label)| {
            let selected = comparison == op;
            let b = button(t, &format!("condition-{key}"), label)
                .role("radio")
                .checked(selected)
                .focus_selected(selected)
                .press_on_return()
                .child(text(symbol).font(font(15.0, 500.0)).color(t.text))
                .on_press(move |s: &mut App| {
                    if let Some(Popover::Conditional { comparison, .. }) = &mut s.popover {
                        *comparison = op;
                    }
                });
            if selected {
                b.fill(t.panel).border(1.0, t.edge)
            } else {
                b
            }
        }));
    let invalid = threshold(&app.threshold.text).is_none();
    let input = text_input(&app.threshold, font(13.0, 400.0))
        .key("condition-value")
        .label("Value")
        .placeholder("Number", t.muted)
        .single_line()
        .select_all_on_focus(true)
        .invalid(invalid)
        .color(t.text)
        .caret(t.accent, t.accent.alpha(0.25))
        .align_y(Align::Center)
        .h(28.0)
        .min_w(0.0)
        .grow(1.0)
        .px(8.0)
        .radius(6.0)
        .fill(t.field)
        .on_edit(|s: &mut App| &mut s.threshold)
        .on_submit(App::apply_condition);
    let input = if invalid {
        input.described_by("condition-error").border(1.0, t.danger)
    } else {
        input
    };
    let mut body = col()
        .padding(12.0)
        .gap(10.0)
        .w(196.0)
        .child(
            row()
                .w_full()
                .gap(6.0)
                .items_center()
                .child(
                    text("Color numbers in")
                        .font(font(12.0, 600.0))
                        .color(t.text),
                )
                .child(
                    text(app.sel().rect().to_string())
                        .font(font(12.0, 500.0))
                        .color(t.muted)
                        .truncate(),
                ),
        )
        .child(operators)
        .child(
            row()
                .w_full()
                .items_center()
                .gap(10.0)
                .child(text("Value").font(font(13.0, 400.0)).color(t.text))
                .child(input),
        );
    if invalid {
        body = body.child(
            text("Enter a number")
                .key("condition-error")
                .role("alert")
                .font(font(12.0, 400.0))
                .color(t.danger),
        );
    }
    let clear = button(t, "condition-clear", "Clear Rule")
        .press_on_return()
        .tab_always(true)
        .px(8.0)
        .child(text("Clear").font(font(13.0, 500.0)).color(t.text))
        .on_press(|s: &mut App, tx: &mut Tx| {
            s.restyle(tx, |st| st.condition = None);
            dismiss(s, tx);
        });
    let apply = button(t, "condition-apply", "Apply Rule")
        .default_button()
        .tab_always(true)
        .px(14.0)
        .fill(t.accent)
        .child(text("Apply").font(font(13.0, 600.0)).color(t.on_accent))
        .on_press(App::apply_condition);
    panel(t)
        .key("conditional")
        .role("dialog")
        .label("Conditional Formatting")
        .anchored("format", Side::Bottom, Align::Center, 8.0)
        .modal_tx(true, dismiss)
        .focus_return("format")
        .child(
            body.child(swatches(app, t, p).key("palette").label("Rule Color"))
                .child(
                    row()
                        .w_full()
                        .child(clear)
                        .child(el().grow(1.0))
                        .child(apply),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Env, Key, Runtime, prefs::Prefs};

    #[test]
    fn only_color_arguments_and_their_if_results_are_links() {
        let input = r##"=IF(A1="Red";COLOR("Blå ""quote""";IF(B1="Blue";"Green";IF(C1;"#0123ff";"sky-400")));COLOR("Pink";"Blue"))"##;
        let colors = literals(input);
        assert_eq!(
            colors
                .iter()
                .map(|c| &input[c.span.clone()])
                .collect::<Vec<_>>(),
            [r#""Green""#, r##""#0123ff""##, r#""sky-400""#, r#""Blue""#]
        );
        assert!(literals(r#"=SELECT("Blue","Red","COLOR(""Green"")")"#).is_empty());
        assert!(literals(r#"=COLOR("Red", "Blue" & "Green")"#).is_empty());
        assert!(literals(r#"=COLOR(A1,"Green"#).is_empty());
        assert_eq!(literals(r#"=color(A1,"Red""#)[0].tint, Tint::Red);
    }

    fn table(input: &str) -> Runtime<App> {
        let mut rt = crate::build(|| App::with(Prefs::memory()))
            .headless_runtime((1180.0, 760.0), Env::new(false, 2.0));
        rt.window_focus(true);
        rt.frame(0.0);
        rt.update(|s, tx| {
            let mut sheet = crate::engine::Sheet::default();
            sheet.enter(Pos::new(0, 0), input);
            s.new_doc("", sheet, tx);
        });
        rt.frame(0.1);
        rt
    }

    fn click(rt: &mut Runtime<App>, keys: &[&str]) {
        for key in keys {
            rt.click(key);
            rt.frame(0.1);
        }
    }

    #[test]
    fn formula_link_in_a_draft_keeps_the_editor_and_escape_discards_it() {
        let source = r#"=COLOR(B1, IF(B1<0, "Red", "Green"))"#;
        let mut rt = table(source);
        click(&mut rt, &["bar", "formula-color-1", "tint-Blue"]);
        assert_eq!(rt.state.input.text, source.replace("Green", "Blue"));
        rt.update(|_, tx| assert_eq!(tx.focused(), Some("bar-input")));
        rt.key(Key::Escape.into());
        rt.frame(0.1);
        assert!(rt.state.editing.is_none());
        assert_eq!(rt.state.sheet().input(Pos::new(0, 0)), source);
    }

    #[test]
    fn one_undo_restores_reordered_lists_and_keeps_each_pick() {
        let first = r#"=SELECT(COLOR("A","Green"),COLOR("B","Green"))"#;
        let second = r#"=SELECT(COLOR("B","Blue"),COLOR("A","Green"))"#;
        let mut rt = table(first);
        let a = Pos::new(0, 0);
        let b = Pos::new(0, 1);
        rt.update(|s, tx| {
            s.change(tx, |sheet| {
                sheet.enter(b, second);
                sheet.choose(a, Some(&"B".into()));
                sheet.choose(b, Some(&"A".into()));
            });
            s.select(a, b);
        });
        rt.frame(0.1);
        click(&mut rt, &["formula-color-0", "more-colors", "tint-Sky 400"]);
        assert_eq!(
            rt.state.sheet().input(a),
            first.replacen("Green", "Sky 400", 1)
        );
        assert_eq!(
            rt.state.sheet().input(b),
            second.replace("Green", "Sky 400")
        );
        assert_eq!(rt.state.calc.display(rt.state.sheet(), a), "B");
        assert_eq!(rt.state.calc.display(rt.state.sheet(), b), "A");
        rt.update(|s, tx| s.undo(tx, false));
        assert_eq!(rt.state.sheet().input(a), first);
        assert_eq!(rt.state.sheet().input(b), second);
    }

    #[test]
    fn a_rule_accepts_percentages_and_rejects_non_numeric_edits() {
        let mut rt = table("42");
        let edit = |rt: &mut Runtime<App>, value: &str| {
            rt.update(|s, tx| assert!(s.command("conditional", tx)));
            rt.frame(0.1);
            rt.key(Key::Text(value.into()).into());
            rt.frame(0.1);
        };
        edit(&mut rt, "25%");
        click(
            &mut rt,
            &[
                "condition-ge",
                "more-colors",
                "tint-Sky 400",
                "condition-apply",
            ],
        );
        let rule = rt.state.style().condition.unwrap();
        assert_eq!(rule.value, 0.25);
        assert_eq!(rule.comparison, Comparison::GreaterEqual);
        assert_eq!(rule.tint.name(), "Sky 400");
        edit(&mut rt, "bad");
        rt.key(Key::Enter.into());
        rt.frame(0.1);
        assert!(rt.find("condition-error").is_some());
        rt.key(Key::Escape.into());
        rt.frame(0.1);
        assert!(rt.state.popover.is_none());
        assert_eq!(rt.state.style().condition.unwrap(), rule);
        rt.update(|s, tx| s.edit_condition(tx));
        rt.frame(0.1);
        click(&mut rt, &["condition-clear"]);
        assert!(rt.state.style().condition.is_none());
        rt.update(|s, tx| s.undo(tx, false));
        assert_eq!(rt.state.style().condition, Some(rule));
    }
}
