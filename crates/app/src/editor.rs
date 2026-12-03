//! A small text editor element used for the SQL editor (multi-line, syntax
//! highlighted, virtualized by line) and for every single-line input in the
//! app (filter box, cell editor, connection form).

use std::ops::Range;

use gpui::{
    actions, div, fill, point, prelude::*, px, relative, size, App, Bounds, ClipboardItem, Context,
    CursorStyle, DispatchPhase, ElementId, ElementInputHandler, Entity, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, Font, GlobalElementId, Hitbox, HitboxBehavior, Hsla,
    KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad,
    Pixels, Point, ScrollWheelEvent, ShapedLine, SharedString, Style, TextRun, UTF16Selection,
    Window,
};

use crate::theme::{theme, FONT_SIZE};

actions!(
    editor,
    [
        Left, Right, Up, Down, WordLeft, WordRight, Home, End, DocStart, DocEnd, PageUp, PageDown,
        SelectLeft, SelectRight, SelectUp, SelectDown, SelectWordLeft, SelectWordRight, SelectHome,
        SelectEnd, SelectDocStart, SelectDocEnd, SelectAll, Backspace, Delete, DeleteWordBack,
        Enter, Tab, Escape, Copy, Cut, Paste, Undo, Redo
    ]
);

pub const CONTEXT: &str = "TextEditor";

pub fn init(cx: &mut App) {
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("ctrl-left", WordLeft, c),
        KeyBinding::new("ctrl-right", WordRight, c),
        KeyBinding::new("home", Home, c),
        KeyBinding::new("end", End, c),
        KeyBinding::new("ctrl-home", DocStart, c),
        KeyBinding::new("ctrl-end", DocEnd, c),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, c),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, c),
        KeyBinding::new("shift-home", SelectHome, c),
        KeyBinding::new("shift-end", SelectEnd, c),
        KeyBinding::new("ctrl-shift-home", SelectDocStart, c),
        KeyBinding::new("ctrl-shift-end", SelectDocEnd, c),
        KeyBinding::new("ctrl-a", SelectAll, c),
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("ctrl-backspace", DeleteWordBack, c),
        KeyBinding::new("enter", Enter, c),
        KeyBinding::new("tab", Tab, c),
        KeyBinding::new("escape", Escape, c),
        KeyBinding::new("ctrl-c", Copy, c),
        KeyBinding::new("ctrl-x", Cut, c),
        KeyBinding::new("ctrl-v", Paste, c),
        KeyBinding::new("ctrl-z", Undo, c),
        KeyBinding::new("ctrl-shift-z", Redo, c),
        KeyBinding::new("ctrl-y", Redo, c),
    ]);
}

pub enum EditorEvent {
    Changed,
    /// Enter in a single-line editor.
    Submit,
    /// Escape in a single-line editor.
    Cancel,
}

#[derive(Clone, Copy, PartialEq)]
enum Tok {
    Plain,
    Keyword,
    Str,
    Number,
    Comment,
}

struct Snapshot {
    text: String,
    cursor: usize,
    anchor: usize,
}

struct Layout {
    bounds: Bounds<Pixels>,
    text_left: Pixels,
    line_height: Pixels,
    first_line: usize,
    lines: Vec<ShapedLine>,
}

pub struct TextEditor {
    focus: FocusHandle,
    text: String,
    cursor: usize,
    anchor: usize,
    marked: Option<Range<usize>>,
    multiline: bool,
    masked: bool,
    sql: bool,
    font: Font,
    placeholder: SharedString,
    line_starts: Vec<usize>,
    tokens: Vec<(usize, Tok)>,
    scroll_x: Pixels,
    scroll_y: Pixels,
    goal_column: Option<usize>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    typing_run: bool,
    selecting: bool,
    reveal_cursor: bool,
    layout: Option<Layout>,
}

impl EventEmitter<EditorEvent> for TextEditor {}

impl Focusable for TextEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TextEditor {
    pub fn single_line(placeholder: &str, cx: &mut Context<Self>) -> Self {
        let font = theme(cx).ui.clone();
        Self::new(false, false, font, placeholder, cx)
    }

    pub fn sql(cx: &mut Context<Self>) -> Self {
        let font = theme(cx).mono.clone();
        Self::new(true, true, font, "", cx)
    }

