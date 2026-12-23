//! What a local agent can do to the tables in visible locations.

use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;

use base64::prelude::{BASE64_STANDARD, Engine as _};
use rune::{LocalTime, Tx};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value as Json, json};

use crate::app::{App, now_ms, now_serial};
use crate::edit::tidy;
use crate::engine::choices::Choice;
use crate::engine::filters::Filter;
use crate::engine::functions::FUNCTIONS;
use crate::engine::refs::{MAX_COLS, MAX_ROWS, col_index};
use crate::engine::sheet::{Condition, Picks};
use crate::engine::value::ErrorKind;
use crate::engine::{
    Calc, Format, HAlign, Pos, Rect, Sheet, Splice, Style, Tint, Value, col_name, parse,
};
use crate::grid::screenshot::Screenshot;
use crate::store::{Deleted, Doc};
use crate::sync::LOCAL;

/// The most cells one read returns.
const READ_LIMIT: u32 = 5_000;
/// The most cells one call may format beyond the ones in use, each of which it creates.
const FORMAT_LIMIT: usize = 20_000;
/// The most entries in each of results, errors and new_errors.
const REPORT_LIMIT: usize = 100;

type Reply = Result<Json, String>;

pub fn instructions() -> String {
    let names: Vec<&str> = FUNCTIONS.iter().map(|f| f.name).collect();
    format!(
        "Tables is a small spreadsheet app on this computer. Edits appear in its window at once. \
         Only delete or restore a table when the person asks. If several match, ask which one. \
         Cells are named as in Excel: B2, A1:C9, \
         A:A. Use formulas for anything computed, so the table stays live. Right after \
         create_table, call open_table, so the person watches it take shape. The title already \
         shows above the cells, so leave it out of them. After an edit, check new_errors for \
         formula errors that appeared or changed. Check missing_choices for values no longer in \
         their SELECT lists. They still count in formulas. =SPARK(B2:M2) draws a small trend line \
         inside its cell. =CHECKBOX() returns TRUE or FALSE. =BAR(B2,C2) draws the ratio as a \
         percentage. COLOR(value,\"Blue\") keeps the value and gives it a color, for example \
         =SELECT(COLOR(\"To do\",\"Gray\"),COLOR(\"Done\",\"Green\")) or \
         =COLOR(BAR(B2,C2),IF(B2>C2,\"Red\",\"Green\")). Filters change visibility only. \
         Cell addresses, formulas and explicit ranges still include hidden rows. There are no merged cells \
         or formulas that read other tables. Functions: {}.",
        names.join(", ")
    )
}

