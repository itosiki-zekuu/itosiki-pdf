//! 印刷の画面。プリンターや用紙を選びながら、紙に載った様子を確かめる。
//!
//! 見せるのは印刷に使うPDFそのもので、載せ方も印刷と同じ計算（`Sheet::layout`）を使う。

use crate::icons::Icon;
use crate::pages::to_texture;
use crate::printing::{self, Job, Layout, Scaling, Setup};
use crate::text_input::{InputEvent, TextInput};
use crate::theme::{self, button, icon_button, label, pressed, primary};
use gpui::{prelude::*, *};
use itosiki_core::document::{PageInfo, PageView};
use itosiki_core::merge::parse_pages;
use itosiki_core::{Result, engine};
use std::path::PathBuf;
use std::sync::Arc;

/// 窓の端との間と、画面の大きさの上限
const EDGE: f32 = 24.;
const LARGEST: Size<f32> = Size { width: 1080., height: 780. };
/// 選ぶ所の幅
const SIDE: f32 = 300.;
/// 紙の周りの余白と、下のページ送りの高さ
const AROUND: f32 = 24.;
const TURNER: f32 = 48.;
/// 絵の細かさの上限。1ptあたりの画素数
const FINEST: f32 = 4.;
const MOST_COPIES: usize = 999;

/// 前に印刷したときの選び方。アプリを終えるまで覚えておく
struct Last {
    setup: Setup,
    scaling: Scaling,
}

impl Global for Last {}

pub enum Answer {
    Print(Box<Job>),
    Cancel,
}

#[derive(Clone, Copy, PartialEq)]
enum Pick {
    All,
    Current,
    Range,
}

/// 描いてある絵。どのページを、どの細かさで描いたか
struct Drawn {
    page: usize,
    scale: f32,
    image: Arc<RenderImage>,
}

pub struct PrintDialog {
    pdf: PathBuf,
    name: String,
    pages: Vec<PageInfo>,
    /// 見ていたページ
    current: usize,
    printers: Vec<String>,
    /// プリンターの一覧を開いている
    listing: bool,
    setup: Option<Setup>,
    /// プリンターに問い合わせている名前
    asking: Option<SharedString>,
    /// 設定画面を開いている
    changing: bool,
    trouble: Option<SharedString>,
    scaling: Scaling,
    pick: Pick,
    range: Entity<TextInput>,
    copies: Entity<TextInput>,
    /// 見せているのが、印刷するページの何番目か
    at: usize,
    drawn: Option<Drawn>,
    drawing: bool,
    view: Option<(usize, Arc<PageView>)>,
    unreadable: Option<(usize, SharedString)>,
    focus: FocusHandle,
    _task: Task<()>,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<Answer> for PrintDialog {}

impl PrintDialog {
    /// `pdf`は印刷用に書き出したもの
    pub fn new(pdf: PathBuf, name: String, pages: Vec<PageInfo>, current: usize, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let range = cx.new(|cx| TextInput::new("", "例: 1-3, 5", false, cx));
        let copies = cx.new(|cx| TextInput::new("1", "", false, cx));
        let listen = |input: &Entity<TextInput>, window: &mut Window, cx: &mut Context<Self>| {
            cx.subscribe_in(input, window, |this: &mut Self, _, event, _, cx| match event {
                InputEvent::Changed | InputEvent::Previous => cx.notify(),
                InputEvent::Confirm => this.print(cx),
                InputEvent::Cancel => cx.emit(Answer::Cancel),
            })
        };
        let subscriptions = [
            listen(&range, window, cx),
            listen(&copies, window, cx),
            cx.on_release(|this, cx| {
                if let Some(old) = this.drawn.take() {
                    cx.drop_image(old.image, None);
                }
            }),
        ];
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let current = current.min(pages.len().saturating_sub(1));
        let mut this = Self {
            pdf,
            name,
            pages,
            current,
            printers: Vec::new(),
            listing: false,
            setup: None,
            asking: None,
            changing: false,
            trouble: None,
            scaling: cx.try_global::<Last>().map_or(Scaling::Fit, |last| last.scaling),
            pick: Pick::All,
            range,
            copies,
            at: current,
            drawn: None,
            drawing: false,
            view: None,
            unreadable: None,
            focus,
            _task: Task::ready(()),
            _subscriptions: subscriptions,
        };
        this.find_printers(cx);
        this
    }

