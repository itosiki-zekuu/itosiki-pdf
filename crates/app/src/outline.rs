//! 左の目次。PDFのしおりか、無ければ見出しから作った物と、本人が付けたしおりを並べる。

use crate::icons::Icon;
use crate::theme::{self, icon_button, label, tip};
use crate::viewer::Aim;
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use itosiki_core::engine;
use itosiki_core::headings;
use itosiki_core::links::{Entry, Target};
use itosiki_core::places::{Mark, Places, Spot};

const LINE: f32 = 30.;
const INDENT: f32 = 14.;
/// 字下げする段。これより深くても、題の幅を残す
const DEEPEST: usize = 6;
/// 自動で作った目次は、これより多ければ畳んで見せる
const LONG: usize = 60;
/// これより近い所には、しおりを重ねて付けない（pt）
const NEAR: f32 = 24.;
/// PageUpとPageDownで送る行の数
const LEAP: isize = 10;

/// 押された物。ページは今の並びでの番号
pub enum Pick {
    /// `stay`なら、目次をアクティブにしたまま見せる
    Go { page: usize, top: Option<f32>, stay: bool },
    Web(String),
    Rename(usize),
    /// もう無いページ
    Gone,
    /// 本文へ戻る
    Leave,
    /// 選んだか、カーソルを当てた行の行き先を小窓で見せる
    Show(Option<Aim>),
}

#[derive(Clone, Copy, PartialEq)]
enum Line {
    Marks,
    Mark(usize),
    /// しおりと目次の境目
    Contents,
    Entry(usize),
}

pub struct Outline {
    /// 目次を読むPDF。ページ番号は、どれもこのPDFでのもの
    source: PathBuf,
    /// しおりと位置を残す相手。シェルフと結合には無い
    key: Option<PathBuf>,
    pub places: Places,
    entries: Vec<Entry>,
    folded: HashSet<usize>,
    /// 見出しから作ったか
    auto: bool,
    reading: bool,
    /// 全ページの文字を読み終えたか。見出しはその後で探す
    ready: bool,
    /// 元のページごとの、今の並びでの番号と、向きを変えていないか
    now: Vec<Option<(usize, bool)>>,
    /// 見ているページ（元の番号）と、その目次の項目
    page: Option<usize>,
    here: Option<usize>,
    /// 押すかキーで選んだ行。別のページへ動くまで、ここを明るくする
    chosen: Option<Line>,
    /// 目次がアクティブか
    active: bool,
    pub focus: FocusHandle,
    /// カーソルを当てている行
    over: Option<Line>,
    list: UniformListScrollHandle,
    task: Option<Task<()>>,
}

impl EventEmitter<Pick> for Outline {}

fn has_children(entries: &[Entry], i: usize) -> bool {
    entries.get(i + 1).is_some_and(|next| next.depth > entries[i].depth)
}

/// 1段上の項目
fn parent(entries: &[Entry], i: usize) -> Option<usize> {
    entries[..i].iter().rposition(|e| e.depth < entries[i].depth)
}

/// 畳んだ項目の中を除いた番号
fn unfolded(entries: &[Entry], folded: &HashSet<usize>) -> Vec<usize> {
    let mut hidden = None;
    let shows = |(i, entry): (usize, &Entry)| {
        if hidden.is_some_and(|depth| entry.depth > depth) {
            return None;
        }
        hidden = folded.contains(&i).then_some(entry.depth);
        Some(i)
    };
    entries.iter().enumerate().filter_map(shows).collect()
}

/// `page`を読んでいるときの項目。そのページの最初の項目か、それより前で一番近い項目
fn entry_at(entries: &[Entry], page: usize) -> Option<usize> {
    let at = |entry: &Entry| match entry.to {
        Some(Target::Page { page, .. }) => Some(page),
        _ => None,
    };
    let pages = || entries.iter().enumerate().filter_map(|(i, e)| Some((at(e)?, i)));
    let before = || pages().filter(|(p, _)| *p < page).max();
    pages().find(|(p, _)| *p == page).or_else(before).map(|(_, i)| i)
}

impl Outline {
    pub fn new(source: PathBuf, key: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let places = key.as_deref().map(Places::load).unwrap_or_default();
        let mut this = Self {
            source,
            key,
            places,
            entries: Vec::new(),
            folded: HashSet::new(),
            auto: false,
            reading: true,
            ready: false,
            now: Vec::new(),
            page: None,
            here: None,
            chosen: None,
            active: false,
            focus: cx.focus_handle(),
            over: None,
            list: UniformListScrollHandle::new(),
            task: None,
        };
        this.read(cx);
        this
    }

