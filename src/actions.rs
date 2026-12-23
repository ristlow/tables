//! Commands from keys, menus and the toolbar, and moving around the grid.

use rune::{Key, KeyEvent, PopupItem, PopupMenu, Tx};

#[cfg(unix)]
use crate::app::Popover;
use crate::app::{App, Clip, now_serial};
use crate::edit::Place;
use crate::engine::sheet::Picks;
use crate::engine::{
    Cell, Format, HAlign, Pos, Rect, Splice, Style, Tint, Value, col_name, delimited,
};
use crate::grid;
use crate::store::Selection;

impl App {
    pub fn select(&mut self, active: Pos, far: Pos) {
        self.doc_mut().select(Selection { active, far });
        self.popover = None;
    }

    /// Moves the active cell, or the selection's far corner when extending.
    pub fn go(&mut self, step: (i32, i32), extend: bool, tx: &mut Tx) {
        let sel = self.sel();
        let to = grid::step(
            self.sheet(),
            if extend { sel.far } else { sel.active },
            step,
        );
        self.select(if extend { sel.active } else { to }, to);
        self.tab_from = None;
        grid::reveal(self, to, tx);
    }

    /// Jumps to the end of the run of filled cells, as Command-arrow does.
    fn jump(&mut self, step: (i32, i32), extend: bool, tx: &mut Tx) {
        let sel = self.sel();
        let sheet = self.sheet();
        let filled = |p: Pos| !sheet.input(p).is_empty();
        let mut p = if extend { sel.far } else { sel.active };
        let first = grid::step(sheet, p, step);
        let within = filled(p) && filled(first);
        p = first;
        loop {
            let next = grid::step(sheet, p, step);
            if next == p || (within && !filled(next)) || (!within && filled(p)) {
                break;
            }
            p = next;
        }
        self.select(if extend { sel.active } else { p }, p);
        grid::reveal(self, p, tx);
    }

    /// After Return: down a row, back to where a run of Tabs began.
    pub fn next_row(&mut self, back: bool, tx: &mut Tx) {
        let from = self.tab_from.take();
        if let Some(col) = from.filter(|_| !back) {
            let row = self.sel().active.row;
            self.select(Pos::new(col, row), Pos::new(col, row));
        }
        self.go((0, if back { -1 } else { 1 }), false, tx);
    }

    pub fn next_col(&mut self, back: bool, tx: &mut Tx) {
        let from = self.tab_from.unwrap_or(self.sel().active.col);
        self.go((if back { -1 } else { 1 }, 0), false, tx);
        self.tab_from = Some(from);
    }

    /// Keys no text field took.
    pub fn key(&mut self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        self.swipe.close();
        let (shift, cmd) = (ev.mods.shift, ev.mods.cmd);
        if let Key::Command(c) = &ev.key {
            let id = match (c, shift) {
                ('n', false) => "new",
                ('\\', _) => "sidebar",
                _ if tx.text_focused() => return false,
                ('z', false) => "undo",
                ('z', true) | ('y', _) => "redo",
                ('c', _) => "copy",
                ('x', _) => "cut",
                ('b', _) => "bold",
                ('i', _) => "italic",
                ('d', _) => {
                    if !shift
                        && self.sidebar
                        && !self.showing_deleted
                        && let Some(id) = tx
                            .focused()
                            .and_then(|key| key.strip_prefix("table-"))
                            .map(str::to_owned)
                    {
                        self.duplicate_doc(&id, tx);
                        return true;
                    }
                    "fill-down"
                }
                ('r', _) => "fill-right",
                ('a', _) => "select-all",
                _ => return false,
            };
            return self.command(id, tx);
        }
        if tx.text_focused() || self.editing.is_some() {
            return false;
        }
        if !self.has_table() {
            if ev.key == Key::Escape {
                self.showing_deleted = false;
            }
            return false;
        }
        let p = self.sel().active;
        if self.sel().rect().is_single() && self.calc.choices(p).is_some() && !cmd && !ev.mods.ctrl
        {
            match &ev.key {
                Key::Enter => return self.open_picker(p, "", tx),
                Key::Down if ev.mods.alt => return self.open_picker(p, "", tx),
                Key::Text(s) if s != "=" && !s.chars().any(char::is_control) => {
                    return self.open_picker(p, s.trim_start(), tx);
                }
                Key::Backspace | Key::Delete
                    if self.sheet().cell(p).is_some_and(|c| c.choice.is_some()) =>
                {
                    self.change(tx, |s| s.choose(p, None));
                    return true;
                }
                _ => {}
            }
        }
        if let Some(step) = grid::arrow(&ev.key) {
            if cmd {
                self.jump(step, shift, tx);
            } else {
                self.go(step, shift, tx);
            }
            return true;
        }
        let page = ((self.viewport[3] - grid::HEAD_H) / grid::ROW_H).max(2.0) as i32 - 1;
        match &ev.key {
            Key::Text(t) if !cmd && !ev.mods.ctrl && !t.chars().any(char::is_control) => {
                self.begin_edit(Place::Cell, Some(t), tx);
            }
            Key::Enter | Key::Function(2) => self.begin_edit(Place::Cell, None, tx),
            Key::Tab => self.next_col(shift, tx),
            Key::Backspace | Key::Delete => return self.command("clear", tx),
            Key::PageDown => self.go((0, page), shift, tx),
            Key::PageUp => self.go((0, -page), shift, tx),
            Key::Home => self.go((-(crate::engine::refs::MAX_COLS as i32), 0), shift, tx),
            Key::Escape if self.popover.is_some() => self.popover = None,
            Key::Escape if self.showing_deleted => self.showing_deleted = false,
            Key::Escape => self.clip = None,
            _ => return false,
        }
        true
    }