pub fn tools() -> Vec<Json> {
    let table = json!({"type": "string", "description": "The table's id, from list_tables or create_table."});
    let rows = json!({
        "type": "array",
        "items": {"type": "array", "items": {"anyOf": [
            {"type": ["string", "number", "boolean", "null"]},
            {
                "type": "object",
                "description": "Set a SELECT or CHECKBOX formula and its initial choice in one cell.",
                "required": ["formula", "choice"],
                "properties": {
                    "formula": {"type": "string", "description": "Use =CHECKBOX() or a dropdown such as =SELECT($A$2:$A$6)."},
                    "choice": {"type": ["string", "number", "boolean"], "description": "A boolean for CHECKBOX, an option for SELECT, or an empty string to reset it."}
                },
                "additionalProperties": false
            }
        ]}},
        "description": "Rows of cells, entered as if typed. \"=SUM(B2:B9)\" is a formula; \"$1,200\", \
            \"12%\" and \"2026-03-01\" also set the cell's format. Start text with ' to keep it as \
            text. null leaves a cell as it is and \"\" empties it."
    });
    let named = Tint::ALL.map(Tint::name).join(", ");
    let tint = |what: &str| {
        json!({
            "type": ["string", "null"],
            "description": format!(
                "{what} color: {named}, which suit light and dark mode, or a fixed one: Black, \
                 White, #RRGGBB, or a Tailwind color such as \"Sky 400\"."
            ),
        })
    };
    let frozen = json!({
        "type":"integer", "minimum":0, "maximum": MAX_COLS - 1,
        "description":"Number of leading columns to keep in view. Use 0 to unfreeze."
    });
    let filters = json!({
        "type": "object",
        "description": "Replace the view filters by column. All must match. Use {} to show all rows. Use a typed value or a test, e.g. {\"B\":\"Done\",\"C\":true,\"D\":{\"is\":\"negative\"}}.",
        "additionalProperties": {"anyOf":[
            {"type":["string","number","boolean"]},
            {"type":"object", "required":["is"], "additionalProperties":false,
                "properties":{"is":{"enum":["blank","error","negative","positive","above_one"]}}}
        ]}
    });
    let style = json!({
        "range": {"type": "string", "description": "A1:D1, B:B for a column's cells in use, or several ranges separated by commas."},
        "bold": {"type": "boolean"},
        "italic": {"type": "boolean"},
        "align": {"enum": ["Left", "Center", "Right", null]},
        "color": tint("Text"),
        "fill": tint("Background"),
        "condition": {
            "type": ["object", "null"],
            "description": "Color numbers that match this rule. Use null to clear the rule.",
            "properties": {
                "comparison": {"enum":["Less","LessEqual","Equal","NotEqual","GreaterEqual","Greater"]},
                "value": {"type":"number"},
                "tint": {"type":"string","description":"A color such as Red, Sky 400 or #2266FF."}
            },
            "required":["comparison","value","tint"], "additionalProperties": false
        },
        "format": {"enum": ["Auto", "Number", "Currency", "Percent", "Date", "Text"]},
        "decimals": {"type": ["integer", "null"], "minimum": 0, "maximum": 10},
    });
    let mut formatting = style.clone();
    formatting["table"] = table.clone();
    formatting["formats"] = json!({
        "type": "array",
        "minItems": 1,
        "items": {
            "type": "object",
            "properties": style,
            "required": ["range"],
            "additionalProperties": false,
        },
    });
    let tool = |name: &str, about: &str, reads: bool, required: &[&str], properties: Json| {
        json!({
            "name": name,
            "description": about,
            "inputSchema": {
                "type": "object",
                "properties": properties,
                "required": required,
                "additionalProperties": false,
            },
            "annotations": {"readOnlyHint": reads, "openWorldHint": false},
        })
    };
    let mut delete = tool(
        "delete_table",
        "Move one table to Recently Deleted for 30 days. This also removes the file from its \
         synced folder. The person can undo the deletion with Command-Z.",
        false,
        &["table"],
        json!({"table": table}),
    );
    delete["annotations"]["destructiveHint"] = json!(true);
    vec![
        tool(
            "list_tables",
            "List visible locations, even empty ones, and their tables, most recently edited first. \
             Includes each table's id, name, location, last edit time and which one is on screen.",
            true,
            &[],
            json!({}),
        ),
        tool(
            "read_table",
            "Read a table's cells. `rows` holds what each cell shows. `inputs` holds what was \
             entered, such as the formula, for cells where that differs. Reading one SELECT cell \
             returns `options`. In `options_by_cell`, adjacent dropdowns with the same options \
             share a range key such as B2:B5. When labels repeat, `option_values` gives the \
             typed choices for that range. Read styles for computed_colors and option_colors. \
             Rows include filtered-out cells at their original addresses. Check `missing_choices` for outdated values. If \
             `option_counts` lists a shortened range, read one cell from it.",
            true,
            &["table"],
            json!({
                "table": table,
                "range": {"type": "string", "description": "Such as A1:D20. Default: every cell in use."},
                "styles": {"type": "boolean", "description": "Also return formatting. Default: false."},
            }),
        ),
        tool(
            "screenshot_table",
            "See a table's rendered cells as a PNG to check column widths, cut-off text and \
             formatting. By default respects filters. Give a range to see every row in it. Leaves the window alone. Large ranges show the top left portion. \
             Check the returned range and request another range to see more.",
            true,
            &["table"],
            json!({
                "table": table,
                "range": {"type": "string", "description": "A rectangle such as A1:D20. Defaults to the cells in use."},
            }),
        ),
        tool(
            "create_table",
            "Make a new table, optionally with cells from A1. Defaults to On This Mac. When \
             that is hidden, use the only visible location or ask which one to use.",
            false,
            &["title"],
            json!({
                "title": {"type": "string"},
                "location_id": {"type": "integer", "minimum": 0, "description": "A visible location's id from list_tables."},
                "rows": rows,
                "frozen_columns": frozen,
                "filters": filters,
                "header": {"type": "boolean", "description": "Keep the first row in view and out of sorting. Default: false."},
            }),
        ),
        tool(
            "write_cells",
            "Write a block of cells. In a SELECT dropdown, write an available option to pick it, \
             or an empty string to clear the choice. Set formula and choice together in a cell \
             object to create a dropdown or checkbox with a value. Write true, false or an empty string to change an existing checkbox. Returns results, missing_choices, errors and \
             new_errors for cells where an error appeared or changed.",
            false,
            &["table", "start", "rows"],
            json!({
                "table": table,
                "start": {"type": "string", "description": "The block's top left cell, such as B2."},
                "rows": rows,
            }),
        ),
        tool(
            "format_cells",
            "Give a range and style, or pass formats, a list of ranges each with its own style. \
             Formats apply in order as one undoable edit. Only the properties given change. \
             Use null to clear a color, fill, alignment or decimal setting.",
            false,
            &["table"],
            formatting,
        ),
        tool(
            "insert_rows_or_columns",
            "Insert empty rows or columns. Formulas follow the cells they name. Returns the \
             inserted range, such as 3:4 or B:D, and new_errors.",
            false,
            &["table", "at"],
            json!({
                "table": table,
                "at": {"type": "string", "description": "A row number such as \"3\" or a column letter such as \"C\". The new ones go before it."},
                "count": {"type": "integer", "minimum": 1, "description": "Default: 1."},
            }),
        ),
        tool(
            "delete_rows_or_columns",
            "Delete whole rows or columns with everything in them. Formulas follow the cells they \
             name. Returns the deleted range, such as 3:4 or B:D, and new_errors.",
            false,
            &["table", "at"],
            json!({
                "table": table,
                "at": {"type": "string", "description": "The first one to delete: a row number such as \"3\" or a column letter such as \"C\"."},
                "count": {"type": "integer", "minimum": 1, "description": "Default: 1."},
            }),
        ),
        tool(
            "sort_rows",
            "Sort rows by one column. With filters, the default sort moves visible rows only. \
             An explicit range includes all rows in it. A shared SELECT list sorts in option order. Returns the \
             sorted range and new_errors. Existing errors that move with their rows don't count \
             as new.",
            false,
            &["table", "column"],
            json!({
                "table": table,
                "column": {"type": "string", "description": "Such as C."},
                "descending": {"type": "boolean", "description": "Default: false."},
                "range": {"type": "string", "description": "The cells to reorder, such as A2:D20. Default: the rows filled in from the top of the column, without the header or a total beneath them."},
            }),
        ),
        tool(
            "update_table",
            "Rename a table, pin its first row or leading columns, set filters, or change column widths.",
            false,
            &["table"],
            json!({
                "table": table,
                "title": {"type": "string"},
                "frozen_columns": frozen,
                "filters": filters,
                "header": {"type": "boolean", "description": "Keep the first row in view and out of sorting."},
                "widths": {
                    "type": "object",
                    "additionalProperties": {"type": "number", "minimum": 32, "maximum": 800},
                    "description": "Points by column, such as {\"A\": 180}. New columns are 104.",
                },
            }),
        ),
        tool(
            "open_table",
            "Show a table in the window.",
            false,
            &["table"],
            json!({"table": table}),
        ),
        delete,
        tool(
            "list_deleted_tables",
            "List tables in Recently Deleted from visible locations, newest first. Includes \
             each table's id, title, original location, used range, edit and deletion times, \
             and days left to recover it.",
            true,
            &[],
            json!({}),
        ),
        tool(
            "restore_table",
            "Recover one table from Recently Deleted to its original location and open it.",
            false,
            &["table"],
            json!({"table": {"type": "string", "description": "The id from list_deleted_tables."}}),
        ),
    ]
}