    pub fn source(&self) -> &PathBuf {
        &self.source
    }

    pub fn keeps(&self) -> bool {
        self.key.is_some()
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let pdf = self.source.clone();
        self.task = Some(cx.spawn(async move |this, cx| {
            let task = cx.background_executor().spawn(async move { engine::run(move |e| e.outline(&pdf)) });
            let entries = task.await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                if entries.is_empty() {
                    this.auto = true;
                    return if this.ready { this.make(cx) };
                }
                this.folded = (0..entries.len()).filter(|&i| !entries[i].open && has_children(&entries, i)).collect();
                this.take(entries, cx);
            });
        }));
    }

    /// 全ページの文字を読み終えた。しおりの無いPDFは、これから見出しを探す
    pub fn ready(&mut self, cx: &mut Context<Self>) {
        if !std::mem::replace(&mut self.ready, true) && self.auto {
            self.make(cx);
        }
    }

    fn make(&mut self, cx: &mut Context<Self>) {
        let (pdf, count) = (self.source.clone(), self.now.len());
        self.task = Some(cx.spawn(async move |this, cx| {
            let mut rows = Vec::new();
            while rows.len() < count {
                let (pdf, from) = (pdf.clone(), rows.len());
                let task = cx.background_executor().spawn(async move { engine::run(move |e| e.rows(&pdf, from)) });
                let more = task.await.unwrap_or_default();
                // 読めないページは、見出しが無いものとして進む
                if more.is_empty() { rows.push(Vec::new()) } else { rows.extend(more) }
            }
            let entries = cx.background_executor().spawn(async move { headings::headings(&rows) }).await;
            let _ = this.update(cx, |this, cx| {
                if entries.len() > LONG {
                    this.folded = (0..entries.len()).filter(|&i| has_children(&entries, i)).collect();
                }
                this.take(entries, cx);
            });
        }));
    }

    fn take(&mut self, entries: Vec<Entry>, cx: &mut Context<Self>) {
        (self.entries, self.reading, self.chosen) = (entries, false, None);
        if let Some(page) = self.page.take() {
            self.look(page, cx);
        }
        cx.notify();
    }

    /// 並べ替えや回転をした後の、ページの行き先
    pub fn arrange(&mut self, now: Vec<Option<(usize, bool)>>, cx: &mut Context<Self>) {
        self.now = now;
        cx.notify();
    }

    /// 今の並びでの番号から、元の番号へ
    pub fn page_now(&self, page: usize) -> Option<usize> {
        self.now.iter().position(|n| n.is_some_and(|(p, _)| p == page))
    }

    /// 今の並びの`page`を見ている
    pub fn follow(&mut self, page: usize, cx: &mut Context<Self>) {
        if let Some(page) = self.page_now(page).filter(|p| self.page != Some(*p)) {
            self.look(page, cx);
        }
    }

    /// 選んだ行の行き先を見せたら、今の並びの`page`になった。行き先が画面の下の方に出ることもあるので、選んだ行はそのまま
    pub fn landed(&mut self, page: usize) {
        if let Some(page) = self.page_now(page) {
            (self.page, self.here) = (Some(page), entry_at(&self.entries, page));
        }
    }

    fn look(&mut self, page: usize, cx: &mut Context<Self>) {
        self.page = Some(page);
        let here = entry_at(&self.entries, page);
        if self.chosen.take().is_some() || here != self.here {
            self.here = here;
            self.reveal();
        }
        cx.notify();
    }

    fn reveal(&self) {
        if let Some(at) = self.lit(&self.lines()) {
            self.list.scroll_to_item(at, ScrollStrategy::Nearest);
        }
    }

    fn lines(&self) -> Vec<Line> {
        let mut lines = Vec::new();
        if !self.places.marks.is_empty() {
            lines.push(Line::Marks);
            lines.extend((0..self.places.marks.len()).map(Line::Mark));
        }
        if !self.entries.is_empty() {
            if self.auto || !lines.is_empty() {
                lines.push(Line::Contents);
            }
            lines.extend(unfolded(&self.entries, &self.folded).into_iter().map(Line::Entry));
        }
        lines
    }

    /// 明るくする行。畳んだ中にあるときは、見えている親
    fn lit(&self, lines: &[Line]) -> Option<usize> {
        if let Some(at) = lines.iter().position(|line| self.chosen == Some(*line)) {
            return Some(at);
        }
        let here = if let Some(Line::Entry(i)) = self.chosen { i } else { self.here? };
        lines.iter().rposition(|line| matches!(line, Line::Entry(i) if *i <= here))
    }

    // ------------------------------------------------------------ 残す物

    /// 同じPDFの別のタブで変えた分を消さないよう、読み直してから変える
    fn change(&mut self, cx: &mut Context<Self>, run: impl FnOnce(&mut Places)) -> itosiki_core::Result<()> {
        let Some(key) = &self.key else { return Ok(()) };
        self.places = Places::load(key);
        run(&mut self.places);
        cx.notify();
        self.places.save(key)
    }

    /// 最後に見ていた所を残す。残せなくても、次は先頭から開くだけ
    pub fn remember(&mut self, at: Spot, cx: &mut Context<Self>) {
        if let Some(page) = self.page_now(at.page)
            && self.places.last != Some(Spot { page, ..at })
        {
            let _ = self.change(cx, |places| places.last = Some(Spot { page, ..at }));
        }
    }

    /// 今の所にしおりを付ける。付けられないときは、その訳
    pub fn mark(&mut self, at: Spot, cx: &mut Context<Self>) -> Result<String, String> {
        if self.key.is_none() {
            return Err("シェルフとつなげたPDFには、保存してからしおりを付けられます".into());
        }
        let Some(page) = self.page_now(at.page) else {
            return Err("追加したページには、保存してからしおりを付けられます".into());
        };
        let near = |m: &Mark| m.at.page == page && (m.at.top - at.top).abs() < NEAR;
        if let Some(old) = self.places.marks.iter().find(|m| near(m)) {
            return Err(format!("ここにはしおり「{}」があります", old.name));
        }
        let title = entry_at(&self.entries, page).map(|i| &self.entries[i]);
        let title = title.filter(|e| matches!(e.to, Some(Target::Page { page: p, .. }) if p == page));
        let name = title.map_or_else(|| format!("P.{}", at.page + 1), |e| e.title.clone());
        let mark = Mark { name: name.clone(), at: Spot { page, ..at } };
        self.chosen = None;
        self.change(cx, |places| _ = places.add(mark)).map_err(|e| format!("しおりを残せませんでした: {e}"))?;
        self.list.scroll_to_item(0, ScrollStrategy::Nearest);
        Ok(name)
    }

    pub fn rename(&mut self, old: &Mark, name: String, cx: &mut Context<Self>) -> itosiki_core::Result<()> {
        self.change(cx, |places| {
            if let Some(mark) = places.marks.iter_mut().find(|m| *m == old) {
                mark.name = name;
            }
        })
    }

    /// 今の並びで上書きした。しおりの番号も、新しいPDFの番号にする
    pub fn renumber(&mut self, cx: &mut Context<Self>) {
        let now = std::mem::take(&mut self.now);
        let to = |at: Spot| now.get(at.page).copied().flatten().map(|(page, _)| Spot { page, ..at });
        let _ = self.change(cx, |places| {
            places.last = places.last.and_then(to);
            for mark in std::mem::take(&mut places.marks) {
                if let Some(at) = to(mark.at) {
                    places.add(Mark { at, ..mark });
                }
            }
        });
    }

    // ------------------------------------------------------------ 選ぶ

    /// アクティブにできるか。並べる物が無ければ、本文のままにする
    pub fn has_lines(&self) -> bool {
        self.reading || !self.lines().is_empty()
    }

    fn target(&self, line: Line) -> Option<Target> {
        match line {
            Line::Mark(n) => self.places.marks.get(n).map(|m| Target::Page { page: m.at.page, top: Some(m.at.top) }),
            Line::Entry(n) => self.entries[n].to.clone(),
            Line::Marks | Line::Contents => None,
        }
    }

    /// 押した行へ
    fn click(&mut self, line: Line, cx: &mut Context<Self>) {
        self.chosen = Some(line);
        match (line, self.target(line)) {
            (_, Some(Target::Page { page, top })) => self.go(page, top, true, cx),
            (_, Some(Target::Uri(uri))) => cx.emit(Pick::Web(uri)),
            (Line::Entry(n), None) => self.fold(n, !self.folded.contains(&n), cx),
            _ => {}
        }
        cx.notify();
    }

    fn go(&mut self, page: usize, top: Option<f32>, stay: bool, cx: &mut Context<Self>) {
        match self.now.get(page).copied().flatten() {
            // 回したページでは、上端からの位置が変わっている
            Some((page, same)) => cx.emit(Pick::Go { page, top: top.filter(|_| same), stay }),
            None => cx.emit(Pick::Gone),
        }
    }

    fn fold(&mut self, n: usize, on: bool, cx: &mut Context<Self>) {
        if !on {
            self.folded.remove(&n);
        } else if has_children(&self.entries, n) {
            self.folded.insert(n);
        }
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (key, m) = (event.keystroke.key.as_str(), event.keystroke.modifiers);
        if !self.focus.is_focused(window) || m.control || m.alt || m.platform {
            return;
        }
        let lines = self.lines();
        let at = self.lit(&lines);
        let entry = at.and_then(|at| if let Line::Entry(n) = lines[at] { Some(n) } else { None });
        match key {
            "escape" => cx.emit(Pick::Leave),
            "enter" => match at.and_then(|at| self.target(lines[at])) {
                Some(Target::Page { page, top }) => self.go(page, top, false, cx),
                Some(Target::Uri(uri)) => cx.emit(Pick::Web(uri)),
                None => {
                    if let Some(n) = entry {
                        self.fold(n, !self.folded.contains(&n), cx);
                    }
                }
            },
            "up" => self.walk(&lines, at, -1, cx),
            "down" => self.walk(&lines, at, 1, cx),
            "pageup" => self.walk(&lines, at, -LEAP, cx),
            "pagedown" => self.walk(&lines, at, LEAP, cx),
            "home" => self.walk(&lines, None, 1, cx),
            "end" => self.walk(&lines, None, -1, cx),
            "left" => {
                let Some(n) = entry else { return cx.stop_propagation() };
                if has_children(&self.entries, n) && !self.folded.contains(&n) {
                    self.chosen = Some(Line::Entry(n));
                    self.fold(n, true, cx);
                } else if let Some(parent) = parent(&self.entries, n) {
                    self.point(Line::Entry(parent), cx);
                }
            }
            "right" => {
                let Some(n) = entry else { return cx.stop_propagation() };
                if self.folded.contains(&n) {
                    self.chosen = Some(Line::Entry(n));
                    self.fold(n, false, cx);
                } else if has_children(&self.entries, n) {
                    self.point(Line::Entry(n + 1), cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// `by`だけ先の行へ。`at`が無ければ、端から数える
    fn walk(&mut self, lines: &[Line], at: Option<usize>, by: isize, cx: &mut Context<Self>) {
        let rows: Vec<usize> = (0..lines.len()).filter(|&i| matches!(lines[i], Line::Mark(_) | Line::Entry(_))).collect();
        let Some(last) = rows.len().checked_sub(1) else { return };
        let now = at.and_then(|at| rows.iter().position(|&i| i == at));
        let next = match now {
            Some(now) => now.saturating_add_signed(by).min(last),
            None if by > 0 => 0,
            None => last,
        };
        if now != Some(next) {
            self.point(lines[rows[next]], cx);
        }
    }

    /// キーで選んだ行。行き先は小窓で見せ、移るのはEnterで
    fn point(&mut self, line: Line, cx: &mut Context<Self>) {
        self.chosen = Some(line);
        self.reveal();
        let at = self.lines().iter().position(|l| *l == line).unwrap_or(0);
        cx.emit(Pick::Show(self.aim(line, theme::row_middle(&self.list, at, LINE), Some(self.focus.clone()))));
        cx.notify();
    }

    fn aim(&self, line: Line, y: Pixels, focus: Option<FocusHandle>) -> Option<Aim> {
        let Some(Target::Page { page, top }) = self.target(line) else { return None };
        let (page, same) = self.now.get(page).copied().flatten()?;
        Some(Aim { page, top: top.filter(|_| same), nth: None, y, focus })
    }

    fn hover(&mut self, line: Line, on: bool, y: Pixels, cx: &mut Context<Self>) {
        if on {
            self.over = Some(line);
            cx.emit(Pick::Show(self.aim(line, y, None)));
        } else if self.over == Some(line) {
            self.over = None;
            cx.emit(Pick::Show(None));
        }
    }

    // ------------------------------------------------------------ 画面

    fn line(&self, i: usize, line: Line, on: bool, cx: &mut Context<Self>) -> AnyElement {
        let head = |text: &'static str| label(text).h(px(LINE)).flex().items_center().px(px(8.)).into_any_element();
        let row = div()
            .id(i)
            .group("line")
            .h(px(LINE))
            .w_full()
            .flex()
            .items_center()
            .gap(px(4.))
            .pr(px(8.))
            .rounded(px(8.))
            .cursor_pointer()
            .border_1()
            .border_color(transparent_black())
            .when(on, |d| d.bg(white().opacity(0.85)).text_color(rgb(theme::BRAND)).font_weight(FontWeight::SEMIBOLD))
            .when(on && self.active, |d| d.bg(white()).border_color(rgb(theme::BRAND)))
            .hover(|s| s.bg(white().opacity(if on { 0.85 } else { 0.45 })))
            .on_hover(cx.listener(move |this, on: &bool, window, cx| this.hover(line, *on, window.mouse_position().y, cx)));
        let title = |text: &str| div().flex_1().min_w_0().truncate().child(SharedString::from(text.to_owned()));
        let number = |page: usize| {
            let page = self.now.get(page).copied().flatten().map(|(page, _)| (page + 1).to_string());
            label(page.unwrap_or("なし".into())).flex_none()
        };
        match line {
            Line::Marks => head("しおり"),
            Line::Contents => head(if self.auto { "見出しから作った目次" } else { "目次" }),
            Line::Mark(n) => {
                let mark = &self.places.marks[n];
                let at = mark.at;
                let button = |id, icon, help| icon_button((id, n), icon).size(px(22.)).opacity(0.).group_hover("line", |s| s.opacity(1.)).tooltip(tip(help));
                row.pl(px(8.))
                    .child(theme::glyph(Icon::Mark, 14.))
                    .child(title(&mark.name))
                    .child(button("rename-mark", Icon::Edit, "名前を変更").on_click(cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        cx.emit(Pick::Rename(n));
                    })))
                    .child(button("drop-mark", Icon::Trash, "しおりを消す").on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.chosen = None;
                        if let Some(old) = this.places.marks.get(n).cloned() {
                            let _ = this.change(cx, |places| places.marks.retain(|m| *m != old));
                        }
                    })))
                    .child(number(at.page))
                    .on_click(cx.listener(move |this, _, _, cx| this.click(line, cx)))
                    .into_any_element()
            }
            Line::Entry(n) => {
                let entry = &self.entries[n];
                let folded = self.folded.contains(&n);
                let fold = div().id(("fold", n)).size(px(18.)).flex_none().flex().items_center().justify_center().rounded(px(5.));
                let fold = if has_children(&self.entries, n) {
                    fold.child(theme::glyph(if folded { Icon::Right } else { Icon::Down }, 12.))
                        .hover(|s| s.bg(black().opacity(0.08)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.fold(n, !folded, cx);
                        }))
                } else {
                    fold
                };
                let page = match entry.to {
                    Some(Target::Page { page, .. }) => Some(number(page)),
                    _ => None,
                };
                row.pl(px(2. + INDENT * entry.depth.min(DEEPEST) as f32))
                    .child(fold)
                    .child(title(&entry.title))
                    .children(page)
                    .tooltip(tip(entry.title.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| this.click(line, cx)))
                    .into_any_element()
            }
        }
    }
}