    fn new(multiline: bool, sql: bool, font: Font, placeholder: &str, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            text: String::new(),
            cursor: 0,
            anchor: 0,
            marked: None,
            multiline,
            masked: false,
            sql,
            font,
            placeholder: placeholder.to_string().into(),
            line_starts: vec![0],
            tokens: Vec::new(),
            scroll_x: px(0.),
            scroll_y: px(0.),
            goal_column: None,
            undo: Vec::new(),
            redo: Vec::new(),
            typing_run: false,
            selecting: false,
            reveal_cursor: false,
            layout: None,
        }
    }

    pub fn masked(mut self) -> Self {
        self.masked = true;
        self
    }

    pub fn mono(mut self, cx: &App) -> Self {
        self.font = theme(cx).mono.clone();
        self
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn selection(&self) -> Range<usize> {
        self.cursor.min(self.anchor)..self.cursor.max(self.anchor)
    }

    pub fn selected_text(&self) -> &str {
        &self.text[self.selection()]
    }

    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.text = text.into();
        if !self.multiline {
            self.text = self.text.replace('\n', " ");
        }
        self.cursor = self.text.len();
        self.anchor = self.cursor;
        self.undo.clear();
        self.redo.clear();
        self.scroll_x = px(0.);
        self.scroll_y = px(0.);
        self.reindex();
        cx.notify();
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.anchor = 0;
        self.cursor = self.text.len();
        cx.notify();
    }

    fn reindex(&mut self) {
        self.line_starts.clear();
        self.line_starts.push(0);
        for (i, b) in self.text.bytes().enumerate() {
            if b == b'\n' {
                self.line_starts.push(i + 1);
            }
        }
        if self.sql {
            self.tokens = tokenize(&self.text);
        }
    }

    fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    fn line_of(&self, offset: usize) -> usize {
        self.line_starts.partition_point(|&s| s <= offset) - 1
    }

    fn line_range(&self, line: usize) -> Range<usize> {
        let start = self.line_starts[line];
        let end = self
            .line_starts
            .get(line + 1)
            .map(|&s| s - 1)
            .unwrap_or(self.text.len());
        start..end
    }

    fn prev_boundary(&self, offset: usize) -> usize {
        self.text[..offset].char_indices().next_back().map(|(i, _)| i).unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.text[offset..]
            .chars()
            .next()
            .map(|c| offset + c.len_utf8())
            .unwrap_or(self.text.len())
    }

    fn word_left(&self, offset: usize) -> usize {
        let mut chars = self.text[..offset].char_indices().rev().peekable();
        let mut pos = offset;
        while let Some(&(i, c)) = chars.peek() {
            if is_word(c) {
                break;
            }
            pos = i;
            chars.next();
        }
        while let Some(&(i, c)) = chars.peek() {
            if !is_word(c) {
                break;
            }
            pos = i;
            chars.next();
        }
        pos
    }

    fn word_right(&self, offset: usize) -> usize {
        let mut chars = self.text[offset..].char_indices().peekable();
        let mut pos = offset;
        while let Some(&(i, c)) = chars.peek() {
            if is_word(c) {
                break;
            }
            pos = offset + i + c.len_utf8();
            chars.next();
        }
        while let Some(&(i, c)) = chars.peek() {
            if !is_word(c) {
                break;
            }
            pos = offset + i + c.len_utf8();
            chars.next();
        }
        pos
    }

    fn word_at(&self, offset: usize) -> Range<usize> {
        let mut start = offset;
        while start > 0 {
            let prev = self.prev_boundary(start);
            if !self.text[prev..start].chars().all(is_word) {
                break;
            }
            start = prev;
        }
        let mut end = offset;
        while end < self.text.len() {
            let next = self.next_boundary(end);
            if !self.text[end..next].chars().all(is_word) {
                break;
            }
            end = next;
        }
        start..end
    }

    fn move_to(&mut self, offset: usize, select: bool, cx: &mut Context<Self>) {
        self.cursor = offset.min(self.text.len());
        if !select {
            self.anchor = self.cursor;
        }
        self.typing_run = false;
        self.reveal_cursor = true;
        cx.notify();
    }

    fn horizontal(&mut self, target: usize, select: bool, collapse_to: usize, cx: &mut Context<Self>) {
        self.goal_column = None;
        if !select && self.cursor != self.anchor {
            self.move_to(collapse_to, false, cx);
        } else {
            self.move_to(target, select, cx);
        }
    }

    fn vertical(&mut self, delta: isize, select: bool, cx: &mut Context<Self>) {
        if !self.multiline {
            // Let the owner (a list, a form) use the arrow keys.
            cx.propagate();
            return;
        }
        let line = self.line_of(self.cursor);
        let range = self.line_range(line);
        let column = self
            .goal_column
            .unwrap_or_else(|| self.text[range.start..self.cursor].chars().count());
        let target_line = (line as isize + delta).clamp(0, self.line_count() as isize - 1) as usize;
        let target = if target_line == line && delta < 0 {
            0
        } else if target_line == line && delta > 0 {
            self.text.len()
        } else {
            let range = self.line_range(target_line);
            let line_text = &self.text[range.clone()];
            range.start
                + line_text
                    .char_indices()
                    .nth(column)
                    .map(|(i, _)| i)
                    .unwrap_or(line_text.len())
        };
        self.move_to(target, select, cx);
        self.goal_column = Some(column);
    }

    fn page_lines(&self) -> isize {
        self.layout
            .as_ref()
            .map(|l| (l.bounds.size.height / l.line_height).floor() as isize - 1)
            .unwrap_or(20)
            .max(1)
    }

    fn snapshot(&mut self) {
        self.undo.push(Snapshot { text: self.text.clone(), cursor: self.cursor, anchor: self.anchor });
        if self.undo.len() > 500 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// Replaces `range` with `new_text` and puts the cursor after it.
    fn edit(&mut self, range: Range<usize>, new_text: &str, typing: bool, cx: &mut Context<Self>) {
        if range.is_empty() && new_text.is_empty() {
            return;
        }
        if !(typing && self.typing_run) {
            self.snapshot();
        }
        let filtered;
        let new_text = if self.multiline {
            new_text
        } else {
            filtered = new_text.replace(['\n', '\r'], " ");
            &filtered
        };
        self.text.replace_range(range.clone(), new_text);
        self.cursor = range.start + new_text.len();
        self.anchor = self.cursor;
        self.typing_run = typing;
        self.goal_column = None;
        self.reveal_cursor = true;
        self.reindex();
        cx.emit(EditorEvent::Changed);
        cx.notify();
    }

    fn offset_for_position(&self, position: Point<Pixels>) -> usize {
        let Some(layout) = &self.layout else { return 0 };
        if layout.lines.is_empty() {
            return 0;
        }
        let relative_y = (position.y - layout.bounds.top() + self.scroll_y_in_first(layout)).max(px(0.));
        let line_ix = (relative_y / layout.line_height).floor() as usize;
        let line_ix = line_ix.min(layout.lines.len() - 1);
        let line = layout.first_line + line_ix;
        if line >= self.line_count() {
            return self.text.len();
        }
        let range = self.line_range(line);
        let x = position.x - layout.text_left + self.scroll_x;
        let display_ix = layout.lines[line_ix].closest_index_for_x(x);
        range.start + self.from_display(&self.text[range.clone()], display_ix)
    }

    fn scroll_y_in_first(&self, layout: &Layout) -> Pixels {
        self.scroll_y - layout.line_height * layout.first_line as f32
    }

    /// Maps an offset inside a line to an offset in what is drawn for it
    /// (identical unless the editor is masked).
    fn to_display(&self, line_text: &str, offset: usize) -> usize {
        if self.masked {
            line_text[..offset].chars().count() * MASK.len_utf8()
        } else {
            offset
        }
    }

    fn from_display(&self, line_text: &str, display: usize) -> usize {
        if self.masked {
            let chars = display / MASK.len_utf8();
            line_text.char_indices().nth(chars).map(|(i, _)| i).unwrap_or(line_text.len())
        } else {
            display.min(line_text.len())
        }
    }

    // --- actions -----------------------------------------------------------

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        let (target, collapse) = (self.prev_boundary(self.cursor), self.selection().start);
        self.horizontal(target, false, collapse, cx);
    }
    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        let (target, collapse) = (self.next_boundary(self.cursor), self.selection().end);
        self.horizontal(target, false, collapse, cx);
    }
    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.prev_boundary(self.cursor);
        self.horizontal(target, true, 0, cx);
    }
    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.next_boundary(self.cursor);
        self.horizontal(target, true, 0, cx);
    }
    fn word_left_action(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.word_left(self.cursor);
        self.goal_column = None;
        self.move_to(target, false, cx);
    }
    fn word_right_action(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.word_right(self.cursor);
        self.goal_column = None;
        self.move_to(target, false, cx);
    }
    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.word_left(self.cursor);
        self.goal_column = None;
        self.move_to(target, true, cx);
    }
    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.word_right(self.cursor);
        self.goal_column = None;
        self.move_to(target, true, cx);
    }
    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(-1, false, cx);
    }
    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(1, false, cx);
    }
    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(-1, true, cx);
    }
    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(1, true, cx);
    }
    fn page_up(&mut self, _: &PageUp, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(-self.page_lines(), false, cx);
    }
    fn page_down(&mut self, _: &PageDown, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(self.page_lines(), false, cx);
    }
    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        self.home_impl(false, cx);
    }
    fn select_home(&mut self, _: &SelectHome, _: &mut Window, cx: &mut Context<Self>) {
        self.home_impl(true, cx);
    }
    fn home_impl(&mut self, select: bool, cx: &mut Context<Self>) {
        let range = self.line_range(self.line_of(self.cursor));
        let line = &self.text[range.clone()];
        let indent = range.start + (line.len() - line.trim_start().len());
        // First Home goes to the first non-blank character, second to column 0.
        let target = if self.cursor == indent { range.start } else { indent };
        self.goal_column = None;
        self.move_to(target, select, cx);
    }
    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.line_range(self.line_of(self.cursor)).end;
        self.goal_column = None;
        self.move_to(target, false, cx);
    }
    fn select_end(&mut self, _: &SelectEnd, _: &mut Window, cx: &mut Context<Self>) {
        let target = self.line_range(self.line_of(self.cursor)).end;
        self.goal_column = None;
        self.move_to(target, true, cx);
    }
    fn doc_start(&mut self, _: &DocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_column = None;
        self.move_to(0, false, cx);
    }
    fn doc_end(&mut self, _: &DocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.goal_column = None;
        self.move_to(self.text.len(), false, cx);
    }
    fn select_doc_start(&mut self, _: &SelectDocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, true, cx);
    }
    fn select_doc_end(&mut self, _: &SelectDocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.text.len(), true, cx);
    }
    fn select_all_action(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.select_all(cx);
    }
    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Self>) {
        let range = if self.cursor != self.anchor {
            self.selection()
        } else {
            self.prev_boundary(self.cursor)..self.cursor
        };
        self.edit(range, "", false, cx);
    }
    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Self>) {
        let range = if self.cursor != self.anchor {
            self.selection()
        } else {
            self.cursor..self.next_boundary(self.cursor)
        };
        self.edit(range, "", false, cx);
    }
    fn delete_word_back(&mut self, _: &DeleteWordBack, _: &mut Window, cx: &mut Context<Self>) {
        let range = if self.cursor != self.anchor {
            self.selection()
        } else {
            self.word_left(self.cursor)..self.cursor
        };
        self.edit(range, "", false, cx);
    }
    fn enter(&mut self, _: &Enter, _: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            cx.emit(EditorEvent::Submit);
            return;
        }
        // Keep the indentation of the current line.
        let range = self.line_range(self.line_of(self.selection().start));
        let line = &self.text[range.start..self.selection().start.max(range.start)];
        let indent: String = line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        self.edit(self.selection(), &format!("\n{indent}"), false, cx);
    }
    fn tab(&mut self, _: &Tab, _: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            cx.propagate();
            return;
        }
        self.edit(self.selection(), "    ", false, cx);
    }
    fn escape(&mut self, _: &Escape, _: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            cx.propagate();
        } else {
            cx.emit(EditorEvent::Cancel);
        }
    }
    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if self.cursor != self.anchor && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(self.selected_text().to_string()));
        }
    }
    fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        if self.cursor != self.anchor && !self.masked {
            cx.write_to_clipboard(ClipboardItem::new_string(self.selected_text().to_string()));
            self.edit(self.selection(), "", false, cx);
        }
    }
    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.edit(self.selection(), &text.replace("\r\n", "\n"), false, cx);
        }
    }
    fn undo(&mut self, _: &Undo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(previous) = self.undo.pop() {
            self.redo.push(Snapshot { text: self.text.clone(), cursor: self.cursor, anchor: self.anchor });
            self.restore(previous, cx);
        }
    }
    fn redo(&mut self, _: &Redo, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(next) = self.redo.pop() {
            self.undo.push(Snapshot { text: self.text.clone(), cursor: self.cursor, anchor: self.anchor });
            self.restore(next, cx);
        }
    }
    fn restore(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        self.text = snapshot.text;
        self.cursor = snapshot.cursor;
        self.anchor = snapshot.anchor;
        self.typing_run = false;
        self.reveal_cursor = true;
        self.reindex();
        cx.emit(EditorEvent::Changed);
        cx.notify();
    }

    // --- mouse -------------------------------------------------------------

    fn mouse_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let offset = self.offset_for_position(event.position);
        self.goal_column = None;
        match event.click_count {
            2 => {
                let word = self.word_at(offset);
                self.anchor = word.start;
                self.cursor = word.end;
            }
            n if n >= 3 => {
                let line = self.line_range(self.line_of(offset));
                self.anchor = line.start;
                self.cursor = line.end;
            }
            _ => {
                self.selecting = true;
                self.cursor = offset;
                if !event.modifiers.shift {
                    self.anchor = offset;
                }
            }
        }
        self.typing_run = false;
        cx.notify();
    }

    fn mouse_drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.selecting {
            self.cursor = self.offset_for_position(event.position);
            self.reveal_cursor = true;
            cx.notify();
        }
    }

    fn scroll_by(&mut self, delta: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.multiline {
            return;
        }
        self.scroll_y -= delta.y;
        self.scroll_x = (self.scroll_x - delta.x).max(px(0.));
        cx.notify();
    }

    // --- utf16 helpers for the platform input handler ------------------------

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8 = 0;
        let mut utf16 = 0;
        for ch in self.text.chars() {
            if utf16 >= offset {
                break;
            }
            utf16 += ch.len_utf16();
            utf8 += ch.len_utf8();
        }
        utf8
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        self.text[..offset.min(self.text.len())].chars().map(char::len_utf16).sum()
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range.start)..self.offset_from_utf16(range.end)
    }
}

