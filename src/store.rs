//! The tables a person keeps, saved as they work: a preferences file natively, `localStorage` in
//! a browser.

#[cfg(not(target_arch = "wasm32"))]
use std::{collections::BTreeMap, path::PathBuf};

use rune::prefs::Prefs;
use serde::{Deserialize, Serialize};

use crate::engine::choices::Choice;
use crate::engine::filters::Filter;
use crate::engine::{Cell, Pos, Sheet, Style};
#[cfg(not(target_arch = "wasm32"))]
use crate::sync::{Location, Synced};

pub struct Doc {
    pub id: String,
    pub title: String,
    /// Milliseconds since 1970, UTC.
    pub modified: i64,
    pub sheet: Sheet,
    pub undo: Vec<(Sheet, Selection)>,
    pub redo: Vec<(Sheet, Selection)>,
    pub sel: Selection,
}

/// The active cell, and the opposite corner of the rectangle selected from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub active: Pos,
    pub far: Pos,
}

impl Selection {
    pub const fn cell(p: Pos) -> Self {
        Self { active: p, far: p }
    }

    pub fn rect(&self) -> crate::engine::Rect {
        crate::engine::Rect::new(self.active, self.far)
    }
}

impl Doc {
    pub fn new(id: String, title: String, modified: i64, sheet: Sheet) -> Self {
        Self {
            id,
            title,
            modified,
            sheet,
            undo: Vec::new(),
            redo: Vec::new(),
            sel: Selection::cell(Pos::new(0, 0)),
        }
    }

    /// Selects as much of `sel` as is on the sheet.
    pub fn select(&mut self, sel: Selection) {
        let (cols, rows) = (self.sheet.cols(), self.sheet.rows());
        let clamp = |p: Pos| Pos::new(p.col.min(cols - 1), p.row.min(rows - 1));
        self.sel = Selection {
            active: clamp(sel.active),
            far: clamp(sel.far),
        };
    }
}

/// A table as written to disk.
#[derive(Clone, Serialize, Deserialize)]
pub struct Saved {
    pub title: String,
    pub modified: i64,
    header: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    frozen: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    filters: Vec<(u32, Filter)>,
    widths: Vec<(u32, f32)>,
    cells: Vec<(u32, u32, String, Style)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    choices: Vec<(u32, u32, Choice)>,
}

impl Saved {
    pub fn of(doc: &Doc) -> Self {
        Self {
            title: doc.title.clone(),
            modified: doc.modified,
            header: doc.sheet.header,
            frozen: (doc.sheet.frozen != 0).then_some(doc.sheet.frozen),
            filters: doc
                .sheet
                .filters
                .iter()
                .map(|(&c, f)| (c, f.clone()))
                .collect(),
            widths: doc.sheet.widths().iter().map(|(c, w)| (*c, *w)).collect(),
            cells: doc
                .sheet
                .cells()
                .iter()
                .map(|(p, c)| (p.col, p.row, c.input.to_string(), c.style))
                .collect(),
            choices: doc
                .sheet
                .cells()
                .iter()
                .filter_map(|(p, c)| Some((p.col, p.row, c.choice.as_deref()?.clone())))
                .collect(),
        }
    }

    pub fn parse(json: &str) -> Option<Self> {
        serde_json::from_str(json).ok()
    }

    pub fn json(&self) -> String {
        serde_json::to_string(self).expect("a table has no maps with odd keys")
    }

    pub fn sheet(self) -> Sheet {
        let mut sheet = Sheet::default();
        sheet.header = self.header;
        for (col, w) in self.widths {
            sheet.set_width(col, w);
        }
        for (col, row, input, style) in self.cells {
            sheet.put(
                Pos::new(col, row),
                Cell {
                    input: input.into(),
                    style,
                    choice: None,
                },
            );
        }
        for (col, row, picked) in self.choices {
            sheet.choose(Pos::new(col, row), Some(&picked));
        }
        sheet.frozen = self.frozen.unwrap_or_default().min(sheet.cols() - 1);
        sheet.filters = self
            .filters
            .into_iter()
            .filter(|(c, _)| *c < sheet.cols())
            .collect();
        sheet
    }
}

pub const IDS: &str = "tables";

fn key(id: &str) -> String {
    format!("table.{id}")
}

pub fn load(prefs: &Prefs) -> Option<Vec<Doc>> {
    let ids: String = prefs.get(IDS)?;
    let docs = ids.split_whitespace().filter_map(|id| {
        let saved = Saved::parse(&prefs.get::<String>(&key(id))?)?;
        let (title, modified) = (saved.title.clone(), saved.modified);
        Some(Doc::new(id.into(), title, modified, saved.sheet()))
    });
    Some(docs.collect())
}

