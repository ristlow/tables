//! The app as a person uses it: real keys and pointer events against a window with no screen.

use rune::prefs::Prefs;
use rune::{Env, GesturePhase, Key, KeyEvent, Mods, Runtime, WheelEvent};

use crate::app::App;
use crate::engine::Pos;
use crate::store::{self, Doc};

struct Window {
    rt: Runtime<App>,
}

fn pos(name: &str) -> Pos {
    let split = name.find(|c: char| c.is_ascii_digit()).unwrap();
    let col = name[..split]
        .bytes()
        .fold(0, |n, b| n * 26 + u32::from(b - b'A') + 1)
        - 1;
    Pos::new(col, name[split..].parse::<u32>().unwrap() - 1)
}

impl Window {
    fn open() -> Self {
        let app = crate::build(|| App::with(Prefs::memory()));
        let mut rt = app.headless_runtime((1180.0, 760.0), Env::new(false, 2.0));
        rt.use_clipboard(&rune::clipboard::memory());
        let mut w = Self { rt };
        w.frames(3);
        w
    }

    /// A window on a new, empty table.
    fn blank() -> Self {
        let mut w = Self::open();
        w.click("new");
        w
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.rt.frame(1.0 / 60.0);
        }
    }

    fn click(&mut self, key: &str) {
        self.rt.click(key);
        self.frames(2);
    }

    /// The middle of a cell in the window, whether or not it holds anything.
    fn at(&self, name: &str) -> (f32, f32) {
        let p = pos(name);
        let app = &self.rt.state;
        let [vx, vy, ..] = app.viewport;
        let [sx, sy] = app.scroll.get();
        let left: f32 = (0..p.col).map(|c| app.sheet().width(c)).sum();
        let x = vx + crate::grid::GUTTER + left + app.sheet().width(p.col) / 2.0 - sx;
        (
            x,
            vy + crate::grid::HEAD_H + (p.row as f32 + 0.5) * crate::grid::ROW_H - sy,
        )
    }

    fn click_cell(&mut self, name: &str) {
        self.drag(self.at(name), self.at(name));
    }

    fn drag(&mut self, from: (f32, f32), to: (f32, f32)) {
        self.rt.pointer_move(from.0, from.1);
        self.rt.pointer_down(from.0, from.1);
        self.frames(1);
        if from != to {
            for i in 1..=4 {
                let t = i as f32 / 4.0;
                self.rt
                    .pointer_move(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t);
                self.frames(1);
            }
        }
        self.rt.pointer_up(to.0, to.1);
        // Long enough that the next press isn't a double click.
        self.frames(40);
    }

    /// A trackpad scroll over an element: fingers land, move by each step, and lift, then the
    /// system coasts. Browsers send only the movement.
    fn trackpad(&mut self, key: &str, steps: &[(f32, f32)], phases: bool) {
        let (x, y) = self.rt.find(key).unwrap();
        self.rt.pointer_move(x, y);
        let send = |w: &mut Self, dx, dy, phase, momentum| {
            let mut ev = WheelEvent::new(dx, dy);
            ev = ev.phase(phase).momentum(momentum).precise(true);
            (ev.x, ev.y) = (x, y);
            w.rt.wheel_event(ev);
            w.frames(1);
        };
        if phases {
            send(self, 0.0, 0.0, GesturePhase::Began, false);
        }
        for (dx, dy) in steps {
            send(self, *dx, *dy, GesturePhase::Moved, false);
        }
        if phases {
            send(self, 0.0, 0.0, GesturePhase::Ended, false);
            let (dx, dy) = *steps.last().unwrap();
            send(self, 0.0, 0.0, GesturePhase::Began, true);
            send(self, dx, dy, GesturePhase::Moved, true);
            send(self, 0.0, 0.0, GesturePhase::Ended, true);
        }
        self.frames(40);
    }

    fn press(&mut self, key: Key, mods: Mods) {
        let mut event = KeyEvent::from(key);
        event.mods = mods;
        self.rt.key(event);
        self.frames(1);
    }

    fn cmd(&mut self, c: char) {
        self.press(Key::Command(c), Mods::CMD);
    }

    /// Types text a character at a time; `\n` is Return and `\t` is Tab.
    fn keys(&mut self, text: &str) {
        for c in text.chars() {
            match c {
                '\n' => self.press(Key::Enter, Mods::NONE),
                '\t' => self.press(Key::Tab, Mods::NONE),
                _ => self.press(Key::Text(c.to_string()), Mods::NONE),
            }
        }
    }

    /// A call from a local agent.
    #[cfg(unix)]
    fn agent(&mut self, tool: &str, args: serde_json::Value) -> Result<serde_json::Value, String> {
        let mut reply = Err("not run".into());
        self.rt
            .update(|app, tx| reply = crate::agent::call(app, tool, args, tx));
        self.frames(1);
        reply
    }

    fn input(&self, name: &str) -> &str {
        self.rt.state.sheet().input(pos(name))
    }

    fn shown(&self, name: &str) -> String {
        self.rt.state.calc.display(self.rt.state.sheet(), pos(name))
    }

    fn selected(&self) -> String {
        self.rt.state.sel().rect().to_string()
    }
}

#[test]
fn select_opens_on_an_empty_cell_click_and_double_click_edits_the_formula() {
    let mut w = Window::blank();
    w.rt.window_focus(true);
    let formula = "=SELECT(\"Todo\",\"Done\")";
    w.keys(formula);
    w.keys("\n");
    let (x, y) = w.at("A1");
    w.rt.pointer_move(x, y);
    w.rt.pointer_down(x, y);
    w.frames(1);
    w.rt.pointer_up(x, y);
    w.frames(2);
    assert!(w.rt.state.picking());
    assert!(w.rt.find("choices").is_some());
    w.rt.update(|_, tx| assert_eq!(tx.focused(), Some("cell-input")));
    let frame = w.rt.frame_snapshot(1.0 / 60.0);
    assert!(
        frame
            .snapshot
            .commands
            .iter()
            .any(|cmd| matches!(cmd, rune::PaintCommand::Caret { .. }))
    );
    w.rt.pointer_down(x, y);
    w.frames(1);
    w.rt.pointer_up(x, y);
    w.frames(2);
    assert!(!w.rt.state.picking());
    assert_eq!(w.rt.state.input.text, formula);
    assert!(w.rt.find("choices").is_none());
    w.press(Key::Escape, Mods::NONE);
    w.frames(40);
    w.drag(w.at("A1"), w.at("B2"));
    assert_eq!(w.selected(), "A1:B2");
    assert!(!w.rt.state.picking());
}

#[test]
fn select_keeps_its_arrow_while_filtering_and_closes_without_picking() {
    let mut w = Window::blank();
    w.keys("=SELECT(\"Todo\",\"Done\")\n");
    let arrow = w.rt.find("pick-A1").unwrap();
    w.click_cell("A1");
    assert_eq!(w.rt.find("pick-A1"), Some(arrow));
    w.keys("do\n");
    assert_eq!(w.shown("A1"), "Done");
    w.click_cell("A1");
    assert!(w.rt.state.editing.is_none());
    w.click("pick-A1");
    w.keys("a long query that doesn't match");
    assert_eq!(w.rt.find("pick-A1"), Some(arrow));
    w.click("pick-A1");
    assert!(w.rt.state.editing.is_none());
    assert_eq!(w.shown("A1"), "Done");
    w.press(Key::Function(2), Mods::NONE);
    assert!(w.rt.find("pick-A1").is_none());
}

#[test]
fn select_filters_and_commits_only_an_option() {
    let mut w = Window::blank();
    w.keys("=select(\"Todo\",\"Doing\",\"Done\")\n");
    let formula = "=SELECT(\"Todo\",\"Doing\",\"Done\")";
    assert_eq!(w.input("A1"), formula);
    assert_eq!(w.shown("A1"), "");
    w.click("pick-A1");
    assert!(w.rt.state.picking());
    assert_eq!(w.selected(), "A1");
    w.keys("dOn");
    assert_eq!(w.rt.state.input.text, "dOn");
    w.keys("\n");
    assert_eq!(w.shown("A1"), "Done");
    assert_eq!(w.input("A1"), formula);
    w.keys("xyz\n");
    assert_eq!(w.shown("A1"), "Done");
    w.press(Key::Escape, Mods::NONE);
    assert!(!w.rt.state.picking());
    w.keys("to\n");
    assert_eq!(w.shown("A1"), "Todo");
    w.cmd('z');
    assert_eq!(w.shown("A1"), "Done");
    w.press(Key::Backspace, Mods::NONE);
    assert_eq!(w.shown("A1"), "");
    assert_eq!(w.input("A1"), formula);
    w.press(Key::Function(2), Mods::NONE);
    assert_eq!(w.rt.state.input.text, formula);
}

#[test]
fn select_prefers_an_exact_match_without_reordering_the_list() {
    let mut w = Window::blank();
    w.keys("=sel");
    w.click("fn-SELECT");
    w.keys("\"Not done\",\"Done soon\",\"Done\")\n");
    w.click_cell("A1");
    w.keys("done\n");
    assert_eq!(w.shown("A1"), "Done");
    w.keys("n\n");
    assert_eq!(w.shown("A1"), "Not done");
    w.cmd('z');
    assert_eq!(w.shown("A1"), "Done");
    w.cmd('y');
    assert_eq!(w.shown("A1"), "Not done");
}

#[test]
fn select_leaves_the_formula_alone_when_focus_moves() {
    let mut w = Window::blank();
    let formula = "=SELECT(\"Red\",\"Green\")";
    w.keys(formula);
    w.keys("\n");
    w.click("pick-A1");
    w.keys("gr");
    w.click("bar");
    assert_eq!(w.rt.state.input.text, formula);
    w.keys("\n");
    w.click("pick-A1");
    w.keys("red");
    w.click_cell("D2");
    assert!(!w.rt.state.picking());
    assert_eq!(w.selected(), "D2");
    assert_eq!(w.input("A1"), formula);
    assert_eq!(w.shown("A1"), "");
}

#[test]
fn select_scrolls_to_the_highlight_and_filters_a_long_list() {
    let mut w = Window::blank();
    w.rt.update(|s, tx| {
        s.change(tx, |sheet| {
            for r in 0..400 {
                sheet.enter(Pos::new(0, r), &format!("Item {r}"));
            }
            sheet.enter(pos("B1"), "=SELECT(A:A)");
        })
    });
    w.frames(3);
    w.click("pick-B1");
    w.press(Key::Up, Mods::NONE);
    w.frames(30);
    assert!(w.rt.find("select-option-399").is_some());
    w.keys("\n");
    assert_eq!(w.shown("B1"), "Item 399");
    w.keys(" ");
    w.frames(30);
    assert!(w.rt.find("select-option-399").is_some());
    w.keys("item 2");
    w.frames(30);
    w.click("select-option-2");
    assert_eq!(w.shown("B1"), "Item 2");
}

#[test]
fn select_checks_the_whole_paste_and_copies_the_picked_value() {
    let mut w = Window::blank();
    let formula = r#"=SELECT("Red","Green")"#;
    w.keys(formula);
    w.keys("\n");
    w.click_cell("A1");
    assert!(w.rt.state.picking());
    w.cmd('c');
    assert!(!w.rt.state.picking());
    let text = w.rt.state.clip.as_ref().unwrap().text.clone();
    w.click_cell("B1");
    w.rt.paste(&text);
    w.frames(2);
    assert_eq!(w.input("B1"), formula);

    w.click_cell("A1");
    w.rt.paste("Green\tBlue");
    w.frames(2);
    assert!(w.rt.state.picking());
    assert_eq!(w.selected(), "B1");
    assert_eq!(w.shown("A1"), "");
    w.press(Key::Escape, Mods::NONE);
    w.click_cell("A1");
    w.rt.paste("Green\tRed");
    w.frames(2);
    assert_eq!(w.shown("A1"), "Green");
    assert_eq!(w.shown("B1"), "Red");
    w.cmd('c');
    w.click_cell("A2");
    w.rt.paste("Green\tRed");
    w.frames(2);
    assert_eq!(w.input("A2"), formula);
    assert_eq!(w.shown("A2"), "Green");
    w.click_cell("B2");
    w.keys("g\t");
    assert_eq!(w.selected(), "C2");
    assert_eq!(w.shown("B2"), "Green");
    assert_eq!(w.shown("B1"), "Red");
}