const MASK: char = '•';

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl EntityInputHandler for TextEditor {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.text[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selection()),
            reversed: self.cursor < self.anchor,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked.clone())
            .unwrap_or(self.selection());
        self.marked = None;
        let typing = new_text.chars().count() == 1 && range.is_empty() && new_text != " ";
        self.edit(range, new_text, typing, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked.clone())
            .unwrap_or(self.selection());
        self.edit(range.clone(), new_text, false, cx);
        self.marked = (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
        if let Some(selected) = new_selected_range_utf16 {
            let selected = self.range_from_utf16(&selected);
            self.anchor = range.start + selected.start;
            self.cursor = range.start + selected.end;
        }
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        let line = self.line_of(range.start);
        let shaped = layout.lines.get(line.checked_sub(layout.first_line)?)?;
        let line_start = self.line_range(line).start;
        let x = layout.text_left + shaped.x_for_index(range.start - line_start) - self.scroll_x;
        let y = bounds.top() + layout.line_height * line as f32 - self.scroll_y;
        Some(Bounds::new(point(x, y), size(px(2.), layout.line_height)))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.offset_to_utf16(self.offset_for_position(point)))
    }
}

impl Render for TextEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::word_left_action))
            .on_action(cx.listener(Self::word_right_action))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::doc_start))
            .on_action(cx.listener(Self::doc_end))
            .on_action(cx.listener(Self::page_up))
            .on_action(cx.listener(Self::page_down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::select_doc_start))
            .on_action(cx.listener(Self::select_doc_end))
            .on_action(cx.listener(Self::select_all_action))
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::delete_word_back))
            .on_action(cx.listener(Self::enter))
            .on_action(cx.listener(Self::tab))
            .on_action(cx.listener(Self::escape))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .child(EditorElement { editor: cx.entity() })
    }
}