    /// Runs a named command. Menus, keys and the toolbar all come here.
    pub fn command(&mut self, id: &str, tx: &mut Tx) -> bool {
        self.popover = None;
        // These leave a cell being edited as it is.
        match id {
            "sidebar" => {
                self.sidebar = !self.sidebar;
                return true;
            }
            "deleted" => {
                self.swipe.close();
                self.sidebar = true;
                self.showing_deleted = !self.showing_deleted && !self.deleted.is_empty();
                return true;
            }
            #[cfg(not(target_arch = "wasm32"))]
            id if id.starts_with("location:") => {
                if let Ok(i) = id["location:".len()..].parse::<usize>()
                    && i < self.link.places.len()
                {
                    self.toggle_visibility(&[i], tx);
                }
                return true;
            }
            #[cfg(not(target_arch = "wasm32"))]
            id if id.starts_with("folder:") => {
                if let Ok(i) = id["folder:".len()..].parse::<usize>()
                    && i < self.link.places.len()
                {
                    self.choose_folder(i, tx);
                }
                return true;
            }
            #[cfg(unix)]
            "agents" => {
                self.connect.look();
                self.popover = Some(Popover::Agents);
                return true;
            }
            "new" => {
                self.new_doc("", Default::default(), tx);
                return true;
            }
            "undo" | "redo" => {
                self.commit(tx);
                self.undo(tx, id == "redo");
                return true;
            }
            #[cfg(not(target_arch = "wasm32"))]
            "import" => {
                self.settle(tx);
                self.import(tx);
                return true;
            }
            _ if !self.has_table() => return false,
            "sum" | "average" | "count" | "min" | "max" if self.editing.is_none() => {
                self.total(id, tx);
                return true;
            }
            _ => self.commit(tx),
        }
        let r = self.sel().rect();
        let rows = |at, count| Splice {
            cols: false,
            at,
            count,
        };
        let cols = |at, count| Splice {
            cols: true,
            at,
            count,
        };
        let (w, h) = (i64::from(r.cols()), i64::from(r.rows()));
        match id {
            "copy" | "cut" => self.copy(id == "cut", tx),
            "paste" => tx.request_paste(),
            "clear" => self.change(tx, |s| s.clear(r)),
            "clear-style" => self.change(tx, |s| s.restyle(r, |st| *st = Style::default())),
            "select-all" => {
                let last = Pos::new(self.sheet().cols() - 1, self.sheet().rows() - 1);
                self.select(Pos::new(0, 0), last);
            }
            "bold" => {
                let on = !self.style().bold;
                self.restyle(tx, move |st| st.bold = on);
            }
            "italic" => {
                let on = !self.style().italic;
                self.restyle(tx, move |st| st.italic = on);
            }
            "left" => self.align(HAlign::Left, tx),
            "center" => self.align(HAlign::Center, tx),
            "right" => self.align(HAlign::Right, tx),
            "auto" => self.format(Format::Auto, tx),
            "number" => self.format(Format::Number, tx),
            "currency" => self.format(Format::Currency, tx),
            "percent" => self.format(Format::Percent, tx),
            "date" => self.format(Format::Date, tx),
            "text" => self.format(Format::Text, tx),
            "more-decimals" => self.decimals(1, tx),
            "fewer-decimals" => self.decimals(-1, tx),
            "row-above" => self.change(tx, |s| s.splice(rows(r.min.row, h))),
            "row-below" => self.change(tx, |s| s.splice(rows(r.max.row + 1, h))),
            "col-left" => self.change(tx, |s| s.splice(cols(r.min.col, w))),
            "col-right" => self.change(tx, |s| s.splice(cols(r.max.col + 1, w))),
            "delete-rows" => {
                self.change(tx, |s| s.splice(rows(r.min.row, -h)));
                let active = self.sel().active;
                self.select(
                    Pos::new(active.col, r.min.row),
                    Pos::new(active.col, r.min.row),
                );
            }
            "delete-cols" => {
                self.change(tx, |s| s.splice(cols(r.min.col, -w)));
                let active = self.sel().active;
                self.select(
                    Pos::new(r.min.col, active.row),
                    Pos::new(r.min.col, active.row),
                );
            }
            "sort-up" | "sort-down" => self.sort(self.sel().active.col, id == "sort-down", tx),
            "header" => self.change(tx, |s| s.header = !s.header),
            "fill-down" => self.fill_edge(true, tx),
            "fill-right" => self.fill_edge(false, tx),
            "copy-csv" => tx.copy(self.csv()),
            #[cfg(not(target_arch = "wasm32"))]
            "export" => self.export(tx),
            #[cfg(not(target_arch = "wasm32"))]
            id if id.starts_with("move:") => {
                self.transfer_pick(&self.doc().id.clone(), id, tx);
            }
            "duplicate" => {
                let id = self.doc().id.clone();
                self.duplicate_doc(&id, tx);
            }
            "delete" => {
                let id = self.doc().id.clone();
                self.delete_doc(&id, tx);
            }
            _ => match id.split_once(':').map(|(way, col)| (way, col.parse())) {
                Some((way @ ("sort-up" | "sort-down"), Ok(col))) => {
                    self.sort(col, way == "sort-down", tx);
                }
                _ => return false,
            },
        }
        true
    }

