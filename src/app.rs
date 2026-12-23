//! What the window shows, and the table-level things a person does: open, make, rename, undo.

use std::cell::Cell as StdCell;
use std::rc::Rc;

use rune::prefs::Prefs;
use rune::time::{SystemTime, UNIX_EPOCH};
use rune::{LocalTime, PopupMenuRequest, TextEdit, Tx};

use crate::edit::Editing;
use crate::engine::{Calc, Cell, Pos, Rect, Sheet, Tint, date};
use crate::grid::{self, Band};
use crate::samples;
use crate::store::{self, Deleted, Doc, Selection};
use crate::swipe::Swipe;

pub const APP_ID: &str = "app.tables";
/// Seconds of quiet after an edit before it's written.
const SAVE_AFTER: f64 = 0.4;
const UNDO_LIMIT: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Popover {
    Filter,
    TextColor,
    Fill,
    FormulaColor {
        index: usize,
        tint: Tint,
        anchor: [f32; 4],
    },
    Conditional {
        comparison: crate::engine::sheet::Comparison,
        tint: Tint,
    },
    #[cfg(not(target_arch = "wasm32"))]
    Sync(usize),
    /// The apps whose agents can work in the tables.
    #[cfg(unix)]
    Agents,
}

/// Cells on the clipboard, kept so a paste inside the app carries formulas and styles.
#[derive(Clone)]
pub struct Clip {
    /// The text also given to the system clipboard. Another app's copy replaces it there, and
    /// then this no longer applies.
    pub text: String,
    pub doc: String,
    pub rect: Rect,
    pub cells: Vec<Cell>,
    pub rows: Vec<u32>,
    pub cut: bool,
}

/// What a held pointer is doing in the grid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hold {
    Select,
    Columns,
    Rows,
    /// Writing a reference into the formula being edited.
    Point(Pos),
    Fill(Rect),
    Resize {
        col: u32,
        from: f32,
    },
}

/// Changes in the sidebar since the last edit to a table.
enum Action {
    Deleted(String),
    #[cfg(not(target_arch = "wasm32"))]
    Moved(String, usize),
    #[cfg(not(target_arch = "wasm32"))]
    Copied(String),
}

pub struct App {
    pub docs: Vec<Doc>,
    /// Index into `docs` of the table on screen.
    pub open: usize,
    pub calc: Calc,
    pub rows: crate::engine::filters::Rows,
    pub editing: Option<Editing>,
    /// The text being edited in a cell or the formula bar.
    pub input: TextEdit,
    pub title: TextEdit,
    pub search: TextEdit,
    pub sidebar: bool,
    pub popover: Option<Popover>,
    pub filter: Option<crate::ui::filter::Menu>,
    /// Draft threshold. A rule only reaches the sheet on Apply.
    pub threshold: TextEdit,
    /// Whether the colour popover also shows Tailwind's colours.
    pub more_colors: bool,
    /// The one of those under the pointer.
    pub over_color: Option<Tint>,
    /// A context menu on platforms without native ones.
    pub menu: Option<PopupMenuRequest>,
    /// The table whose context menu is open. It needn't be the one on screen.
    pub menu_table: Option<String>,
    pub swipe: Swipe,
    /// Deleted tables, newest first.
    pub deleted: Vec<Deleted>,
    /// The list shows the deleted tables instead.
    pub showing_deleted: bool,
    actions: Vec<Action>,
    pub clip: Option<Clip>,
    pub hold: Option<Hold>,
    /// Return goes back to the column a run of Tabs began in.
    pub tab_from: Option<u32>,
    /// The grid's scroll offset, updated as it scrolls without redrawing the view.
    pub scroll: Rc<StdCell<[f32; 2]>>,
    /// The grid viewport's rect in the window.
    pub viewport: [f32; 4],
    /// The rows and columns currently drawn.
    pub band: Band,
    pub prefs: Prefs,
    /// The window's last appearance, for drawing the same grid for an agent.
    #[cfg(unix)]
    pub dark: StdCell<bool>,
    #[cfg(not(target_arch = "wasm32"))]
    pub link: crate::sync::Link,
    #[cfg(unix)]
    pub connect: crate::connect::Connect,
    #[cfg(unix)]
    pub updates: crate::update::Updates,
    /// When unsaved edits are due to be written, on the window's clock.
    save_at: Option<f64>,
    /// The ids of the tables those edits are in.
    unsaved: Vec<String>,
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// The local date and time as a spreadsheet serial.
pub fn now_serial() -> f64 {
    let ms = now_ms();
    let offset = i64::from(LocalTime::at(ms).offset) * 1000;
    (ms + offset) as f64 / 86_400_000.0 + date::UNIX_EPOCH
}

impl App {
    pub fn launch() -> Self {
        Self::with(Prefs::open(APP_ID))
    }