struct EditorElement {
    editor: Entity<TextEditor>,
}

struct Prepaint {
    hitbox: Hitbox,
    lines: Vec<ShapedLine>,
    gutter: Vec<(ShapedLine, Pixels)>,
    selections: Vec<PaintQuad>,
    cursor: Option<PaintQuad>,
    text_left: Pixels,
    line_height: Pixels,
    first_line: usize,
    first_y: Pixels,
    scroll_x: Pixels,
}

impl IntoElement for EditorElement {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for EditorElement {
    type RequestLayoutState = ();
    type PrepaintState = Prepaint;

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
        cx: &mut App,
    ) -> Prepaint {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let focused = self.editor.read(cx).focus.is_focused(window);
        let t = theme(cx);
        let colors = Colors {
            text: t.text,
            dim: t.text_faint,
            keyword: t.syn_keyword,
            string: t.syn_string,
            number: t.syn_number,
            comment: t.syn_comment,
            selection: t.selection,
            cursor: t.accent,
        };
        self.editor.update(cx, |ed, _| ed.prepaint(bounds, hitbox, focused, colors, window))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        state: &mut Prepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.editor.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.editor.clone()), cx);

        window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
            for quad in state.selections.drain(..) {
                window.paint_quad(quad);
            }
            for (i, (number, x)) in state.gutter.iter().enumerate() {
                let y = state.first_y + state.line_height * i as f32;
                let _ = number.paint(point(*x, y), state.line_height, window, cx);
            }
            let text_bounds = Bounds::from_corners(point(state.text_left, bounds.top()), bounds.bottom_right());
            window.with_content_mask(Some(gpui::ContentMask { bounds: text_bounds }), |window| {
                for (i, line) in state.lines.iter().enumerate() {
                    let y = state.first_y + state.line_height * i as f32;
                    let _ = line.paint(point(state.text_left - state.scroll_x, y), state.line_height, window, cx);
                }
                if let Some(cursor) = state.cursor.take() {
                    window.paint_quad(cursor);
                }
            });
        });

        let lines = std::mem::take(&mut state.lines);
        self.editor.update(cx, |ed, _| {
            ed.layout = Some(Layout {
                bounds,
                text_left: state.text_left,
                line_height: state.line_height,
                first_line: state.first_line,
                lines,
            });
        });

        let hitbox = state.hitbox.clone();
        window.on_mouse_event({
            let editor = self.editor.clone();
            let hitbox = hitbox.clone();
            move |event: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && event.button == MouseButton::Left && hitbox.is_hovered(window) {
                    editor.update(cx, |ed, cx| {
                        window.focus(&ed.focus);
                        ed.mouse_down(event, cx);
                    });
                    cx.stop_propagation();
                }
            }
        });
        window.on_mouse_event({
            let editor = self.editor.clone();
            move |event: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble && event.pressed_button == Some(MouseButton::Left) {
                    editor.update(cx, |ed, cx| ed.mouse_drag(event, cx));
                }
            }
        });
        window.on_mouse_event({
            let editor = self.editor.clone();
            move |_: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble {
                    editor.update(cx, |ed, _| ed.selecting = false);
                }
            }
        });
        window.on_mouse_event({
            let editor = self.editor.clone();
            let line_height = state.line_height;
            move |event: &ScrollWheelEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && hitbox.is_hovered(window) {
                    let delta = event.delta.pixel_delta(line_height * 3.);
                    editor.update(cx, |ed, cx| ed.scroll_by(delta, cx));
                }
            }
        });
    }
}

