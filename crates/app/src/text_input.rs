//! 文字の入力欄（日本語入力に対応。1行または複数行）。
//! GPUI（Copyright Zed Industries, Inc., Apache-2.0）の examples/input.rs を改変したもの。

use crate::theme;
use gpui::{
    actions, div, fill, point, prelude::*, px, relative, rgba, size, App, Bounds, ClipboardItem, Context, CursorStyle, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, InspectorElementId,
    KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ShapedLine,
    SharedString, Style, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window,
};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

pub enum InputEvent {
    Changed,
    /// Enter（複数行では Ctrl+Enter）
    Confirm,
    /// Shift+Enter
    Previous,
    /// Esc
    Cancel,
}

impl EventEmitter<InputEvent> for TextInput {}

actions!(
    text_input,
    [
        Backspace, Delete, Left, Right, Up, Down, SelectLeft, SelectRight, SelectUp, SelectDown, SelectAll, Home, End, Paste, Cut,
        Copy, Enter, Confirm, Previous, Cancel,
    ]
);

pub fn bindings() -> Vec<KeyBinding> {
    let c = Some("TextInput");
    vec![
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("shift-backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("ctrl-a", SelectAll, c),
        KeyBinding::new("ctrl-v", Paste, c),
        KeyBinding::new("ctrl-c", Copy, c),
        KeyBinding::new("ctrl-x", Cut, c),
        KeyBinding::new("home", Home, c),
        KeyBinding::new("end", End, c),
        KeyBinding::new("enter", Enter, c),
        KeyBinding::new("ctrl-enter", Confirm, c),
        KeyBinding::new("shift-enter", Previous, c),
        KeyBinding::new("escape", Cancel, c),
    ]
}

/// 画面に出した1行。`start`は全体の中での始まりの位置
struct Line {
    start: usize,
    shaped: ShapedLine,
}

pub struct TextInput {
    focus_handle: FocusHandle,
    multiline: bool,
    content: String,
    placeholder: SharedString,
    selected: Range<usize>,
    reversed: bool,
    /// 日本語入力で変換中の範囲
    marked: Option<Range<usize>>,
    lines: Vec<Line>,
    bounds: Bounds<Pixels>,
    line_height: Pixels,
    /// 長い文字を横に送った量
    scroll: Pixels,
    selecting: bool,
    /// クリックして入ったら全部選ぶ（ページ番号など、打ち直す欄）
    pick_all: bool,
    /// マクロの文章。説明（// から後）の色を変える
    code: bool,
    focused: bool,
}

/// 行の中で、説明の // が始まる所。文字の中の // は数えない
fn comment(line: &str) -> usize {
    let mut quote = None;
    let mut chars = line.char_indices();
    while let Some((i, c)) = chars.next() {
        match quote {
            Some(_) if c == '\\' => _ = chars.next(),
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '`' => quote = Some(c),
            None if line[i..].starts_with("//") => return i,
            None => {}
        }
    }
    line.len()
}

impl TextInput {
    pub fn new(text: &str, placeholder: impl Into<SharedString>, multiline: bool, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            multiline,
            content: text.into(),
            placeholder: placeholder.into(),
            selected: 0..text.len(),
            reversed: false,
            marked: None,
            lines: Vec::new(),
            bounds: Bounds::default(),
            line_height: px(20.),
            scroll: px(0.),
            selecting: false,
            pick_all: false,
            code: false,
            focused: false,
        }
    }

    /// 入ったときに全部選ぶ、1行の欄
    pub fn picking_all(cx: &mut Context<Self>) -> Self {
        Self { pick_all: true, ..Self::new("", "", false, cx) }
    }

    /// マクロの文章を書く欄。初めは先頭にいる
    pub fn code(text: &str, cx: &mut Context<Self>) -> Self {
        Self { code: true, selected: 0..0, ..Self::new(text, "", true, cx) }
    }

    /// カーソルのある行の、窓の中での上端と下端
    pub fn caret(&self) -> (Pixels, Pixels) {
        let top = self.bounds.top() + self.position(self.cursor()).y;
        (top, top + self.line_height)
    }

    /// カーソルの所に入れる
    pub fn insert(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(None, text, window, cx);
    }

    /// 欄に入って、全部選ぶ
    pub fn enter_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        self.select_all(&SelectAll, window, cx);
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    /// 入力欄の外から内容を差し替える（変更の通知は出さない）
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.content = text.into();
        self.selected = text.len()..text.len();
        self.reversed = false;
        self.marked = None;
        cx.notify();
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected.is_empty() { self.previous(self.cursor()) } else { self.selected.start };
        self.move_to(to, window, cx);
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        let to = if self.selected.is_empty() { self.next(self.cursor()) } else { self.selected.end };
        self.move_to(to, window, cx);
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            // 検索の結果など、欄の外で使う
            return cx.propagate();
        }
        self.move_to(self.vertical(-1.), window, cx);
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        if !self.multiline {
            return cx.propagate();
        }
        self.move_to(self.vertical(1.), window, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous(self.cursor()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next(self.cursor()), window, cx);
    }

    fn select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.vertical(-1.), window, cx);
    }

    fn select_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.vertical(1.), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx);
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        let start = self.content[..self.cursor()].rfind('\n').map_or(0, |i| i + 1);
        self.move_to(start, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        let cursor = self.cursor();
        let end = self.content[cursor..].find('\n').map_or(self.content.len(), |i| cursor + i);
        self.move_to(end, window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_empty() {
            self.select_to(self.previous(self.cursor()), window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_empty() {
            self.select_to(self.next(self.cursor()), window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn enter(&mut self, _: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            self.replace_text_in_range(None, "\n", window, cx);
        } else {
            cx.emit(InputEvent::Confirm);
        }
    }

    fn back(&mut self, _: &Previous, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            self.replace_text_in_range(None, "\n", window, cx);
        } else {
            cx.emit(InputEvent::Previous);
        }
    }

    fn confirm(&mut self, _: &Confirm, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(InputEvent::Confirm);
    }

    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(InputEvent::Cancel);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let text = text.replace("\r\n", "\n");
            let text = if self.multiline { text } else { text.trim_end().replace('\n', " ") };
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(self.content[self.selected.clone()].to_string()));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected.is_empty() {
            self.copy(&Copy, window, cx);
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.pick_all && !self.focused {
            return self.enter_all(window, cx);
        }
        self.selecting = true;
        let to = self.index_at(event.position);
        if event.click_count == 2 {
            self.select_all(&SelectAll, window, cx);
        } else if event.modifiers.shift {
            self.select_to(to, window, cx);
        } else {
            self.move_to(to, window, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.selecting && event.dragging() {
            self.select_to(self.index_at(event.position), window, cx);
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.selected = offset..offset;
        self.reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        if self.reversed {
            self.selected.start = offset;
        } else {
            self.selected.end = offset;
        }
        if self.selected.end < self.selected.start {
            self.reversed = !self.reversed;
            self.selected = self.selected.end..self.selected.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn cursor(&self) -> usize {
        if self.reversed {
            self.selected.start
        } else {
            self.selected.end
        }
    }

    /// 入力欄の左上から見た、文字の位置（行の上端）
    fn position(&self, offset: usize) -> Point<Pixels> {
        let row = self.lines.iter().rposition(|l| l.start <= offset).unwrap_or(0);
        let x = self.lines.get(row).map_or(px(0.), |l| l.shaped.x_for_index(offset - l.start));
        point(x - self.scroll, self.line_height * row as f32)
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        let p = position - self.bounds.origin;
        let row = (p.y / self.line_height).floor().max(0.) as usize;
        let Some(line) = self.lines.get(row).or(self.lines.last()) else { return 0 };
        (line.start + line.shaped.closest_index_for_x(p.x + self.scroll)).min(self.content.len())
    }

    /// 上下の行の、同じ横位置
    fn vertical(&self, rows: f32) -> usize {
        let p = self.position(self.cursor());
        let y = p.y + self.line_height * (rows + 0.5);
        if y < px(0.) {
            0
        } else if y > self.line_height * self.lines.len() as f32 {
            self.content.len()
        } else {
            self.index_at(self.bounds.origin + point(p.x, y))
        }
    }

    fn previous(&self, offset: usize) -> usize {
        self.content[..offset].grapheme_indices(true).next_back().map_or(0, |(i, _)| i)
    }

    fn next(&self, offset: usize) -> usize {
        self.content[offset..].graphemes(true).next().map_or(offset, |g| offset + g.len())
    }

    fn utf8_offset(&self, offset: usize) -> usize {
        let (mut utf8, mut utf16) = (0, 0);
        for ch in self.content.chars() {
            if utf16 >= offset {
                break;
            }
            utf16 += ch.len_utf16();
            utf8 += ch.len_utf8();
        }
        utf8
    }

    fn to_utf16(&self, offset: usize) -> usize {
        self.content[..offset].encode_utf16().count()
    }

    fn range_utf8_offset(&self, range: &Range<usize>) -> Range<usize> {
        self.utf8_offset(range.start)..self.utf8_offset(range.end)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.to_utf16(range.start)..self.to_utf16(range.end)
    }

    /// 書き換える範囲。指定が無ければ変換中の文字、それも無ければ選択中の文字
    fn target(&self, range: Option<Range<usize>>) -> Range<usize> {
        range.map(|r| self.range_utf8_offset(&r)).or(self.marked.clone()).unwrap_or(self.selected.clone())
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_utf8_offset(&range);
        actual.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.range_to_utf16(&self.selected), reversed: self.reversed })
    }

    fn set_selected_text_range(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = self.range_utf8_offset(&range);
        self.reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let range = self.target(range);
        self.content.replace_range(range.clone(), text);
        self.selected = range.start + text.len()..range.start + text.len();
        self.reversed = false;
        self.marked = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.target(range);
        self.content.replace_range(range.clone(), text);
        let end = range.start + text.len();
        self.marked = (!text.is_empty()).then_some(range.start..end);
        let start = self.to_utf16(range.start);
        self.selected = selected.map_or(end..end, |s| {
            let s = self.range_utf8_offset(&(start + s.start..start + s.end));
            s.start.min(end)..s.end.min(end)
        });
        self.reversed = false;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_utf8_offset(&range);
        let (start, end) = (self.position(range.start), self.position(range.end));
        Some(Bounds::from_corners(bounds.origin + start, bounds.origin + end + point(px(0.), self.line_height)))
    }

    fn selection_bounds_for_range(
        &mut self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range, bounds, window, cx).into_iter().collect()
    }

    fn character_index_for_point(&mut self, point: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.to_utf16(self.index_at(point)))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct Prepaint {
    lines: Vec<Line>,
    scroll: Pixels,
    selection: Vec<PaintQuad>,
    cursor: PaintQuad,
}

impl Element for TextElement {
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
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let rows = self.input.read(cx).content.split('\n').count();
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = (window.line_height() * rows as f32).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepaint {
        let input = self.input.read(cx);
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let empty = input.content.is_empty();
        let shape = |text: &str, start: usize| {
            let run = |len, marked: bool, told: bool| TextRun {
                len,
                font: style.font(),
                color: if told { gpui::rgb(theme::NOTE).into() } else if empty { style.color.opacity(0.5) } else { style.color },
                background_color: None,
                underline: marked.then_some(UnderlineStyle { color: Some(style.color), thickness: px(1.), wavy: false }),
                strikethrough: None,
            };
            let marked = input.marked.clone().unwrap_or(0..0);
            let from = marked.start.clamp(start, start + text.len()) - start;
            let to = marked.end.clamp(start, start + text.len()) - start;
            let note = if input.code { comment(text) } else { text.len() };
            let mut runs = Vec::new();
            for (a, b, marked) in [(0, from, false), (from, to, true), (to, text.len(), false)] {
                let cut = note.clamp(a, b);
                runs.extend([run(cut - a, marked, false), run(b - cut, marked, true)].into_iter().filter(|r| r.len > 0));
            }
            Line { start, shaped: window.text_system().shape_line(text.to_string().into(), font_size, &runs, None) }
        };
        let lines: Vec<Line> = if empty {
            vec![shape(&input.placeholder, 0)]
        } else {
            let mut start = 0;
            input
                .content
                .split('\n')
                .map(|text| {
                    let line = shape(text, start);
                    start += text.len() + 1;
                    line
                })
                .collect()
        };

        let at = |offset: usize| {
            let row = lines.iter().rposition(|l| l.start <= offset).unwrap_or(0);
            (row, lines[row].shaped.x_for_index(offset - lines[row].start))
        };
        // カーソルが見える所まで横に送る
        let (row, x) = at(input.cursor());
        let right = bounds.size.width - px(2.);
        let widest = lines.iter().map(|l| l.shaped.width).max().unwrap_or(px(0.));
        let scroll = input.scroll.min(x).max(x - right).min((widest - right).max(px(0.))).max(px(0.));

        let top = |row: usize| bounds.top() + line_height * row as f32;
        let cursor = fill(Bounds::new(point(bounds.left() + x - scroll, top(row)), size(px(1.5), line_height)), rgba(0x2f6fedff));
        let selection = if input.selected.is_empty() {
            Vec::new()
        } else {
            let ((r0, x0), (r1, x1)) = (at(input.selected.start), at(input.selected.end));
            (r0..=r1)
                .map(|r| {
                    let from = if r == r0 { x0 } else { px(0.) };
                    // 改行も選ばれていることが分かるよう、行末は少し広げる
                    let to = if r == r1 { x1 } else { lines[r].shaped.width + px(4.) };
                    let left = bounds.left() - scroll;
                    fill(
                        Bounds::from_corners(point(left + from, top(r)), point(left + to, top(r) + line_height)),
                        rgba(0x2f6fed40),
                    )
                })
                .collect()
        };
        Prepaint { lines, scroll, selection, cursor }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepaint: &mut Prepaint,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(&focus_handle, ElementInputHandler::new(bounds, self.input.clone()), cx);
        let focused = focus_handle.is_focused(window);
        let line_height = window.line_height();
        if focused {
            for quad in prepaint.selection.drain(..) {
                window.paint_quad(quad);
            }
        }
        for (row, line) in prepaint.lines.iter().enumerate() {
            let origin = bounds.origin + point(-prepaint.scroll, line_height * row as f32);
            let _ = line.shaped.paint(origin, line_height, TextAlign::Left, None, window, cx);
        }
        if focused {
            window.paint_quad(prepaint.cursor.clone());
        }
        let lines = std::mem::take(&mut prepaint.lines);
        self.input.update(cx, |input, _| {
            input.lines = lines;
            input.bounds = bounds;
            input.line_height = line_height;
            input.scroll = prepaint.scroll;
            input.focused = focused;
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .key_context("TextInput")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::enter))
            .on_action(cx.listener(Self::confirm))
            .on_action(cx.listener(Self::back))
            .on_action(cx.listener(Self::cancel))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .size_full()
            .overflow_hidden()
            .child(TextElement { input: cx.entity() })
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}
