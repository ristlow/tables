//! A bounded view of committed cells. Only the requested grid goes to the painter, never the
//! window, sidebar, editor or selection.

use rune::{Cx, El, Env, Runtime, el};

use super::{CellText, GUTTER, HEAD_H, ROW_H, heading};
use crate::engine::{Calc, Pos, Rect, Sheet, Tint, col_name};
use crate::theme::theme;

const WIDTH: f32 = 1_200.0;
const ROWS: u32 = 32;
const SCALE: f32 = 2.0;
const HAIR: f32 = 1.0 / SCALE;

pub struct Screenshot {
    pub range: Rect,
    pub requested: Rect,
    dark: bool,
    header: bool,
    width: f32,
    widths: Vec<f32>,
    fills: Vec<(f32, f32, f32, Tint)>,
    texts: Vec<CellText>,
}

impl Screenshot {
    /// Take the displayed values now, including the open sheet's current formula results.
    pub fn new(sheet: &Sheet, calc: &Calc, requested: Rect, dark: bool) -> Self {
        let mut range = requested;
        range.max.row = range.max.row.min(range.min.row + ROWS - 1);
        let mut width = GUTTER;
        let mut widths = Vec::new();
        let mut fills = Vec::new();
        let mut texts = Vec::new();
        for col in requested.min.col..=requested.max.col {
            let w = sheet.width(col);
            if width + w > WIDTH {
                break;
            }
            range.max.col = col;
            widths.push(w);
            let x = width - GUTTER;
            let first = Pos::new(col, range.min.row);
            let last = Pos::new(col, range.max.row);
            for (&p, cell) in sheet.cells().range(first..=last) {
                if let Some(tint) = cell.style.fill {
                    fills.push((x, (p.row - range.min.row) as f32 * ROW_H, w, tint));
                }
                if !cell.input.is_empty() {
                    texts.push(CellText::new(sheet, calc, None, p, x));
                }
            }
            width += w;
        }
        Self {
            range,
            requested,
            dark,
            header: sheet.header && range.min.row == 0,
            width,
            widths,
            fills,
            texts,
        }
    }

    /// When no range was given, leave room for text spilling past the last filled column.
    pub fn include_overflow(&mut self, sheet: &Sheet) {
        let right = self
            .texts
            .iter()
            .map(|text| text.x + text.w)
            .fold(0.0, f32::max);
        while self.width < GUTTER + right && self.range.max.col + 1 < sheet.cols() {
            let w = sheet.width(self.range.max.col + 1);
            if self.width + w > WIDTH {
                break;
            }
            self.widths.push(w);
            self.width += w;
            self.range.max.col += 1;
            self.requested.max.col = self.range.max.col;
        }
    }

    /// Run on the agent's thread so rasterizing and encoding don't hold up the window.
    pub fn png(self) -> Result<Vec<u8>, String> {
        let size = (self.width, HEAD_H + self.range.rows() as f32 * ROW_H);
        let env = Env::new(self.dark, SCALE);
        let mut rt = Runtime::new(self, Self::view, size, env);
        rt.set_font_families(crate::FAMILIES.0, crate::FAMILIES.1);
        rt.frame(0.0);
        let pixels = rt.capture_subtree_pixels("grid")?;
        pixels.to_png().map_err(|e| e.to_string())
    }

    fn view(&self, _: &mut Cx<Self>) -> El {
        let t = theme(self.dark);
        let width = self.width - GUTTER;
        let height = self.range.rows() as f32 * ROW_H;
        let mut grid = el().key("grid").w_full().h_full().fill(t.header);
        let mut cells = el()
            .absolute(GUTTER, HEAD_H)
            .size(width, height)
            .fill(t.bg)
            .clip_soft(0.0);
        let mut x = 0.0;
        for (i, &w) in self.widths.iter().enumerate() {
            let label = col_name(self.range.min.col + i as u32);
            grid = grid.child(
                heading(&t, false, label)
                    .absolute(GUTTER + x, 0.0)
                    .size(w, HEAD_H),
            );
            x += w;
            cells = cells.child(el().absolute(x - HAIR, 0.0).size(HAIR, height).fill(t.line));
        }
        for row in self.range.min.row..=self.range.max.row {
            let y = (row - self.range.min.row) as f32 * ROW_H;
            grid = grid.child(
                heading(&t, false, (row + 1).to_string())
                    .absolute(0.0, HEAD_H + y)
                    .size(GUTTER, ROW_H),
            );
            cells = cells.child(
                el().absolute(0.0, y + ROW_H - HAIR)
                    .size(width, HAIR)
                    .fill(t.line),
            );
        }
        for &(x, y, w, tint) in &self.fills {
            cells = cells.child(
                el().absolute(x - HAIR, y - HAIR)
                    .size(w + HAIR, ROW_H + HAIR)
                    .fill(t.fill(tint)),
            );
        }
        cells = cells.children(self.texts.iter().map(|text| {
            let y = (text.p.row - self.range.min.row) as f32 * ROW_H;
            text.clone().view(&t, y)
        }));
        grid = grid
            .child(cells)
            .child(
                el().absolute(GUTTER - HAIR, 0.0)
                    .size(HAIR, HEAD_H + height)
                    .fill(t.edge),
            )
            .child(
                el().absolute(0.0, HEAD_H - HAIR)
                    .size(self.width, HAIR)
                    .fill(t.edge),
            );
        if self.header {
            grid = grid.child(
                el().absolute(0.0, HEAD_H + ROW_H - HAIR)
                    .size(self.width, HAIR)
                    .fill(t.edge),
            );
        }
        grid
    }
}