#[derive(Clone, Copy)]
struct Colors {
    text: Hsla,
    dim: Hsla,
    keyword: Hsla,
    string: Hsla,
    number: Hsla,
    comment: Hsla,
    selection: Hsla,
    cursor: Hsla,
}

impl TextEditor {
    fn run(&self, len: usize, color: Hsla) -> TextRun {
        TextRun {
            len,
            font: self.font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }
    }

    fn runs_for_line(&self, range: Range<usize>, colors: Colors) -> Vec<TextRun> {
        if !self.sql || self.tokens.is_empty() {
            return vec![self.run(range.len(), colors.text)];
        }
        let mut runs = Vec::new();
        let mut pos = range.start;
        let mut ix = self.tokens.partition_point(|(end, _)| *end <= pos);
        while pos < range.end && ix < self.tokens.len() {
            let (end, tok) = self.tokens[ix];
            let end = end.min(range.end);
            let color = match tok {
                Tok::Plain => colors.text,
                Tok::Keyword => colors.keyword,
                Tok::Str => colors.string,
                Tok::Number => colors.number,
                Tok::Comment => colors.comment,
            };
            if end > pos {
                runs.push(self.run(end - pos, color));
            }
            pos = end;
            ix += 1;
        }
        if pos < range.end {
            runs.push(self.run(range.end - pos, colors.text));
        }
        runs
    }