    /// The active cell's style, which the toolbar shows.
    pub fn style(&self) -> Style {
        self.sheet().style(self.sel().active)
    }

    /// The active cell's format, including one a formula took from its inputs.
    pub fn shown_format(&self) -> Format {
        self.calc
            .values()
            .get(&self.sel().active)
            .map_or(self.style().format, |c| c.format)
    }

    pub fn restyle(&mut self, tx: &mut Tx, f: impl Fn(&mut Style)) {
        let r = self.sel().rect();
        self.change(tx, |s| s.restyle(r, f));
    }

    fn align(&mut self, a: HAlign, tx: &mut Tx) {
        let next = (self.style().align != Some(a)).then_some(a);
        self.restyle(tx, move |st| st.align = next);
    }

    fn format(&mut self, format: Format, tx: &mut Tx) {
        self.restyle(tx, move |st| {
            st.format = format;
            st.decimals = None;
        });
    }

    pub fn tint(&mut self, fill: bool, tint: Option<Tint>, tx: &mut Tx) {
        self.commit(tx);
        self.restyle(tx, move |st| {
            if fill {
                st.fill = tint
            } else {
                st.color = tint
            }
        });
        self.popover = None;
    }

    fn decimals(&mut self, by: i8, tx: &mut Tx) {
        // Step from what the active cell shows now.
        let shown = self.calc.display(self.sheet(), self.sel().active);
        let places = shown
            .split_once('.')
            .map_or(0, |(_, f)| f.bytes().take_while(u8::is_ascii_digit).count());
        let next = (places as i8 + by).clamp(0, 10) as u8;
        self.restyle(tx, move |st| st.decimals = Some(next));
    }