impl Render for Outline {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.active = self.focus.is_focused(window);
        let count = self.lines().len();
        let note = match (self.reading, self.entries.is_empty()) {
            (true, _) => Some("目次を作っています…"),
            (false, true) => Some("見出しが見つかりませんでした。上のボタンで、今の所にしおりを付けられます"),
            _ => None,
        };
        let list = uniform_list(
            "outline",
            count,
            cx.processor(|this, range: Range<usize>, _, cx| {
                let lines = this.lines();
                let lit = this.lit(&lines);
                range.filter_map(|i| Some(this.line(i, *lines.get(i)?, lit == Some(i), cx))).collect::<Vec<_>>()
            }),
        );
        div()
            .size_full()
            .flex()
            .flex_col()
            .when(self.has_lines(), |d| d.track_focus(&self.focus).on_key_down(cx.listener(Self::key_down)))
            .when(count > 0, |d| d.child(list.track_scroll(&self.list).flex_1().min_h_0().px(px(8.))))
            .children(note.map(|note| label(note).px(px(18.)).py(px(8.)).flex_none()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // gpui::* にも test があるので、標準の物を選ぶ
    use std::prelude::v1::test;

    #[test]
    fn follows_the_page_and_hides_folded_entries() {
        let entry = |depth, page| Entry { title: String::new(), depth, open: true, to: Some(Target::Page { page, top: None }) };
        let entries = [entry(0, 0), entry(1, 2), entry(2, 2), entry(1, 5), entry(0, 9)];
        assert_eq!([0, 1, 2, 4, 7, 20].map(|p| entry_at(&entries, p)), [0, 0, 1, 2, 3, 4].map(Some));
        assert_eq!(entry_at(&entries[1..], 1), None);
        assert_eq!(unfolded(&entries, &HashSet::from([1])), [0, 1, 3, 4]);
        assert_eq!(unfolded(&entries, &HashSet::from([0, 1])), [0, 4]);
        assert_eq!([0, 1, 2, 3, 4].map(|i| parent(&entries, i)), [None, Some(0), Some(1), Some(0), None]);
    }
}