    fn prepaint(
        &mut self,
        bounds: Bounds<Pixels>,
        hitbox: Hitbox,
        focused: bool,
        colors: Colors,
        window: &mut Window,
    ) -> Prepaint {
        let text_system = window.text_system().clone();
        let line_height = if self.multiline { px(20.) } else { bounds.size.height.max(px(18.)) };
        let line_count = self.line_count();

        let digit = text_system.shape_line("0".into(), FONT_SIZE, &[self.run(1, colors.dim)], None);
        let gutter_width = if self.multiline {
            digit.width * (line_count.to_string().len().max(2) as f32) + px(20.)
        } else {
            px(0.)
        };
        let text_left = bounds.left() + gutter_width;
        let text_width = (bounds.size.width - gutter_width).max(px(1.));

        // Vertical scrolling.
        let content_height = line_height * line_count as f32;
        let max_scroll = (content_height - bounds.size.height + line_height * 2.).max(px(0.));
        let cursor_line = self.line_of(self.cursor);
        if self.reveal_cursor && self.multiline {
            let top = line_height * cursor_line as f32;
            if top < self.scroll_y {
                self.scroll_y = top;
            } else if top + line_height > self.scroll_y + bounds.size.height {
                self.scroll_y = top + line_height - bounds.size.height;
            }
        }
        self.scroll_y = if self.multiline { self.scroll_y.clamp(px(0.), max_scroll) } else { px(0.) };

        let first_line = (self.scroll_y / line_height).floor() as usize;
        let visible = (bounds.size.height / line_height).ceil() as usize + 1;
        let last_line = (first_line + visible).min(line_count);
        let first_y = bounds.top() + line_height * first_line as f32 - self.scroll_y;

        let show_placeholder = self.text.is_empty() && !self.placeholder.is_empty();
        let mut lines = Vec::with_capacity(last_line - first_line);
        let mut gutter = Vec::new();
        for line in first_line..last_line {
            let range = self.line_range(line);
            let shaped = if show_placeholder {
                let run = self.run(self.placeholder.len(), colors.dim);
                text_system.shape_line(self.placeholder.clone(), FONT_SIZE, &[run], None)
            } else if self.masked {
                let display: String = self.text[range.clone()].chars().map(|_| MASK).collect();
                let run = self.run(display.len(), colors.text);
                text_system.shape_line(display.into(), FONT_SIZE, &[run], None)
            } else {
                let runs = self.runs_for_line(range.clone(), colors);
                let text: SharedString = self.text[range.clone()].to_string().into();
                text_system.shape_line(text, FONT_SIZE, &runs, None)
            };
            lines.push(shaped);
            if self.multiline {
                let label = (line + 1).to_string();
                let color = if line == cursor_line { colors.text } else { colors.dim };
                let number = text_system.shape_line(label.clone().into(), FONT_SIZE, &[self.run(label.len(), color)], None);
                let x = text_left - px(12.) - number.width;
                gutter.push((number, x));
            }
        }

        // Horizontal scrolling follows the cursor.
        let cursor_x = (first_line..last_line).contains(&cursor_line).then(|| {
            let range = self.line_range(cursor_line);
            let display = self.to_display(&self.text[range.clone()], self.cursor - range.start);
            if show_placeholder { px(0.) } else { lines[cursor_line - first_line].x_for_index(display) }
        });
        if let Some(x) = cursor_x {
            if self.reveal_cursor {
                let margin = px(24.).min(text_width / 4.);
                if x < self.scroll_x {
                    self.scroll_x = (x - margin).max(px(0.));
                } else if x > self.scroll_x + text_width - px(4.) {
                    self.scroll_x = x - text_width + margin;
                }
            }
        }
        self.reveal_cursor = false;

        // Selection and cursor quads.
        let selection = self.selection();
        let mut selections = Vec::new();
        // An unfocused input (a form field, the filter box) shows no selection.
        if !selection.is_empty() && (focused || self.multiline) {
            for line in first_line..last_line {
                let range = self.line_range(line);
                if selection.end < range.start || selection.start > range.end {
                    continue;
                }
                let line_text = &self.text[range.clone()];
                let shaped = &lines[line - first_line];
                let from = self.to_display(line_text, selection.start.max(range.start) - range.start);
                let to = self.to_display(line_text, selection.end.min(range.end) - range.start);
                let mut x1 = shaped.x_for_index(to);
                if selection.end > range.end {
                    x1 += digit.width; // show the selected newline
                }
                let y = first_y + line_height * (line - first_line) as f32;
                let left = (text_left + shaped.x_for_index(from) - self.scroll_x).max(text_left);
                let right = (text_left + x1 - self.scroll_x).max(left);
                selections.push(fill(
                    Bounds::from_corners(point(left, y), point(right, y + line_height)),
                    colors.selection,
                ));
            }
        }
        let cursor = cursor_x.filter(|_| focused).map(|x| {
            let y = first_y + line_height * (cursor_line - first_line) as f32;
            let pad = (line_height - px(16.)).max(px(0.)) / 2.;
            fill(
                Bounds::new(
                    point(text_left + x - self.scroll_x, y + pad),
                    size(px(1.5), line_height - pad * 2.),
                ),
                colors.cursor,
            )
        });

        Prepaint {
            hitbox,
            lines,
            gutter,
            selections,
            cursor,
            text_left,
            line_height,
            first_line,
            first_y,
            scroll_x: self.scroll_x,
        }
    }
}