    // ------------------------------------------------------------ プリンター

    fn find_printers(&mut self, cx: &mut Context<Self>) {
        self.asking = Some("プリンター".into());
        let last = cx.try_global::<Last>().map(|last| last.setup.clone());
        let task = cx.background_executor().spawn(async move { printing::printers() });
        self._task = cx.spawn(async move |this, cx| {
            let found = task.await;
            let _ = this.update(cx, |this, cx| {
                this.asking = None;
                match found {
                    Ok((names, usual)) => {
                        let first = usual.filter(|n| names.contains(n)).or_else(|| names.first().cloned());
                        this.printers = names;
                        match (last.filter(|s| this.printers.contains(&s.printer)), first) {
                            (Some(last), _) => this.setup = Some(last),
                            (None, Some(name)) => this.choose(name, cx),
                            (None, None) => this.trouble = Some("使えるプリンターがありません".into()),
                        }
                    }
                    Err(e) => this.trouble = Some(e.to_string().into()),
                }
                cx.notify();
            });
        });
    }

    fn choose(&mut self, name: String, cx: &mut Context<Self>) {
        self.listing = false;
        self.trouble = None;
        self.asking = Some(name.clone().into());
        let task = cx.background_executor().spawn(async move { printing::setup(&name) });
        // 続けて選び直したときは、前の問い合わせの答えを待たない
        self._task = cx.spawn(async move |this, cx| {
            let result = task.await.map(Some);
            let _ = this.update(cx, |this, cx| this.chosen(result, cx));
        });
        cx.notify();
    }