pub fn save(prefs: &mut Prefs, doc: &Doc) -> bool {
    prefs.set(&key(&doc.id), &Saved::of(doc).json()).is_ok()
}

/// The saved versions of the live tables. A damaged record that failed to load isn't live.
#[cfg(not(target_arch = "wasm32"))]
pub fn raw(prefs: &Prefs, docs: &[Doc]) -> BTreeMap<String, String> {
    docs.iter()
        .filter_map(|doc| Some((doc.id.clone(), prefs.get(&key(&doc.id))?)))
        .collect()
}

#[cfg(not(target_arch = "wasm32"))]
const FOLDER: &str = "folder";
#[cfg(not(target_arch = "wasm32"))]
const SYNCED: &str = "synced";

/// The folder tables are kept in step with, and what was last agreed with it.
#[cfg(not(target_arch = "wasm32"))]
pub fn load_link(prefs: &Prefs) -> (Option<PathBuf>, Synced) {
    let synced = prefs.get::<String>(SYNCED);
    (
        prefs.get::<String>(FOLDER).map(PathBuf::from),
        (synced.and_then(|s| serde_json::from_str(&s).ok())).unwrap_or_default(),
    )
}

#[cfg(not(target_arch = "wasm32"))]
pub fn locations(prefs: &Prefs) -> Result<Option<Vec<Location>>, &'static str> {
    if !prefs.contains("locations") {
        return Ok(None);
    }
    let places = prefs
        .get::<String>("locations")
        .and_then(|list| serde_json::from_str::<Vec<Location>>(&list).ok())
        .filter(|places| places.first().is_some_and(|p| p.dir.is_none()))
        .ok_or("Couldn’t read the saved locations")?;
    Ok(Some(places))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn save_locations(prefs: &mut Prefs, places: &[Location]) {
    if let Ok(list) = serde_json::to_string(places)
        && prefs.get::<String>("locations").as_ref() != Some(&list)
        && prefs.set("locations", &list).is_ok()
        && prefs.get::<String>(FOLDER).is_some()
    {
        // An older version mustn't send the whole library to the old folder on downgrade.
        prefs.remove(FOLDER).ok();
        prefs.remove(SYNCED).ok();
    }
}

pub fn save_ids(prefs: &mut Prefs, docs: &[Doc]) -> bool {
    let ids: Vec<&str> = docs.iter().map(|d| d.id.as_str()).collect();
    prefs.set(IDS, &ids.join(" ")).is_ok()
}

pub fn remove(prefs: &mut Prefs, id: &str) -> bool {
    prefs.remove(&key(id)).is_ok()
}

/// A deleted table, kept for a while in case it's wanted back.
pub struct Deleted {
    pub doc: Doc,
    /// When it was deleted, in milliseconds since 1970.
    pub at: i64,
}

/// The deleted tables, which keep their saved copies under the same keys as the others.
const DELETED: &str = "deleted";
/// How long a deleted table is kept.
pub const KEEP_MS: i64 = 30 * DAY_MS;
const DAY_MS: i64 = 86_400_000;

impl Deleted {
    /// Count a partial day as a day, as in Recently Deleted.
    pub fn days_left(&self, now: i64) -> i64 {
        let age = now.saturating_sub(self.at).clamp(0, KEEP_MS);
        (KEEP_MS - age + DAY_MS - 1) / DAY_MS
    }
}

/// The deleted tables, newest first. Ones kept their full time are deleted for good.
pub fn load_deleted(prefs: &mut Prefs, now: i64) -> Vec<Deleted> {
    let list: String = prefs.get(DELETED).unwrap_or_default();
    let live: String = prefs.get(IDS).unwrap_or_default();
    let mut kept = Vec::new();
    for item in list.split_whitespace() {
        let Some((id, at)) = item.split_once(':') else {
            continue;
        };
        // One that came back from elsewhere is in the list again.
        if live.split_whitespace().any(|l| l == id) {
            continue;
        }
        let at = at.parse().unwrap_or(now);
        let saved = prefs.get::<String>(&key(id)).and_then(|s| Saved::parse(&s));
        match saved {
            Some(saved) if now.saturating_sub(at) < KEEP_MS => {
                let (title, modified) = (saved.title.clone(), saved.modified);
                let doc = Doc::new(id.into(), title, modified, saved.sheet());
                kept.push(Deleted { doc, at });
            }
            _ => drop(remove(prefs, id)),
        }
    }
    save_deleted(prefs, &kept);
    kept
}

pub fn save_deleted(prefs: &mut Prefs, deleted: &[Deleted]) -> bool {
    let list: Vec<String> = (deleted.iter())
        .map(|d| format!("{}:{}", d.doc.id, d.at))
        .collect();
    prefs.set(DELETED, &list.join(" ")).is_ok()
}
