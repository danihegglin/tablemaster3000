//! The result grid: a custom-painted element that is virtualized on both
//! axes. A frame only shapes and paints the cells that are on screen, so the
//! cost of a frame is independent of how many rows or columns the result has.
//! Rows live in shared, immutable [`Chunk`]s; sorting and filtering build an
//! index on a background thread instead of touching the data.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use gpui::{
    actions, div, fill, point, prelude::*, px, relative, size, App, Bounds, ClipboardItem,
    ContentMask, Context, CursorStyle, DispatchPhase, ElementId, Entity, FocusHandle, Focusable,
    Font, GlobalElementId, Hitbox, HitboxBehavior, Hsla, KeyBinding, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollWheelEvent, SharedString,
    Style, Subscription, TextRun, Window,
};
use tm_core::{Chunk, Column, DbKind, Dialect, TableRef};

use crate::editor::{EditorEvent, TextEditor};
use crate::theme::{theme, FONT_SIZE};

actions!(
    grid,
    [
        MoveUp, MoveDown, MoveLeft, MoveRight, SelectUp, SelectDown, SelectLeft, SelectRight,
        PageUp, PageDown, RowStart, RowEnd, FirstRow, LastRow, SelectAll, Copy, CopyWithHeaders,
        EditCell, SetNull, ClearSort
    ]
);

pub const CONTEXT: &str = "Grid";

pub fn init(cx: &mut App) {
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", MoveUp, c),
        KeyBinding::new("down", MoveDown, c),
        KeyBinding::new("left", MoveLeft, c),
        KeyBinding::new("right", MoveRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("home", RowStart, c),
        KeyBinding::new("end", RowEnd, c),
        KeyBinding::new("ctrl-home", FirstRow, c),
        KeyBinding::new("ctrl-end", LastRow, c),
        KeyBinding::new("ctrl-a", SelectAll, c),
        KeyBinding::new("ctrl-c", Copy, c),
        KeyBinding::new("ctrl-shift-c", CopyWithHeaders, c),
        KeyBinding::new("enter", EditCell, c),
        KeyBinding::new("f2", EditCell, c),
        KeyBinding::new("delete", SetNull, c),
    ]);
}

const ROW_H: f32 = 22.;
const HEADER_H: f32 = 26.;
const SCROLLBAR: f32 = 12.;
const CELL_PAD: f32 = 8.;
const MIN_COL: f32 = 40.;
const MAX_AUTO_COL: f32 = 420.;

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    Select,
    Resize { col: usize, start_x: f32, start_width: f32 },
    Vertical { grab: f32 },
    Horizontal { grab: f32 },
}

#[derive(Clone, Copy, Default)]
struct Geometry {
    bounds: Bounds<Pixels>,
    gutter: f32,
    body: Bounds<Pixels>,
}

struct CellEditor {
    row: usize,
    col: usize,
    editor: Entity<TextEditor>,
    _subscription: Subscription,
}

#[derive(Clone, Copy, PartialEq)]
enum CellState {
    Plain,
    Edited,
    Inserted,
    Deleted,
}

pub struct ResultGrid {
    focus: FocusHandle,
    columns: Vec<Column>,
    widths: Vec<f32>,
    /// Prefix sums of `widths`; `offsets[i]` is the x of column `i`.
    offsets: Vec<f32>,
    fit_passes: u8,
    chunks: Vec<Arc<Chunk>>,
    chunk_starts: Vec<usize>,
    total: usize,

    /// Row order after sorting / filtering; `None` shows rows as fetched.
    view: Option<Arc<Vec<u32>>>,
    sort: Option<(usize, bool)>,
    filter: String,
    view_generation: u64,
    view_dirty: bool,
    pub view_busy: bool,

    scroll_x: f64,
    scroll_y: f64,
    cursor: (usize, usize),
    anchor: (usize, usize),
    drag: Option<Drag>,
    geometry: Geometry,
    char_width: f32,

    // Editing. Keys are underlying row numbers, so edits survive re-sorting.
    source: Option<TableRef>,
    primary_key: Vec<usize>,
    edits: HashMap<(u32, u16), Option<String>>,
    deleted: HashSet<u32>,
    inserted: Vec<Vec<Option<String>>>,
    cell_editor: Option<CellEditor>,
}