    pub fn with(mut prefs: Prefs) -> Self {
        let saved = store::load(&prefs);
        let deleted = store::load_deleted(&mut prefs, now_ms());
        let fresh = saved.is_none();
        let mut docs = saved.unwrap_or_else(|| samples::all(now_ms()));
        docs.sort_by_key(|d| std::cmp::Reverse(d.modified));
        let mut app = Self {
            docs,
            open: 0,
            calc: Calc::default(),
            rows: Default::default(),
            editing: None,
            input: TextEdit::new(""),
            title: TextEdit::new(""),
            search: TextEdit::new(""),
            sidebar: true,
            popover: None,
            filter: None,
            threshold: TextEdit::new(""),
            more_colors: false,
            over_color: None,
            menu: None,
            menu_table: None,
            swipe: Swipe::default(),
            deleted,
            showing_deleted: false,
            actions: Vec::new(),
            clip: None,
            hold: None,
            tab_from: None,
            scroll: Rc::default(),
            viewport: [0.0, 0.0, 900.0, 700.0],
            band: Band::default(),
            prefs,
            #[cfg(unix)]
            dark: StdCell::new(false),
            #[cfg(not(target_arch = "wasm32"))]
            link: Default::default(),
            #[cfg(unix)]
            connect: Default::default(),
            #[cfg(unix)]
            updates: Default::default(),
            save_at: None,
            unsaved: Vec::new(),
        };
        if fresh {
            for doc in &app.docs {
                store::save(&mut app.prefs, doc);
            }
            store::save_ids(&mut app.prefs, &app.docs);
        }
        #[cfg(not(target_arch = "wasm32"))]
        app.load_link();
        if !app.docs.is_empty() {
            app.show(app.first_visible().unwrap_or(0));
        }
        app
    }

    pub fn doc(&self) -> &Doc {
        &self.docs[self.open]
    }

    pub fn doc_mut(&mut self) -> &mut Doc {
        &mut self.docs[self.open]
    }

    pub fn visible(&self, _doc: &Doc) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return !self.link.places[self.location(&_doc.id)].hidden;
        #[cfg(target_arch = "wasm32")]
        true
    }

    pub fn has_table(&self) -> bool {
        self.docs.get(self.open).is_some_and(|d| self.visible(d))
    }

    fn first_visible(&self) -> Option<usize> {
        self.docs.iter().position(|d| self.visible(d))
    }