const KEYWORDS: &[&str] = &[
    "ADD", "ALL", "ALTER", "ANALYZE", "AND", "ANY", "AS", "ASC", "BEGIN", "BETWEEN", "BY", "CASCADE",
    "CASE", "CAST", "CHECK", "COLUMN", "COMMIT", "CONSTRAINT", "CREATE", "CROSS", "CURRENT_DATE",
    "CURRENT_TIMESTAMP", "DATABASE", "DEFAULT", "DELETE", "DESC", "DISTINCT", "DROP", "ELSE", "END",
    "EXCEPT", "EXISTS", "EXPLAIN", "FALSE", "FETCH", "FILTER", "FIRST", "FOR", "FOREIGN", "FROM",
    "FULL", "FUNCTION", "GRANT", "GROUP", "HAVING", "IF", "ILIKE", "IN", "INDEX", "INNER", "INSERT",
    "INTERSECT", "INTO", "IS", "JOIN", "KEY", "LAST", "LATERAL", "LEFT", "LIKE", "LIMIT", "NOT",
    "NULL", "NULLS", "OFFSET", "ON", "ONLY", "OR", "ORDER", "OUTER", "OVER", "PARTITION", "PRIMARY",
    "REFERENCES", "REPLACE", "RETURNING", "REVOKE", "RIGHT", "ROLLBACK", "ROW", "ROWS", "SCHEMA",
    "SELECT", "SET", "SHOW", "START", "TABLE", "THEN", "TO", "TRANSACTION", "TRIGGER", "TRUE",
    "TRUNCATE", "UNION", "UNIQUE", "UPDATE", "USING", "VALUES", "VIEW", "WHEN", "WHERE", "WINDOW",
    "WITH",
];