impl Focusable for ResultGrid {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ResultGrid {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            columns: Vec::new(),
            widths: Vec::new(),
            offsets: vec![0.],
            fit_passes: 0,
            chunks: Vec::new(),
            chunk_starts: Vec::new(),
            total: 0,
            view: None,
            sort: None,
            filter: String::new(),
            view_generation: 0,
            view_dirty: false,
            view_busy: false,
            scroll_x: 0.,
            scroll_y: 0.,
            cursor: (0, 0),
            anchor: (0, 0),
            drag: None,
            geometry: Geometry::default(),
            char_width: 8.,
            source: None,
            primary_key: Vec::new(),
            edits: HashMap::new(),
            deleted: HashSet::new(),
            inserted: Vec::new(),
            cell_editor: None,
        }
    }

    // --- data --------------------------------------------------------------

    /// Starts a new result set. When the columns are the same as before (a
    /// refresh), column widths and the scroll position are kept.
    pub fn begin(&mut self, columns: Vec<Column>, cx: &mut Context<Self>) {
        let same = self.columns.len() == columns.len()
            && self.columns.iter().zip(&columns).all(|(a, b)| a.name == b.name);
        self.columns = columns;
        self.chunks.clear();
        self.chunk_starts.clear();
        self.total = 0;
        self.view = None;
        self.view_generation += 1;
        self.view_busy = false;
        self.view_dirty = self.sort.is_some() || !self.filter.is_empty();
        self.discard_edits();
        self.cell_editor = None;
        if !same {
            self.sort = None;
            self.view_dirty = !self.filter.is_empty();
            self.widths = self
                .columns
                .iter()
                .map(|c| (c.name.chars().count() as f32 * self.char_width + CELL_PAD * 2. + 18.).max(MIN_COL))
                .collect();
            self.fit_passes = 0;
            self.rebuild_offsets();
            self.scroll_x = 0.;
            self.scroll_y = 0.;
            self.cursor = (0, 0);
            self.anchor = (0, 0);
        }
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.columns.clear();
        self.source = None;
        self.primary_key.clear();
        self.begin(Vec::new(), cx);
    }

    pub fn append(&mut self, chunk: Arc<Chunk>, cx: &mut Context<Self>) {
        if chunk.cols() != self.columns.len() {
            return;
        }
        // Size columns from the first few chunks, then leave them alone so
        // they never jump under the user's pointer.
        if self.fit_passes < 3 {
            self.fit_widths(&chunk);
        }
        self.chunk_starts.push(self.total);
        self.total += chunk.rows();
        self.chunks.push(chunk);
        cx.notify();
    }

    /// Called when the fetch is complete; applies a pending sort / filter once
    /// instead of re-sorting for every chunk that streamed in.
    pub fn finish(&mut self, cx: &mut Context<Self>) {
        if self.view_dirty {
            self.rebuild_view(cx);
        }
    }

    pub fn set_source(&mut self, source: Option<TableRef>, primary_key: Vec<String>) {
        self.primary_key = primary_key
            .iter()
            .filter_map(|name| self.columns.iter().position(|c| &c.name == name))
            .collect();
        if self.primary_key.len() != primary_key.len() {
            self.primary_key.clear();
        }
        self.source = source;
    }

    fn fit_widths(&mut self, chunk: &Chunk) {
        let sample = chunk.rows().min(200);
        for (col, width) in self.widths.iter_mut().enumerate() {
            // Numbers tend to grow further down the result (ids, counters).
            let mut longest = if self.columns[col].numeric { 8 } else { 0 };
            for row in 0..sample {
                let len = chunk.get(row, col).map(|v| v.chars().take(80).count()).unwrap_or(4);
                longest = longest.max(len);
            }
            let wanted = longest as f32 * self.char_width + CELL_PAD * 2.;
            *width = width.max(wanted).min(MAX_AUTO_COL);
        }
        self.fit_passes += 1;
        self.rebuild_offsets();
    }

    fn rebuild_offsets(&mut self) {
        self.offsets.clear();
        let mut x = 0.;
        self.offsets.push(x);
        for width in &self.widths {
            x += width;
            self.offsets.push(x);
        }
    }

    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    pub fn total_rows(&self) -> usize {
        self.total
    }

    fn view_len(&self) -> usize {
        self.view.as_ref().map(|v| v.len()).unwrap_or(self.total)
    }

    pub fn visible_rows(&self) -> usize {
        self.view_len()
    }

    fn display_rows(&self) -> usize {
        self.view_len() + self.inserted.len()
    }

    fn base_row(&self, view_row: usize) -> u32 {
        match &self.view {
            Some(view) => view[view_row],
            None => view_row as u32,
        }
    }

    fn raw(&self, base: u32, col: usize) -> Option<&str> {
        let row = base as usize;
        let chunk_ix = self.chunk_starts.partition_point(|&start| start <= row) - 1;
        self.chunks[chunk_ix].get(row - self.chunk_starts[chunk_ix], col)
    }

    fn cell(&self, row: usize, col: usize) -> (Option<&str>, CellState) {
        let view_len = self.view_len();
        if row >= view_len {
            return (self.inserted[row - view_len][col].as_deref(), CellState::Inserted);
        }
        let base = self.base_row(row);
        if self.deleted.contains(&base) {
            return (self.raw(base, col), CellState::Deleted);
        }
        if !self.edits.is_empty() {
            if let Some(edit) = self.edits.get(&(base, col as u16)) {
                return (edit.as_deref(), CellState::Edited);
            }
        }
        (self.raw(base, col), CellState::Plain)
    }

    // --- sorting and filtering -----------------------------------------------

    pub fn set_filter(&mut self, filter: &str, cx: &mut Context<Self>) {
        if self.filter != filter {
            self.filter = filter.to_string();
            self.rebuild_view(cx);
        }
    }

    fn toggle_sort(&mut self, col: usize, cx: &mut Context<Self>) {
        self.sort = match self.sort {
            Some((c, true)) if c == col => Some((col, false)),
            Some((c, false)) if c == col => None,
            _ => Some((col, true)),
        };
        self.rebuild_view(cx);
    }

    fn clear_sort(&mut self, _: &ClearSort, _: &mut Window, cx: &mut Context<Self>) {
        self.sort = None;
        self.rebuild_view(cx);
    }

    fn rebuild_view(&mut self, cx: &mut Context<Self>) {
        self.view_generation += 1;
        self.view_dirty = false;
        let generation = self.view_generation;
        if self.sort.is_none() && self.filter.is_empty() {
            self.view = None;
            self.view_busy = false;
            self.clamp_selection();
            cx.notify();
            return;
        }
        let chunks = self.chunks.clone();
        let sort = self.sort.map(|(col, asc)| (col, asc, self.columns[col].numeric));
        let needle = self.filter.to_lowercase();
        self.view_busy = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let order = cx
                .background_spawn(async move { build_view(&chunks, &needle, sort) })
                .await;
            this.update(cx, |grid, cx| {
                if grid.view_generation == generation {
                    grid.view = Some(Arc::new(order));
                    grid.view_busy = false;
                    grid.clamp_selection();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn clamp_selection(&mut self) {
        let rows = self.display_rows().max(1);
        let cols = self.columns.len().max(1);
        self.cursor = (self.cursor.0.min(rows - 1), self.cursor.1.min(cols - 1));
        self.anchor = (self.anchor.0.min(rows - 1), self.anchor.1.min(cols - 1));
    }

    // --- selection and navigation ----------------------------------------------

    fn selection(&self) -> (std::ops::RangeInclusive<usize>, std::ops::RangeInclusive<usize>) {
        (
            self.cursor.0.min(self.anchor.0)..=self.cursor.0.max(self.anchor.0),
            self.cursor.1.min(self.anchor.1)..=self.cursor.1.max(self.anchor.1),
        )
    }

    pub fn selection_summary(&self) -> Option<String> {
        if self.columns.is_empty() || self.display_rows() == 0 {
            return None;
        }
        let (rows, cols) = self.selection();
        let (r, c) = (rows.end() - rows.start() + 1, cols.end() - cols.start() + 1);
        if r * c > 1 {
            Some(format!("{r} × {c} selected"))
        } else {
            Some(format!("row {}, {}", self.cursor.0 + 1, self.columns[self.cursor.1].name))
        }
    }

    fn page_rows(&self) -> usize {
        ((f32::from(self.geometry.body.size.height) / ROW_H).floor() as usize).max(2) - 1
    }

    fn move_cursor(&mut self, rows: isize, cols: isize, select: bool, cx: &mut Context<Self>) {
        if self.columns.is_empty() || self.display_rows() == 0 {
            return;
        }
        self.commit_cell_edit(cx);
        let max_row = self.display_rows() as isize - 1;
        let max_col = self.columns.len() as isize - 1;
        self.cursor = (
            (self.cursor.0 as isize + rows).clamp(0, max_row) as usize,
            (self.cursor.1 as isize + cols).clamp(0, max_col) as usize,
        );
        if !select {
            self.anchor = self.cursor;
        }
        self.reveal_cursor();
        cx.notify();
    }

    fn reveal_cursor(&mut self) {
        let body = self.geometry.body.size;
        let (height, width) = (f32::from(body.height) as f64, f32::from(body.width) as f64);
        if height <= 0. || width <= 0. {
            return;
        }
        let top = self.cursor.0 as f64 * ROW_H as f64;
        if top < self.scroll_y {
            self.scroll_y = top;
        } else if top + ROW_H as f64 > self.scroll_y + height {
            self.scroll_y = top + ROW_H as f64 - height;
        }
        let left = self.offsets[self.cursor.1] as f64;
        let right = self.offsets[self.cursor.1 + 1] as f64;
        if left < self.scroll_x {
            self.scroll_x = left;
        } else if right > self.scroll_x + width {
            self.scroll_x = (right - width).min(left);
        }
    }

    fn move_up(&mut self, _: &MoveUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(-1, 0, false, cx);
    }
    fn move_down(&mut self, _: &MoveDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(1, 0, false, cx);
    }
    fn move_left(&mut self, _: &MoveLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(0, -1, false, cx);
    }
    fn move_right(&mut self, _: &MoveRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(0, 1, false, cx);
    }
    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(-1, 0, true, cx);
    }
    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(1, 0, true, cx);
    }
    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(0, -1, true, cx);
    }
    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(0, 1, true, cx);
    }
    fn page_up(&mut self, _: &PageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(-(self.page_rows() as isize), 0, false, cx);
    }
    fn page_down(&mut self, _: &PageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(self.page_rows() as isize, 0, false, cx);
    }
    fn row_start(&mut self, _: &RowStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(0, isize::MIN / 2, false, cx);
    }
    fn row_end(&mut self, _: &RowEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(0, isize::MAX / 2, false, cx);
    }
    fn first_row(&mut self, _: &FirstRow, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(isize::MIN / 2, 0, false, cx);
    }
    fn last_row(&mut self, _: &LastRow, _: &mut Window, cx: &mut Context<Self>) {
        self.move_cursor(isize::MAX / 2, 0, false, cx);
    }
    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        if self.columns.is_empty() || self.display_rows() == 0 {
            return;
        }
        self.anchor = (0, 0);
        self.cursor = (self.display_rows() - 1, self.columns.len() - 1);
        cx.notify();
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        self.copy_selection(false, cx);
    }
    fn copy_with_headers(&mut self, _: &CopyWithHeaders, _: &mut Window, cx: &mut Context<Self>) {
        self.copy_selection(true, cx);
    }

    /// Copies the selected rectangle as tab-separated text.
    fn copy_selection(&mut self, headers: bool, cx: &mut Context<Self>) {
        if self.columns.is_empty() || self.display_rows() == 0 {
            return;
        }
        let (rows, cols) = self.selection();
        let mut out = String::new();
        if headers {
            let names: Vec<&str> = cols.clone().map(|c| self.columns[c].name.as_str()).collect();
            out.push_str(&names.join("\t"));
            out.push('\n');
        }
        let single = rows.start() == rows.end() && cols.start() == cols.end();
        for row in rows {
            for (i, col) in cols.clone().enumerate() {
                if i > 0 {
                    out.push('\t');
                }
                if let (Some(value), _) = self.cell(row, col) {
                    if single {
                        out.push_str(value);
                    } else {
                        // Keep the rectangle shape when cells contain tabs/newlines.
                        out.extend(value.chars().map(|c| if c == '\t' || c == '\n' { ' ' } else { c }));
                    }
                }
            }
            if !single {
                out.push('\n');
            }
            if out.len() > 256 << 20 {
                break;
            }
        }
        cx.write_to_clipboard(ClipboardItem::new_string(out));
    }

    // --- editing -------------------------------------------------------------

    pub fn editable(&self) -> bool {
        self.source.is_some() && !self.primary_key.is_empty()
    }

    pub fn source(&self) -> Option<&TableRef> {
        self.source.as_ref()
    }

    pub fn pending_changes(&self) -> usize {
        let edited_rows: HashSet<u32> = self.edits.keys().map(|(row, _)| *row).collect();
        edited_rows.len() + self.deleted.len() + self.inserted.len()
    }

    pub fn discard_edits(&mut self) {
        self.edits.clear();
        self.deleted.clear();
        self.inserted.clear();
    }

    pub fn revert(&mut self, cx: &mut Context<Self>) {
        self.cell_editor = None;
        self.discard_edits();
        self.clamp_selection();
        cx.notify();
    }

    pub fn add_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        self.commit_cell_edit(cx);
        self.inserted.push(vec![None; self.columns.len()]);
        self.cursor = (self.display_rows() - 1, 0);
        self.anchor = self.cursor;
        self.reveal_cursor();
        window.focus(&self.focus);
        cx.notify();
    }

    /// Marks the selected rows for deletion (or un-marks them when they all
    /// already are); rows that were only just added are dropped.
    pub fn toggle_delete_rows(&mut self, cx: &mut Context<Self>) {
        if !self.editable() || self.display_rows() == 0 {
            return;
        }
        self.commit_cell_edit(cx);
        let (rows, _) = self.selection();
        let view_len = self.view_len();
        let existing: Vec<u32> = rows.clone().filter(|r| *r < view_len).map(|r| self.base_row(r)).collect();
        let all_marked = !existing.is_empty() && existing.iter().all(|b| self.deleted.contains(b));
        for base in existing {
            if all_marked {
                self.deleted.remove(&base);
            } else {
                self.deleted.insert(base);
            }
        }
        let mut new_rows: Vec<usize> = rows.filter(|r| *r >= view_len).map(|r| r - view_len).collect();
        new_rows.sort_unstable_by(|a, b| b.cmp(a));
        for ix in new_rows {
            self.inserted.remove(ix);
        }
        self.clamp_selection();
        cx.notify();
    }

    fn set_cell(&mut self, row: usize, col: usize, value: Option<String>) {
        let view_len = self.view_len();
        if row >= view_len {
            self.inserted[row - view_len][col] = value;
            return;
        }
        let base = self.base_row(row);
        if self.deleted.contains(&base) {
            return;
        }
        if self.raw(base, col) == value.as_deref() {
            self.edits.remove(&(base, col as u16));
        } else {
            self.edits.insert((base, col as u16), value);
        }
    }

    fn set_null(&mut self, _: &SetNull, _: &mut Window, cx: &mut Context<Self>) {
        if !self.editable() || self.display_rows() == 0 {
            return;
        }
        let (rows, cols) = self.selection();
        for row in rows {
            for col in cols.clone() {
                self.set_cell(row, col, None);
            }
        }
        cx.notify();
    }

    fn edit_cell(&mut self, _: &EditCell, window: &mut Window, cx: &mut Context<Self>) {
        self.begin_cell_edit(window, cx);
    }

    fn begin_cell_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editable() || self.display_rows() == 0 || self.cell_editor.is_some() {
            return;
        }
        let (row, col) = self.cursor;
        let (value, state) = self.cell(row, col);
        if state == CellState::Deleted {
            return;
        }
        let value = value.unwrap_or("").to_string();
        self.anchor = self.cursor;
        self.reveal_cursor();
        let editor = cx.new(|cx| {
            let mut editor = TextEditor::single_line("", cx).mono(cx);
            editor.set_text(value, cx);
            editor.select_all(cx);
            editor
        });
        let subscription = cx.subscribe_in(&editor, window, |grid, _, event, window, cx| match event {
            EditorEvent::Submit => {
                grid.commit_cell_edit(cx);
                window.focus(&grid.focus);
                grid.move_cursor(1, 0, false, cx);
            }
            EditorEvent::Cancel => {
                grid.cell_editor = None;
                window.focus(&grid.focus);
                cx.notify();
            }
            EditorEvent::Changed => {}
        });
        window.focus(&editor.focus_handle(cx));
        self.cell_editor = Some(CellEditor { row, col, editor, _subscription: subscription });
        cx.notify();
    }

    fn commit_cell_edit(&mut self, cx: &mut Context<Self>) {
        if let Some(editing) = self.cell_editor.take() {
            let text = editing.editor.read(cx).text().to_string();
            if editing.row < self.display_rows() {
                // Leaving a NULL cell untouched keeps it NULL rather than ''.
                let (current, _) = self.cell(editing.row, editing.col);
                if !(current.is_none() && text.is_empty()) {
                    self.set_cell(editing.row, editing.col, Some(text));
                }
            }
            cx.notify();
        }
    }

    /// The SQL that applies all pending edits, in a safe order.
    pub fn pending_statements(&mut self, kind: DbKind, cx: &mut Context<Self>) -> Vec<String> {
        self.commit_cell_edit(cx);
        let Some(table) = self.source.clone() else { return Vec::new() };
        if self.primary_key.is_empty() {
            return Vec::new();
        }
        let dialect = Dialect::new(kind);
        let target = dialect.qualified(&table);
        let key = |base: u32| -> String {
            self.primary_key
                .iter()
                .map(|&col| {
                    let name = dialect.quote_ident(&self.columns[col].name);
                    match self.raw(base, col) {
                        Some(v) => format!("{name} = {}", dialect.quote_literal(v)),
                        None => format!("{name} IS NULL"),
                    }
                })
                .collect::<Vec<_>>()
                .join(" AND ")
        };

        let mut statements = Vec::new();
        let mut deleted: Vec<u32> = self.deleted.iter().copied().collect();
        deleted.sort_unstable();
        for base in deleted {
            statements.push(format!("DELETE FROM {target} WHERE {}", key(base)));
        }

        let mut by_row: BTreeMap<u32, Vec<(u16, &Option<String>)>> = BTreeMap::new();
        for ((base, col), value) in &self.edits {
            if !self.deleted.contains(base) {
                by_row.entry(*base).or_default().push((*col, value));
            }
        }
        for (base, mut cells) in by_row {
            cells.sort_unstable_by_key(|(col, _)| *col);
            let sets: Vec<String> = cells
                .iter()
                .map(|(col, value)| {
                    format!(
                        "{} = {}",
                        dialect.quote_ident(&self.columns[*col as usize].name),
                        dialect.literal_or_null(value.as_deref())
                    )
                })
                .collect();
            statements.push(format!("UPDATE {target} SET {} WHERE {}", sets.join(", "), key(base)));
        }

        for row in &self.inserted {
            let (names, values): (Vec<String>, Vec<String>) = row
                .iter()
                .enumerate()
                .filter_map(|(col, value)| {
                    let value = value.as_deref()?;
                    Some((dialect.quote_ident(&self.columns[col].name), dialect.quote_literal(value)))
                })
                .unzip();
            if names.is_empty() {
                statements.push(match kind {
                    DbKind::MySql => format!("INSERT INTO {target} () VALUES ()"),
                    _ => format!("INSERT INTO {target} DEFAULT VALUES"),
                });
            } else {
                statements.push(format!(
                    "INSERT INTO {target} ({}) VALUES ({})",
                    names.join(", "),
                    values.join(", ")
                ));
            }
        }
        statements
    }

    // --- mouse ---------------------------------------------------------------

    fn column_at(&self, x: f32) -> Option<usize> {
        if x < 0. || self.columns.is_empty() {
            return None;
        }
        let ix = self.offsets.partition_point(|&o| o <= x);
        (ix >= 1 && ix <= self.columns.len()).then(|| ix - 1)
    }

    fn content_height(&self) -> f64 {
        self.display_rows() as f64 * ROW_H as f64
    }

    fn content_width(&self) -> f64 {
        *self.offsets.last().unwrap() as f64
    }

    fn max_scroll(&self) -> (f64, f64) {
        let body = self.geometry.body.size;
        (
            (self.content_width() - f32::from(body.width) as f64).max(0.),
            (self.content_height() - f32::from(body.height) as f64).max(0.),
        )
    }

    fn clamp_scroll(&mut self) {
        let (max_x, max_y) = self.max_scroll();
        self.scroll_x = self.scroll_x.clamp(0., max_x);
        self.scroll_y = self.scroll_y.clamp(0., max_y);
    }

    /// `(top, height)` of the vertical thumb inside its track.
    fn vertical_thumb(&self) -> Option<(f32, f32)> {
        let track = f32::from(self.geometry.body.size.height);
        let content = self.content_height();
        if content <= track as f64 || track <= 0. {
            return None;
        }
        let height = ((track as f64 * track as f64 / content) as f32).clamp(28., track);
        let (_, max_y) = self.max_scroll();
        let top = if max_y > 0. { (self.scroll_y / max_y) as f32 * (track - height) } else { 0. };
        Some((top, height))
    }

    fn horizontal_thumb(&self) -> Option<(f32, f32)> {
        let track = f32::from(self.geometry.body.size.width);
        let content = self.content_width();
        if content <= track as f64 || track <= 0. {
            return None;
        }
        let width = ((track as f64 * track as f64 / content) as f32).clamp(28., track);
        let (max_x, _) = self.max_scroll();
        let left = if max_x > 0. { (self.scroll_x / max_x) as f32 * (track - width) } else { 0. };
        Some((left, width))
    }

    fn cell_at(&self, position: Point<Pixels>, clamp: bool) -> Option<(usize, usize)> {
        let body = self.geometry.body;
        let rows = self.display_rows();
        if rows == 0 || self.columns.is_empty() {
            return None;
        }
        let mut x = f32::from(position.x - body.left());
        let mut y = f32::from(position.y - body.top());
        if clamp {
            x = x.clamp(0., f32::from(body.size.width) - 1.);
            y = y.clamp(0., f32::from(body.size.height) - 1.);
        } else if !body.contains(&position) {
            return None;
        }
        let row = ((y as f64 + self.scroll_y) / ROW_H as f64).floor() as usize;
        let col = self.column_at(x + self.scroll_x as f32);
        if clamp {
            Some((row.min(rows - 1), col.unwrap_or(self.columns.len() - 1)))
        } else if row < rows {
            col.map(|c| (row, c))
        } else {
            None
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let g = self.geometry;
        let pos = event.position;
        self.commit_cell_edit(cx);
        window.focus(&self.focus);
        let x = f32::from(pos.x - g.bounds.left());
        let y = f32::from(pos.y - g.bounds.top());
        let body_x = f32::from(pos.x - g.body.left());
        let body_y = f32::from(pos.y - g.body.top());

        // Scrollbars sit on the right and bottom edges.
        if pos.x >= g.body.right() && pos.y >= g.body.top() {
            if let Some((top, height)) = self.vertical_thumb() {
                let grab = if body_y >= top && body_y <= top + height { body_y - top } else { height / 2. };
                self.drag = Some(Drag::Vertical { grab });
                self.drag_scrollbar(pos, cx);
            }
            return;
        }
        if pos.y >= g.body.bottom() && pos.x >= g.body.left() {
            if let Some((left, width)) = self.horizontal_thumb() {
                let grab = if body_x >= left && body_x <= left + width { body_x - left } else { width / 2. };
                self.drag = Some(Drag::Horizontal { grab });
                self.drag_scrollbar(pos, cx);
            }
            return;
        }

        if y < HEADER_H {
            if x < g.gutter {
                return;
            }
            let content_x = body_x + self.scroll_x as f32;
            // A press near a column's right edge resizes it.
            for col in 0..self.columns.len() {
                if (self.offsets[col + 1] - content_x).abs() <= 4. {
                    self.drag = Some(Drag::Resize { col, start_x: f32::from(pos.x), start_width: self.widths[col] });
                    self.fit_passes = u8::MAX;
                    return;
                }
            }
            if let Some(col) = self.column_at(content_x) {
                self.toggle_sort(col, cx);
            }
            return;
        }

        if x < g.gutter {
            // Row header: select the whole row.
            if let Some((row, _)) = self.cell_at(point(g.body.left(), pos.y), true) {
                if !event.modifiers.shift {
                    self.anchor = (row, 0);
                }
                self.cursor = (row, self.columns.len() - 1);
                self.drag = Some(Drag::Select);
                cx.notify();
            }
            return;
        }

        if let Some(cell) = self.cell_at(pos, false) {
            self.cursor = cell;
            if !event.modifiers.shift {
                self.anchor = cell;
            }
            if event.click_count == 2 {
                self.begin_cell_edit(window, cx);
            } else {
                self.drag = Some(Drag::Select);
            }
            cx.notify();
        }
    }

    fn drag_scrollbar(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let g = self.geometry;
        let (max_x, max_y) = self.max_scroll();
        match self.drag {
            Some(Drag::Vertical { grab }) => {
                if let Some((_, height)) = self.vertical_thumb() {
                    let track = f32::from(g.body.size.height) - height;
                    let top = (f32::from(pos.y - g.body.top()) - grab).clamp(0., track.max(0.));
                    self.scroll_y = if track > 0. { (top / track) as f64 * max_y } else { 0. };
                }
            }
            Some(Drag::Horizontal { grab }) => {
                if let Some((_, width)) = self.horizontal_thumb() {
                    let track = f32::from(g.body.size.width) - width;
                    let left = (f32::from(pos.x - g.body.left()) - grab).clamp(0., track.max(0.));
                    self.scroll_x = if track > 0. { (left / track) as f64 * max_x } else { 0. };
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        match self.drag {
            Some(Drag::Select) => {
                if let Some(cell) = self.cell_at(event.position, true) {
                    if cell != self.cursor {
                        self.cursor = cell;
                        self.reveal_cursor();
                        cx.notify();
                    }
                }
            }
            Some(Drag::Resize { col, start_x, start_width }) => {
                self.widths[col] = (start_width + f32::from(event.position.x) - start_x).max(MIN_COL);
                self.rebuild_offsets();
                cx.notify();
            }
            Some(Drag::Vertical { .. }) | Some(Drag::Horizontal { .. }) => {
                self.drag_scrollbar(event.position, cx);
            }
            None => {}
        }
    }

    fn scroll(&mut self, event: &ScrollWheelEvent, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(ROW_H * 3.));
        let (mut dx, mut dy) = (f32::from(delta.x) as f64, f32::from(delta.y) as f64);
        if event.modifiers.shift && dx == 0. {
            std::mem::swap(&mut dx, &mut dy);
        }
        self.scroll_x -= dx;
        self.scroll_y -= dy;
        self.clamp_scroll();
        cx.notify();
    }

    // --- painting ------------------------------------------------------------

    fn paint(&mut self, bounds: Bounds<Pixels>, palette: &Palette, window: &mut Window, cx: &mut App) {
        let text_system = window.text_system().clone();
        let run = |len: usize, color: Hsla| TextRun {
            len,
            font: palette.mono.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shape = |text: SharedString, color: Hsla| {
            let len = text.len();
            text_system.shape_line(text, FONT_SIZE, &[run(len, color)], None)
        };

        self.char_width = f32::from(shape("0".into(), palette.text).width).max(1.);
        let rows = self.display_rows();
        let ncols = self.columns.len();
        let gutter = ((rows.max(1).to_string().len().max(3) + 1) as f32 * self.char_width + 14.).ceil();
        let left = bounds.left() + px(gutter);
        let top = bounds.top() + px(HEADER_H);
        let body = Bounds::from_corners(
            point(left, top),
            point(
                (bounds.right() - px(SCROLLBAR)).max(left),
                (bounds.bottom() - px(SCROLLBAR)).max(top),
            ),
        );
        self.geometry = Geometry { bounds, gutter, body };
        self.clamp_scroll();

        window.paint_quad(fill(bounds, palette.bg));
        if ncols == 0 {
            return;
        }

        let body_w = f32::from(body.size.width);
        let body_h = f32::from(body.size.height);
        let first_row = (self.scroll_y / ROW_H as f64).floor() as usize;
        let last_row = (((self.scroll_y + body_h as f64) / ROW_H as f64).ceil() as usize).min(rows);
        let scroll_x = self.scroll_x as f32;
        let first_col = self.offsets.partition_point(|&o| o <= scroll_x).saturating_sub(1).min(ncols - 1);
        let mut last_col = first_col;
        while last_col < ncols && self.offsets[last_col] < scroll_x + body_w {
            last_col += 1;
        }
        let row_y = |row: usize| top + px((row as f64 * ROW_H as f64 - self.scroll_y) as f32);
        let col_x = |col: usize| left + px(self.offsets[col] - scroll_x);
        let text_dy = px((ROW_H - 18.) / 2.);
        let line_h = px(18.);
        let (sel_rows, sel_cols) = self.selection();
        let has_selection = rows > 0;
        let view_len = self.view_len();

        window.with_content_mask(Some(ContentMask { bounds: body }), |window| {
            // Row backgrounds.
            for row in first_row..last_row {
                let state = if row >= view_len {
                    CellState::Inserted
                } else if !self.deleted.is_empty() && self.deleted.contains(&self.base_row(row)) {
                    CellState::Deleted
                } else {
                    CellState::Plain
                };
                let color = match state {
                    CellState::Inserted => Some(palette.inserted),
                    CellState::Deleted => Some(palette.deleted),
                    _ if row % 2 == 1 => Some(palette.row_alt),
                    _ => None,
                };
                if let Some(color) = color {
                    window.paint_quad(fill(
                        Bounds::new(point(body.left(), row_y(row)), size(body.size.width, px(ROW_H))),
                        color,
                    ));
                }
            }

            // Selection.
            if has_selection && (*sel_rows.start() != *sel_rows.end() || *sel_cols.start() != *sel_cols.end()) {
                let r0 = (*sel_rows.start()).max(first_row);
                let r1 = (*sel_rows.end() + 1).min(last_row);
                if r0 < r1 {
                    let x0 = col_x(*sel_cols.start());
                    let x1 = left + px(self.offsets[*sel_cols.end() + 1] - scroll_x);
                    window.paint_quad(fill(
                        Bounds::from_corners(point(x0, row_y(r0)), point(x1, row_y(r1))),
                        palette.selection,
                    ));
                }
            }

            // Cells.
            for col in first_col..last_col {
                let width = self.widths[col];
                let x = col_x(col);
                let max_chars = (((width - CELL_PAD * 2.) / self.char_width).floor() as usize).max(1);
                let numeric = self.columns[col].numeric;
                for row in first_row..last_row {
                    let (value, state) = self.cell(row, col);
                    let y = row_y(row);
                    if state == CellState::Edited {
                        window.paint_quad(fill(
                            Bounds::new(point(x, y), size(px(width), px(ROW_H))),
                            palette.edited,
                        ));
                    }
                    let (text, color, ascii) = match value {
                        None => (SharedString::new_static("NULL"), palette.null, true),
                        Some("") => continue,
                        Some(v) => {
                            let (text, ascii) = display_text(v, max_chars);
                            let color = if state == CellState::Deleted { palette.text_dim } else { palette.text };
                            (text, color, ascii)
                        }
                    };
                    let line = shape(text, color);
                    let text_x = if numeric && value.is_some() {
                        x + px(width - CELL_PAD) - line.width
                    } else {
                        x + px(CELL_PAD)
                    };
                    if ascii {
                        let _ = line.paint(point(text_x, y + text_dy), line_h, window, cx);
                    } else {
                        // Wide glyphs can exceed the estimated width; clip them.
                        let cell = Bounds::new(point(x, y), size(px(width - 2.), px(ROW_H)));
                        let cell = cell.intersect(&body);
                        window.with_content_mask(Some(ContentMask { bounds: cell }), |window| {
                            let _ = line.paint(point(x + px(CELL_PAD), y + text_dy), line_h, window, cx);
                        });
                    }
                }
            }

            // Grid lines.
            for col in first_col..last_col {
                let x = left + px(self.offsets[col + 1] - scroll_x - 1.);
                let bottom = row_y(last_row).min(body.bottom());
                window.paint_quad(fill(
                    Bounds::from_corners(point(x, body.top()), point(x + px(1.), bottom)),
                    palette.grid_line,
                ));
            }

            // Cursor cell outline.
            if has_selection && (first_row..last_row).contains(&self.cursor.0) {
                let (row, col) = self.cursor;
                let cell = Bounds::new(point(col_x(col), row_y(row)), size(px(self.widths[col] - 1.), px(ROW_H)));
                paint_outline(window, cell, palette.accent);
            }
        });

        // Column headers.
        let header = Bounds::from_corners(point(left, bounds.top()), point(body.right(), top));
        window.paint_quad(fill(
            Bounds::from_corners(bounds.origin, point(bounds.right(), top)),
            palette.panel,
        ));
        window.with_content_mask(Some(ContentMask { bounds: header }), |window| {
            for col in first_col..last_col {
                let width = self.widths[col];
                let x = col_x(col);
                let sorted = self.sort.filter(|(c, _)| *c == col);
                let reserve = if sorted.is_some() { 2 } else { 0 };
                let max_chars = (((width - CELL_PAD * 2.) / self.char_width).floor() as usize)
                    .saturating_sub(reserve)
                    .max(1);
                let (name, _) = display_text(&self.columns[col].name, max_chars);
                let is_key = self.primary_key.contains(&col);
                let line = shape(name, if is_key { palette.accent } else { palette.text });
                let _ = line.paint(point(x + px(CELL_PAD), bounds.top() + px((HEADER_H - 18.) / 2.)), line_h, window, cx);
                if let Some((_, ascending)) = sorted {
                    let arrow = shape(if ascending { "▲".into() } else { "▼".into() }, palette.accent);
                    let ax = x + px(width - CELL_PAD) - arrow.width;
                    let _ = arrow.paint(point(ax, bounds.top() + px((HEADER_H - 18.) / 2.)), line_h, window, cx);
                }
                window.paint_quad(fill(
                    Bounds::new(point(x + px(width - 1.), bounds.top() + px(5.)), size(px(1.), px(HEADER_H - 10.))),
                    palette.border,
                ));
            }
        });
        window.paint_quad(fill(
            Bounds::new(point(bounds.left(), top - px(1.)), size(bounds.size.width, px(1.))),
            palette.border,
        ));

        // Row number gutter.
        let gutter_bounds = Bounds::from_corners(point(bounds.left(), top), point(left, body.bottom()));
        window.paint_quad(fill(
            Bounds::from_corners(point(bounds.left(), top), point(left, bounds.bottom())),
            palette.panel,
        ));
        window.with_content_mask(Some(ContentMask { bounds: gutter_bounds }), |window| {
            for row in first_row..last_row {
                let label = if row >= view_len { "+".to_string() } else { (row + 1).to_string() };
                let in_selection = has_selection && sel_rows.contains(&row);
                let line = shape(label.into(), if in_selection { palette.text } else { palette.text_faint });
                let x = left - px(8.) - line.width;
                let _ = line.paint(point(x, row_y(row) + text_dy), line_h, window, cx);
            }
        });
        window.paint_quad(fill(
            Bounds::new(point(left - px(1.), bounds.top()), size(px(1.), bounds.size.height)),
            palette.border,
        ));

        // Scrollbars.
        if let Some((thumb_top, thumb_height)) = self.vertical_thumb() {
            let active = matches!(self.drag, Some(Drag::Vertical { .. }));
            window.paint_quad(
                fill(
                    Bounds::new(
                        point(body.right() + px(3.), body.top() + px(thumb_top)),
                        size(px(SCROLLBAR - 6.), px(thumb_height)),
                    ),
                    if active { palette.text_dim } else { palette.scrollbar },
                )
                .corner_radii(px(3.)),
            );
        }
        if let Some((thumb_left, thumb_width)) = self.horizontal_thumb() {
            let active = matches!(self.drag, Some(Drag::Horizontal { .. }));
            window.paint_quad(
                fill(
                    Bounds::new(
                        point(body.left() + px(thumb_left), body.bottom() + px(3.)),
                        size(px(thumb_width), px(SCROLLBAR - 6.)),
                    ),
                    if active { palette.text_dim } else { palette.scrollbar },
                )
                .corner_radii(px(3.)),
            );
        }
    }
}

fn paint_outline(window: &mut Window, b: Bounds<Pixels>, color: Hsla) {
    let t = px(1.5);
    window.paint_quad(fill(Bounds::new(b.origin, size(b.size.width, t)), color));
    window.paint_quad(fill(Bounds::new(point(b.left(), b.bottom() - t), size(b.size.width, t)), color));
    window.paint_quad(fill(Bounds::new(b.origin, size(t, b.size.height)), color));
    window.paint_quad(fill(Bounds::new(point(b.right() - t, b.top()), size(t, b.size.height)), color));
}

/// What is drawn for a cell: at most `max_chars` characters on one line.
/// Returns whether the text is plain ASCII (monospace width is then exact).
fn display_text(value: &str, max_chars: usize) -> (SharedString, bool) {
    let bytes = value.as_bytes();
    if bytes.len() <= max_chars && bytes.iter().all(|b| (0x20..0x7f).contains(b)) {
        return (SharedString::from(value.to_string()), true);
    }
    let mut out = String::with_capacity(max_chars + 3);
    let mut ascii = true;
    let mut count = 0;
    let mut truncated = false;
    for ch in value.chars() {
        if count == max_chars {
            truncated = true;
            break;
        }
        let ch = match ch {
            '\n' => '↵',
            '\t' => '→',
            c if c.is_control() => ' ',
            c => c,
        };
        ascii &= ch.is_ascii();
        out.push(ch);
        count += 1;
    }
    if truncated {
        out.pop();
        out.push('…');
    }
    (out.into(), ascii)
}

fn contains_ignore_case(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if haystack.len() < needle_lower.len() {
        return false;
    }
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let needle = needle_lower.as_bytes();
        haystack
            .as_bytes()
            .windows(needle.len())
            .any(|window| window.iter().zip(needle).all(|(a, b)| a.to_ascii_lowercase() == *b))
    } else {
        haystack.to_lowercase().contains(needle_lower)
    }
}

/// Builds the row order for a filter and/or sort. Runs on a background thread.
fn build_view(chunks: &[Arc<Chunk>], needle_lower: &str, sort: Option<(usize, bool, bool)>) -> Vec<u32> {
    let total: usize = chunks.iter().map(|c| c.rows()).sum();
    let mut rows: Vec<(u32, Option<&str>)> = Vec::with_capacity(if needle_lower.is_empty() { total } else { 1024 });
    let mut base = 0u32;
    for chunk in chunks {
        for r in 0..chunk.rows() {
            let keep = needle_lower.is_empty()
                || (0..chunk.cols()).any(|c| chunk.get(r, c).is_some_and(|v| contains_ignore_case(v, needle_lower)));
            if keep {
                let key = sort.and_then(|(col, _, _)| chunk.get(r, col));
                rows.push((base + r as u32, key));
            }
        }
        base += chunk.rows() as u32;
    }
    if let Some((_, ascending, numeric)) = sort {
        // NULLs always sort last, whatever the direction.
        if numeric {
            let mut keyed: Vec<(u32, Option<f64>)> =
                rows.iter().map(|(ix, key)| (*ix, key.and_then(|k| k.trim().parse::<f64>().ok()))).collect();
            keyed.sort_by(|a, b| match (a.1, b.1) {
                (Some(x), Some(y)) => {
                    let ord = x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal);
                    if ascending { ord } else { ord.reverse() }
                }
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            });
            return keyed.into_iter().map(|(ix, _)| ix).collect();
        }
        rows.sort_by(|a, b| match (a.1, b.1) {
            (Some(x), Some(y)) => {
                let ord = x.cmp(y);
                if ascending { ord } else { ord.reverse() }
            }
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        });
    }
    rows.into_iter().map(|(ix, _)| ix).collect()
}

struct Palette {
    bg: Hsla,
    panel: Hsla,
    border: Hsla,
    grid_line: Hsla,
    text: Hsla,
    text_dim: Hsla,
    text_faint: Hsla,
    accent: Hsla,
    selection: Hsla,
    row_alt: Hsla,
    null: Hsla,
    edited: Hsla,
    deleted: Hsla,
    inserted: Hsla,
    scrollbar: Hsla,
    mono: Font,
}

impl Render for ResultGrid {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let (border, elevated) = (t.accent, t.elevated);
        let cell_editor = self.cell_editor.as_ref().map(|editing| {
            let g = self.geometry;
            let x = g.gutter + self.offsets[editing.col] - self.scroll_x as f32;
            let y = HEADER_H + (editing.row as f64 * ROW_H as f64 - self.scroll_y) as f32;
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(self.widths[editing.col].max(120.)))
                .h(px(ROW_H))
                .px(px(CELL_PAD - 1.))
                .bg(elevated)
                .border_1()
                .border_color(border)
                .child(editing.editor.clone())
        });
        div()
            .id("result-grid")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .overflow_hidden()
            .on_action(cx.listener(Self::move_up))
            .on_action(cx.listener(Self::move_down))
            .on_action(cx.listener(Self::move_left))
            .on_action(cx.listener(Self::move_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::page_up))
            .on_action(cx.listener(Self::page_down))
            .on_action(cx.listener(Self::row_start))
            .on_action(cx.listener(Self::row_end))
            .on_action(cx.listener(Self::first_row))
            .on_action(cx.listener(Self::last_row))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::copy_with_headers))
            .on_action(cx.listener(Self::edit_cell))
            .on_action(cx.listener(Self::set_null))
            .on_action(cx.listener(Self::clear_sort))
            .child(GridElement { grid: cx.entity() })
            .children(cell_editor)
    }
}