#[test]
fn select_checks_lists_against_the_same_paste_in_dependency_order() {
    let mut w = Window::blank();
    w.keys("=SELECT(B1)\t=SELECT(C1)\tRed\n");
    w.click_cell("A1");
    w.rt.paste("Blue\tBlue\tBlue");
    w.frames(2);
    assert_eq!(w.shown("A1"), "Blue");
    assert_eq!(w.shown("B1"), "Blue");
    assert_eq!(w.input("B1"), "=SELECT(C1)");
    w.click_cell("A1");
    w.rt.paste("Blue\tGreen\tGreen");
    w.frames(2);
    assert!(w.rt.state.picking());
    assert_eq!(w.selected(), "A1");
    assert_eq!(w.shown("B1"), "Blue");
    assert_eq!(w.shown("C1"), "Blue");
    w.keys("unknown\t");
    assert!(!w.rt.state.picking());
    assert_eq!(w.shown("A1"), "Blue");
    assert_eq!(w.selected(), "B1");
    w.cmd('z');
    assert_eq!(w.shown("A1"), "");
    assert_eq!(w.shown("C1"), "Red");
}

#[test]
fn pasting_an_option_that_looks_like_a_formula_keeps_the_dropdown() {
    let mut w = Window::blank();
    let formula = r#"=SELECT("=A1","Other")"#;
    w.keys(formula);
    w.keys("\n");
    w.click_cell("A1");
    w.rt.paste("=A1");
    w.frames(2);
    assert_eq!(w.input("A1"), formula);
    assert_eq!(w.shown("A1"), "=A1");
    w.rt.paste("=1+2");
    w.frames(2);
    assert_eq!(w.shown("A1"), "3");
}

#[test]
fn select_reopens_with_its_formula_and_choice() {
    let mut w = Window::blank();
    w.keys("Plum\nApricot\nPear\n");
    w.click_cell("B1");
    w.keys("=select(");
    w.drag(w.at("A1"), w.at("A3"));
    w.keys(")\n");
    w.click_cell("B1");
    assert!(w.rt.state.picking());
    w.press(Key::Down, Mods::NONE);
    w.keys("\n");
    assert_eq!(w.shown("B1"), "Apricot");
    w.click("pick-B1");
    w.click("select-option-2");
    assert_eq!(w.shown("B1"), "Pear");
    let saved = store::Saved::of(w.rt.state.doc()).json();
    let sheet = store::Saved::parse(&saved).unwrap().sheet();
    assert_eq!(sheet, *w.rt.state.sheet());
    assert_eq!(sheet.input(pos("B1")), "=SELECT(A1:A3)");
    w.click_cell("A3");
    w.keys("Grape\n");
    assert_eq!(w.shown("B1"), "Pear");
    assert!(w.rt.state.calc.choices(pos("B1")).unwrap().missing);
    w.click_cell("B1");
    assert!(w.rt.find("error").is_some());
    w.click("pick-B1");
    w.click("select-option-2");
    assert_eq!(w.shown("B1"), "Grape");
    assert!(w.rt.find("error").is_none());
}

#[test]
fn a_table_fills_in_from_the_keyboard_alone() {
    let mut w = Window::blank();
    w.keys("Item\tCost\nTea\t$4.50\nCake\t$6\nTotal\t=sum(b2:b3\n");
    assert_eq!(w.input("B4"), "=SUM(B2:B3)");
    assert_eq!(w.shown("B4"), "$10.50");
    // Return went back to the column the row began in.
    assert_eq!(w.selected(), "A5");
}

#[test]
fn return_completes_the_usual_function_first() {
    for (typed, name) in [("=su", "SUM"), ("=co", "COUNT"), ("=sub", "SUBSTITUTE")] {
        let mut w = Window::blank();
        w.keys(typed);
        w.keys("\n");
        assert_eq!(w.rt.state.input.text, format!("={name}("));
    }
}