    /// Sorts the selected rows by one of their columns, or the rows around a single cell.
    fn sort(&mut self, col: u32, descending: bool, tx: &mut Tx) {
        let sel = self.sel();
        let r = self.sheet().trim(sel.rect());
        let region = if r.rows() > 1 && r.cols() > 1 {
            self.sheet().sort_within(r)
        } else {
            self.sheet().sort_region(Pos::new(col, sel.active.row))
        };
        if let Some(region) = region {
            let order = self.calc.sort_order(region, col, descending);
            self.change(tx, |s| s.sort(&order));
        }
    }

    /// Copies the selection's first row or column over the rest of it, or into a single cell from
    /// its neighbour.
    fn fill_edge(&mut self, down: bool, tx: &mut Tx) {
        let r = self.sel().rect();
        let (src, dst) = if down {
            let top = if r.rows() == 1 {
                r.min.row.saturating_sub(1)
            } else {
                r.min.row
            };
            let row = |a, b| Rect::new(Pos::new(r.min.col, a), Pos::new(r.max.col, b));
            (row(top, top), row(top, r.max.row))
        } else {
            let left = if r.cols() == 1 {
                r.min.col.saturating_sub(1)
            } else {
                r.min.col
            };
            let col = |a, b| Rect::new(Pos::new(a, r.min.row), Pos::new(b, r.max.row));
            (col(left, left), col(left, r.max.col))
        };
        self.change(tx, |s| s.fill(src, dst));
    }

    /// Totals the selection beneath it, or starts a total of the numbers above the active cell.
    fn total(&mut self, id: &str, tx: &mut Tx) {
        let name = id.to_uppercase();
        let r = self.sheet().trim(self.sel().rect());
        let numbers = self.calc.summary(r).numbers;
        if !r.is_single() && numbers > 0 {
            let row = r.max.row + 1;
            let cols: Vec<u32> = (r.min.col..=r.max.col)
                .filter(|c| {
                    self.calc
                        .summary(Rect::new(Pos::new(*c, r.min.row), Pos::new(*c, r.max.row)))
                        .numbers
                        > 0
                })
                .collect();
            self.change(tx, |s| {
                for col in &cols {
                    let above = Rect::new(Pos::new(*col, r.min.row), Pos::new(*col, r.max.row));
                    s.enter(Pos::new(*col, row), &format!("={name}({above})"));
                }
            });
            let to = Pos::new(cols[0], row);
            self.select(to, to);
            grid::reveal(self, to, tx);
            return;
        }
        let at = self.sel().active;
        let number = |row: u32| matches!(self.calc.value(Pos::new(at.col, row)), Value::Num(_));
        let mut top = at.row;
        while top > 0 && number(top - 1) {
            top -= 1;
        }
        if top < at.row {
            let above = Rect::new(Pos::new(at.col, top), Pos::new(at.col, at.row - 1));
            self.begin_edit(Place::Cell, Some(&format!("={name}({above})")), tx);
        } else {
            self.begin_edit(Place::Cell, Some(&format!("={name}(")), tx);
        }
    }

    fn copy(&mut self, cut: bool, tx: &mut Tx) {
        let rect = self.sheet().trim(self.sel().rect());
        let rows = (rect.min.row..=rect.max.row).map(|r| {
            (rect.min.col..=rect.max.col)
                .map(|c| self.calc.display(self.sheet(), Pos::new(c, r)))
                .collect()
        });
        let text = delimited::write(rows, '\t');
        let cells = rect
            .iter()
            .map(|p| self.sheet().cell(p).cloned().unwrap_or_default())
            .collect();
        tx.copy(text.clone());
        self.clip = Some(Clip {
            text,
            doc: self.doc().id.clone(),
            rect,
            cells,
            cut,
        });
    }