struct GridElement {
    grid: Entity<ResultGrid>,
}

impl IntoElement for GridElement {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for GridElement {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) -> Hitbox {
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let t = theme(cx);
        let palette = Palette {
            bg: t.bg,
            panel: t.panel,
            border: t.border,
            grid_line: t.grid_line,
            text: t.text,
            text_dim: t.text_dim,
            text_faint: t.text_faint,
            accent: t.accent,
            selection: t.selection,
            row_alt: t.row_alt,
            null: t.null,
            edited: t.edited,
            deleted: t.deleted,
            inserted: t.inserted,
            scrollbar: t.border,
            mono: t.mono.clone(),
        };
        self.grid.update(cx, |grid, cx| grid.paint(bounds, &palette, window, cx));

        // A column edge under the pointer shows the resize cursor.
        let resizing = {
            let grid = self.grid.read(cx);
            let pos = window.mouse_position();
            let g = grid.geometry;
            matches!(grid.drag, Some(Drag::Resize { .. }))
                || (pos.y < g.body.top()
                    && pos.y >= g.bounds.top()
                    && pos.x > g.body.left()
                    && pos.x < g.body.right()
                    && {
                        let content_x = f32::from(pos.x - g.body.left()) + grid.scroll_x as f32;
                        grid.offsets[1..].iter().any(|o| (o - content_x).abs() <= 4.)
                    })
        };
        if resizing {
            window.set_cursor_style(CursorStyle::ResizeLeftRight, hitbox);
        }

