//! 閲覧の定規。線に当てるか2点を引くと長さが分かる。書き込むと決めるまで、PDFには何もしない。

use super::*;
use crate::editor::NEAR;
use crate::reshape;
use crate::text_input::{InputEvent, TextInput};
use itosiki_core::edit::Scale;
use itosiki_core::ruler::{self, Line, Lines};
use itosiki_core::text_run;

/// 当てた線と、測った長さの線の太さ。数字の大きさと、その札の高さ
const THIN: f32 = 2.;
const THICK: f32 = 3.;
const TEXT: f32 = 14.;
const LABEL: f32 = 26.;

/// 数字を入れる欄。`points`は選んだ線の紙の上での長さで、無ければ縮尺を直接入れる
struct Entry {
    page: usize,
    points: Option<f64>,
    text: Entity<TextInput>,
    all: bool,
    _subscription: Subscription,
}

#[derive(Default)]
pub(super) struct Ruler {
    pub on: bool,
    /// ページにある線。`None`は読んでいる間か、読めなかったページ
    lines: HashMap<usize, Option<Lines>>,
    scales: Vec<Scale>,
    /// カーソルを当てている線と、測った所
    over: Option<(usize, Line)>,
    held: Option<(usize, Line)>,
    entry: Option<Entry>,
    /// 入れた長さに近い、よく使う縮尺
    suggest: Option<(usize, f64, bool)>,
}

impl Ruler {
    /// 作り直した画面でも、測っている途中なら続ける
    pub fn copy_from(&mut self, other: &Self) {
        (self.on, self.scales) = (other.on, other.scales.clone());
    }

    /// カーソルの下の物が変わったとき
    pub fn leave(&mut self, page: usize) {
        self.over = None;
        self.lines.retain(|p, _| p.abs_diff(page) <= KEEP);
    }

    fn scale(&self, page: usize) -> f64 {
        self.scales.iter().find(|s| s.page == page).map_or(1., |s| s.by)
    }
}

fn core(p: Point<f32>) -> text_run::Point {
    text_run::Point { x: p.x, y: p.y }
}

impl Viewer {
    pub fn set_scales(&mut self, scales: Vec<Scale>, cx: &mut Context<Self>) {
        self.ruler.scales = scales;
        cx.notify();
    }

    pub(super) fn toggle_ruler(&mut self, cx: &mut Context<Self>) {
        let on = !self.ruler.on;
        self.table = Picker::default();
        (self.ruler.on, self.ruler.over, self.ruler.held, self.ruler.entry, self.ruler.suggest) = (on, None, None, None, None);
        self.drop_pick(cx);
        self.hover(None, cx);
        self.on_text = false;
        self.visible().for_each(|page| self.read_lines(page, cx));
        cx.notify();
    }

    /// 測った所を外す。無ければ定規をしまう
    pub(super) fn back_ruler(&mut self, cx: &mut Context<Self>) {
        if self.ruler.held.is_none() {
            return self.toggle_ruler(cx);
        }
        (self.ruler.held, self.ruler.suggest) = (None, None);
        cx.notify();
    }

    /// 定規を当てるための線を背景で読む
    pub(super) fn read_lines(&mut self, page: usize, cx: &mut Context<Self>) {
        if !self.ruler.on || self.sheets.fast() || self.ruler.lines.contains_key(&page) {
            return;
        }
        self.ruler.lines.insert(page, None);
        let path = self.path.clone();
        cx.spawn(async move |this, cx| {
            let load = async move { itosiki_core::engine::run(move |e| e.lines(&path, page)) };
            let lines = cx.background_executor().spawn(load).await;
            let _ = this.update(cx, |this, cx| {
                // 読めなくても、2点の間なら測れる
                this.ruler.lines.insert(page, lines.ok());
                cx.notify();
            });
        })
        .detach();
    }

    fn page_lines(&self, page: usize) -> Option<&Lines> {
        self.ruler.lines.get(&page)?.as_ref()
    }

    fn line_at(&self, p: Point<f32>) -> Option<(usize, Line)> {
        let (page, at) = self.on_page(p)?;
        let lines = self.page_lines(page)?;
        Some((page, lines.list()[lines.hit(core(at), NEAR / self.scale())?]))
    }

    pub(super) fn touch_line(&mut self, p: Option<Point<f32>>, cx: &mut Context<Self>) {
        let over = p.and_then(|p| self.line_at(p));
        if self.ruler.over != over {
            self.ruler.over = over;
            cx.notify();
        }
    }

    /// 測り始める。ページの外なら無し
    pub(super) fn start_ruler(&mut self, p: Point<f32>) -> Option<Drag> {
        let (page, at) = self.on_page(p)?;
        self.ruler.entry = None;
        Some(Drag::Measure { page, start: self.snapped(page, at, None, false), from: p, moved: false })
    }