    pub fn paste(&mut self, text: &str, tx: &mut Tx) {
        if !self.has_table() {
            return;
        }
        self.commit(tx);
        let at = self.sel().rect();
        // Line endings may come back changed from the system clipboard.
        let same = |a: &str, b: &str| {
            a.replace("\r\n", "\n").trim_end_matches('\n') == b.trim_end_matches('\n')
        };
        let clip = self.clip.as_ref().filter(|c| same(text, &c.text));
        // Check the whole paste before clearing a cut or changing any cells.
        let mut sheet = self.sheet().clone();
        let mut picks = Picks::default();
        let landed = if let Some(c) = clip {
            let (w, h) = (c.rect.cols(), c.rect.rows());
            // A copy repeats to fill a selection that is a multiple of its size.
            let dst = self.sheet().trim(at);
            let tiles = !c.cut && dst.cols().is_multiple_of(w) && dst.rows().is_multiple_of(h);
            let max = if tiles {
                dst.max
            } else {
                Pos::new(at.min.col + w - 1, at.min.row + h - 1)
            };
            let dst = Rect::new(at.min, max);
            let (cells, cut, src) = (&c.cells, c.cut && c.doc == self.doc().id, c.rect);
            if cut {
                for p in src.iter() {
                    sheet.put(p, Cell::default());
                }
            }
            for p in dst.iter() {
                let (dc, dr) = ((p.col - dst.min.col) % w, (p.row - dst.min.row) % h);
                let mut cell = cells[(dr * w + dc) as usize].clone();
                if !cell.is_formula() && picks.pick(&mut sheet, p, cell.input.as_ref()) {
                    continue;
                }
                if cell.is_formula() && !cut {
                    let (dcol, drow) = (
                        i64::from(p.col) - i64::from(src.min.col + dc),
                        i64::from(p.row) - i64::from(src.min.row + dr),
                    );
                    cell.input = crate::engine::parse::shift_input(&cell.input, dcol, drow).into();
                }
                sheet.put(p, cell);
            }
            dst
        } else {
            let rows = delimited::read(text, '\t');
            let w = rows.iter().map(Vec::len).max().unwrap_or(1) as u32;
            // One copied value fills the whole selection.
            let single = rows.len() == 1 && w == 1;
            let dst = if single {
                self.sheet().trim(at)
            } else {
                Rect::new(
                    at.min,
                    Pos::new(at.min.col + w - 1, at.min.row + rows.len() as u32 - 1),
                )
            };
            if single {
                for p in dst.iter() {
                    picks.enter(&mut sheet, p, &rows[0][0]);
                }
            } else {
                for (r, row) in rows.iter().enumerate() {
                    for (c, input) in row.iter().enumerate() {
                        let p = Pos::new(dst.min.col + c as u32, dst.min.row + r as u32);
                        picks.enter(&mut sheet, p, input);
                    }
                }
            }
            dst
        };
        if let Err((p, ..)) = picks.apply(&mut sheet, now_serial()) {
            self.open_picker(p, "", tx);
            return;
        }
        // A copy pastes again and again; a cut moves its cells once.
        if clip.is_none_or(|c| c.cut) {
            self.clip = None;
        }
        self.change(tx, |s| *s = sheet);
        self.select(landed.min, landed.max);
    }