        let hitbox = hitbox.clone();
        window.on_mouse_event({
            let grid = self.grid.clone();
            let hitbox = hitbox.clone();
            move |event: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && event.button == MouseButton::Left && hitbox.is_hovered(window) {
                    grid.update(cx, |grid, cx| grid.mouse_down(event, window, cx));
                    // The grid decided where focus goes (itself or a cell
                    // editor); do not let the container's focus-on-click undo it.
                    cx.stop_propagation();
                }
            }
        });
        window.on_mouse_event({
            let grid = self.grid.clone();
            move |event: &MouseMoveEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                grid.update(cx, |grid, cx| {
                    if grid.drag.is_some() {
                        if event.pressed_button == Some(MouseButton::Left) {
                            grid.mouse_move(event, cx);
                        } else {
                            grid.drag = None;
                        }
                    } else if event.position.y < grid.geometry.body.top() {
                        // Keep the resize cursor in sync while hovering headers.
                        window.refresh();
                    }
                });
            }
        });
        window.on_mouse_event({
            let grid = self.grid.clone();
            move |_: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble {
                    grid.update(cx, |grid, cx| {
                        if grid.drag.take().is_some() {
                            cx.notify();
                        }
                    });
                }
            }
        });
        window.on_mouse_event({
            let grid = self.grid.clone();
            move |event: &ScrollWheelEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && hitbox.is_hovered(window) {
                    grid.update(cx, |grid, cx| grid.scroll(event, cx));
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tm_core::ChunkBuilder;

    fn chunk(rows: &[[Option<&str>; 2]]) -> Arc<Chunk> {
        let mut builder = ChunkBuilder::new(2);
        for row in rows {
            builder.push(row[0]);
            builder.push(row[1]);
        }
        Arc::new(builder.take())
    }

    #[test]
    fn view_sorts_numbers_numerically_with_nulls_last() {
        let chunks = vec![
            chunk(&[[Some("10"), Some("b")], [Some("9"), Some("a")]]),
            chunk(&[[None, Some("c")], [Some("-1.5"), Some("A")]]),
        ];
        assert_eq!(build_view(&chunks, "", Some((0, true, true))), vec![3, 1, 0, 2]);
        assert_eq!(build_view(&chunks, "", Some((0, false, true))), vec![0, 1, 3, 2]);
        // Text sort of the same column is lexicographic.
        assert_eq!(build_view(&chunks, "", Some((0, true, false))), vec![3, 0, 1, 2]);
    }

    #[test]
    fn view_filters_case_insensitively_across_columns() {
        let chunks = vec![chunk(&[[Some("10"), Some("Bern")], [Some("9"), Some("Zürich")], [None, Some("bERn")]])];
        assert_eq!(build_view(&chunks, "bern", None), vec![0, 2]);
        assert_eq!(build_view(&chunks, "zür", None), vec![1]);
        assert_eq!(build_view(&chunks, "9", Some((1, true, false))), vec![1]);
    }

    #[test]
    fn display_text_truncates_and_flattens() {
        assert_eq!(display_text("hello", 10).0.as_ref(), "hello");
        assert_eq!(display_text("hello world", 5).0.as_ref(), "hell…");
        assert_eq!(display_text("a\nb\tc", 10).0.as_ref(), "a↵b→c");
        assert!(!display_text("日本語", 10).1);
    }
}