#[test]
fn formula_references_match_their_outlines_in_both_editors() {
    let mut w = Window::blank();
    w.click_cell("A6");
    let formula = r#"=IF(C2="Æble A1",SUM($A$1:B3),$C$2)"#;
    w.keys(formula);
    let t = crate::theme::theme(false);
    let colored = |w: &mut Window, key: &str| {
        w.rt.frame_snapshot(0.0)
            .snapshot
            .commands
            .into_iter()
            .filter_map(|cmd| {
                if let rune::PaintCommand::Text(run) = cmd
                    && run.key.as_deref() == Some(key)
                    && run.color != t.text
                {
                    Some((run.display[run.bytes].to_string(), run.color))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
    };
    let mut expected = vec![
        ("C2".to_string(), t.reference(0)),
        ("$A$1:B3".to_string(), t.reference(1)),
        ("$C$2".to_string(), t.reference(0)),
    ];
    assert_eq!(colored(&mut w, "cell-input"), expected);
    assert_eq!(colored(&mut w, "bar"), expected);
    let outlines: Vec<_> =
        w.rt.elements()
            .into_iter()
            .filter(|el| el.key.as_deref().is_some_and(|k| k.starts_with("ref-")))
            .filter_map(|el| el.border_color)
            .collect();
    assert_eq!(outlines, [t.reference(0), t.reference(1)]);
    w.click("bar");
    assert_eq!(colored(&mut w, "bar-input"), expected);
    w.keys("+");
    w.drag(w.at("D1"), w.at("D4"));
    w.press(Key::Function(4), Mods::NONE);
    expected.push(("$D$1:$D$4".to_string(), t.reference(2)));
    assert_eq!(colored(&mut w, "bar-input"), expected);
    w.keys("\n");
    assert_eq!(w.input("A6"), format!("{formula}+$D$1:$D$4"));
    w.click_cell("A6");
    assert!(colored(&mut w, "bar").is_empty());
}

#[test]
fn dropdown_filters_and_plain_text_leave_formula_editing_off() {
    let mut w = Window::blank();
    w.keys("=SELECT(B1:B2,\"=A1\")\n");
    w.click_cell("A1");
    w.keys("=A1");
    assert!(w.rt.state.picking());
    assert!(w.rt.find("ref-0").is_none());
    w.press(Key::Escape, Mods::NONE);
    w.click_cell("C1");
    w.rt.update(|s, tx| {
        s.command("text", tx);
    });
    w.keys("=a1");
    assert!(w.rt.find("ref-0").is_none());
    w.press(Key::Function(4), Mods::NONE);
    w.keys("+su");
    assert!(w.rt.state.completions().is_empty());
    w.keys("m(\n");
    assert_eq!(w.input("C1"), "=a1+sum(");
}

#[test]
fn function_names_are_only_completed_outside_quotes() {
    let mut w = Window::blank();
    let formula = r#"=SELECT("A", "A", "B")"#;
    w.keys(formula);
    w.press(Key::Function(2), Mods::NONE);
    let caret = formula.rfind('A').unwrap() + 1;
    for _ in caret..formula.len() {
        w.press(Key::Left, Mods::NONE);
    }
    assert_eq!(w.rt.state.input.range().1, caret);
    assert!(w.rt.find("completions").is_none());
    w.keys("\n");
    assert_eq!(w.input("A1"), formula);

    w.click("bar");
    w.keys(r#"=IF(TRUE, "Say ""A"#);
    assert!(w.rt.find("completions").is_none());
    w.keys(r#"""", A"#);
    assert!(w.rt.find("fn-AVERAGE").is_some());
    w.keys("\t");
    assert_eq!(w.rt.state.input.text, r#"=IF(TRUE, "Say ""A""", AVERAGE("#);
}

#[test]
fn operators_in_quoted_text_do_not_start_a_reference() {
    let mut w = Window::blank();
    w.keys(r#"=SELECT("A+"#);
    w.press(Key::Right, Mods::NONE);
    assert_eq!(w.rt.state.input.text, r#"=SELECT("A+"#);
}

#[test]
fn pressing_cells_while_writing_a_formula_names_them() {
    let mut w = Window::blank();
    w.keys("2\n3\n4\n=sum(");
    w.drag(w.at("A1"), w.at("A3"));
    w.keys(")*");
    w.click_cell("A2");
    // Another press replaces the reference just written.
    w.click_cell("A3");
    w.keys("\n");
    assert_eq!(
        (w.input("A4"), w.shown("A4").as_str()),
        ("=SUM(A1:A3)*A3", "36")
    );
    // With no formula waiting for a cell, a press finishes the entry and selects.
    w.keys("5");
    w.click_cell("C2");
    assert_eq!((w.input("A5"), w.selected().as_str()), ("5", "C2"));
}

#[test]
fn escape_and_undo_give_back_what_was_there() {
    let mut w = Window::blank();
    w.keys("one\n");
    w.click_cell("A1");
    w.keys("two");
    w.press(Key::Escape, Mods::NONE);
    assert!(w.rt.find("table-budget").is_some());
    assert_eq!(w.input("A1"), "one");
    w.keys("two\n");
    w.cmd('z');
    assert_eq!(w.input("A1"), "one");
    w.press(
        Key::Command('z'),
        Mods {
            shift: true,
            ..Mods::CMD
        },
    );
    assert_eq!(w.input("A1"), "two");
}

#[test]
fn a_copied_formula_follows_its_new_place_and_a_cut_one_does_not() {
    let mut w = Window::blank();
    w.keys("1\t10\t=A1+$B$1\n2\n");
    w.click_cell("C1");
    w.cmd('c');
    w.click_cell("C2");
    w.cmd('v');
    w.frames(2);
    assert_eq!((w.input("C2"), w.shown("C2").as_str()), ("=A2+$B$1", "12"));
    w.cmd('x');
    w.click_cell("E5");
    w.cmd('v');
    w.frames(2);
    assert_eq!((w.input("C2"), w.input("E5")), ("", "=A2+$B$1"));
}

#[test]
fn rows_from_another_app_paste_as_cells() {
    let mut w = Window::blank();
    w.click_cell("B2");
    w.rt.paste("Name\tPaid\r\nSam\t$12\r\n");
    w.frames(2);
    assert_eq!(
        (
            w.input("B2"),
            w.input("C2"),
            w.input("B3"),
            w.shown("C3").as_str()
        ),
        ("Name", "Paid", "Sam", "$12.00")
    );
    assert_eq!(w.selected(), "B2:C3");
}

#[test]
fn the_grid_headers_leave_the_outline_and_fill_handle_whole() {
    use crate::grid::{GUTTER, HEAD_H, ROW_H, SCROLLER};

    let mut w = Window::blank();
    w.keys("=SELECT(\"Todo\",\"Done\")\n");
    w.press(Key::Up, Mods::NONE);
    // The test window draws two pixels per point. Compare all four edges to the
    // right edge, which is clear of the row and column headers.
    let px = |points: f32| (points * 2.0) as usize;
    let (left, top) = (px(GUTTER), px(HEAD_H));
    let right = left + px(w.rt.state.sheet().width(0));
    let bottom = top + px(ROW_H);
    let (x, y) = ((left + right) / 2, (top + bottom) / 2);
    let check = |w: &mut Window| {
        let image = w.rt.capture_subtree_pixels(SCROLLER).unwrap();
        let (width, _, rgba) = image.to_rgba().unwrap();
        let pixel = |x: usize, y: usize| {
            let i = (y * width as usize + x) * 4;
            &rgba[i..i + 4]
        };
        let accent = pixel(right - 1, y);
        assert_eq!(pixel(left, top), accent);
        assert_eq!(pixel(right - 1, top), accent);
        assert_eq!(pixel(left, bottom - 1), accent);
        for i in 0..px(1.0) {
            assert_eq!(pixel(left + i, y), accent);
            assert_eq!(pixel(right - 1 - i, y), accent);
            assert_eq!(pixel(x, top + i), accent);
            assert_eq!(pixel(x, bottom - 1 - i), accent);
        }
        assert_ne!(pixel(x, top + px(1.0)), accent);
        if w.rt.state.editing.is_none() {
            assert_eq!(pixel(right - 2, bottom + 1), accent);
        }
    };
    for pinned in [false, true] {
        if pinned {
            w.rt.update(|s, tx| {
                s.command("header", tx);
            });
            w.frames(2);
        }
        check(&mut w);
        w.click_cell("A1");
        assert!(w.rt.state.picking());
        check(&mut w);
        w.press(Key::Escape, Mods::NONE);
    }
}

#[test]
fn dragging_the_fill_handle_continues_a_series() {
    let mut w = Window::blank();
    w.keys("10\n20\n");
    w.drag(w.at("A1"), w.at("A2"));
    let handle = w.rt.find("fill-handle").unwrap();
    w.drag(handle, w.at("A5"));
    assert_eq!(
        (w.shown("A3"), w.shown("A5"), w.shown("A6")),
        ("30".into(), "50".into(), String::new())
    );
    assert_eq!(w.selected(), "A1:A5");
    w.cmd('z');
    assert_eq!((w.input("A2"), w.input("A3")), ("20", ""));
}

#[test]
fn the_fill_handle_on_a_kept_header_row_drags_from_below_the_header() {
    let mut w = Window::blank();
    w.keys("Monday\n");
    w.rt.update(|app, tx| {
        app.command("header", tx);
    });
    w.frames(2);
    w.click_cell("A1");
    // The lower part of the dot, which hangs below the header over row 2.
    let (x, y) = w.rt.find("fill-handle").unwrap();
    w.drag((x, y + 4.0), w.at("A3"));
    assert_eq!(
        (w.shown("A2"), w.shown("A3")),
        ("Tuesday".into(), "Wednesday".into())
    );
}

#[test]
fn a_column_drags_wider_and_undoes_in_one_step() {
    let mut w = Window::blank();
    let before = w.rt.state.sheet().width(0);
    let (x, y) = w.rt.find("resize-0").unwrap();
    w.drag((x, y), (x + 60.0, y));
    assert_eq!(w.rt.state.sheet().width(0), before + 60.0);
    w.cmd('z');
    assert_eq!(w.rt.state.sheet().width(0), before);
}

#[test]
fn a_menu_command_and_a_colour_apply_to_the_whole_selection() {
    let mut w = Window::blank();
    w.keys("0.5\n0.25\n");
    w.drag(w.at("A1"), w.at("A2"));
    w.click("format");
    if rune::popup_menu_supported() {
        w.rt.resolve_popup(Some("percent")).unwrap();
    } else {
        w.click("menu-item-percent");
    }
    w.frames(2);
    assert_eq!((w.shown("A1"), w.shown("A2")), ("50%".into(), "25%".into()));
    w.click("fill-color");
    w.click("tint-Green");
    let fill = |n| w.rt.state.sheet().style(pos(n)).fill;
    assert_eq!(
        (fill("A1"), fill("A2"), fill("A3")),
        (
            Some(crate::engine::Tint::Green),
            Some(crate::engine::Tint::Green),
            None
        )
    );
}

#[test]
fn hovering_more_offers_tailwind_colours_that_save_by_name() {
    let mut w = Window::blank();
    w.keys("Sky\n");
    w.click_cell("A1");
    w.click("fill-color");
    assert!(w.rt.find("tint-Sky 400").is_none());
    let (x, y) = w.rt.find("more-colors").unwrap();
    w.rt.pointer_move(x, y);
    w.frames(2);
    w.click("tint-Sky 400");
    assert_eq!(w.rt.state.popover, None);
    let fill = w.rt.state.sheet().style(pos("A1")).fill.unwrap();
    assert_eq!(fill.fixed(), Some(0x00BCFF));

    let saved = store::Saved::of(w.rt.state.doc()).json();
    assert!(saved.contains(r#""fill":"Sky 400""#), "{saved}");
    let back = store::Saved::parse(&saved).unwrap().sheet();
    assert_eq!(back.style(pos("A1")).fill, Some(fill));
}

#[test]
fn selected_columns_sort_by_any_one_of_them() {
    let mut w = Window::blank();
    let rows = "Item\tCost\tTwice\tNote\n\
                Tent\t45\t=B2*2\tn1\n\
                Stove\t300\t=B3*2\tn2\n\
                Lamp\t120\t=B4*2\tn3\n\
                Total\t=SUM(B2:B4)\t\t";
    w.rt.update(|app, tx| {
        app.paste(rows, tx);
        app.command("header", tx);
    });
    let column = |w: &Window, c: &str| {
        (1..=5)
            .map(|r| w.shown(&format!("{c}{r}")))
            .collect::<Vec<_>>()
    };
    let sort = |w: &mut Window, id: &str| {
        w.click("more");
        w.rt.resolve_popup(Some(id)).unwrap();
        w.frames(2);
    };
    // Whole columns, starting the drag in A.
    let (a, c) = (w.rt.find("col-0").unwrap(), w.rt.find("col-2").unwrap());
    w.drag(a, c);
    sort(&mut w, "sort-down:1");
    assert_eq!(column(&w, "A"), ["Item", "Stove", "Lamp", "Tent", "Total"]);
    assert_eq!(column(&w, "B"), ["Cost", "300", "120", "45", "465"]);
    assert_eq!(column(&w, "C")[1..4], ["600", "240", "90"]);
    // What isn't selected stays.
    assert_eq!(column(&w, "D")[1..4], ["n1", "n2", "n3"]);

    w.drag(w.at("A2"), w.at("C4"));
    sort(&mut w, "sort-up:1");
    assert_eq!(column(&w, "A")[1..4], ["Tent", "Lamp", "Stove"]);
    w.cmd('z');
    assert_eq!(column(&w, "A")[1..4], ["Stove", "Lamp", "Tent"]);
}

#[test]
fn a_far_cell_is_scrolled_to_and_drawn() {
    let mut w = Window::blank();
    for _ in 0..3 {
        w.press(Key::Down, Mods::CMD);
    }
    w.keys("end");
    w.press(Key::Tab, Mods::NONE);
    w.frames(3);
    let name = Pos::new(0, w.rt.state.sel().active.row).to_string();
    assert_eq!(w.input(&name), "end");
    let (_, y) = w.rt.find(&name).expect("the cell is on screen");
    assert!((100.0..760.0).contains(&y), "drawn at {y}");
    // The wheel brings the top back.
    let (x, y) = (700.0, 400.0);
    w.rt.pointer_move(x, y);
    for _ in 0..40 {
        w.rt.wheel(x, y, 2000.0);
        w.frames(1);
    }
    w.frames(60);
    w.click_cell("B2");
    assert_eq!(w.selected(), "B2");
}

#[test]
fn switching_tables_keeps_an_unfinished_entry_and_its_undo() {
    let mut w = Window::blank();
    w.keys("draft");
    w.click("table-budget");
    assert_eq!(w.rt.state.doc().title, "Monthly Budget");
    let id = w.rt.state.docs[0].id.clone();
    w.click(&format!("table-{id}"));
    assert_eq!(w.input("A1"), "draft");
    w.cmd('z');
    assert_eq!(w.input("A1"), "");
}

#[test]
fn renaming_updates_the_list_and_search_finds_it_by_its_cells() {
    let mut w = Window::blank();
    w.keys("quokka\n");
    w.click("title");
    w.keys("Zoo\n");
    assert_eq!(w.rt.state.docs[0].title, "Zoo");
    w.click("search");
    w.keys("quok");
    let found: Vec<&str> = w.rt.state.listed().map(|d| d.title.as_str()).collect();
    assert_eq!(found, ["Zoo"]);
}

#[test]
fn clicking_the_name_selects_it_and_a_second_click_places_the_caret() {
    let mut w = Window::open();
    assert_eq!(w.rt.state.doc().title, "Monthly Budget");
    w.click("title");
    w.keys("Trip");
    assert_eq!(w.rt.state.title.text, "Trip");
    // Inside the name already being edited, a click puts the caret among its letters.
    w.click("title");
    w.keys("s\n");
    let title = &w.rt.state.doc().title;
    assert_eq!(
        (title.len(), title.replacen('s', "", 1).as_str()),
        (5, "Trip")
    );
}

#[test]
fn the_list_previews_what_formulas_in_the_first_column_show() {
    let mut w = Window::blank();
    w.keys("=C1\t\tBench press\n");
    let id = w.rt.state.docs[0].id.clone();
    let label = |w: &Window| {
        w.rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(&format!("table-{id}")))
            .and_then(|e| e.label)
            .unwrap()
    };
    assert_eq!(label(&w), "Untitled, Bench press");
    // Off screen, the table has no results of its own until it's opened.
    w.click("table-budget");
    assert_eq!(label(&w), "Untitled, Bench press");
}

#[test]
fn a_saved_table_opens_as_it_was() {
    let mut prefs = Prefs::memory();
    let mut w = Window::open();
    w.click_cell("C3");
    w.keys("$500\n");
    let doc = w.rt.state.doc();
    store::save(&mut prefs, doc);
    store::save_ids(&mut prefs, std::slice::from_ref(doc));
    let back: Vec<Doc> = store::load(&prefs).unwrap();
    assert_eq!((back.len(), back[0].title.as_str()), (1, "Monthly Budget"));
    assert!(back[0].sheet == doc.sheet);
}

#[test]
fn a_long_swipe_deletes_and_undo_puts_the_table_back() {
    for phases in [true, false] {
        let mut w = Window::open();
        let ids =
            |w: &Window| -> Vec<String> { w.rt.state.docs.iter().map(|d| d.id.clone()).collect() };
        let before = ids(&w);
        // Past the buttons, but not far enough to delete, which Notes takes about 3/4 of the row.
        w.trackpad("row-of-trip", &[(-40.0, 2.0); 4], phases);
        assert!(w.rt.state.swipe.is_open("trip") && ids(&w) == before);
        assert!(w.rt.take_haptics().is_empty());
        // Further, and the open table goes, with the next one opening in its place. A trackpad
        // taps once as the swipe gets far enough.
        w.trackpad("row-of-budget", &[(-60.0, 0.0); 4], phases);
        assert_eq!(w.rt.take_haptics().len(), 1);
        assert_eq!(ids(&w), ["trip", "mortgage", "books"]);
        assert_eq!(w.rt.state.doc().id, "trip");
        assert!(!w.rt.state.swipe.is_open("trip"));
        w.cmd('z');
        assert_eq!(ids(&w), before);
        assert_eq!(w.rt.state.doc().title, "Monthly Budget");
        // A press on an uncovered Delete still deletes too.
        w.trackpad("row-of-books", &[(-30.0, 0.0); 4], phases);
        w.click("Delete-books");
        assert_eq!(ids(&w), ["budget", "trip", "mortgage"]);
    }
}

#[test]
fn recently_deleted_keeps_tables_to_recover_or_delete_for_good() {
    let mut w = Window::open();
    for id in ["trip", "books"] {
        w.trackpad(&format!("row-of-{id}"), &[(-30.0, 0.0); 4], true);
        w.click(&format!("Delete-{id}"));
    }
    // An edit after deleting is what Undo takes back first.
    w.click_cell("A1");
    w.keys("x\n");
    w.cmd('z');
    assert!(w.rt.state.docs.iter().all(|d| d.id != "trip"));

    w.click("recently-deleted");
    let listed =
        |w: &Window| -> Vec<String> { w.rt.state.listed().map(|d| d.id.clone()).collect() };
    assert_eq!(listed(&w), ["books", "trip"]);
    assert!(w.rt.find("table-budget").is_none());
    // Here a long swipe only uncovers, since deleting is for good.
    w.trackpad("row-of-trip", &[(-60.0, 0.0); 4], true);
    assert!(w.rt.state.swipe.is_open("trip") && listed(&w).len() == 2);
    w.click("Recover-trip");
    assert_eq!(listed(&w), ["books"]);
    w.press(Key::Escape, Mods::NONE);
    assert!(w.rt.find("table-budget").is_some());
    let ids: Vec<&str> = w.rt.state.docs.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids, ["budget", "trip", "mortgage"]);

    w.click("recently-deleted");
    w.trackpad("row-of-books", &[(-30.0, 0.0); 4], true);
    w.click("Delete-books");
    assert!(w.rt.state.deleted.is_empty() && !w.rt.state.showing_deleted);
    assert!(w.rt.find("recently-deleted").is_none());
    assert!(w.rt.state.prefs.get::<String>("table.books").is_none());
}

#[test]
fn a_deleted_table_is_kept_for_thirty_days() {
    let mut prefs = Prefs::memory();
    let now = 100 * store::KEEP_MS;
    let day = 86_400_000;
    let mut deleted = Vec::new();
    for (id, days) in [("old", 30), ("recent", 29)] {
        let doc = Doc::new(id.into(), id.into(), 0, Default::default());
        store::save(&mut prefs, &doc);
        deleted.push(store::Deleted {
            doc,
            at: now - days * day,
        });
    }
    store::save_deleted(&mut prefs, &deleted);
    let kept = store::load_deleted(&mut prefs, now);
    let kept: Vec<&str> = kept.iter().map(|d| d.doc.id.as_str()).collect();
    assert_eq!(kept, ["recent"]);
    assert!(prefs.get::<String>("table.old").is_none());
    assert_eq!(store::load_deleted(&mut prefs, now).len(), 1);
}

#[test]
fn a_small_swipe_a_scroll_or_a_press_leaves_the_list_closed() {
    let mut w = Window::open();
    w.trackpad("row-of-trip", &[(-3.0, 0.0); 5], true);
    assert!(!w.rt.state.swipe.is_open("trip"));
    w.trackpad("row-of-trip", &[(-20.0, -40.0); 5], true);
    assert!(!w.rt.state.swipe.is_open("trip"));
    w.trackpad("row-of-trip", &[(-30.0, 0.0); 4], true);
    // Pressing the uncovered row covers it again without opening the table.
    w.click("table-trip");
    assert!(!w.rt.state.swipe.is_open("trip"));
    assert_eq!(w.rt.state.doc().title, "Monthly Budget");
    // Swiping back closes it too.
    w.trackpad("row-of-trip", &[(-30.0, 0.0); 4], true);
    w.trackpad("row-of-trip", &[(30.0, 0.0); 4], true);
    assert!(!w.rt.state.swipe.is_open("trip"));
}

#[cfg(unix)]
mod agent {
    use serde_json::json;

    use super::*;
    use crate::engine::Rect;

    fn blank_table() -> (Window, String) {
        let w = Window::blank();
        let id = w.rt.state.doc().id.clone();
        (w, id)
    }

    #[test]
    fn controls_survive_edits_undo_and_save_without_changing_their_types() {
        let (mut w, id) = blank_table();
        let options = r#"=SELECT(COLOR("Print","Blue"),COLOR("Post","Orange"))"#;
        let choice = |name| json!({"formula":options, "choice":name});
        let write = |rows| json!({"table":id, "start":"A1", "rows":rows});
        w.agent(
            "write_cells",
            write(json!([
                [choice("Print"), {"formula":"=CHECKBOX()", "choice":true}, 112,
                    "=COLOR(BAR(C1,100),IF(C1>100,\"Red\",\"Green\"))"],
                [choice("Post"), "=CHECKBOX()", "=COUNTIF(B1:B2,TRUE)", "=D1*100"]
            ])),
        )
        .unwrap();
        w.agent(
            "format_cells",
            json!({"table":id,"range":"C1:C2","condition":{
                "comparison":"Greater","value":100,"tint":"Red"
            }}),
        )
        .unwrap();
        let read = w
            .agent("read_table", json!({"table":id,"styles":true}))
            .unwrap();
        assert_eq!(read["option_colors"]["A1:A2"], json!(["Blue", "Orange"]));
        assert_eq!(
            read["computed_colors"],
            json!({"A1":"Blue","A2":"Orange","C1":"Red","D1":"Red"})
        );
        assert_eq!(read["rows"][0], json!(["Print", "TRUE", "112", "112%"]));
        assert_eq!(w.shown("D2"), "112");
        w.click("check-B2");
        assert_eq!(w.shown("C2"), "2");
        w.keys(" ");
        assert_eq!(w.shown("C2"), "1");
        w.cmd('z');
        assert_eq!(w.input("B2"), "=CHECKBOX()");
        assert_eq!(w.shown("C2"), "2");
        let err = w
            .agent("write_cells", write(json!([["Post", "maybe"]])))
            .unwrap_err();
        assert!(err.contains("checkbox") && err.contains("B1"));
        assert_eq!(w.shown("A1"), "Print");
        w.agent("write_cells", write(json!([[null, ""]]))).unwrap();
        assert_eq!(w.shown("B1"), "FALSE");
        w.agent(
            "update_table",
            json!({"table":id, "frozen_columns":1, "filters":{"B":true}}),
        )
        .unwrap();
        let saved = store::Saved::of(w.rt.state.doc()).json();
        assert_eq!(
            store::Saved::parse(&saved).unwrap().sheet(),
            *w.rt.state.sheet()
        );
    }

    #[test]
    fn filtering_preserves_addresses_and_only_edits_the_visible_rows() {
        let (mut w, id) = blank_table();
        w.agent(
            "write_cells",
            json!({"table":id,"start":"A1","rows":[
                ["Task","Group","Cost"], ["Type","Print",4], ["Ship","Post",7], ["Edit","Print",2],
                ["Total", null, "=SUM(C2:C4)"]
            ]}),
        )
        .unwrap();
        w.agent("update_table", json!({"table":id, "header":true}))
            .unwrap();
        w.rt.window_focus(true);
        w.click("filter-1");
        w.rt.update(|_, tx| assert_eq!(tx.focused(), Some("filter-search")));
        w.keys("print\n");
        assert_eq!(w.rt.state.rows.at(2), 3);
        assert!(w.rt.find("row-2").is_none());
        let shot = w.agent("screenshot_table", json!({"table":id})).unwrap();
        assert_eq!(shot["visible_rows"], json!([1, 2, 4]));
        let read = w.agent("read_table", json!({"table":id})).unwrap();
        assert_eq!(read["hidden_rows"], json!([3, 5]));
        assert_eq!(w.rt.state.rows.data_count, 3);
        w.rt.update(|s, _| s.select(pos("C2"), pos("C4")));
        w.rt.update(|s, tx| {
            s.command("sum", tx);
        });
        assert_eq!(w.shown("C5"), "13");
        assert_eq!(w.shown("C6"), "6");
        // Sorting the range or filtering again must leave both summaries out.
        let sheet = w.rt.state.sheet();
        assert_eq!(sheet.data_rows(), 1..4);
        assert_eq!(
            sheet
                .sort_within(Rect::new(pos("A1"), pos("C6")))
                .unwrap()
                .max,
            pos("C4")
        );
        w.cmd('z');
        w.cmd('c');
        assert_eq!(w.rt.state.clip.as_ref().unwrap().text.trim(), "4\n2");
        w.rt.update(|s, tx| s.paste("20\n30", tx));
        assert_eq!(
            (w.input("C2"), w.input("C3"), w.input("C4")),
            ("20", "7", "30")
        );
        w.cmd('d');
        assert_eq!((w.input("C3"), w.input("C4")), ("7", "20"));
        w.press(Key::Delete, Mods::NONE);
        assert_eq!((w.input("C2"), w.input("C3"), w.input("C4")), ("", "7", ""));
        w.cmd('z');
        w.rt.update(|s, _| s.select(pos("C2"), pos("C2")));
        w.frames(3);
        w.click("clear-filters");
        assert!(w.rt.find("row-2").is_some());
        w.cmd('z');
        assert!(w.rt.find("row-2").is_none());
        w.click("freeze");
        assert_eq!(w.rt.state.sheet().frozen, 1);
        // Without a header, the first visible cell in a whole column can be below row 1.
        w.rt.update(|s, tx| {
            s.command("header", tx);
            s.select(pos("A1"), Pos::new(0, s.sheet().rows() - 1));
        });
        w.cmd('c');
        assert_eq!(w.rt.state.clip.as_ref().unwrap().rows, [1, 3]);
    }

    #[test]
    fn select_reports_removed_values_even_when_editing_only_the_source() {
        let mut w = Window::blank();
        let dropdown = |choice: &str| json!({"formula":"=SELECT($A$1:$A$2)", "choice":choice});
        let created = w
            .agent(
                "create_table",
                json!({
                    "title":"Names", "rows":[["Bo", dropdown("Bo")], ["Ann", dropdown("Ann")],
                        [null, dropdown("Bo"), "=COUNTIF(B1:B3,\"Bo\")"]]
                }),
            )
            .unwrap();
        let id = &created["id"];
        assert_eq!(created["results"]["C3"], "2");
        assert!(created.get("missing_choices").is_none());
        let rename = w
            .agent(
                "write_cells",
                json!({"table":id, "start":"A1", "rows":[["Bob"]]}),
            )
            .unwrap();
        assert_eq!(rename["missing_choices"], json!({"B1":"Bo", "B3":"Bo"}));
        assert_eq!(rename["new_errors"], json!({}));
        let read = w
            .agent("read_table", json!({"table":id,"range":"B2:C3"}))
            .unwrap();
        assert_eq!(read["rows"], json!([["Ann", ""], ["Bo", "2"]]));
        assert_eq!(read["options_by_cell"], json!({"B2:B3":["Bob","Ann"]}));
        assert_eq!(read["missing_choices"], json!({"B3":"Bo"}));
        let bad = w
            .agent(
                "write_cells",
                json!({"table":id,"start":"B1","rows":[
                    [dropdown("Bob")], [dropdown("Banana")]
                ]}),
            )
            .unwrap_err();
        assert!(bad.contains("B2"));
        let read = w
            .agent("read_table", json!({"table":id,"range":"B1"}))
            .unwrap();
        assert_eq!(read["options"], json!(["Bob", "Ann"]));
        assert_eq!(read["missing_choice"], true);
        assert_eq!(read["rows"], json!([["Bo"]]));
        let repaired = w
            .agent(
                "write_cells",
                json!({"table":id, "start":"B1",
            "rows":[[dropdown("Bob")], [null], ["Bob"]]}),
            )
            .unwrap();
        assert!(repaired.get("missing_choices").is_none());
    }

    #[test]
    fn select_explains_formula_errors_and_validates_initial_choices() {
        let (mut w, id) = blank_table();
        let out = w.agent("write_cells", json!({"table":id,"start":"A1","rows":[[
            "=SELECT()", "=IF(TRUE,SELECT(1),0)", "=IF(FALSE,SELECT(2),0)", "=SELECT(1, SELECT(2))"
        ]]})).unwrap();
        assert_eq!(
            out["errors"]["A1"],
            "#VALUE! SELECT needs at least one option."
        );
        for cell in ["B1", "C1", "D1"] {
            assert_eq!(
                out["errors"][cell],
                "#VALUE! SELECT must be the whole formula."
            );
        }
        let pick = |formula: &str, choice| json!({"formula":formula, "choice":choice});
        for bad in [
            pick("=SUM(1,2)", json!(1)),
            pick("=SELECT(1,2)", json!(0)),
            pick("=SELECT(1,2)", json!(null)),
            json!({"formula":"=SELECT(1,2)"}),
            json!({"formula":"=SELECT(1,2)", "choice":1, "other":true}),
        ] {
            let error = w
                .agent(
                    "write_cells",
                    json!({"table":id,"start":"A2","rows":[["edited",bad]]}),
                )
                .unwrap_err();
            assert!(error.contains("B2"), "{error}");
            assert_eq!(w.input("A2"), "");
        }
        let out = w
            .agent(
                "write_cells",
                json!({"table":id,"start":"A2","rows":[[
                    pick("=select(3,5)",json!(3)), pick("=SELECT(TRUE,FALSE)",json!(false)),
                    "=A2*2", "=IF(B2,1,2)"
                ]]}),
            )
            .unwrap();
        assert_eq!(
            out["results"],
            json!({"A2":"3","B2":"FALSE","C2":"6","D2":"2"})
        );
        w.cmd('z');
        assert_eq!(w.input("A2"), "");
        assert_eq!(w.input("B2"), "");
    }

    #[test]
    fn select_distinguishes_typed_choices_with_matching_labels() {
        let (mut w, id) = blank_table();
        let formula = r#"=SELECT("7",7,TRUE,"TRUE","=a1")"#;
        let write = |rows| json!({"table":id, "start":"A1", "rows":rows});
        w.agent(
            "write_cells",
            write(json!([[
                {"formula":formula,"choice":7}, {"formula":formula,"choice":"TRUE"},
                "=ISNUMBER(A1)", "=ISTEXT(B1)"
            ]])),
        )
        .unwrap();
        assert_eq!(w.shown("C1"), "TRUE");
        assert_eq!(w.shown("D1"), "TRUE");
        let read = w
            .agent("read_table", json!({"table":id, "range":"A1:B1"}))
            .unwrap();
        assert_eq!(
            read["option_values"]["A1:B1"],
            json!(["7", 7.0, true, "TRUE", "=a1"])
        );
        w.agent("write_cells", write(json!([["7", true]]))).unwrap();
        assert_eq!(w.shown("C1"), "FALSE");
        assert_eq!(w.shown("D1"), "FALSE");
        w.agent("write_cells", write(json!([["=a1", "=sum(1,2"]])))
            .unwrap();
        assert_eq!(w.shown("A1"), "=a1");
        assert_eq!(w.input("A1"), formula);
        assert_eq!(w.input("B1"), "=SUM(1,2)");
    }

    #[test]
    fn select_reports_the_options_from_the_rejected_edit() {
        let (mut w, id) = blank_table();
        let bad = w
            .agent(
                "write_cells",
                json!({
                    "table": id, "start": "A6", "rows": [
                        ["Todo", {"formula":"=SELECT(A6:A10)", "choice":"Later"}],
                        ["In Progress"], [""], ["Done"], ["Todo"]
                    ]
                }),
            )
            .unwrap_err();
        assert_eq!(
            bad,
            r#""Later" isn’t an option for B6. Choose from "Todo", "In Progress", "Done"."#
        );
        assert_eq!(w.input("A6"), "");
        assert_eq!(w.input("B6"), "");

        let bad = w
            .agent(
                "create_table",
                json!({
                    "title": "Empty list", "rows": [[{"formula":"=SELECT(B1:B5)", "choice":"Todo"}]]
                }),
            )
            .unwrap_err();
        assert_eq!(bad, r#""Todo" isn’t an option for A1. The list is empty."#);
    }

    #[test]
    fn select_groups_only_adjacent_lists_with_the_same_order_and_format() {
        let (mut w, id) = blank_table();
        let status = r#"=SELECT("Todo","Done")"#;
        let reversed = r#"=SELECT("Done","Todo")"#;
        w.agent(
            "write_cells",
            json!({
                "table":id, "start":"A1", "rows":[
                    ["50%", status, status, "=SELECT(A1)"],
                    [0.5, status, status, "=SELECT(A2)"],
                    [null, null, reversed],
                    [null, status, status],
                ]
            }),
        )
        .unwrap();
        let read = w
            .agent("read_table", json!({"table":id,"range":"B1:D4"}))
            .unwrap();
        assert_eq!(
            read["options_by_cell"],
            json!({
                "B1:C2":["Todo","Done"], "C3":["Done","Todo"], "B4:C4":["Todo","Done"],
                "D1":["50%"], "D2":["0.5"]
            })
        );
        let part = w
            .agent("read_table", json!({"table":id,"range":"C2:C4"}))
            .unwrap();
        assert_eq!(
            part["options_by_cell"],
            json!({
                "C2":["Todo","Done"], "C3":["Done","Todo"], "C4":["Todo","Done"]
            })
        );
    }

    #[test]
    fn select_bounds_long_option_lists_without_hiding_outdated_picks() {
        let (mut w, id) = blank_table();
        w.rt.update(|s, tx| {
            s.change(tx, |sheet| {
                for r in 0..50 {
                    sheet.enter(Pos::new(0, r), &r.to_string());
                }
            })
        });
        // 100 different lists use up the label budget. The last two cells share a list.
        let rows: Vec<_> = (0..102)
            .map(|i| {
                let formula = format!("=SELECT($A$1:$A$49,{})", 100 + i.min(100));
                json!([{"formula":formula,"choice":0}])
            })
            .collect();
        w.agent(
            "write_cells",
            json!({"table":id, "start":"B1", "rows":rows}),
        )
        .unwrap();
        let edited = w
            .agent(
                "write_cells",
                json!({"table":id, "start":"A1", "rows":[[99]]}),
            )
            .unwrap();
        assert_eq!(edited["missing_choices"].as_object().unwrap().len(), 100);
        assert_eq!(edited["missing_choice_count"], 102);
        let read = w
            .agent("read_table", json!({"table":id,"range":"B1:B102"}))
            .unwrap();
        assert_eq!(
            read["options_by_cell"]["B100"].as_array().unwrap().len(),
            50
        );
        assert_eq!(read["option_counts"], json!({"B101:B102":50}));
        assert_eq!(read["missing_choices"]["B102"], "0");
        let last = w
            .agent("read_table", json!({"table":id,"range":"B102"}))
            .unwrap();
        assert_eq!(last["options"].as_array().unwrap().len(), 50);
        assert_eq!(last["missing_choice"], true);
    }

    #[test]
    fn select_only_accepts_listed_choices_from_an_agent() {
        let (mut w, id) = blank_table();
        let formula = "=SELECT(A1:A3)";
        let write = |start, rows| json!({"table": id, "start": start, "rows": rows});
        w.agent(
            "write_cells",
            write("A1", json!([["Red", formula], ["Green"]])),
        )
        .unwrap();
        let read = json!({"table": id, "range": "B1"});
        let cell = w.agent("read_table", read.clone()).unwrap();
        assert_eq!(cell["options"], json!(["Red", "Green"]));
        assert_eq!(cell["rows"], json!([[""]]));
        let err = w
            .agent("write_cells", write("A1", json!([["Blue", "Pink"]])))
            .unwrap_err();
        assert_eq!(
            err,
            r#""Pink" isn’t an option for B1. Choose from "Blue", "Green"."#
        );
        assert_eq!(w.input("A1"), "Red");
        w.agent("write_cells", write("A1", json!([["Blue", "Blue"]])))
            .unwrap();
        w.agent("write_cells", write("A1", json!([["Red"]])))
            .unwrap();
        let cell = w.agent("read_table", read).unwrap();
        assert_eq!(cell["rows"], json!([["Blue"]]));
        assert_eq!(cell["inputs"]["B1"], formula);
        assert_eq!(cell["missing_choice"], true);
        w.agent("write_cells", write("B1", json!([[""]]))).unwrap();
        assert_eq!(w.input("B1"), formula);
        assert_eq!(w.shown("B1"), "");
    }

    #[test]
    fn an_agent_cannot_use_an_old_table_id_while_its_location_is_hidden() {
        let mut w = Window::open();
        w.rt.update(|s, tx| {
            s.add_drive("Example/OneDrive".into(), "OneDrive".into());
            s.add_folder(1, "Example/OneDrive/Personal".into(), true, tx);
            s.add_folder(1, "Example/OneDrive/Work".into(), false, tx);
            s.transfer("budget", 1, false, tx);
            s.transfer("trip", 2, false, tx);
            s.fold_drive(1);
            s.search.text = "no matches".into();
            s.sidebar = false;
        });
        let before = w.agent("list_tables", json!({})).unwrap();
        assert_eq!(before["tables"].as_array().unwrap().len(), 4);
        assert!(w.agent("read_table", json!({"table": "budget"})).is_ok());

        w.rt.update(|s, tx| s.toggle_visibility(&[1], tx));
        let list = w.agent("list_tables", json!({})).unwrap();
        assert_eq!(list["locations"].as_array().unwrap().len(), 2);
        assert_eq!(list["tables"].as_array().unwrap().len(), 3);
        assert!(!list.to_string().contains("Personal"));
        assert!(!list.to_string().contains("budget"));
        assert!(w.agent("read_table", json!({"table": "trip"})).is_ok());
        for (tool, mut args) in [
            ("read_table", json!({})),
            ("screenshot_table", json!({})),
            ("open_table", json!({})),
            ("delete_table", json!({})),
            ("write_cells", json!({"start": "A1", "rows": [[1]]})),
            ("format_cells", json!({"range": "A1", "bold": true})),
            ("insert_rows_or_columns", json!({"at": "1"})),
            ("delete_rows_or_columns", json!({"at": "A"})),
            ("sort_rows", json!({"column": "A"})),
            ("update_table", json!({"title": "Changed"})),
        ] {
            args["table"] = json!("budget");
            let error = w.agent(tool, args).unwrap_err();
            assert!(error.contains("no table"), "{tool}: {error}");
        }
        assert!(w.rt.state.link.places[1].hidden);
        assert_eq!(w.rt.state.doc().id, "trip");
        w.rt.update(|s, tx| s.toggle_visibility(&[1], tx));
        let read = w.agent("read_table", json!({"table": "budget"})).unwrap();
        assert_eq!(read["title"], "Monthly Budget");
    }

    #[test]
    fn an_agent_can_move_one_table_to_recently_deleted_and_recover_it() {
        let (mut w, id) = blank_table();
        w.keys("$12\t=A1*2\n");
        let args = json!({"table": id});
        let before = w
            .agent("read_table", json!({"table": id, "styles": true}))
            .unwrap();
        let deleted = w.agent("delete_table", args.clone()).unwrap();
        assert_eq!(deleted["id"], id);
        assert_eq!(deleted["location"], "On This Mac");
        assert_eq!(deleted["days_left"], 30);
        assert_eq!(deleted["deleted_at_ms"], w.rt.state.deleted[0].at);
        assert!(w.rt.find("recently-deleted").is_some());
        assert_eq!(
            w.agent("list_deleted_tables", json!({})).unwrap()["tables"],
            json!([deleted])
        );
        assert!(
            !w.agent("list_tables", json!({}))
                .unwrap()
                .to_string()
                .contains(&id)
        );
        for tool in [
            "read_table",
            "screenshot_table",
            "delete_table",
            "purge_table",
        ] {
            assert!(w.agent(tool, args.clone()).is_err());
        }

        let restored = w.agent("restore_table", args.clone()).unwrap();
        assert_eq!(restored["id"], id);
        assert_eq!(restored["location_id"], 0);
        assert_eq!(w.rt.state.doc().id, id);
        assert_eq!(
            w.agent("read_table", json!({"table": id, "styles": true}))
                .unwrap(),
            before
        );
        assert_eq!(w.shown("B1"), "$24.00");
        assert!(w.rt.state.deleted.is_empty());
        assert!(w.agent("restore_table", args.clone()).is_err());

        w.agent("delete_table", args).unwrap();
        w.cmd('z');
        assert_eq!(w.rt.state.doc().id, id);
        assert!(w.rt.state.deleted.is_empty());
    }

    #[test]
    fn an_agent_cannot_recover_hidden_or_expired_tables_even_with_the_id() {
        let mut w = Window::open();
        w.rt.update(|s, tx| {
            s.add_drive("Example/OneDrive".into(), "OneDrive".into());
            s.transfer("trip", 1, false, tx);
            s.delete_doc("trip", tx);
            s.delete_doc("budget", tx);
        });
        let list = w.agent("list_deleted_tables", json!({})).unwrap();
        assert_eq!(list["tables"][0]["id"], "budget");
        assert_eq!(list["tables"][1]["location"], "OneDrive");
        w.rt.update(|s, tx| {
            s.toggle_visibility(&[1], tx);
            s.deleted[0].at -= store::KEEP_MS;
        });
        assert_eq!(
            w.agent("list_deleted_tables", json!({})).unwrap()["tables"],
            json!([])
        );
        for id in ["trip", "budget", "absent"] {
            let error = w.agent("restore_table", json!({"table": id})).unwrap_err();
            assert!(error.contains("list_deleted_tables"));
        }
        assert!(w.rt.state.link.places[1].hidden);
        assert_eq!(w.rt.state.deleted.len(), 2);
        w.rt.update(|s, tx| s.toggle_visibility(&[1], tx));
        w.agent("restore_table", json!({"table": "trip"})).unwrap();
        assert_eq!(w.rt.state.location("trip"), 1);
    }

    #[test]
    fn an_agent_leaves_unfinished_entries_and_titles_alone_when_deleting_or_recovering() {
        let mut w = Window::open();
        w.rt.update(|s, tx| s.delete_doc("books", tx));
        w.keys("typing");
        for (tool, id) in [("delete_table", "trip"), ("restore_table", "books")] {
            assert!(
                w.agent(tool, json!({"table": id}))
                    .unwrap_err()
                    .contains("typing")
            );
        }
        assert_eq!(w.rt.state.input.text, "typing");
        w.press(Key::Escape, Mods::NONE);
        w.rt.update(|s, _| s.title.text = "renaming".into());
        for (tool, id) in [("delete_table", "budget"), ("restore_table", "books")] {
            assert!(
                w.agent(tool, json!({"table": id}))
                    .unwrap_err()
                    .contains("renaming")
            );
        }
        assert_eq!(w.rt.state.title.text, "renaming");
        assert_eq!(w.rt.state.doc().title, "Monthly Budget");
        assert_eq!(w.rt.state.deleted.len(), 1);
    }

    #[test]
    fn an_agent_cannot_delete_or_recover_when_the_store_cannot_be_written() {
        let mut w = Window::open();
        w.rt.update(|s, tx| {
            s.delete_doc("trip", tx);
            // A regular file cannot hold a preferences directory.
            s.prefs = Prefs::at(std::env::current_exe().unwrap().join("prefs.json"));
        });
        assert!(w.agent("delete_table", json!({"table": "budget"})).is_err());
        assert!(w.agent("restore_table", json!({"table": "trip"})).is_err());
        assert_eq!(w.rt.state.doc().id, "budget");
        assert_eq!(w.rt.state.deleted.len(), 1);
        assert_eq!(w.rt.state.deleted[0].doc.id, "trip");
        assert_eq!(w.rt.state.docs.len(), 3);
    }

    #[test]
    fn agents_create_only_in_visible_locations_and_do_not_guess_between_drives() {
        let mut w = Window::open();
        w.rt.update(|s, tx| {
            s.add_drive("Example/OneDrive-A".into(), "OneDrive - A".into());
            s.add_drive("Example/OneDrive-B".into(), "OneDrive - B".into());
            s.toggle_visibility(&[0], tx);
        });
        let list = w.agent("list_tables", json!({})).unwrap();
        assert_eq!(list["tables"], json!([]));
        assert_eq!(list["locations"].as_array().unwrap().len(), 2);
        let to = &list["locations"][1];
        assert_eq!(to["name"], "OneDrive - B");
        assert!(!w.rt.state.link.places[2].watching);

        for args in [
            json!({"title": "Ambiguous"}),
            json!({"title": "Hidden", "location_id": 0}),
            json!({"title": "Unknown", "location_id": 99}),
        ] {
            let error = w.agent("create_table", args).unwrap_err();
            assert!(error.contains("list_tables"));
        }
        assert_eq!(w.rt.state.docs.len(), 4);
        let made = w
            .agent(
                "create_table",
                json!({"title": "Work", "location_id": to["id"]}),
            )
            .unwrap();
        assert_eq!(made["location"], to["name"]);
        assert!(w.rt.state.link.places[2].watching);
        assert!(w.rt.state.has_table());
        assert_eq!(w.rt.state.doc().id, made["id"]);
        w.agent("open_table", json!({"table": made["id"]})).unwrap();
        assert_eq!(w.rt.state.doc().title, "Work");
        assert!(w.rt.state.link.places[0].hidden);
        w.rt.update(|s, tx| s.toggle_visibility(&[0], tx));
        let local = w.agent("create_table", json!({"title": "Local"})).unwrap();
        assert_eq!(local["location"], "On This Mac");
    }

    #[test]
    fn a_table_it_makes_waits_in_the_list_until_opened() {
        let mut w = Window::blank();
        w.keys("mine");
        let made = w
            .agent(
                "create_table",
                json!({"title": "Trip", "header": true, "rows": [
                    ["Item", "Each", "Count", "Total"],
                    ["Hotel", "$120", 3, "=b2*c2"],
                    ["Food", "$45.50", 4, "=b3*c3"],
                    ["Sum", null, null, "=sum(d2:d3"],
                ]}),
            )
            .unwrap();
        assert_eq!(made["results"]["D4"], "$542.00");
        // The person's half-typed cell is as they left it.
        assert_eq!(w.rt.state.input.text, "mine");
        assert_eq!(w.rt.state.docs[0].title, "Trip");
        assert_eq!(w.input("D4"), "");
        let id = &made["id"];
        assert!(w.agent("open_table", json!({"table": id})).is_err());

        w.press(Key::Enter, Mods::default());
        w.agent("open_table", json!({"table": id})).unwrap();
        assert_eq!(w.input("D4"), "=SUM(D2:D3)");
        let read = w
            .agent("read_table", json!({"table": id, "range": "B2:D2"}))
            .unwrap();
        assert_eq!(read["rows"], json!([["$120.00", "3", "$360.00"]]));
        assert_eq!(read["inputs"], json!({"B2": "$120", "D2": "=B2*C2"}));
    }

    #[test]
    fn its_edits_show_at_once_and_undo_one_call_at_a_time() {
        let (mut w, id) = blank_table();
        w.agent("update_table", json!({"table": id, "title": "Live"}))
            .unwrap();
        w.agent(
            "write_cells",
            json!({"table": id, "start": "B2", "rows": [[1, true], [null, "=B2/0"]]}),
        )
        .unwrap();
        assert_eq!((w.shown("B2"), w.shown("C2")), ("1".into(), "TRUE".into()));
        assert_eq!(w.shown("C3"), "#DIV/0!");
        w.agent(
            "format_cells",
            json!({"table": id, "range": "B2:C2, D4", "fill": "Green", "bold": true}),
        )
        .unwrap();
        w.agent(
            "format_cells",
            json!({"table": id, "range": "B2", "fill": null}),
        )
        .unwrap();
        let style = |w: &Window, name| w.rt.state.sheet().style(pos(name));
        assert_eq!((style(&w, "B2").fill, style(&w, "B2").bold), (None, true));
        assert!(style(&w, "C2").fill.is_some());
        assert!(style(&w, "D4").bold && !style(&w, "C3").bold);

        w.cmd('z');
        w.cmd('z');
        assert!(!style(&w, "B2").bold && !style(&w, "D4").bold);
        w.cmd('z');
        assert_eq!(w.input("B2"), "");
        // A later save keeps the new name, which the title field must not put back.
        w.click("new");
        assert_eq!(w.rt.state.docs[1].title, "Live");
    }

    #[test]
    fn a_batch_of_styles_is_checked_and_undone_as_one_edit() {
        let (mut w, id) = blank_table();
        let formats = json!([
            {"range": "A1:B1,A3:B3", "bold": true, "fill": "Green"},
            {"range": "B1:B3", "format": "Currency", "decimals": 0},
            {"range": "B1", "fill": null, "italic": true},
            {"range": "A2", "align": "Center"},
            {"range": "A1", "color": "Purple"},
            {"range": "A3:B3", "fill": "Blue"}
        ]);
        w.agent("format_cells", json!({"table": id, "formats": formats}))
            .unwrap();
        let s = w.rt.state.sheet();
        assert!(s.style(pos("B1")).bold && s.style(pos("B1")).italic);
        assert!(s.style(pos("B1")).fill.is_none());
        assert_eq!(s.style(pos("B1")).decimals, Some(0));
        assert_eq!(s.style(pos("B3")).fill.unwrap().name(), "Blue");
        assert_eq!(w.rt.state.doc().undo.len(), 1);
        w.cmd('z');
        assert!(w.rt.state.sheet().cells().is_empty());

        for bad in [
            json!([]),
            json!([{"range":"A2:A10002","bold":true}, {"range":"B2:B10001","italic":true}]),
        ] {
            assert!(
                w.agent("format_cells", json!({"table": id, "formats": bad}))
                    .is_err(),
                "{bad}"
            );
        }
        let mixed = json!({"table": id, "range":"A1", "formats":formats});
        assert!(w.agent("format_cells", mixed).is_err());
        assert!(w.rt.state.sheet().cells().is_empty());
        assert!(w.rt.state.doc().undo.is_empty());

        // The limit counts cells created, even when two styles cover the same ones.
        let overlap = json!([
            {"range":"A2:A10002","bold":true}, {"range":"A2:A10002","italic":true}
        ]);
        w.agent("format_cells", json!({"table": id, "formats": overlap}))
            .unwrap();
        let last = w.rt.state.sheet().style(pos("A10002"));
        assert!(last.bold && last.italic);
    }

    #[test]
    fn a_bad_style_names_its_entry_and_field_without_applying_the_batch() {
        let (mut w, id) = blank_table();
        for (entry, field) in [
            (json!({"range":"B2", "fill":"NotAColor"}), "fill"),
            (json!({"range":"B2", "color":"NotAColor"}), "color"),
            (json!({"range":"B2", "bold":"yes"}), "bold"),
            (json!({"range":"B2", "bold":null}), "bold"),
            (json!({"range":"B2", "italic":null}), "italic"),
            (json!({"range":"B2", "format":null}), "format"),
            (json!({"range":"B2", "align":"Middle"}), "align"),
            (json!({"range":"B2", "decimals":11}), "decimals"),
            (json!({"range":"B2", "bord":true}), "bord"),
            (json!({"range":"oops"}), "range"),
            (json!({"range":"A1,B2:"}), "range"),
            (json!({"range":"B2:Z1000"}), "range"),
            (json!({"italic":true}), "range"),
        ] {
            let args = json!({"table":id, "formats":[{"range":"A1","bold":true}, entry]});
            let Err(error) = w.agent("format_cells", args) else {
                panic!("Accepted {entry}");
            };
            assert!(
                error.starts_with(&format!("formats[1].{field}:")),
                "{error}"
            );
            if field == "fill" {
                assert!(error.contains("\"NotAColor\" isn’t a color"));
            }
        }
        assert!(w.rt.state.sheet().cells().is_empty());
        assert!(w.rt.state.doc().undo.is_empty());
    }

    #[test]
    fn an_error_follows_its_cell_through_row_and_column_edits() {
        let (mut w, id) = blank_table();
        let args = json!({"table":id, "start":"A1", "rows":[
            [2, "=1/0"], [null, "=1/0", "=A1", "=C2+1"]
        ]});
        let written = w.agent("write_cells", args).unwrap();
        assert_eq!(written["new_errors"], written["errors"]);

        for (at, moved) in [("1", "B4"), ("A", "D4")] {
            let args = json!({"table":id, "at":at, "count":2});
            let out = w.agent("insert_rows_or_columns", args).unwrap();
            assert_eq!(out["errors"][moved], written["errors"]["B2"]);
            assert_eq!(out["new_errors"], json!({}));
        }
        let out = w
            .agent(
                "delete_rows_or_columns",
                json!({"table":id, "at":"1", "count":3}),
            )
            .unwrap();
        assert_eq!(out["errors"]["D1"], written["errors"]["B2"]);
        assert_eq!(out["new_errors"].as_object().unwrap().len(), 2);
        for at in ["E1", "F1"] {
            assert!(out["new_errors"][at].as_str().unwrap().starts_with("#REF!"));
            assert_eq!(out["new_errors"][at], out["errors"][at]);
        }
        let out = w
            .agent(
                "delete_rows_or_columns",
                json!({"table":id, "at":"A", "count":2}),
            )
            .unwrap();
        assert_eq!(out["errors"]["B1"], written["errors"]["B2"]);
        assert_eq!(out["new_errors"], json!({}));
    }

    #[test]
    fn deleting_a_column_can_replace_an_error_with_a_different_one() {
        let mut w = Window::open();
        let made = w
            .agent(
                "create_table",
                json!({"title":"Other", "rows":[
                    [0, "=1/A1", "=1/0"]
                ]}),
            )
            .unwrap();
        assert_eq!(made["new_errors"], made["errors"]);
        let args = json!({"table":made["id"], "at":"A"});
        let out = w.agent("delete_rows_or_columns", args).unwrap();
        assert!(
            out["new_errors"]["A1"]
                .as_str()
                .unwrap()
                .starts_with("#REF!")
        );
        assert_eq!(out["new_errors"].as_object().unwrap().len(), 1);
        assert_eq!(out["errors"]["B1"], made["errors"]["C1"]);
        assert_eq!(w.rt.state.doc().title, "Monthly Budget");
    }

    #[test]
    fn only_errors_inside_a_sort_follow_their_rows() {
        let (mut w, id) = blank_table();
        // B1 and B2 read the stationary D column. One formula recovers, the other
        // breaks in its place. C1 travels with its error. E1 and E2 stay put.
        let args = json!({"table":id, "start":"A1", "rows":[
            [2, "=1/D1", "=1/0", 0, "=1/0"],
            [1, "=2/D2", 7, 1, "=1/(A1-1)"]
        ]});
        let written = w.agent("write_cells", args).unwrap();
        let out = w
            .agent(
                "sort_rows",
                json!({"table":id, "column":"A", "range":"A1:C2"}),
            )
            .unwrap();
        let div = &written["errors"]["C1"];
        assert_eq!(
            out["errors"],
            json!({"B1":div, "C2":div, "E1":div, "E2":div})
        );
        assert_eq!(out["new_errors"], json!({"B1":div, "E2":div}));
        let again = w
            .agent(
                "sort_rows",
                json!({"table":id, "column":"A", "range":"A1:C2"}),
            )
            .unwrap();
        assert_eq!(again["new_errors"], json!({}));
    }

    #[test]
    fn old_errors_cannot_crowd_new_ones_out_of_a_report() {
        let (mut w, id) = blank_table();
        let args = json!({"table":id, "start":"A1", "rows":vec![["=1/0"]; 101]});
        w.agent("write_cells", args).unwrap();
        let args = json!({"table":id, "start":"B1", "rows":[["=1/0"]]});
        let out = w.agent("write_cells", args).unwrap();
        assert_eq!(out["errors"].as_object().unwrap().len(), 100);
        assert_eq!(out["new_errors"], json!({"B1":out["errors"]["A1"]}));
    }

    #[test]
    fn an_untitled_table_keeps_its_size_and_edit_time_in_recently_deleted() {
        let (mut w, id) = blank_table();
        w.keys("private");
        w.press(Key::Enter, Mods::NONE);
        w.rt.update(|s, _| s.doc_mut().modified = 1_709_208_045_006);
        let live = w.agent("list_tables", json!({})).unwrap();
        assert_eq!(live["tables"][0]["modified_at"], "2024-02-29T12:00:45.006Z");
        w.agent("delete_table", json!({"table": id})).unwrap();
        w.rt.update(|s, _| s.deleted[0].at = crate::app::now_ms().div_euclid(1_000) * 1_000 + 7);
        let list = w.agent("list_deleted_tables", json!({})).unwrap();
        let entry = &list["tables"][0];
        assert_eq!(entry["modified_at"], live["tables"][0]["modified_at"]);
        assert!(entry["deleted_at"].as_str().unwrap().ends_with(".007Z"));
        assert_eq!(entry["used"], "A1");
        assert!(!list.to_string().contains("private"));
    }

    #[test]
    fn a_screenshot_draws_only_the_requested_cells_and_leaves_the_window_alone() {
        use base64::prelude::{BASE64_STANDARD, Engine as _};

        let mut w = Window::blank();
        let open = w.rt.state.doc().id.clone();
        w.keys("unfinished");
        let made = w
            .agent(
                "create_table",
                json!({
                    "title": "Off screen", "rows": [["Outside", "=SPARK(1,4,2)", "also outside"]]
                }),
            )
            .unwrap();
        let id = &made["id"];
        w.agent("update_table", json!({"table": id, "widths": {"B": 85}}))
            .unwrap();
        let args = json!({"table": id, "range": "B1"});
        let first = w.agent("screenshot_table", args.clone()).unwrap();
        let png = BASE64_STANDARD
            .decode(first["png"].as_str().unwrap())
            .unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        // The row and column headings plus one 85 x 26 point cell, at 2x.
        assert_eq!(&png[16..20], &258_u32.to_be_bytes());
        assert_eq!(&png[20..24], &100_u32.to_be_bytes());
        assert_eq!(first["range"], "B1");
        w.agent(
            "write_cells",
            json!({"table": id, "start": "A1", "rows": [["Elsewhere"]]}),
        )
        .unwrap();
        assert_eq!(w.agent("screenshot_table", args.clone()).unwrap(), first);
        w.agent(
            "format_cells",
            json!({"table": id, "range": "B1", "fill":"Blue"}),
        )
        .unwrap();
        assert_ne!(
            w.agent("screenshot_table", args).unwrap()["png"],
            first["png"]
        );
        let large = w
            .agent(
                "screenshot_table",
                json!({"table": id, "range": "B3:ZZ100000"}),
            )
            .unwrap();
        assert_eq!(large["requested"], "B3:ZZ100000");
        assert_eq!(large["range"], "B3:L34");
        assert_eq!(w.rt.state.doc().id, open);
        assert_eq!(w.rt.state.input.text, "unfinished");
    }

    #[test]
    fn sorting_by_item_keeps_the_sum_of_every_item() {
        let mut w = Window::open();
        let made = w
            .agent(
                "create_table",
                json!({
                    "title": "Fruit", "header": true, "rows": [
                        ["Item", "Qty", "Price", "Total", "Note"],
                        ["Æble", 2, "$4", "=B2*C2", "a"],
                        ["Banan", 5, "$1", "=B3*C3", "b"],
                        ["Citron", 8, "$2", "=B4*C4", "c"],
                        ["Druer", 1, "$8.49", "=B5*C5", "d"],
                        ["Sum", "=SUM(B2:B5)", null, "=SUM(D2:D5)"]
                    ]
                }),
            )
            .unwrap();
        let id = &made["id"];
        w.agent("open_table", json!({"table": id})).unwrap();
        for (column, descending) in [("D", false), ("A", false), ("A", true)] {
            let args = json!({"table": id, "column": column, "descending": descending});
            let result = w.agent("sort_rows", args).unwrap();
            assert_eq!(w.shown("B6"), "16");
            assert_eq!(w.shown("D6"), "$37.49");
            assert_eq!(w.input("A6"), "Sum");
            assert_eq!(result["sorted"], "A2:E5");
            if column == "A" {
                assert_eq!(w.input(if descending { "A2" } else { "A5" }), "Æble");
            }
        }
    }

    #[test]
    fn it_cannot_move_rows_under_a_cell_being_typed() {
        let (mut w, id) = blank_table();
        w.agent(
            "update_table",
            json!({"table": id, "title": "Busy", "widths": {"B": 200}}),
        )
        .unwrap();
        assert_eq!(w.rt.state.sheet().width(1), 200.0);
        w.agent(
            "write_cells",
            json!({"table": id, "start": "A1", "rows": [[3], [1], [2], ["=SUM(A1:A3)"]]}),
        )
        .unwrap();
        w.click_cell("C1");
        w.keys("x");
        let insert = json!({"table": id, "at": "1", "count": 2});
        assert!(
            w.agent("insert_rows_or_columns", insert.clone())
                .unwrap_err()
                .contains("typing")
        );
        w.press(Key::Enter, Mods::default());
        assert_eq!(w.input("C1"), "x");

        w.agent("sort_rows", json!({"table": id, "column": "A"}))
            .unwrap();
        assert_eq!((w.input("A1"), w.input("A3")), ("1", "3"));
        assert_eq!(w.input("C3"), "x");
        let inserted = w.agent("insert_rows_or_columns", insert).unwrap();
        assert_eq!(inserted["range"], "1:2");
        assert_eq!(w.input("A6"), "=SUM(A3:A5)");
        let deleted = w
            .agent("delete_rows_or_columns", json!({"table": id, "at": "B"}))
            .unwrap();
        assert_eq!(deleted["range"], "B:B");
        assert_eq!(w.input("B5"), "x");
        let more = json!({"table": id, "at":"Z", "count":3});
        assert_eq!(
            w.agent("insert_rows_or_columns", more).unwrap()["range"],
            "Z:AB"
        );
        let rows = json!({"table": id, "at":"2", "count":3});
        assert_eq!(
            w.agent("delete_rows_or_columns", rows).unwrap()["range"],
            "2:4"
        );
    }

    #[test]
    fn a_bad_call_says_what_is_wrong_and_changes_nothing() {
        let (mut w, id) = blank_table();
        let before = w.rt.state.docs.len();
        for (tool, args, says) in [
            ("read_table", json!({"table": "Nope"}), "list_tables"),
            (
                "insert_rows_or_columns",
                json!({"table": id, "at":"ZZ", "count":2}),
                "count",
            ),
            (
                "delete_rows_or_columns",
                json!({"table": id, "at":"1", "count":0}),
                "count",
            ),
            (
                "delete_table",
                json!({"table": id, "permanent": true}),
                "permanent",
            ),
            (
                "restore_table",
                json!({"table": id, "location_id": 0}),
                "location_id",
            ),
            ("read_table", json!({"table": id, "range": "A1:"}), "range"),
            (
                "write_cells",
                json!({"table": id, "start": "ZZ99999", "rows": [["a"], ["b"], ["c"]]}),
                "past the last cell",
            ),
            (
                "format_cells",
                json!({"table": id, "range": "A2:ZZ100000", "bold": true}),
                "too many",
            ),
            (
                "format_cells",
                json!({"table": id, "range": "A1:J1000, A2001:J3000, A4001:J5000", "bold": true}),
                "too many",
            ),
            (
                "format_cells",
                json!({"table": id, "range": "A1, A3:", "bold": true}),
                "\"A3:\" isn’t a range",
            ),
            (
                "format_cells",
                json!({"table": id, "range": "A1", "colour": "Red"}),
                "colour",
            ),
            (
                "delete_rows_or_columns",
                json!({"table": id, "at": "0"}),
                "no row 0",
            ),
        ] {
            let error = w.agent(tool, args).unwrap_err();
            assert!(error.contains(says), "{tool}: {error}");
        }
        assert_eq!(w.rt.state.docs.len(), before);
        assert!(w.rt.state.sheet().cells().is_empty());
        assert!(w.rt.state.doc().undo.is_empty());
    }

    #[test]
    fn edits_to_a_table_off_screen_are_saved() {
        let dir = std::env::temp_dir().join(format!("tables-agent-{}", std::process::id()));
        let path = dir.join("prefs.json");
        let mut app = App::with(Prefs::at(&path));
        let (open, other) = (app.docs[0].id.clone(), app.docs[2].id.clone());
        let mut tx = rune::Tx::default();
        for (table, text) in [(&other, "theirs"), (&open, "ours")] {
            let args = json!({"table": table, "start": "H90", "rows": [[text]]});
            crate::agent::call(&mut app, "write_cells", args, &mut tx).unwrap();
        }
        assert_eq!(app.doc().id, open);
        app.save();
        let docs = store::load(&Prefs::at(&path)).unwrap();
        let input = |id: &str| {
            let doc = docs.iter().find(|d| d.id == id).unwrap();
            doc.sheet.input(pos("H90")).to_string()
        };
        assert_eq!(
            (input(&other), input(&open)),
            ("theirs".into(), "ours".into())
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}

#[cfg(target_os = "macos")]
#[test]
fn the_app_menu_opens_connections_without_a_sidebar_button() {
    let item = crate::menus()
        .into_iter()
        .find(|item| item.item_id() == "agents")
        .unwrap();
    assert_eq!(item.location(), &rune::MenuLocation::App);

    let mut w = Window::open();
    let home = std::env::temp_dir().join(format!("tables-menu-{}", std::process::id()));
    let apps = home.join("Applications");
    let dir = apps.join("ChatGPT.app/Contents");
    std::fs::remove_dir_all(&home).ok();
    let connect = crate::connect::Connect::new(home.clone(), vec![apps], "/Apps/Tables".into());
    w.rt.update(|s, _| s.connect = connect);
    w.rt.update(|s, tx| assert!(item.invoke(s, tx)));
    w.frames(3);
    assert!(w.rt.find("agents").is_none());
    let center = w.rt.find("popover-scrim").unwrap();
    assert_eq!(w.rt.find("agents-panel"), Some(center));
    w.press(Key::Escape, Mods::NONE);
    assert!(w.rt.find("agents-panel").is_none());

    // Installing an app after launch only takes another look in the menu.
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Info.plist"), "<string>com.openai.codex</string>").unwrap();
    w.click("hide-sidebar");
    w.rt.update(|s, tx| assert!(item.invoke(s, tx)));
    w.frames(3);
    assert!(!w.rt.state.sidebar);
    assert_eq!(w.rt.find("agents-panel"), Some(center));
    assert!(w.rt.find("connect-ChatGPT").is_some());
    assert!(!home.join(".codex/config.toml").exists());
    w.click_cell("B4");
    assert!(w.rt.find("agents-panel").is_none());
    w.click("show-sidebar");
    assert!(w.rt.find("agents").is_some());
    std::fs::remove_dir_all(&home).ok();
}

#[cfg(unix)]
#[test]
fn a_press_connects_an_installed_app_and_another_disconnects_it() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let home = std::env::temp_dir().join(format!("tables-connect-{}", std::process::id()));
    std::fs::remove_dir_all(&home).ok();
    let plist = |app: &str, id: &str| {
        let dir = home.join("Applications").join(app).join("Contents");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Info.plist"), format!("<string>{id}</string>")).unwrap();
    };
    plist("Claude.app", "com.anthropic.claudefordesktop");
    plist("ChatGPT.app", "com.openai.chat");

    // A linked settings file that only its owner can read.
    let (settings, kept) = (
        home.join("Library/Application Support/Claude/claude_desktop_config.json"),
        home.join("dotfiles.json"),
    );
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(&kept, "{}").unwrap();
    std::fs::set_permissions(&kept, PermissionsExt::from_mode(0o600)).unwrap();
    symlink(&kept, &settings).unwrap();

    let mut w = Window::open();
    let apps = vec![home.join("Applications")];
    let connect = crate::connect::Connect::new(home.clone(), apps, "/Apps/Tables".into());
    w.rt.update(|app, _| app.connect = connect);
    w.rt.update(|app, tx| {
        app.command("agents", tx);
    });
    w.frames(3);
    assert!(
        w.rt.find("connect-ChatGPT").is_none(),
        "the older app has no servers"
    );

    w.click("connect-Claude");
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&kept).unwrap()).unwrap();
    assert_eq!(
        saved["mcpServers"]["tables"],
        serde_json::json!({"command": "/Apps/Tables", "args": ["mcp"]})
    );
    assert!(settings.is_symlink());
    let mode = std::fs::metadata(&kept).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    w.frames(40);
    w.click("connect-Claude");
    assert!(!std::fs::read_to_string(&kept).unwrap().contains("Tables"));
    std::fs::remove_dir_all(&home).ok();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_sidebar_moves_copies_and_searches_across_collapsed_places() {
    use rune::PhysicalInput;

    let mut w = Window::open();
    w.rt.update(|s, _| {
        s.add_location("Example/Tables".into(), "iCloud Drive".into(), false);
    });
    w.frames(3);
    w.click("place-1");
    assert_eq!(w.rt.state.location("budget"), 0);
    w.click("place-1");

    // A closed place can take a drop. The sheet stays open, including its selection.
    w.click_cell("B4");
    let from = w.rt.find("table-budget").unwrap();
    let to = w.rt.find("place-1").unwrap();
    w.drag(from, to);
    assert_eq!(w.rt.state.location("budget"), 1);
    assert_eq!(w.rt.state.doc().id, "budget");
    assert_eq!(w.selected(), "B4");
    assert!(!w.rt.state.link.places[1].closed);
    assert_eq!(w.rt.state.docs.len(), 4);
    assert!(w.rt.state.link.over.is_none());

    w.click("place-1");
    assert!(w.rt.find("table-budget").is_none());
    w.click("search");
    w.keys("groceries");
    assert!(w.rt.find("table-budget").is_some());
    assert!(w.rt.find("table-trip").is_none());
    w.click("clear-search");
    assert!(w.rt.find("table-budget").is_none());

    w.frames(30);
    // Holding Option leaves the original in place and gives the copy an id of its own.
    let from = w.rt.find("table-trip").unwrap();
    let to = w.rt.find("place-1").unwrap();
    w.rt.physical_input(PhysicalInput::Modifiers(Mods::ALT));
    w.drag(from, to);
    w.rt.physical_input(PhysicalInput::Modifiers(Mods::NONE));
    let copy = w.rt.state.doc().id.clone();
    assert_ne!(copy, "trip");
    assert_eq!(w.rt.state.doc().title, "Lisbon in April");
    assert_eq!(w.rt.state.location("trip"), 0);
    assert_eq!(w.rt.state.location(&copy), 1);
    assert_eq!(w.rt.state.docs.len(), 5);
    w.cmd('z');
    assert_eq!(w.rt.state.docs.len(), 4);

    w.click("new-in-1");
    assert_eq!(w.rt.state.location(&w.rt.state.doc().id), 1);
    w.cmd('n');
    assert_eq!(w.rt.state.location(&w.rt.state.doc().id), 0);
}

#[test]
fn deleting_the_last_table_leaves_an_empty_window() {
    let mut w = Window::open();
    for _ in 0..4 {
        w.rt.update(|s, tx| {
            s.command("delete", tx);
        });
        w.frames(2);
    }
    assert!(w.rt.state.docs.is_empty());
    assert!(w.rt.find("create-first").is_some());
    w.keys("a\t\n");
    w.cmd('b');
    assert!(w.rt.state.docs.is_empty());
    w.cmd('z');
    assert_eq!(w.rt.state.docs.len(), 1);
    assert_eq!(w.rt.state.doc().id, "books");
    w.rt.update(|s, tx| s.delete_doc("books", tx));
    w.frames(3);
    w.click("create-first");
    assert_eq!(w.rt.state.docs.len(), 1);
    w.keys("Back\n");
    assert_eq!(w.input("A1"), "Back");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_count_fades_into_the_plus_and_reverses_if_the_pointer_leaves() {
    let mut w = Window::open();
    let count = |w: &Window| {
        w.rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("count-0"))
            .unwrap()
            .opacity
    };
    let at = w.rt.find("count-0").unwrap();
    let away = w.rt.find("place-0").unwrap();
    assert_eq!(count(&w), 1.0);
    w.rt.pointer_move(at.0, at.1);
    w.frames(3);
    let fading = count(&w);
    assert!(fading > 0.0 && fading < 1.0);
    w.rt.pointer_move(away.0, away.1);
    assert!((0..30).any(|_| {
        w.frames(1);
        count(&w) > fading && count(&w) < 1.0
    }));
    w.frames(30);
    assert_eq!(count(&w), 1.0);
    w.rt.pointer_move(at.0, at.1);
    w.frames(30);
    assert_eq!(count(&w), 0.0);
    assert_eq!(w.rt.find("count-0"), Some(at));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_count_doubles_as_new_table_even_beside_a_sync_warning() {
    let mut w = Window::open();
    w.rt.update(|s, tx| {
        let i = s.add_location("Example/Tables".into(), "iCloud Drive".into(), true);
        s.transfer("trip", i, false, tx);
        s.link.places[i].synced.insert("trip".into(), 1);
    });
    w.frames(20);
    let at = w.rt.find("table-trip").unwrap();
    let plus = w.rt.find("new-in-1").unwrap();
    let count = w.rt.find("count-1").unwrap();
    assert_eq!(count, plus);
    w.rt.pointer_move(count.0, count.1);
    w.frames(20);
    assert_eq!(w.rt.find("count-1"), Some(plus));
    w.rt.update(|s, _| s.link.places[1].empty = true);
    w.frames(20);
    assert_eq!(w.rt.find("table-trip"), Some(at));
    assert_eq!(w.rt.find("warning-1"), Some(plus));
    let beside = w.rt.find("count-1").unwrap();
    assert_eq!(w.rt.find("new-in-1"), Some(beside));
    assert!(beside.0 < plus.0);
    assert_eq!(beside.1, plus.1);
    assert!(w.rt.find("sync-panel").is_none());
    w.click("warning-1");
    assert!(w.rt.find("resolve-1-true").is_some());
    assert!(w.rt.find("resolve-1-false").is_some());
    w.press(Key::Escape, Mods::NONE);
    w.frames(20);
    assert!(w.rt.find("sync-panel").is_none());
    assert!(w.rt.state.link.places[1].empty);
    w.click("new-in-1");
    let new = w.rt.state.doc().id.clone();
    assert_eq!(w.rt.state.location(&new), 1);
    assert!(w.rt.find("warning-1").is_some());
    w.click("place-1");
    w.frames(20);
    assert!(w.rt.find("table-trip").is_none());
    w.click("warning-1");
    w.frames(20);
    w.click("resolve-1-false");
    w.frames(20);
    assert!(w.rt.find("warning-1").is_none());
    assert_eq!(w.rt.find("count-1"), Some(count));
    assert_eq!(w.rt.state.doc().id, new);
    assert_eq!(w.rt.state.deleted[0].doc.id, "trip");
}

#[cfg(not(target_arch = "wasm32"))]
impl Window {
    fn right_click(&mut self, key: &str) {
        let (x, y) = self.rt.find(key).unwrap();
        self.rt.pointer_move(x, y);
        self.rt.secondary_down(x, y);
        self.rt.secondary_up(x, y);
        self.frames(3);
    }

    fn pick(&mut self, id: &str) {
        if rune::popup_menu_supported() {
            self.rt.resolve_popup(Some(id)).unwrap();
        } else {
            self.click(&format!("menu-item-{id}"));
        }
        self.frames(20);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_locations_menu_brings_back_a_hidden_drive_or_this_mac() {
    let mut w = Window::open();
    w.rt.update(|s, _| {
        s.add_drive("Example/com~apple~CloudDocs".into(), "iCloud Drive".into());
        s.add_drive("Example/Dropbox".into(), "Dropbox".into());
    });
    w.frames(3);
    w.right_click("place-2");
    w.pick("hide");
    assert!(w.rt.find("place-2").is_none());
    w.right_click("place-0");
    w.pick("hide");
    assert!(w.rt.find("table-budget").is_none());
    assert!(w.rt.find("create-first").is_some());
    w.cmd('n');
    let app = &w.rt.state;
    assert_eq!(app.location(&app.doc().id), 1);
    assert_eq!(app.location("budget"), 0);
    assert_eq!(app.docs.len(), 5);
    w.click("locations");
    w.pick("location:0");
    assert!(w.rt.find("table-budget").is_some());
    w.click("locations");
    w.pick("location:2");
    assert!(w.rt.find("place-2").is_some());
    assert!(!w.rt.state.link.places[2].watching);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn add_folder_offers_each_drive_once_even_with_hidden_folders() {
    use rune::PopupEntry;

    let mut w = Window::open();
    w.rt.update(|s, tx| {
        s.add_drive("Example/com~apple~CloudDocs".into(), "iCloud Drive".into());
        s.add_drive("Example/OneDrive-North".into(), "OneDrive - North".into());
        s.add_folder(2, "Example/OneDrive-North/Design".into(), false, tx);
    });
    let menu = w.rt.state.locations_menu();
    assert!(matches!(menu.entries().last(), Some(PopupEntry::Item(item))
        if item.id() == "folder:2" && item.title() == "Add Folder in OneDrive - North…"));
    w.rt.update(|s, tx| {
        s.add_drive("Example/OneDrive-South".into(), "OneDrive - South".into());
        s.toggle_visibility(&[4], tx);
    });
    let menu = w.rt.state.locations_menu();
    let Some(PopupEntry::Submenu { title, menu, .. }) = menu.entries().last() else {
        panic!("Expected a choice of drives");
    };
    assert_eq!(title, "Add Folder");
    assert!(
        matches!(menu.entries(), [PopupEntry::Item(a), PopupEntry::Item(b)]
        if a.id() == "folder:2" && a.title() == "OneDrive - North…"
        && b.id() == "folder:4" && b.title() == "OneDrive - South…")
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_second_folder_adds_one_level_and_each_row_menu_acts_on_its_own_table() {
    let mut w = Window::open();
    w.rt.update(|s, tx| {
        s.add_drive("Example/Dropbox".into(), "Dropbox".into());
        s.add_folder(1, "Example/Dropbox/folder-a".into(), true, tx);
    });
    w.frames(5);
    assert!(w.rt.find("drive-1").is_none());
    w.rt.update(|s, tx| {
        s.add_folder(1, "Example/Dropbox/folder-b".into(), true, tx);
    });
    w.frames(15);
    assert!(w.rt.find("drive-1").is_some());
    w.click("drive-1");
    assert!(w.rt.find("place-1").is_none() && w.rt.find("place-2").is_none());
    w.click("drive-1");
    w.frames(20);
    assert!(w.rt.find("place-1").is_some() && w.rt.find("place-2").is_some());
    assert_eq!(w.rt.state.doc().id, "budget");
    w.right_click("table-trip");
    assert_eq!(w.rt.state.menu_table.as_deref(), Some("trip"));
    w.pick("move:2");
    assert!(w.rt.state.menu_table.is_none());
    assert_eq!(w.rt.state.location("budget"), 0);
    assert_eq!(w.rt.state.location("trip"), 2);
    w.right_click("table-books");
    w.pick("duplicate");
    assert_eq!(w.rt.state.doc().title, "Reading List copy");
    w.right_click("table-trip");
    w.pick("new");
    assert_eq!(w.rt.state.location(&w.rt.state.doc().id), 2);
    w.click("new-drive-1");
    w.pick("1");
    assert_eq!(w.rt.state.location(&w.rt.state.doc().id), 1);
    let from = w.rt.find("table-budget").unwrap();
    let to = w.rt.find("drive-1").unwrap();
    w.drag(from, to);
    w.pick("2");
    assert_eq!(w.rt.state.location("budget"), 2);
    w.right_click("place-2");
    w.pick("hide");
    assert!(w.rt.find("drive-1").is_none() && w.rt.find("place-1").is_some());
}

#[test]
fn command_d_duplicates_a_sidebar_table_and_fills_down_in_the_grid() {
    let mut w = Window::open();
    w.click("table-trip");
    w.cmd('d');
    assert_eq!(w.rt.state.doc().title, "Lisbon in April copy");
    assert_eq!(w.rt.state.docs.len(), 5);
    w.click("table-budget");
    w.click_cell("A3");
    w.cmd('d');
    assert_eq!(w.input("A3"), w.input("A2"));
    assert_eq!(w.rt.state.docs.len(), 5);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn the_arrow_shares_the_icon_and_folders_line_up_with_drives() {
    let mut w = Window::open();
    w.rt.update(|s, tx| {
        s.add_drive("Example/Dropbox".into(), "Dropbox".into());
        s.add_folder(1, "Example/Dropbox/Travel".into(), true, tx);
        s.add_folder(1, "Example/Dropbox/Work".into(), true, tx);
        s.transfer("trip", 1, false, tx);
    });
    w.frames(20);
    let at = |w: &Window, key| w.rt.find(key).unwrap();
    let (x, y) = at(&w, "icon-place-1");
    assert_eq!(x, at(&w, "icon-drive-1").0);
    assert_eq!(x, at(&w, "icon-place-0").0);
    let positions =
        |w: &Window| ["name-1-false", "count-1", "new-in-1", "table-trip"].map(|k| at(w, k));
    let before = positions(&w);
    w.rt.pointer_move(x, y);
    w.frames(15);
    assert_eq!(positions(&w), before);
    w.click("icon-place-1");
    assert!(w.rt.find("table-trip").is_none());
    w.click("place-1");
    w.frames(20);
    assert_eq!(positions(&w), before);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn dragging_over_the_source_is_neither_a_drop_nor_a_new_table() {
    let mut w = Window::open();
    w.rt.update(|s, _| {
        s.add_drive("Example/com~apple~CloudDocs".into(), "iCloud Drive".into());
    });
    w.frames(3);
    let from = w.rt.find("table-budget").unwrap();
    let source = w.rt.find("new-in-0").unwrap();
    let other = w.rt.find("new-in-1").unwrap();
    w.rt.pointer_down(from.0, from.1);
    w.rt.pointer_move(from.0, from.1 + 16.0);
    w.frames(5);
    w.rt.pointer_move(source.0, source.1);
    w.frames(5);
    assert!(w.rt.state.link.dragging);
    assert!(w.rt.state.link.over.is_none());
    w.rt.pointer_move(other.0, other.1);
    w.frames(5);
    assert_eq!(w.rt.state.link.over.as_deref(), Some("place-1"));
    w.rt.pointer_move(source.0, source.1);
    w.frames(5);
    assert!(w.rt.state.link.dragging);
    assert!(w.rt.state.link.over.is_none());
    w.rt.pointer_up(source.0, source.1);
    w.frames(20);
    assert!(!w.rt.state.link.dragging);
    assert_eq!(w.rt.state.docs.len(), 4);
    assert_eq!(w.rt.state.location("budget"), 0);
    w.click("new-in-0");
    assert_eq!(w.rt.state.docs.len(), 5);
}