    /// 線の端や交点に合わせた位置。`keep`なら`from`から45度ごとの向きに限る
    fn snapped(&self, page: usize, p: Point<f32>, from: Option<Point<f32>>, keep: bool) -> Point<f32> {
        let info = self.pages[page];
        let turned = from.filter(|_| keep).map(|from| reshape::swing(from, p, point(info.width, info.height), true));
        let along = from.zip(turned).map(|(from, to)| to - from).filter(|d| *d != point(0., 0.));
        let at = turned.unwrap_or(p);
        let found = self.page_lines(page).and_then(|l| l.snap(core(at), from.map(core), along.map(core), NEAR, self.scale()));
        found.map_or(at, |p| point(p.x, p.y))
    }

    pub(super) fn drag_ruler(&mut self, p: Point<f32>, keep: bool, cx: &mut Context<Self>) {
        let Some(Drag::Measure { page, start, from, moved }) = &mut self.drag else { return };
        let d = p - *from;
        *moved |= d.x.hypot(d.y) > 4.;
        let (page, start, moved) = (*page, *start, *moved);
        if !moved {
            return;
        }
        let at = (p - self.place(page).origin).map(|v| v / self.scale());
        let info = self.pages[page];
        let to = self.snapped(page, point(at.x.clamp(0., info.width), at.y.clamp(0., info.height)), Some(start), keep);
        (self.ruler.held, self.ruler.over, self.ruler.suggest) = (Some((page, Line::new(start.x, start.y, to.x, to.y))), None, None);
        cx.notify();
    }

    /// 押しただけなら、その線を選ぶ
    pub(super) fn end_ruler(&mut self, p: Point<f32>, moved: bool) {
        if !moved {
            (self.ruler.held, self.ruler.suggest) = (self.line_at(p), None);
        }
        // 点のような短さは、測ったことにしない
        self.ruler.held.take_if(|(_, line)| line.length() < 1.);
    }

    fn real_length(&self, page: usize, points: f64) -> String {
        let scale = self.ruler.scale(page);
        ruler::show(ruler::real(points, self.pages[page].unit, scale), scale)
    }

    /// 測った所を、寸法として書き込む
    pub(super) fn keep_length(&mut self, cx: &mut Context<Self>) {
        match self.ruler.held.take() {
            Some((page, line)) => cx.emit(Ask::Dim(page, line)),
            None => cx.emit(Ask::Say("先に、線をクリックするかドラッグで測ってください".into())),
        }
        self.ruler.suggest = None;
        cx.notify();
    }

    /// 測った線の実際の長さを尋ねる
    pub(super) fn ask_length(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.ruler.held {
            Some((page, line)) => self.ask_number(page, Some(line.length()), window, cx),
            None => cx.emit(Ask::Say("先に、長さの分かっている線をクリックしてください".into())),
        }
    }

    fn ask_number(&mut self, page: usize, points: Option<f64>, window: &mut Window, cx: &mut Context<Self>) {
        let hint = if points.is_some() { "5000 や 5m" } else { "1:50" };
        let text = cx.new(|cx| TextInput::new("", hint, false, cx));
        let subscription = cx.subscribe_in(&text, window, |this, _, event, window, cx| match event {
            InputEvent::Changed | InputEvent::Previous => {}
            InputEvent::Confirm => this.confirm_number(window, cx),
            InputEvent::Cancel => this.close_number(window, cx),
        });
        text.focus_handle(cx).focus(window, cx);
        self.ruler.entry = Some(Entry { page, points, text, all: false, _subscription: subscription });
        cx.notify();
    }

    fn close_number(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ruler.entry = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn confirm_number(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Entry { page, points, text, all, .. }) = self.ruler.entry.take() else { return };
        self.close_number(window, cx);
        let text = text.read(cx).text().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let unit = self.pages[page].unit;
        let Some(points) = points else {
            return match ruler::parse_scale(&text) {
                Some(by) => self.use_scale(page, by, all, cx),
                None => cx.emit(Ask::Say("縮尺を読めませんでした。1:50 や 2:1 のように入れてください".into())),
            };
        };
        let Some((mm, error)) = ruler::parse_length(&text) else {
            return cx.emit(Ask::Say("長さを読めませんでした。1200 や 1.2m のように入れてください".into()));
        };
        match ruler::decide_scale(points, unit, mm, error) {
            Some((by, common)) => {
                self.use_scale(page, by, all, cx);
                self.ruler.suggest = common.map(|by| (page, by, all));
            }
            None => cx.emit(Ask::Say("長さが大きすぎるか小さすぎて、縮尺を決められません".into())),
        }
    }

    fn use_scale(&mut self, page: usize, by: f64, all: bool, cx: &mut Context<Self>) {
        self.ruler.suggest = None;
        cx.emit(Ask::Scale { page, by, all });
        cx.notify();
    }