type Rows = Vec<Vec<Json>>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    table: String,
    range: Option<String>,
    #[serde(default)]
    styles: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Capture {
    table: String,
    range: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    title: String,
    location_id: Option<usize>,
    #[serde(default)]
    rows: Rows,
    #[serde(default)]
    header: bool,
    frozen_columns: Option<u32>,
    filters: Option<BTreeMap<String, Filter>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Write {
    table: String,
    start: String,
    rows: Rows,
}

#[derive(Deserialize)]
struct Formatting {
    table: String,
    #[serde(flatten)]
    fields: Map<String, Json>,
}

#[derive(Clone, Copy)]
struct Restyle {
    bold: Option<bool>,
    italic: Option<bool>,
    align: Option<Option<HAlign>>,
    color: Option<Option<Tint>>,
    fill: Option<Option<Tint>>,
    condition: Option<Option<Condition>>,
    format: Option<Format>,
    decimals: Option<Option<u8>>,
}

/// Keep the property name on an error, and tell an explicit null from a property left out.
fn given<T: DeserializeOwned>(
    fields: &mut Map<String, Json>,
    name: &str,
) -> Result<Option<T>, String> {
    fields
        .remove(name)
        .map(from)
        .transpose()
        .map_err(|e| format!("{name}: {e}"))
}

impl Restyle {
    fn read(mut fields: Map<String, Json>) -> Result<(String, Self), String> {
        let range = given(&mut fields, "range")?.ok_or("range: Give a range like A1:D1.")?;
        let style = Self {
            bold: given(&mut fields, "bold")?,
            italic: given(&mut fields, "italic")?,
            align: given(&mut fields, "align")?,
            color: given(&mut fields, "color")?,
            fill: given(&mut fields, "fill")?,
            condition: given(&mut fields, "condition")?,
            format: given(&mut fields, "format")?,
            decimals: given(&mut fields, "decimals")?,
        };
        if let Some(name) = fields.keys().next() {
            return Err(format!("{name}: Unknown style property."));
        }
        if style.decimals.flatten().is_some_and(|d| d > 10) {
            return Err("decimals: Use a number from 0 to 10.".into());
        }
        Ok((range, style))
    }

    fn apply(self, st: &mut Style) {
        st.bold = self.bold.unwrap_or(st.bold);
        st.italic = self.italic.unwrap_or(st.italic);
        st.align = self.align.unwrap_or(st.align);
        st.color = self.color.unwrap_or(st.color);
        st.fill = self.fill.unwrap_or(st.fill);
        st.condition = self.condition.unwrap_or(st.condition);
        if let Some(format) = self.format {
            st.format = format;
            st.decimals = None;
        }
        st.decimals = self.decimals.unwrap_or(st.decimals);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lines {
    table: String,
    at: String,
    count: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sort {
    table: String,
    column: String,
    #[serde(default)]
    descending: bool,
    range: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    table: String,
    title: Option<String>,
    header: Option<bool>,
    frozen_columns: Option<u32>,
    filters: Option<BTreeMap<String, Filter>>,
    #[serde(default)]
    widths: BTreeMap<String, f32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    table: String,
}

/// The window gathers the cells. The thread taking calls draws the image.
pub enum Response {
    Data(Json),
    Image(Screenshot),
}

impl Response {
    pub fn finish(self) -> Reply {
        match self {
            Self::Data(data) => Ok(data),
            Self::Image(shot) => {
                let mut out = json!({"range": shot.range.to_string()});
                if shot.requested != shot.range {
                    out["requested"] = json!(shot.requested.to_string());
                }
                if shot.rows.len() != shot.range.rows() as usize
                    || shot.requested.min.row != shot.range.min.row
                {
                    out["visible_rows"] =
                        json!(shot.rows.iter().map(|r| r + 1).collect::<Vec<_>>());
                }
                out["png"] = Json::String(BASE64_STANDARD.encode(shot.png()?));
                Ok(out)
            }
        }
    }
}

#[cfg(test)]
pub fn call(app: &mut App, tool: &str, args: Json, tx: &mut Tx) -> Reply {
    prepare(app, tool, args, tx)?.finish()
}

pub fn prepare(app: &mut App, tool: &str, args: Json, tx: &mut Tx) -> Result<Response, String> {
    if let Some(why) = &app.link.places[LOCAL].trouble {
        return Err(format!("{why}. Agent access is paused."));
    }
    let data = match tool {
        "list_tables" => Ok(list(app)),
        "read_table" => read(app, from(args)?),
        "screenshot_table" => return screenshot(app, from(args)?).map(Response::Image),
        "create_table" => create(app, from(args)?, tx),
        "write_cells" => write(app, from(args)?, tx),
        "format_cells" => format(app, from(args)?, tx),
        "insert_rows_or_columns" => lines(app, from(args)?, false, tx),
        "delete_rows_or_columns" => lines(app, from(args)?, true, tx),
        "sort_rows" => sort(app, from(args)?, tx),
        "update_table" => update(app, from(args)?, tx),
        "open_table" => open(app, from(args)?, tx),
        "delete_table" => delete(app, from(args)?, tx),
        "list_deleted_tables" => Ok(list_deleted(app)),
        "restore_table" => restore(app, from(args)?, tx),
        _ => Err(format!("There is no tool named {tool}.")),
    }?;
    Ok(Response::Data(data))
}

fn from<T: DeserializeOwned>(args: Json) -> Result<T, String> {
    serde_json::from_value(args).map_err(|e| e.to_string())
}

/// A location may have been hidden since the agent last listed the tables.
fn find(app: &App, id: &str) -> Result<usize, String> {
    app.docs
        .iter()
        .position(|d| d.id == id && app.visible(d))
        .ok_or_else(|| format!("There is no table with the id {id:?}. Call list_tables for ids."))
}

/// Refuses to move cells around under a half-typed entry, which would land in the wrong place.
fn not_typing(app: &App, i: usize) -> Result<(), String> {
    if i == app.open && app.editing.is_some() {
        return Err("The person is typing in a cell of this table. Try again shortly.".into());
    }
    Ok(())
}

fn rect(range: &str) -> Result<Rect, String> {
    let input = format!("={}", range.trim());
    match parse::references(&input)[..] {
        [(r, ref span)] if *span == (1..input.len()) => Ok(r.rect()),
        _ => Err(format!(
            "{range:?} isn’t a range. Write one like B2 or A1:D20."
        )),
    }
}

fn cell(name: &str) -> Result<Pos, String> {
    let r = rect(name)?;
    if r.is_single() {
        Ok(r.min)
    } else {
        Err(format!("{name:?} isn’t a single cell."))
    }
}

fn column(name: &str) -> Result<u32, String> {
    col_index(name.trim()).ok_or_else(|| format!("{name:?} isn’t a column. Write one like C."))
}

/// The cells from A1 to the last one in use.
fn used(sheet: &Sheet) -> Option<Rect> {
    let (cols, rows) = sheet.used();
    (cols > 0).then(|| Rect::new(Pos::new(0, 0), Pos::new(cols - 1, rows - 1)))
}

/// Runs `f` with a table's sheet and its current results.
fn with_results<T>(app: &App, i: usize, f: impl FnOnce(&Sheet, &Calc) -> T) -> T {
    let sheet = &app.docs[i].sheet;
    if i == app.open {
        return f(sheet, &app.calc);
    }
    let mut calc = Calc::default();
    calc.run(sheet, now_serial());
    f(sheet, &calc)
}

/// ISO 8601 in UTC, preserving the precision of the saved time.
fn timestamp(ms: i64) -> String {
    let t = LocalTime::at_offset(ms, 0);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        t.year,
        t.month,
        t.day,
        t.hour,
        t.minute,
        t.second,
        ms.rem_euclid(1_000)
    )
}

fn listing(app: &App, doc: &Doc) -> Json {
    let mut out = table_info(app, doc);
    out["used"] = json!(used(&doc.sheet).map(|r| r.to_string()));
    out["modified_at"] = json!(timestamp(doc.modified));
    out
}

fn list(app: &App) -> Json {
    let locations = app
        .link
        .visible()
        .map(|(i, p)| json!({"id": i, "name": app.link.title(i), "sync_paused": p.warning()}));
    let tables = app
        .docs
        .iter()
        .enumerate()
        .filter(|(_, d)| app.visible(d))
        .map(|(i, d)| {
            let mut out = listing(app, d);
            out["on_screen"] = json!(i == app.open);
            out
        });
    json!({"locations": locations.collect::<Vec<_>>(), "tables": tables.collect::<Vec<_>>()})
}

fn screenshot(app: &App, a: Capture) -> Result<Screenshot, String> {
    let i = find(app, &a.table)?;
    let asked = a.range.as_deref().map(rect).transpose()?;
    Ok(with_results(app, i, |sheet, calc| {
        let range = asked
            .or_else(|| used(sheet))
            .unwrap_or(Rect::cell(Pos::new(0, 0)));
        let mut shot = Screenshot::new(
            sheet,
            calc,
            range,
            app.dark.get(),
            asked.is_none() && !sheet.filters.is_empty(),
        );
        if asked.is_none() {
            shot.include_overflow(sheet);
        }
        shot
    }))
}

fn read(app: &App, a: Read) -> Reply {
    let i = find(app, &a.table)?;
    let asked = a.range.as_deref().map(rect).transpose()?;
    Ok(with_results(app, i, |sheet, calc| {
        let doc = &app.docs[i];
        let mut out = json!({
            "id": doc.id,
            "title": doc.title,
            "header": sheet.header,
            "frozen_columns": sheet.frozen,
            "filters": sheet.filters.iter().map(|(&c, f)| (col_name(c), f)).collect::<BTreeMap<_,_>>(),
            "used": used(sheet).map(|r| r.to_string()),
        });
        let wanted = used(sheet).and_then(|u| {
            let r = asked.unwrap_or(u);
            (r.min.col <= u.max.col && r.min.row <= u.max.row).then(|| {
                let max = Pos::new(r.max.col.min(u.max.col), r.max.row.min(u.max.row));
                Rect::new(r.min, max)
            })
        });
        let Some(mut r) = wanted else {
            out["rows"] = json!([]);
            return out;
        };
        let last = r.max.row;
        r.max.row = last.min(r.min.row + (READ_LIMIT / r.cols()).max(1) - 1);
        if !sheet.filters.is_empty() {
            let view = crate::engine::filters::Rows::new(sheet, calc);
            out["hidden_rows"] = json!(
                (r.min.row..=r.max.row)
                    .filter(|&row| !view.visible(row))
                    .map(|row| row + 1)
                    .collect::<Vec<_>>()
            );
        }
        let (mut inputs, mut styles) = (Map::new(), Map::new());
        let rows: Vec<Vec<String>> = (r.min.row..=r.max.row)
            .map(|row| {
                (r.min.col..=r.max.col)
                    .map(|col| {
                        let p = Pos::new(col, row);
                        let shown = calc.display(sheet, p);
                        if sheet.input(p) != shown {
                            inputs.insert(p.to_string(), json!(sheet.input(p)));
                        }
                        if a.styles
                            && let Some(tint) = calc.tint(p)
                        {
                            out["computed_colors"][p.to_string()] = json!(tint);
                        }
                        if a.styles && sheet.style(p) != Style::default() {
                            styles.insert(p.to_string(), json!(sheet.style(p)));
                        }
                        shown
                    })
                    .collect()
            })
            .collect();
        out["range"] = json!(r.to_string());
        out["rows"] = json!(rows);
        out["inputs"] = Json::Object(inputs);
        read_options(&mut out, sheet, calc, r, a.styles);
        if a.styles {
            out["styles"] = Json::Object(styles);
        }
        if r.max.row < last {
            let rest = Rect::new(
                Pos::new(r.min.col, r.max.row + 1),
                Pos::new(r.max.col, last),
            );
            out["more"] = json!(format!("Read {rest} for the rest."));
        }
        out
    }))
}

/// Group matching dropdowns on this page before counting their labels against the read limit.
fn read_options(out: &mut Json, sheet: &Sheet, calc: &Calc, r: Rect, styles: bool) {
    let mut lists = BTreeMap::new();
    for p in r.iter() {
        let Some(list) = calc.choices(p) else {
            continue;
        };
        lists.insert(p, list);
        if list.missing {
            out["missing_choices"][p.to_string()] = json!(calc.display(sheet, p));
            if r.is_single() {
                out["missing_choice"] = json!(true);
            }
        }
    }

    let mut options_left = READ_LIMIT as usize;
    while let Some((p, list)) = lists.pop_first() {
        let items = &list.items;
        // Extend down the column, then across only where the whole column matches.
        let same = |q| {
            lists.get(&q).is_some_and(|&other| {
                Rc::ptr_eq(items, &other.items)
                    || (items == &other.items
                        && (!styles || (0..items.len()).all(|i| list.tint(i) == other.tint(i))))
            })
        };
        let mut group = Rect::cell(p);
        while same(Pos::new(p.col, group.max.row + 1)) {
            group.max.row += 1;
        }
        while (p.row..=group.max.row).all(|row| same(Pos::new(group.max.col + 1, row))) {
            group.max.col += 1;
        }
        for q in group.iter() {
            lists.remove(&q);
        }

        let n = items.len().min(options_left);
        options_left -= n;
        let labels: Vec<_> = items[..n].iter().map(Choice::label).collect();
        let mut seen = HashSet::new();
        if labels.iter().any(|label| !seen.insert(label)) {
            // Only send a second list when the labels alone can't identify a choice.
            out["option_values"][group.to_string()] = Json::Array(
                items[..n]
                    .iter()
                    .map(|item| match item {
                        Choice::Text(s) => json!(s),
                        Choice::Number(n, _) => json!(n),
                        Choice::Bool(b) => json!(b),
                    })
                    .collect(),
            );
        }
        if styles && (0..n).any(|i| list.tint(i).is_some()) {
            out["option_colors"][group.to_string()] =
                json!((0..n).map(|i| list.tint(i)).collect::<Vec<_>>());
        }
        let options = json!(labels);
        if r.is_single() {
            out["options"] = options;
            if n < items.len() {
                out["option_count"] = json!(items.len());
            }
        } else {
            let key = group.to_string();
            out["options_by_cell"][&key] = options;
            if n < items.len() {
                out["option_counts"][&key] = json!(items.len());
            }
        }
    }
}

/// The cells `rows` covers from `start`, or `None` when there are none.
fn block(start: Pos, rows: &Rows) -> Result<Option<Rect>, String> {
    let (w, h) = (rows.iter().map(Vec::len).max().unwrap_or(0), rows.len());
    if w == 0 {
        return Ok(None);
    }
    if start.col as usize + w > MAX_COLS as usize || start.row as usize + h > MAX_ROWS as usize {
        return Err(format!(
            "That runs past the last cell a table can have, {}.",
            Pos::new(MAX_COLS - 1, MAX_ROWS - 1)
        ));
    }
    let max = Pos::new(start.col + w as u32 - 1, start.row + h as u32 - 1);
    Ok(Some(Rect::new(start, max)))
}

fn enter(sheet: &mut Sheet, start: Pos, rows: &Rows) -> Result<(), String> {
    let mut picks = Picks::default();
    for (r, row) in rows.iter().enumerate() {
        for (c, value) in row.iter().enumerate() {
            let p = Pos::new(start.col + c as u32, start.row + r as u32);
            match value {
                Json::Null => continue,
                Json::Object(fields) => {
                    let (Some(Json::String(formula)), Some(choice)) =
                        (fields.get("formula"), fields.get("choice"))
                    else {
                        return Err(format!(
                            "Give {p} a SELECT or CHECKBOX formula and a choice."
                        ));
                    };
                    if fields.len() != 2 {
                        return Err(format!("Only formula and choice are allowed in {p}."));
                    }
                    sheet.enter(p, &tidy(formula));
                    if !picks.pick(sheet, p, literal(choice, p)?) {
                        return Err(format!(
                            "{p} needs a SELECT or CHECKBOX formula to set a choice."
                        ));
                    }
                }
                Json::String(s) if s.starts_with('=') && sheet.style(p).format != Format::Text => {
                    picks.write(sheet, p, &tidy(s), s.as_str());
                }
                Json::String(s) => picks.enter(sheet, p, s),
                other => {
                    let value = literal(other, p)?;
                    let input = match other {
                        Json::Number(n) => n.to_string(),
                        _ => value.label(),
                    };
                    picks.write(sheet, p, &input, value);
                }
            }
        }
    }
    picks
        .apply(sheet, now_serial())
        .map_err(|(p, input, list)| {
            if sheet.cell(p).is_some_and(crate::engine::Cell::is_checkbox) {
                return format!(
                    "{p} is a checkbox. Use true, false or an empty string to uncheck it."
                );
            }
            let problem = format!("{input:?} isn’t an option for {p}.");
            let Some(list) = list else {
                return format!("{problem} The formula couldn’t produce a list.");
            };
            let count = list.items.len();
            if count == 0 {
                return format!("{problem} The list is empty.");
            }
            let labels = list
                .items
                .iter()
                .take(REPORT_LIMIT)
                .map(|item| format!("{:?}", item.label()))
                .collect::<Vec<_>>()
                .join(", ");
            if count > REPORT_LIMIT {
                format!("{problem} The first {REPORT_LIMIT} of {count} options are {labels}.")
            } else {
                format!("{problem} Choose from {labels}.")
            }
        })
}

fn literal(value: &Json, p: Pos) -> Result<Choice, String> {
    match value {
        Json::String(s) => Ok(Choice::Text(s.clone())),
        Json::Bool(b) => Ok(Choice::Bool(*b)),
        Json::Number(n) => n
            .as_f64()
            .map(|n| Choice::Number(n, Format::Auto))
            .ok_or_else(|| format!("Use a finite number in {p}.")),
        _ => Err(format!("Use text, a number or a boolean in {p}.")),
    }
}

fn table_info(app: &App, doc: &Doc) -> Json {
    let place = app.location(&doc.id);
    let mut out = json!({
        "id": doc.id,
        "title": doc.title,
        "location": app.link.title(place),
        "location_id": place,
    });
    if app.link.places[place].warning() {
        out["sync_paused"] = json!(true);
    }
    out
}

type Errors = BTreeMap<Pos, ErrorKind>;

fn errors(calc: &Calc) -> impl Iterator<Item = (Pos, ErrorKind)> {
    calc.values().iter().filter_map(|(&p, c)| match c.value {
        Value::Err(e) => Some((p, e)),
        _ => None,
    })
}

fn previous_errors(app: &App, i: usize) -> Errors {
    with_results(app, i, |_, calc| errors(calc).collect())
}

/// Compare each cell with its own previous error, at the address it moved to.
fn report(app: &App, id: &str, wrote: Option<Rect>, before: Errors) -> Reply {
    let i = find(app, id)?;
    Ok(with_results(app, i, |sheet, calc| {
        let mut out = table_info(app, &app.docs[i]);
        if let Some(r) = wrote {
            let results: Map<String, Json> = sheet
                .filled(r)
                .into_iter()
                .filter(|p| sheet.cell(*p).is_some_and(|c| c.is_formula()))
                .take(REPORT_LIMIT)
                .map(|p| (p.to_string(), json!(calc.display(sheet, p))))
                .collect();
            out["range"] = json!(r.to_string());
            out["results"] = Json::Object(results);
        }
        // An existing error past the reporting limit is still old. A new one must
        // show up even when the first hundred errors all predate the edit.
        let mut all = Map::new();
        let mut new = Map::new();
        for (p, e) in errors(calc) {
            let message = || json!(format!("{} {}", e.text(), e.explain()));
            if all.len() < REPORT_LIMIT {
                all.insert(p.to_string(), message());
            }
            if before.get(&p) != Some(&e) {
                new.insert(p.to_string(), message());
                if new.len() == REPORT_LIMIT {
                    break;
                }
            }
        }
        if !all.is_empty() {
            out["errors"] = Json::Object(all);
        }
        out["new_errors"] = Json::Object(new);
        let mut missing = calc.missing_choices();
        for p in missing.by_ref().take(REPORT_LIMIT) {
            out["missing_choices"][p.to_string()] = json!(calc.display(sheet, p));
        }
        let more = missing.count();
        if more > 0 {
            out["missing_choice_count"] = json!(REPORT_LIMIT + more);
        }
        out
    }))
}

fn set_view(
    sheet: &mut Sheet,
    frozen: Option<u32>,
    filters: Option<BTreeMap<String, Filter>>,
) -> Result<(), String> {
    if let Some(count) = frozen {
        if count >= sheet.cols() {
            return Err("Leave at least one column unfrozen.".into());
        }
        sheet.frozen = count;
    }
    if let Some(filters) = filters {
        sheet.filters.clear();
        for (name, filter) in filters {
            let col = column(&name)?;
            if col >= sheet.cols() || sheet.filters.insert(col, filter).is_some() {
                return Err(format!(
                    "Use an existing column only once in filters: {name}."
                ));
            }
        }
    }
    Ok(())
}

fn create(app: &mut App, a: Create, tx: &mut Tx) -> Reply {
    let place = match a.location_id {
        Some(i) if app.link.places.get(i).is_some_and(|p| !p.hidden) => i,
        Some(_) => return Err("No such location. Call list_tables for locations.".into()),
        None => app
            .link
            .default_location()
            .ok_or("Call list_tables and ask which location to use, then pass its location_id.")?,
    };
    let start = Pos::new(0, 0);
    let wrote = block(start, &a.rows)?;
    let mut sheet = Sheet::default();
    sheet.header = a.header;
    enter(&mut sheet, start, &a.rows)?;
    set_view(&mut sheet, a.frozen_columns, a.filters)?;
    app.add_doc(a.title.trim(), sheet);
    let id = app.docs[0].id.clone();
    if place != LOCAL {
        app.put_in(&id, place);
        app.save_places();
    }
    app.touched_at(0, tx);
    app.show_visible(tx);
    report(app, &id, wrote, Errors::new())
}

fn write(app: &mut App, a: Write, tx: &mut Tx) -> Reply {
    let i = find(app, &a.table)?;
    let start = cell(&a.start)?;
    let wrote = block(start, &a.rows)?;
    let mut sheet = app.docs[i].sheet.clone();
    enter(&mut sheet, start, &a.rows)?;
    let before = previous_errors(app, i);
    app.change_at(i, tx, |s| *s = sheet);
    report(app, &a.table, wrote, before)
}

fn format(app: &mut App, a: Formatting, tx: &mut Tx) -> Reply {
    let Formatting { table, mut fields } = a;
    let i = find(app, &table)?;

    // Check the whole request against the original sheet before making a single undo step.
    let sheet = &app.docs[i].sheet;
    let mut new = HashSet::new();
    let mut edits = Vec::new();
    let mut check = |fields| -> Result<(), String> {
        let (ranges, style) = Restyle::read(fields)?;
        for range in ranges.split(',') {
            let r = sheet.trim(rect(range.trim()).map_err(|e| format!("range: {e}"))?);
            // Overlapping styles create each empty cell only once.
            for p in r.iter() {
                if sheet.cell(p).is_none() && new.insert(p) && new.len() > FORMAT_LIMIT {
                    return Err("range: That is too many cells to format at once.".into());
                }
            }
            edits.push((r, style));
        }
        Ok(())
    };
    match fields.remove("formats") {
        None => check(fields)?,
        Some(_) if !fields.is_empty() => {
            return Err("Put each range and its style inside formats.".into());
        }
        Some(Json::Array(items)) if !items.is_empty() => {
            for (index, item) in items.into_iter().enumerate() {
                let Json::Object(fields) = item else {
                    return Err(format!("formats[{index}]: Give a range and its style."));
                };
                check(fields).map_err(|e| format!("formats[{index}].{e}"))?;
            }
        }
        Some(_) => return Err("formats: Give a list of at least one range and style.".into()),
    }
    let before = previous_errors(app, i);
    app.change_at(i, tx, |s| {
        for (r, style) in edits {
            s.restyle(r, |st| style.apply(st))
        }
    });
    report(app, &table, None, before)
}

fn lines(app: &mut App, a: Lines, delete: bool, tx: &mut Tx) -> Reply {
    let i = find(app, &a.table)?;
    not_typing(app, i)?;
    let row = a.at.trim().parse::<u32>().ok();
    let (cols, at) = match row {
        Some(n) if (1..=MAX_ROWS).contains(&n) => (false, n - 1),
        Some(n) => return Err(format!("There is no row {n}.")),
        None => (true, column(&a.at)?),
    };
    let max = if cols { MAX_COLS } else { MAX_ROWS };
    let count = a.count.unwrap_or(1);
    if !(1..=max - at).contains(&count) {
        return Err(format!(
            "At {}, count must be between 1 and {}.",
            a.at,
            max - at
        ));
    }
    let in_use = app.docs[i].sheet.used();
    let in_use = if cols { in_use.0 } else { in_use.1 };
    if !delete && in_use + count > max {
        return Err("That would push cells off the end of the table.".into());
    }
    let range = if cols {
        format!("{}:{}", col_name(at), col_name(at + count - 1))
    } else {
        format!("{}:{}", at + 1, at + count)
    };
    let count = i64::from(count) * if delete { -1 } else { 1 };
    let edit = Splice { cols, at, count };
    let before = with_results(app, i, |_, calc| {
        errors(calc)
            .filter_map(|(p, e)| Some((edit.moved_pos(p)?, e)))
            .collect()
    });
    app.change_at(i, tx, |s| s.splice(edit));
    let mut out = report(app, &a.table, None, before)?;
    out["range"] = json!(range);
    Ok(out)
}

fn sort(app: &mut App, a: Sort, tx: &mut Tx) -> Reply {
    let i = find(app, &a.table)?;
    not_typing(app, i)?;
    let col = column(&a.column)?;
    let sheet = &app.docs[i].sheet;
    let region = match &a.range {
        Some(range) => {
            let r = rect(range)?;
            let (cols, rows) = sheet.used();
            if !(r.min.col..=r.max.col).contains(&col) {
                return Err(format!("{r} doesn’t include column {}.", col_name(col)));
            }
            let max = Pos::new(
                r.max.col.min(cols.max(1) - 1),
                r.max.row.min(rows.max(1) - 1),
            );
            (r.min.col <= max.col && r.min.row < max.row).then(|| Rect::new(r.min, max))
        }
        None => sheet.sort_region(Pos::new(col, u32::from(sheet.header))),
    };
    let region = region.ok_or("There aren’t two filled rows there to sort.")?;
    let visible_only = a.range.is_none() && !sheet.filters.is_empty();
    let (order, before) = with_results(app, i, |sheet, calc| {
        let order = if visible_only {
            let view = crate::engine::filters::Rows::new(sheet, calc);
            calc.sort_visible(region, col, a.descending, &view)
        } else {
            calc.sort_order(region, col, a.descending)
        };
        let before = errors(calc).map(|(p, e)| (order.moved_pos(p), e)).collect();
        (order, before)
    });
    app.change_at(i, tx, |s| s.sort(&order));
    let mut out = report(app, &a.table, None, before)?;
    out["sorted"] = json!(region.to_string());
    if visible_only {
        out["visible_only"] = json!(true);
    }
    Ok(out)
}

fn update(app: &mut App, a: Update, tx: &mut Tx) -> Reply {
    let i = find(app, &a.table)?;
    let id = app.docs[i].id.clone();
    let widths = a
        .widths
        .iter()
        .map(|(name, w)| Ok((column(name)?, *w)))
        .collect::<Result<Vec<_>, String>>()?;
    let mut sheet = app.docs[i].sheet.clone();
    if a.filters.is_some() || a.frozen_columns.is_some() {
        not_typing(app, i)?;
    }
    set_view(&mut sheet, a.frozen_columns, a.filters)?;
    let before = previous_errors(app, i);
    if let Some(title) = &a.title {
        app.rename_at(i, title.trim(), tx)?;
    }
    let i = find(app, &id)?;
    app.change_at(i, tx, |s| {
        *s = sheet;
        s.header = a.header.unwrap_or(s.header);
        for (col, w) in widths {
            s.set_width(col, w);
        }
    });
    report(app, &id, None, before)
}

fn open(app: &mut App, a: Table, tx: &mut Tx) -> Reply {
    find(app, &a.table)?;
    not_typing(app, app.open)?;
    app.select_doc(&a.table, tx);
    Ok(json!({"id": a.table}))
}

/// Recheck the location and the time even for an id the agent already has.
fn recoverable(app: &App, now: i64) -> impl Iterator<Item = &Deleted> {
    app.deleted
        .iter()
        .filter(move |g| app.visible(&g.doc) && g.days_left(now) > 0)
}

fn deleted_table(app: &App, g: &Deleted, now: i64) -> Json {
    let mut out = listing(app, &g.doc);
    out["deleted_at"] = json!(timestamp(g.at));
    out["deleted_at_ms"] = json!(g.at);
    out["days_left"] = json!(g.days_left(now));
    out
}

fn list_deleted(app: &App) -> Json {
    let now = now_ms();
    let tables = recoverable(app, now).map(|g| deleted_table(app, g, now));
    json!({"tables": tables.collect::<Vec<_>>()})
}

/// Both actions can switch the open table, which would commit an unfinished edit.
fn before_delete_or_restore(app: &App, id: &str) -> Result<(), String> {
    not_typing(app, app.open)?;
    if app.has_table() && app.is_renaming() {
        return Err("The person is renaming a table. Try again shortly.".into());
    }
    if app.link.places[app.location(id)].empty {
        return Err(
            "The folder is empty. Ask the person to resolve the warning in Tables first.".into(),
        );
    }
    Ok(())
}

fn delete(app: &mut App, a: Table, tx: &mut Tx) -> Reply {
    find(app, &a.table)?;
    before_delete_or_restore(app, &a.table)?;
    app.delete_doc(&a.table, tx);
    let g = app
        .deleted
        .first()
        .filter(|g| g.doc.id == a.table)
        .ok_or("Couldn’t save a copy in Recently Deleted. The table was kept.")?;
    Ok(deleted_table(app, g, now_ms()))
}

fn restore(app: &mut App, a: Table, tx: &mut Tx) -> Reply {
    if !recoverable(app, now_ms()).any(|g| g.doc.id == a.table) {
        return Err("No such table in Recently Deleted. Call list_deleted_tables for ids.".into());
    }
    before_delete_or_restore(app, &a.table)?;
    app.restore(&a.table, tx);
    let i = find(app, &a.table)
        .map_err(|_| "Couldn’t save the table. It’s still in Recently Deleted.")?;
    Ok(table_info(app, &app.docs[i]))
}