/// Splits SQL text into contiguous `(end_offset, kind)` spans for highlighting.
fn tokenize(text: &str) -> Vec<(usize, Tok)> {
    let bytes = text.as_bytes();
    let mut tokens: Vec<(usize, Tok)> = Vec::new();
    let mut push = |end: usize, tok: Tok| match tokens.last_mut() {
        Some((last_end, last_tok)) if *last_tok == tok => *last_end = end,
        _ => tokens.push((end, tok)),
    };
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            push(i, Tok::Comment);
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i < bytes.len() && !(bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/')) {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            push(i, Tok::Comment);
        } else if b == b'\'' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\'' {
                    if bytes.get(i + 1) == Some(&b'\'') {
                        i += 2;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            i = (i + 1).min(bytes.len());
            push(i, Tok::Str);
        } else if b == b'"' || b == b'`' {
            i += 1;
            while i < bytes.len() && bytes[i] != b {
                i += 1;
            }
            i = (i + 1).min(bytes.len());
            push(i, Tok::Plain);
        } else if b.is_ascii_digit() {
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.') {
                i += 1;
            }
            push(i, Tok::Number);
        } else if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = text[start..i].to_ascii_uppercase();
            let tok = if KEYWORDS.binary_search(&word.as_str()).is_ok() { Tok::Keyword } else { Tok::Plain };
            push(i, tok);
        } else {
            // Advance by whole characters so spans never split a code point.
            i += 1;
            while i < bytes.len() && (bytes[i] & 0xC0) == 0x80 {
                i += 1;
            }
            push(i, Tok::Plain);
        }
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keywords_are_sorted_for_binary_search() {
        let mut sorted = KEYWORDS.to_vec();
        sorted.sort();
        assert_eq!(sorted, KEYWORDS);
    }

    #[test]
    fn tokenizer_covers_the_whole_text() {
        let sql = "select 'it''s', 42 -- note\nfrom \"T\" /* multi\nline */ where é = 1";
        let tokens = tokenize(sql);
        assert_eq!(tokens.last().unwrap().0, sql.len());
        assert!(tokens.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(tokens.iter().all(|(end, _)| sql.is_char_boundary(*end)));
        let kinds: Vec<Tok> = tokens.iter().map(|t| t.1).collect();
        assert!(kinds.contains(&Tok::Keyword) && kinds.contains(&Tok::Str));
        assert!(kinds.contains(&Tok::Number) && kinds.contains(&Tok::Comment));
    }
}