    pub(super) fn paint_ruler(&self, corner: Point<f32>, window: &mut Window, cx: &mut App) {
        let held = self.ruler.held.map(|line| (line, THICK, theme::BRAND));
        let over = self.ruler.over.filter(|o| self.ruler.held != Some(*o)).map(|line| (line, THIN, theme::ACCENT));
        for ((page, line), width, color) in held.into_iter().chain(over) {
            if !self.visible().contains(&page) {
                continue;
            }
            let (origin, s) = (self.place(page).origin, self.scale());
            let at = |p: text_run::Point| origin + point(p.x * s, p.y * s);
            let (a, b) = (at(line.from), at(line.to));
            let d = b - a;
            let long = d.x.hypot(d.y).max(0.01);
            // 両端に、線と直角の短い印を付ける
            let side = point(-d.y / long * 6., d.x / long * 6.);
            for (from, to) in [(a, b), (a - side, a + side), (b - side, b + side)] {
                let mut path = PathBuilder::stroke(px(width));
                path.move_to((corner + from).map(px));
                path.line_to((corner + to).map(px));
                if let Ok(path) = path.build() {
                    window.paint_path(path, rgb(color));
                }
            }
            let text = shape(format!("{} mm", self.real_length(page, line.length())).into(), TEXT, white(), window);
            let area = size(f32::from(text.width()) + 16., LABEL);
            // 線に重ならない側に置き、長い線でも画面の中に出す
            let middle = (a + b).map(|v| v / 2.);
            let shift = if d.x.abs() >= d.y.abs() { point(-area.width / 2., -LABEL - 8.) } else { point(10., -LABEL / 2.) };
            let inside = |v: f32, room: f32| v.clamp(8., (room - 8.).max(8.));
            let start = point(
                inside(middle.x + shift.x, self.room() - self.edge() - area.width),
                inside(middle.y + shift.y, self.view.height - LABEL),
            );
            let label = Bounds { origin: corner + start, size: area }.map(px);
            window.paint_quad(fill(label, rgb(color)).corner_radii(px(7.)));
            let _ = text.paint(label.origin + point(px(8.), px(0.)), px(LABEL), TextAlign::Left, None, window, cx);
        }
    }

    /// 定規の間だけ出る帯
    pub(super) fn ruler_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if !self.ruler.on {
            return None;
        }
        let bar = theme::pill().gap(px(6.)).px(px(8.));
        if let Some(entry) = &self.ruler.entry {
            let title = if entry.points.is_some() { "この線の実際の長さ" } else { "縮尺" };
            let bar = bar
                .child(theme::label(title))
                .child(theme::input_box(&entry.text).w(px(130.)))
                .child(button("ruler-all", "全部のページ").gap(px(6.)).child(theme::check(entry.all)).on_click(cx.listener(
                    |this, _, _, cx| {
                        if let Some(entry) = &mut this.ruler.entry {
                            entry.all = !entry.all;
                        }
                        cx.notify();
                    },
                )))
                .child(theme::primary(button("ruler-ok", "決定")).on_click(cx.listener(|this, _, window, cx| this.confirm_number(window, cx))))
                .child(button("ruler-cancel", "やめる").on_click(cx.listener(|this, _, window, cx| this.close_number(window, cx))));
            return Some(bar);
        }
        let held = self.ruler.held;
        let page = held.map_or(self.page, |(page, _)| page);
        let scale = self.ruler.scale(page);
        let name = if scale == 1. { "縮尺 1:1（紙の実寸）".into() } else { format!("縮尺 {}", ruler::scale_name(scale)) };
        let bar = bar
            .when(held.is_none(), |d| d.child(theme::label("線に触れるか、ドラッグで測る")))
            .children(held.map(|_| {
                button("ruler-length", "実際の長さを入れる")
                    .tooltip(tip("この線の実際の長さから、縮尺を決める (Enter)"))
                    .on_click(cx.listener(|this, _, window, cx| this.ask_length(window, cx)))
            }))
            .children(held.map(|_| {
                button("ruler-keep", "寸法を書き込む")
                    .tooltip(tip("矢印と数字を図面に書き込む (D)"))
                    .on_click(cx.listener(|this, _, _, cx| this.keep_length(cx)))
            }))
            .child(
                button("ruler-scale", name)
                    .tooltip(tip("紙の上の長さ：実物の長さ。押すと数字で変えられる"))
                    .on_click(cx.listener(move |this, _, window, cx| this.ask_number(page, None, window, cx))),
            )
            .children(self.ruler.suggest.map(|(page, by, all)| {
                theme::primary(button("ruler-suggest", format!("{} にする", ruler::scale_name(by))))
                    .tooltip(tip("入れた長さに近い、よく使う縮尺に合わせる"))
                    .on_click(cx.listener(move |this, _, _, cx| this.use_scale(page, by, all, cx)))
            }))
            .child(
                theme::icon_button("ruler-close", crate::icons::Icon::Close)
                    .tooltip(tip("定規をしまう (L)"))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_ruler(cx))),
            );
        Some(bar)
    }
}