    /// 用紙や両面などを、プリンターの設定画面で選ぶ
    fn change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(setup) = self.setup.clone().filter(|_| self.ready()) else { return };
        let owner = printing::owner(window);
        self.changing = true;
        self.listing = false;
        let task = cx.background_executor().spawn(async move { printing::change(&setup, owner) });
        self._task = cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.changing = false;
                // 設定画面で部数を変えたときは、こちらにも映す
                if let (Ok(Some(new)), Some(old)) = (&result, &this.setup)
                    && new.copies != old.copies
                {
                    let copies = new.copies.to_string();
                    this.copies.update(cx, |input, cx| input.set_text(&copies, cx));
                }
                this.focus.focus(window, cx);
                this.chosen(result, cx);
            });
        });
        cx.notify();
    }

    /// 答えが無いときは、今の設定のままにする
    fn chosen(&mut self, result: Result<Option<Setup>>, cx: &mut Context<Self>) {
        self.asking = None;
        match result {
            Ok(Some(setup)) => (self.setup, self.trouble) = (Some(setup), None),
            Ok(None) => {}
            Err(e) => (self.setup, self.trouble) = (None, Some(e.to_string().into())),
        }
        cx.notify();
    }

    fn ready(&self) -> bool {
        self.setup.is_some() && self.asking.is_none() && !self.changing
    }

    // ------------------------------------------------------------ 選んだ内容

    /// 印刷するページ。読めない範囲なら、その訳
    fn order(&self, cx: &App) -> std::result::Result<Vec<usize>, String> {
        match self.pick {
            Pick::All => Ok((0..self.pages.len()).collect()),
            Pick::Current => Ok(vec![self.current]),
            Pick::Range => parse_pages(self.range.read(cx).text(), self.pages.len()),
        }
    }

    fn count(&self, cx: &App) -> Option<usize> {
        let text = itosiki_core::search::normalize(self.copies.read(cx).text());
        text.trim().parse().ok().filter(|n| (1..=MOST_COPIES).contains(n))
    }

    fn print(&mut self, cx: &mut Context<Self>) {
        if !self.ready() {
            return;
        }
        let (Some(setup), Ok(order), Some(copies)) = (self.setup.clone(), self.order(cx), self.count(cx)) else { return };
        cx.set_global(Last { setup: setup.clone(), scaling: self.scaling });
        let (pdf, name, scaling) = (self.pdf.clone(), self.name.clone(), self.scaling);
        cx.emit(Answer::Print(Box::new(Job { pdf, name, setup, order, copies, scaling, output: None })));
    }

    fn turn(&mut self, by: isize, cx: &mut Context<Self>) {
        let last = self.order(cx).map_or(0, |order| order.len().saturating_sub(1));
        self.at = self.at.min(last).saturating_add_signed(by).min(last);
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // 入力欄の中では、文字の操作に使う
        let typing = !self.focus.is_focused(window);
        match event.keystroke.key.as_str() {
            "escape" => cx.emit(Answer::Cancel),
            "enter" if !typing && !event.is_held => self.print(cx),
            "left" | "up" | "pageup" if !typing => self.turn(-1, cx),
            "right" | "down" | "pagedown" if !typing => self.turn(1, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    // ------------------------------------------------------------ 絵

    /// `page`の絵が無いか粗さが違えば、背景で描く。1度に1枚だけ描き、終わったら見直す
    fn draw(&mut self, page: usize, scale: f32, cx: &mut Context<Self>) {
        let done = self.drawn.as_ref().is_some_and(|d| d.page == page && d.scale == scale);
        if done || self.drawing || self.unreadable.as_ref().is_some_and(|(p, _)| *p == page) {
            return;
        }
        self.drawing = true;
        let (pdf, known) = (self.pdf.clone(), self.view.clone().filter(|(p, _)| *p == page));
        let task = cx.background_executor().spawn(async move {
            let view = match known {
                Some((_, view)) => view,
                None => engine::run(move |e| e.view(&pdf, page))?,
            };
            let image = to_texture(view.render(scale)?)?;
            Result::Ok((view, image))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.drawing = false;
                match result {
                    Ok((view, image)) => {
                        this.view = Some((page, view));
                        if let Some(old) = this.drawn.replace(Drawn { page, scale, image }) {
                            cx.drop_image(old.image, None);
                        }
                    }
                    Err(e) => this.unreadable = Some((page, e.to_string().into())),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 紙と、その上に載ったページ。`room`に収まる大きさで見せる
    fn paper(&mut self, page: usize, layout: &Layout, room: Size<f32>, window: &Window, cx: &mut Context<Self>) -> Div {
        let [paper_w, paper_h] = layout.paper.map(|long| long as f32);
        let zoom = (room.width / paper_w).min(room.height / paper_h).max(0.01);
        let [left, top, right, bottom] = layout.area.map(|at| at as f32 * zoom);
        let [x0, y0, x1, y1] = layout.page.map(|at| at as f32 * zoom);
        let wide = self.pages[page].width.max(1.);
        self.draw(page, ((x1 - x0) * window.scale_factor() / wide).clamp(0.05, FINEST), cx);
        let picture = self.drawn.as_ref().filter(|d| d.page == page).map(|d| {
            let image = img(ImageSource::Render(d.image.clone())).object_fit(ObjectFit::Fill);
            image.absolute().left(px(x0 - left)).top(px(y0 - top)).w(px(x1 - x0)).h(px(y1 - y0))
        });
        let message: Option<SharedString> = match &self.unreadable {
            Some((p, why)) if *p == page => Some(why.clone()),
            _ => picture.is_none().then(|| "描いています…".into()),
        };
        // 印刷できない縁の内側だけを見せる。はみ出した所は紙に出ない
        let area = div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(right - left))
            .h(px(bottom - top))
            .overflow_hidden()
            .children(picture)
            .children(message.map(|m| div().size_full().flex().items_center().justify_center().child(label(m))));
        div().relative().flex_none().w(px(paper_w * zoom)).h(px(paper_h * zoom)).bg(rgb(theme::PANEL)).shadow_md().child(area)
    }

    // ------------------------------------------------------------ 画面

    fn printer(&self, cx: &mut Context<Self>) -> Div {
        let name: SharedString = match (&self.asking, &self.setup) {
            (Some(name), _) => format!("{name}を確かめています…").into(),
            (None, Some(setup)) => setup.printer.clone().into(),
            (None, None) => "選んでください".into(),
        };
        let chosen = self.setup.as_ref().map(|s| &s.printer);
        let list = self.listing.then(|| {
            div()
                .id("printers")
                .max_h(px(230.))
                .overflow_y_scroll()
                .p(px(4.))
                .flex()
                .flex_col()
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(theme::LINE))
                .children(self.printers.iter().enumerate().map(|(i, name)| {
                    let pick = name.clone();
                    pressed(button(("printer", i), ""), chosen == Some(name))
                        .justify_start()
                        .child(div().truncate().child(name.clone()))
                        .on_click(cx.listener(move |this, _, _, cx| this.choose(pick.clone(), cx)))
                }))
        });
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(label("プリンター"))
            .child(
                button("printer", "")
                    .justify_start()
                    .border_color(rgb(theme::LINE))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .child(theme::key(if self.listing { "▲" } else { "▼" }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.listing = !this.listing && !this.changing && !this.printers.is_empty();
                        cx.notify();
                    })),
            )
            .children(list)
            .children(self.trouble.clone().map(warning))
    }

    fn paper_kind(&self, cx: &mut Context<Self>) -> Option<Div> {
        let text = self.setup.as_ref()?.sheet.describe();
        let more = if self.changing { "設定を開いています…" } else { "用紙・両面・カラーを変える…" };
        Some(section("用紙").child(text).child(
            button("properties", more)
                .border_color(rgb(theme::LINE))
                .on_click(cx.listener(|this, _, window, cx| this.change(window, cx))),
        ))
    }

    fn copies(&self, cx: &mut Context<Self>) -> Div {
        let step = |id, text, by: isize| {
            button(id, text).on_click(cx.listener(move |this, _, _, cx| {
                let count = this.count(cx).unwrap_or(1).saturating_add_signed(by).clamp(1, MOST_COPIES);
                this.copies.update(cx, |input, cx| input.set_text(&count.to_string(), cx));
                cx.notify();
            }))
        };
        section("部数")
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(step("fewer", "－", -1))
                    .child(theme::input_box(&self.copies).w(px(64.)))
                    .child(step("more", "＋", 1)),
            )
            .when(self.count(cx).is_none(), |d| d.child(warning(format!("1〜{MOST_COPIES}で入れてください"))))
    }

    fn page_choice(&self, order: &std::result::Result<Vec<usize>, String>, cx: &mut Context<Self>) -> Div {
        let choices = [
            (Pick::All, "全ページ".to_owned()),
            (Pick::Current, format!("今のページ（{}）", self.current + 1)),
            (Pick::Range, "範囲".to_owned()),
        ];
        let choices = choices.into_iter().enumerate().map(|(i, (pick, text))| {
            pressed(button(("pages", i), text), self.pick == pick).on_click(cx.listener(move |this, _, window, cx| {
                (this.pick, this.at) = (pick, if pick == Pick::All { this.current } else { 0 });
                let focus = if pick == Pick::Range { this.range.focus_handle(cx) } else { this.focus.clone() };
                focus.focus(window, cx);
                cx.notify();
            }))
        });
        let blank = self.range.read(cx).text().trim().is_empty();
        section("ページ").child(div().flex().gap(px(2.)).children(choices)).when(self.pick == Pick::Range, |d| {
            d.child(theme::input_box(&self.range)).children(order.as_ref().err().filter(|_| !blank).cloned().map(warning))
        })
    }

    fn sizes(&self, cx: &mut Context<Self>) -> Div {
        let choices = [(Scaling::Fit, "用紙に収める"), (Scaling::Actual, "実寸（100%）")].map(|(scaling, text)| {
            pressed(button(text, text), self.scaling == scaling).on_click(cx.listener(move |this, _, _, cx| {
                this.scaling = scaling;
                cx.notify();
            }))
        });
        section("大きさ").child(div().flex().gap(px(2.)).children(choices))
    }
}

fn section(name: &'static str) -> Div {
    div().flex().flex_col().gap(px(4.)).child(label(name))
}

fn warning(text: impl Into<SharedString>) -> Div {
    div().text_size(px(12.)).text_color(rgb(theme::WARN)).child(text.into())
}

impl Render for PrintDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = window.viewport_size();
        let width = (f32::from(view.width) - EDGE * 2.).clamp(SIDE * 2., LARGEST.width);
        let height = (f32::from(view.height) - EDGE * 2.).clamp(360., LARGEST.height);
        let room = Size { width: width - SIDE - AROUND * 2., height: height - TURNER - AROUND };

        let order = self.order(cx);
        let count = order.as_ref().map_or(0, Vec::len);
        self.at = self.at.min(count.saturating_sub(1));
        let page = order.as_ref().ok().and_then(|order| order.get(self.at).copied());
        let layout = page.zip(self.setup.as_ref()).map(|(page, setup)| {
            let info = self.pages[page];
            (page, setup.sheet.layout((info.width.into(), info.height.into()), self.scaling))
        });

        let note = layout.as_ref().map(|(_, layout)| {
            let zoom = format!("元の {:.0}% の大きさ", layout.zoom * 100.);
            div().child(label(zoom)).when(layout.overflows(), |d| d.child(warning("用紙からはみ出す部分は印刷されません")))
        });
        let preview = match &layout {
            Some((page, layout)) => self.paper(*page, layout, room, window, cx),
            None => div().child(label(match (&self.asking, &self.setup) {
                (Some(_), _) => "プリンターを確かめています…",
                (None, None) => "プリンターを選んでください",
                _ => "印刷するページを選んでください",
            })),
        };
        let turner = |id, icon, by| icon_button(id, icon).on_click(cx.listener(move |this, _, _, cx| this.turn(by, cx)));
        let place = page.map(|page| {
            let place = format!("{} / {count}", self.at + 1);
            if self.pick == Pick::All { place } else { format!("{place}（{}ページ目）", page + 1) }
        });
        let ready = self.ready() && count > 0 && self.count(cx).is_some();

        let main = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::DESK))
            .child(div().flex_1().min_h_0().pt(px(AROUND)).flex().items_center().justify_center().child(preview))
            .child(
                div()
                    .h(px(TURNER))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(6.))
                    .child(turner("print-before", Icon::Left, -1))
                    .child(div().min_w(px(80.)).text_center().child(place.unwrap_or_else(|| "－".into())))
                    .child(turner("print-after", Icon::Right, 1)),
            );
        let side = div()
            .w(px(SIDE))
            .h_full()
            .flex_none()
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child("印刷"))
            .child(
                div()
                    .id("print-options")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(self.printer(cx))
                    .children(self.paper_kind(cx))
                    .child(self.copies(cx))
                    .child(self.page_choice(&order, cx))
                    .child(self.sizes(cx))
                    .children(note),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(button("print-cancel", "やめる").on_click(cx.listener(|_, _, _, cx| cx.emit(Answer::Cancel))))
                    .child(
                        primary(button("print-ok", "印刷"))
                            .px(px(22.))
                            .map(|b| theme::unusable(b, !ready))
                            .on_click(cx.listener(|this, _, _, cx| this.print(cx))),
                    ),
            );
        div()
            .id("print-dialog")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(black().opacity(0.3))
            .occlude()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .child(
                div()
                    .w(px(width))
                    .h(px(height))
                    .flex()
                    .overflow_hidden()
                    .rounded(px(theme::ROUND))
                    .bg(rgb(theme::PANEL))
                    .shadow_lg()
                    .child(side)
                    .child(main),
            )
    }
}