    /// Hiding a location or adding the first visible table can leave the selection hidden.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn show_visible(&mut self, tx: &mut Tx) {
        if !self.has_table()
            && let Some(i) = self.first_visible()
        {
            self.show(i);
            tx.scroll_to_instant(grid::SCROLLER, 0.0, 0.0);
        }
    }

    pub fn sheet(&self) -> &Sheet {
        &self.doc().sheet
    }

    pub fn sel(&self) -> Selection {
        self.doc().sel
    }

    fn show(&mut self, i: usize) {
        self.open = i;
        self.title = TextEdit::new(self.doc().title.clone());
        self.editing = None;
        self.popover = None;
        self.filter = None;
        self.hold = None;
        self.tab_from = None;
        self.scroll.set([0.0, 0.0]);
        self.recalc();
        self.band = grid::band(self);
    }

    pub fn recalc(&mut self) {
        if self.picking() {
            self.editing = None;
        }
        let sheet = self.doc().sheet.clone();
        self.calc.run(&sheet, now_serial());
        self.rows = crate::engine::filters::Rows::new(&sheet, &self.calc);
        let mut sel = self.sel();
        if !self.rows.visible(sel.active.row) || !self.rows.visible(sel.far.row) {
            sel.active.row = self.rows.nearest(sel.active.row);
            sel.far.row = self.rows.nearest(sel.far.row);
            self.doc_mut().select(sel);
        }
    }

    /// Runs one undoable change to the open table.
    pub fn change(&mut self, tx: &mut Tx, f: impl FnOnce(&mut Sheet)) {
        self.change_at(self.open, tx, f);
    }

    /// Runs one undoable change to the table at `i`, which then heads the list.
    pub fn change_at(&mut self, i: usize, tx: &mut Tx, f: impl FnOnce(&mut Sheet)) {
        let doc = &mut self.docs[i];
        let before = (doc.sheet.clone(), doc.sel);
        f(&mut doc.sheet);
        if doc.sheet == before.0 {
            return;
        }
        doc.select(doc.sel);
        doc.undo.push(before);
        if doc.undo.len() > UNDO_LIMIT {
            doc.undo.remove(0);
        }
        doc.redo.clear();
        self.touched_at(i, tx);
    }

    fn touched(&mut self, tx: &mut Tx) {
        self.touched_at(self.open, tx);
    }

    /// Marks a table edited now, which moves it to the top of the list.
    pub fn touched_at(&mut self, i: usize, tx: &mut Tx) {
        self.actions.clear();
        let mut doc = self.docs.remove(i);
        doc.modified = now_ms();
        if !self.unsaved.contains(&doc.id) {
            self.unsaved.push(doc.id.clone());
        }
        self.docs.insert(0, doc);
        if i == self.open {
            self.open = 0;
            self.recalc();
            self.band = grid::band(self);
        } else if i > self.open {
            self.open += 1;
        }
        let due = tx.clock() + SAVE_AFTER;
        self.save_at = Some(due);
        tx.wake_at(due);
    }

    pub fn undo(&mut self, tx: &mut Tx, redo: bool) {
        if !redo && let Some(action) = self.actions.pop() {
            self.showing_deleted = false;
            match action {
                Action::Deleted(id) => self.restore(&id, tx),
                #[cfg(not(target_arch = "wasm32"))]
                Action::Moved(id, place) => self.move_doc(&id, place, tx),
                #[cfg(not(target_arch = "wasm32"))]
                Action::Copied(id) => {
                    self.settle(tx);
                    if let Some(i) = self.docs.iter().position(|d| d.id == id) {
                        self.remove_doc(i, tx);
                        self.tables_saved();
                    }
                }
            }
            return;
        }
        if !self.has_table() {
            return;
        }
        let doc = self.doc_mut();
        let (from, to) = if redo {
            (&mut doc.redo, &mut doc.undo)
        } else {
            (&mut doc.undo, &mut doc.redo)
        };
        let Some((sheet, sel)) = from.pop() else {
            return;
        };
        to.push((
            std::mem::replace(&mut doc.sheet, sheet),
            std::mem::replace(&mut doc.sel, sel),
        ));
        self.touched(tx);
        grid::reveal(self, self.sel().active, tx);
    }

    /// Writes unsaved edits once they are due. Runs every frame.
    pub fn poll(&mut self, clock: f64, tx: &mut Tx) -> bool {
        match self.save_at {
            Some(due) if clock >= due => self.save(),
            Some(due) => tx.wake_at(due),
            None => {}
        }
        self.poll_swipe(clock, tx)
    }

    pub fn save(&mut self) {
        if self.save_at.take().is_some() {
            for id in std::mem::take(&mut self.unsaved) {
                if let Some(doc) = self.docs.iter().find(|d| d.id == id) {
                    store::save(&mut self.prefs, doc);
                }
            }
            store::save_ids(&mut self.prefs, &self.docs);
            #[cfg(not(target_arch = "wasm32"))]
            self.tables_saved();
        }
    }

    /// Leaves whatever is being edited, keeping it.
    pub fn settle(&mut self, tx: &mut Tx) {
        self.commit(tx);
        self.rename(tx);
        self.save();
    }

    pub fn select_doc(&mut self, id: &str, tx: &mut Tx) {
        self.swipe.close();
        if self.docs.get(self.open).is_some_and(|d| d.id == id) {
            return;
        }
        self.settle(tx);
        if let Some(i) = self.docs.iter().position(|d| d.id == id) {
            self.show(i);
            tx.scroll_to_instant(grid::SCROLLER, 0.0, 0.0);
            tx.blur();
            tx.instant();
        }
    }

    pub fn new_doc(&mut self, title: &str, sheet: Sheet, tx: &mut Tx) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.link.places[crate::sync::LOCAL].hidden {
            use rune::{PopupItem, PopupMenu};

            self.sidebar = true;
            if let Some(i) = self.link.default_location() {
                self.new_in(i, title, sheet, tx);
            } else if self.link.visible().next().is_some() {
                // With more than one drive, let the person choose where the new table goes.
                let menu = PopupMenu::new().items(
                    self.link
                        .visible()
                        .map(|(i, _)| PopupItem::new(i.to_string(), self.link.title(i))),
                );
                let title = title.to_string();
                tx.popup_menu(menu, "new", move |s: &mut App, picked, tx| {
                    if let Some(i) = picked.and_then(|id| id.parse().ok()) {
                        s.new_in(i, &title, sheet, tx);
                    }
                });
            }
            return;
        }
        self.new_in(0, title, sheet, tx);
    }

    pub fn new_in(&mut self, place: usize, title: &str, sheet: Sheet, tx: &mut Tx) {
        self.swipe.close();
        self.settle(tx);
        self.search.clear();
        self.showing_deleted = false;
        self.add_doc(title, sheet);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let id = self.docs[0].id.clone();
            self.put_in(&id, place);
            self.reveal_doc(&id, tx);
        }
        #[cfg(target_arch = "wasm32")]
        let _ = place;
        self.show(0);
        self.touched(tx);
        tx.scroll_to_instant(grid::SCROLLER, 0.0, 0.0);
        tx.blur();
        tx.instant();
    }

    pub fn has_id(&self, id: &str) -> bool {
        self.docs.iter().any(|d| d.id == id) || self.deleted.iter().any(|d| d.doc.id == id)
    }

    pub fn new_id(&self) -> String {
        let mut id = now_ms();
        while self.has_id(&id.to_string()) {
            id += 1;
        }
        id.to_string()
    }

    /// Puts a new table at the top of the list, leaving the open one on screen.
    pub fn add_doc(&mut self, title: &str, sheet: Sheet) {
        let doc = Doc::new(self.new_id(), title.into(), now_ms(), sheet);
        self.docs.insert(0, doc);
        if self.docs.len() == 1 {
            self.show(0);
        } else {
            self.open += 1;
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn transfer(&mut self, id: &str, to: usize, copy: bool, tx: &mut Tx) {
        self.settle(tx);
        let from = self.location(id);
        if from == to || self.link.places[to].empty {
            return;
        }
        let Some(d) = self.docs.iter().find(|d| d.id == id) else {
            return;
        };
        if copy {
            let (title, sheet) = (d.title.clone(), d.sheet.clone());
            self.new_in(to, &title, sheet, tx);
            self.actions.push(Action::Copied(self.doc().id.clone()));
        } else {
            self.move_doc(id, to, tx);
            self.actions.push(Action::Moved(id.into(), from));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn move_doc(&mut self, id: &str, to: usize, tx: &mut Tx) {
        if !self.docs.iter().any(|d| d.id == id) {
            return;
        }
        self.select_doc(id, tx);
        self.put_in(id, to);
        self.reveal_doc(id, tx);
        self.tables_saved();
        tx.instant();
    }

    pub fn duplicate_doc(&mut self, id: &str, tx: &mut Tx) {
        self.settle(tx);
        if let Some(d) = self.docs.iter().find(|d| d.id == id) {
            let (title, sheet) = (format!("{} copy", d.title), d.sheet.clone());
            #[cfg(not(target_arch = "wasm32"))]
            let place = self.location(id);
            #[cfg(target_arch = "wasm32")]
            let place = 0;
            self.new_in(place, &title, sheet, tx);
        }
    }

    pub fn delete_doc(&mut self, id: &str, tx: &mut Tx) {
        self.swipe.close();
        self.settle(tx);
        if let Some(i) = self.docs.iter().position(|d| d.id == id)
            && self.remove_doc(i, tx)
        {
            self.actions.push(Action::Deleted(id.into()));
            #[cfg(not(target_arch = "wasm32"))]
            self.tables_saved();
        }
    }

    /// Moves the table at `i` to the deleted ones.
    pub fn remove_doc(&mut self, i: usize, tx: &mut Tx) -> bool {
        // A deletion can remove the synced file. Keep a recoverable copy here first.
        if !store::save(&mut self.prefs, &self.docs[i]) {
            return false;
        }
        let was_open = i == self.open;
        let doc = self.docs.remove(i);
        self.deleted.insert(0, Deleted { doc, at: now_ms() });
        if !store::save_deleted(&mut self.prefs, &self.deleted)
            || !store::save_ids(&mut self.prefs, &self.docs)
        {
            // Prefs also changes its in-memory copy when a write fails.
            self.docs.insert(i, self.deleted.remove(0).doc);
            store::save_ids(&mut self.prefs, &self.docs);
            store::save_deleted(&mut self.prefs, &self.deleted);
            return false;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let id = self.deleted[0].doc.id.clone();
            self.remember_deletion(&id);
        }
        if self.docs.is_empty() {
            self.open = 0;
            self.title = TextEdit::new("");
            self.editing = None;
            self.hold = None;
            self.popover = None;
            tx.blur();
        } else if was_open {
            let next = i.min(self.docs.len() - 1);
            self.show(if self.visible(&self.docs[next]) {
                next
            } else {
                self.first_visible().unwrap_or(next)
            });
            tx.scroll_to_instant(grid::SCROLLER, 0.0, 0.0);
        } else if i < self.open {
            self.open -= 1;
        }
        true
    }

    /// Puts a deleted table back in the list where its date places it, and opens it.
    pub fn restore(&mut self, id: &str, tx: &mut Tx) {
        let Some(k) = self.deleted.iter().position(|d| d.doc.id == id) else {
            return;
        };
        self.swipe.close();
        self.settle(tx);
        let Deleted { doc, at } = self.deleted.remove(k);
        let i = (self.docs.iter())
            .position(|d| d.modified < doc.modified)
            .unwrap_or(self.docs.len());
        self.docs.insert(i, doc);
        // If interrupted between writes, load_deleted skips a table already back in the list.
        if !store::save_ids(&mut self.prefs, &self.docs) {
            let doc = self.docs.remove(i);
            self.deleted.insert(k, Deleted { doc, at });
            store::save_ids(&mut self.prefs, &self.docs);
            return;
        }
        self.actions
            .retain(|a| !matches!(a, Action::Deleted(u) if u == id));
        store::save_deleted(&mut self.prefs, &self.deleted);
        if self.deleted.is_empty() {
            self.showing_deleted = false;
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.reveal_doc(id, tx);
        #[cfg(not(target_arch = "wasm32"))]
        self.tables_saved();
        self.show(i);
        tx.scroll_to_instant(grid::SCROLLER, 0.0, 0.0);
        tx.blur();
        tx.instant();
    }

    /// Deletes a deleted table for good.
    pub fn purge(&mut self, id: &str, _: &mut Tx) {
        let Some(k) = self.deleted.iter().position(|d| d.doc.id == id) else {
            return;
        };
        self.swipe.close();
        self.actions
            .retain(|a| !matches!(a, Action::Deleted(u) if u == id));
        self.deleted.remove(k);
        store::remove(&mut self.prefs, id);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let place = self.location(id);
            self.link.places[place].files.remove(id);
            self.save_places();
        }
        store::save_deleted(&mut self.prefs, &self.deleted);
        if self.deleted.is_empty() {
            self.showing_deleted = false;
        }
    }

    /// Whether a table has edits still to be written.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn is_unsaved(&self, id: &str) -> bool {
        self.unsaved.iter().any(|u| u == id)
    }

    /// Whether the title field holds a name still being typed.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn is_renaming(&self) -> bool {
        self.title.text.trim() != self.doc().title
    }

    /// Replaces a table with a version from elsewhere, or adds it.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn take(&mut self, id: &str, saved: store::Saved) {
        let (title, modified) = (saved.title.clone(), saved.modified);
        let sheet = saved.sheet();
        let Some(i) = self.docs.iter().position(|d| d.id == id) else {
            // An edit elsewhere outlives deleting it here.
            if self.deleted.iter().any(|d| d.doc.id == id) {
                self.deleted.retain(|d| d.doc.id != id);
                self.actions
                    .retain(|a| !matches!(a, Action::Deleted(u) if u == id));
                store::save_deleted(&mut self.prefs, &self.deleted);
            }
            let doc = Doc::new(id.into(), title, modified, sheet);
            store::save(&mut self.prefs, &doc);
            self.docs.push(doc);
            if self.docs.len() == 1 {
                self.show(0);
            }
            return;
        };
        if i == self.open && !self.is_renaming() {
            self.title = TextEdit::new(title.clone());
        }
        let doc = &mut self.docs[i];
        (doc.title, doc.modified) = (title, modified);
        doc.undo
            .push((std::mem::replace(&mut doc.sheet, sheet), doc.sel));
        doc.redo.clear();
        doc.select(doc.sel);
        store::save(&mut self.prefs, doc);
        if i == self.open {
            self.recalc();
            self.band = grid::band(self);
        }
    }

    /// Takes the title field's text as the open table's name.
    pub fn rename(&mut self, tx: &mut Tx) {
        if !self.has_table() {
            return;
        }
        let title = self.title.text.trim().to_string();
        if title != self.doc().title {
            self.doc_mut().title = title;
            self.touched(tx);
        }
    }

    /// Names the table at `i`, unless the title field holds a name still being typed.
    #[cfg(unix)]
    pub fn rename_at(&mut self, i: usize, title: &str, tx: &mut Tx) -> Result<(), String> {
        if i == self.open {
            if self.title.text.trim() != self.docs[i].title {
                return Err("The person is renaming this table. Try again shortly.".into());
            }
            self.title = TextEdit::new(title);
        }
        if self.docs[i].title != title {
            self.docs[i].title = title.into();
            self.touched_at(i, tx);
        }
        Ok(())
    }

    /// The tables that match the search, in list order.
    pub fn listed(&self) -> impl Iterator<Item = &Doc> {
        let q = self.search.text.trim().to_lowercase();
        let docs: Box<dyn Iterator<Item = &Doc>> = if self.showing_deleted {
            Box::new(self.deleted.iter().map(|d| &d.doc))
        } else {
            Box::new(self.docs.iter().filter(|d| self.visible(d)))
        };
        docs.filter(move |d| {
            q.is_empty()
                || d.title.to_lowercase().contains(&q)
                || d.sheet
                    .cells()
                    .values()
                    .any(|c| c.input.to_lowercase().contains(&q))
        })
    }
}