    /// The table as shown, for other spreadsheets.
    fn csv(&self) -> String {
        let (cols, rows) = self.sheet().used();
        let row = |r| {
            (0..cols)
                .map(|c| self.calc.display(self.sheet(), Pos::new(c, r)))
                .collect()
        };
        delimited::write((0..rows).map(row), ',')
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn import(&mut self, tx: &mut Tx) {
        let options = rune::FileDialogOptions {
            title: "Import CSV".into(),
            filters: vec![(
                "Tables".into(),
                vec!["csv".into(), "tsv".into(), "txt".into()],
            )],
            ..Default::default()
        };
        tx.open_file(options, |s: &mut Self, picked, tx| {
            let Ok(Some(path)) = picked else { return };
            let Ok(text) = std::fs::read(&path) else {
                return;
            };
            let text = String::from_utf8_lossy(&text);
            let sep = if path.extension().is_some_and(|e| e == "csv") {
                ','
            } else {
                '\t'
            };
            let mut sheet = crate::engine::Sheet::default();
            for (r, row) in delimited::read(&text, sep).iter().enumerate() {
                for (c, input) in row.iter().enumerate().filter(|(_, i)| !i.is_empty()) {
                    sheet.enter(Pos::new(c as u32, r as u32), input);
                }
            }
            sheet.header = true;
            let title = path
                .file_stem()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            s.new_doc(&title, sheet, tx);
        });
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn export(&mut self, tx: &mut Tx) {
        let name = if self.doc().title.is_empty() {
            "Untitled"
        } else {
            &self.doc().title
        };
        let options = rune::FileDialogOptions {
            title: "Export CSV".into(),
            file_name: Some(format!("{}.csv", name.replace(['/', ':'], "-"))),
            ..Default::default()
        };
        let csv = self.csv();
        tx.save_file(options, move |_: &mut Self, picked, tx| {
            if let Ok(Some(path)) = picked
                && let Err(e) = std::fs::write(&path, csv)
            {
                tx.announce(format!("Couldn’t export: {e}"), rune::LiveRegion::Assertive);
            }
        });
    }
}

/// Adds `(id, title)` pairs to a menu, with a separator at each empty id.
fn add(menu: PopupMenu, items: &[(&str, &str)]) -> PopupMenu {
    items.iter().fold(menu, |m, (id, title)| {
        if id.is_empty() {
            m.separator()
        } else {
            m.item(PopupItem::new(*id, *title))
        }
    })
}

/// Adds the sort commands, which ask for the column when several are selected.
fn add_sorts(menu: PopupMenu, app: &App) -> PopupMenu {
    let sheet = app.sheet();
    let r = sheet.trim(app.sel().rect());
    let ways = [
        ("sort-up", "Sort Ascending"),
        ("sort-down", "Sort Descending"),
    ];
    if r.cols() == 1 {
        return add(menu, &ways);
    }
    ways.into_iter().fold(menu, |m, (id, title)| {
        let columns = (r.min.col..=r.max.col).map(|c| {
            let heading = Pos::new(c, 0);
            let mut name = format!("Column {}", col_name(c));
            if sheet.header && !sheet.input(heading).is_empty() {
                name = format!("{name} ({})", app.calc.display(sheet, heading));
            }
            PopupItem::new(format!("{id}:{c}"), name)
        });
        m.submenu(format!("{title} By"), PopupMenu::new().items(columns))
    })
}

pub fn cell_menu(app: &App) -> PopupMenu {
    let r = app.sel().rect();
    let rows = if r.rows() == 1 {
        "Delete Row".into()
    } else {
        format!("Delete {} Rows", r.rows())
    };
    let cols = if r.cols() == 1 {
        "Delete Column".into()
    } else {
        format!("Delete {} Columns", r.cols())
    };
    let m = add(
        PopupMenu::new(),
        &[
            ("cut", "Cut"),
            ("copy", "Copy"),
            ("paste", "Paste"),
            ("", ""),
            ("row-above", "Insert Row Above"),
            ("row-below", "Insert Row Below"),
            ("col-left", "Insert Column Before"),
            ("col-right", "Insert Column After"),
            ("", ""),
        ],
    );
    add(
        add_sorts(m, app),
        &[
            ("", ""),
            ("clear", "Clear Contents"),
            ("clear-style", "Clear Formatting"),
            ("delete-rows", &rows),
            ("delete-cols", &cols),
        ],
    )
}

pub fn format_menu(app: &App) -> PopupMenu {
    let now = app.shown_format();
    let item = |id: &str, title: &str, f: Format| PopupItem::new(id, title).checked(now == f);
    PopupMenu::new()
        .item(item("auto", "Automatic", Format::Auto))
        .item(item("number", "Number", Format::Number))
        .item(item("currency", "Currency", Format::Currency))
        .item(item("percent", "Percent", Format::Percent))
        .item(item("date", "Date", Format::Date))
        .item(item("text", "Plain Text", Format::Text))
        .separator()
        .item(PopupItem::new("more-decimals", "More Decimals"))
        .item(PopupItem::new("fewer-decimals", "Fewer Decimals"))
}

pub fn total_menu() -> PopupMenu {
    add(
        PopupMenu::new(),
        &[
            ("sum", "Sum"),
            ("average", "Average"),
            ("count", "Count"),
            ("min", "Minimum"),
            ("max", "Maximum"),
        ],
    )
}

pub fn more_menu(app: &App) -> PopupMenu {
    let m = PopupMenu::new()
        .item(PopupItem::new("header", "Keep First Row in View").checked(app.sheet().header))
        .separator();
    let m = add_sorts(m, app).separator();
    #[cfg(not(target_arch = "wasm32"))]
    let m = m
        .item(PopupItem::new("import", "Import CSV…"))
        .item(PopupItem::new("export", "Export CSV…"));
    let m = m
        .item(PopupItem::new("copy-csv", "Copy Table as CSV"))
        .separator();
    #[cfg(not(target_arch = "wasm32"))]
    let m = app.transfer_menu(&app.doc().id, m);
    m.item(PopupItem::new("duplicate", "Duplicate Table"))
        .item(PopupItem::new("delete", "Delete Table").destructive(true))
}

#[cfg(not(target_arch = "wasm32"))]
impl App {
    pub fn folder_menu(&self, places: &[usize], moving: Option<&str>) -> PopupMenu {
        let from = moving.map(|id| self.location(id));
        PopupMenu::new().items(places.iter().map(|&j| {
            let p = &self.link.places[j];
            PopupItem::new(j.to_string(), p.folder())
                .enabled(from != Some(j) && (from.is_none() || !p.empty))
        }))
    }

    pub fn locations_menu(&self) -> PopupMenu {
        let many = self.link.visible().count() > 1;
        let groups = self.link.groups(true);
        let menu = PopupMenu::new().items(groups.iter().flatten().map(|&i| {
            let p = &self.link.places[i];
            let item = PopupItem::new(format!("location:{i}"), self.link.title(i))
                .checked(!p.hidden)
                .enabled(many || p.hidden);
            if p.warning() {
                item.badge("Sync paused")
            } else {
                item
            }
        }));
        let drives: Vec<_> = groups
            .iter()
            .map(|g| g[0])
            .filter(|&i| self.link.places[i].can_choose())
            .collect();
        match drives.as_slice() {
            [] => menu,
            &[i] => {
                let name = &self.link.places[i].name;
                menu.separator().item(PopupItem::new(
                    format!("folder:{i}"),
                    format!("Add Folder in {name}…"),
                ))
            }
            _ => {
                let choices = drives.iter().map(|&i| {
                    let name = &self.link.places[i].name;
                    PopupItem::new(format!("folder:{i}"), format!("{name}…"))
                });
                menu.separator()
                    .submenu("Add Folder", PopupMenu::new().items(choices))
            }
        }
    }

    pub fn location_menu(
        &self,
        places: &[usize],
        nested: bool,
        at: rune::PointerPress,
        tx: &mut Tx,
    ) {
        let i = places[0];
        let p = &self.link.places[i];
        let dir = if places.len() > 1 { &p.root } else { &p.dir };
        let mut menu = PopupMenu::new();
        if dir.is_some() {
            menu = menu.item(PopupItem::new("show", "Show in Finder"));
            if !nested && p.can_choose() {
                menu = menu.item(PopupItem::new("folder", "Add Folder…"));
            }
            menu = menu.separator();
        }
        let can_hide = self.link.visible().any(|(j, _)| !places.contains(&j));
        menu = menu.item(PopupItem::new("hide", "Hide from Sidebar").enabled(can_hide));
        let places = places.to_vec();
        let dir = dir.clone();
        tx.popup_menu(menu, at, move |s: &mut App, picked, tx| match picked {
            Some("show") => {
                if let Some(dir) = &dir {
                    let _ = tx.open_path(if dir.exists() {
                        dir.as_path()
                    } else {
                        dir.parent().unwrap_or(dir)
                    });
                }
            }
            Some("folder") => s.choose_folder(i, tx),
            Some("hide") => s.toggle_visibility(&places, tx),
            _ => {}
        });
    }

    pub fn transfer_menu(&self, id: &str, menu: PopupMenu) -> PopupMenu {
        let here = self.location(id);
        let mut choices = PopupMenu::new();
        for group in self.link.groups(false) {
            let item = |i: usize, title: &str| {
                PopupItem::new(format!("move:{i}"), title).enabled(!self.link.places[i].empty)
            };
            let first = &self.link.places[group[0]];
            if group.len() > 1 {
                let folders = group
                    .into_iter()
                    .filter(|&i| i != here)
                    .map(|i| item(i, &self.link.places[i].folder()));
                choices = choices.submenu(&first.name, PopupMenu::new().items(folders));
            } else if group[0] != here {
                choices = choices.item(item(group[0], &first.name));
            }
        }
        if choices.entries().is_empty() {
            menu
        } else {
            menu.submenu("Move To", choices).separator()
        }
    }

    pub fn transfer_pick(&mut self, id: &str, picked: &str, tx: &mut Tx) {
        if let Some(place) = picked.strip_prefix("move:")
            && let Ok(i) = place.parse::<usize>()
            && i < self.link.places.len()
        {
            self.transfer(id, i, false, tx);
        }
    }
}
