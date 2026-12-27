//! 1ページ編集の状態と操作。描画とマウスは canvas、ボタン類は toolbar、入力の小窓は dialog。

use crate::reshape;
use crate::dialog::Dialog;
use crate::history::{History, Step};
use crate::pace::QUICK;
use crate::pages::{Area, Job, Pages, Target, Want, to_texture};
use crate::tab::Ask;
use crate::text_input::{InputEvent, TextInput};
use crate::theme;
use crate::toolbar::first_tool;
use gpui::{prelude::*, *};
use itosiki_core::combine::{How, combine};
use itosiki_core::document::PageInfo;
use itosiki_core::edit::{Dim, Mode, Region, Shape, State, Text};
use itosiki_core::picture::{self, Blob, Picture};
use itosiki_core::ruler::{self, Line, Lines};
use itosiki_core::text_run::{self, TextRun};
use itosiki_core::{engine, workfile};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// 先読みするページ数と、絵を残しておくページ数（前後それぞれ）
const AHEAD: usize = 3;
const KEEP: usize = 6;
/// 先読みに使う並列数。残りは表示中のページのために空けておく
const ZOOM: std::ops::RangeInclusive<f32> = 0.25..=12.;
/// 全体表示のときの、ページのまわりの余白（両側の合計）
const SPACE: f32 = 40.;
/// 落とした画像の、ページに対する大きさの上限
const PICTURE: f32 = 0.6;
/// 画像はこれより小さくしない（pt）
const PICTURE_LEAST: f32 = 8.;
/// 増やした物を、元からずらす幅（pt）
const TWIN: f32 = 12.;
/// 測るときに、線を選んだり端に吸い付いたりする近さ（画面の画素）
pub const NEAR: f32 = 6.;
pub const SIZES: std::ops::RangeInclusive<f32> = 3.0..=72.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Tool {
    /// 囲んだ範囲を消す（消し方の違いは Mode）
    Region(Mode),
    /// 元からある文字を直す
    Edit,
    Text,
    Box,
    /// 円・楕円。置いた後は枠と同じ扱い
    Round,
    /// 三角。置いた後は枠と同じ扱いで、つまみは3つの頂点
    Triangle,
    Arrow,
    /// 矢の先の無い線。置いた後は矢印と同じ扱い
    Line,
    /// 長さを測る。ドラッグなら寸法を置く
    Length,
}

/// 選んでいる物。番号は State（元の文字は runs、元の線は lines）の中の位置
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Item {
    Region(usize),
    Box(usize),
    Text(usize),
    Arrow(usize),
    Image(usize),
    Dim(usize),
    Run(usize),
    Line(usize),
}

#[derive(Clone, Debug)]
pub enum Drag {
    /// 新しい枠や矢印（ページ上の座標）
    /// `place`なら、押しただけでも枠や円を置く
    New { from: Point<f32>, to: Point<f32>, place: bool },
    /// 置いた物の移動。`from`はつかんだ場所。画像の角をつかんだときは大きさを変える
    Move { item: Item, from: Point<f32>, grip: Option<usize>, before: Box<State>, moved: bool },
    /// 画面の移動
    Pan { from: Point<Pixels>, pan: Point<f32> },
}

/// 貼った画像の、画面に見せる絵。できるまでは None
struct Shown {
    data: Blob,
    rotate: i32,
    image: Option<Arc<RenderImage>>,
}

/// 次に置く文字・枠・矢印の見た目
#[derive(Clone, Debug)]
pub struct Look {
    pub size: f32,
    pub color: String,
    pub bg: bool,
    pub width: f32,
}

pub struct Editor {
    pub path: PathBuf,
    pub pages: Vec<PageInfo>,
    pub state: State,
    pub history: History<State>,
    pub page: usize,
    pub tool: Tool,
    pub group: usize,
    pub selected: Option<Item>,
    /// 枠や円を選んだ後に、Shiftを押しながら選び足した枠や円。使うときは`picked`で確かめる
    also: Vec<usize>,
    pub hovered: Option<Item>,
    /// 指している、選んだ画像の角
    pub grip: Option<usize>,
    pub look: Look,
    pub drag: Option<Drag>,
    pub space: bool,
    pub runs: HashMap<usize, Result<Vec<TextRun>, String>>,
    pub lines: HashMap<usize, Result<Lines, String>>,
    /// 入れた長さに近い、普通の縮尺と、全部のページに使うか
    pub suggest: Option<(f64, bool)>,
    pub dialog: Option<Dialog>,
    pub message: Option<SharedString>,
    /// 並べ替えを反映している間は操作を受け付けない
    pub locked: bool,
    /// 検索で見つけた所。ページと、文字を囲む範囲
    pub found: Option<(usize, Vec<[f32; 4]>)>,

    /// 1で全体表示
    pub zoom: f32,
    /// ページ左上の位置（キャンバスの左上から）
    pan: Point<f32>,
    pub view: Size<f32>,
    /// キャンバスの左上（ウィンドウの中での位置）
    pub corner: Point<Pixels>,
    factor: f32,
    /// ページ送りまでの、ホイールの残り
    wheel: f32,

    pub sheets: Pages,
    /// 速くめくるのをやめたか見張る
    rest: Option<Task<()>>,
    /// 今のページに貼った画像の絵
    pictures: Vec<Shown>,
    pub preview_on: bool,
    preview_no: u64,
    /// 各プレビューに反映済みの内容
    baked: Vec<(u64, State)>,
    preview_task: Option<Task<()>>,

    pub focus: FocusHandle,
    pub size_input: Entity<TextInput>,
    /// 編集のたびに増える番号と、保存済みの番号
    revision: u64,
    saved: u64,
    saving: bool,
    save_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// 座標は 0.01pt 単位で保存する
pub fn round2(v: f32) -> f32 {
    (v * 100.).round() / 100.
}

fn shift(v: f32, by: f32) -> f32 {
    round2(v + by)
}

impl Editor {
    pub fn new(
        path: PathBuf,
        pages: Vec<PageInfo>,
        state: State,
        page: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let size_input = cx.new(|cx| TextInput::new("10", "", false, cx));
        let focus = cx.focus_handle();
        let size_focus = size_input.focus_handle(cx);
        let subscriptions = vec![
            // 大きさは、確定するか欄を離れたときに反映する
            cx.subscribe_in(&size_input, window, |this, _, event, window, cx| {
                if !matches!(event, InputEvent::Changed) {
                    this.focus.focus(window, cx);
                }
            }),
            cx.on_focus_out(&size_focus, window, |this, _, _, cx| this.read_size(cx)),
            cx.observe_window_activation(window, |this, _, cx| {
                this.space = false;
                cx.notify();
            }),
        ];
        cx.on_release(|this, cx| {
            let pictures = this.pictures.drain(..).filter_map(|p| p.image);
            this.sheets.clear().into_iter().chain(pictures).for_each(|image| cx.drop_image(image, None));
        })
        .detach();
        Self {
            path,
            pages,
            state,
            history: History::default(),
            page,
            tool: first_tool(),
            group: 0,
            selected: None,
            also: Vec::new(),
            hovered: None,
            grip: None,
            look: Look { size: 10., color: "#000000".into(), bg: false, width: 1. },
            drag: None,
            space: false,
            runs: HashMap::new(),
            lines: HashMap::new(),
            suggest: None,
            dialog: None,
            message: None,
            locked: false,
            zoom: 1.,
            pan: point(0., 0.),
            view: size(0., 0.),
            corner: point(px(0.), px(0.)),
            factor: 1.,
            wheel: 0.,
            sheets: Pages::new(AHEAD, KEEP),
            rest: None,
            pictures: Vec::new(),
            preview_on: false,
            preview_no: 0,
            baked: Vec::new(),
            preview_task: None,
            found: None,
            focus,
            size_input,
            revision: 0,
            saved: 0,
            saving: false,
            save_task: None,
            _subscriptions: subscriptions,
        }
    }

    /// 作り直した画面に、道具と描いた絵を引き継ぐ。`from`は各ページが前は何番目だったか
    pub fn follow(&mut self, old: &mut Self, from: &[Option<usize>], cx: &mut Context<Self>) {
        (self.tool, self.look, self.group) = (old.tool, old.look.clone(), old.group);
        self.sheets.follow(&mut old.sheets, from);
        self.show_size(cx);
        self.load_marks(cx);
    }

    pub fn ready(&self) -> bool {
        !self.pages.is_empty()
    }

    // ------------------------------------------------------------ 表示の位置と倍率

    /// 画面に収まる倍率（1ptあたりの画面の単位）
    fn fit(&self, page: usize) -> f32 {
        let p = self.pages[page];
        ((self.view.width - SPACE) / p.width).min((self.view.height - SPACE) / p.height).max(0.01)
    }

    pub fn scale(&self) -> f32 {
        self.fit(self.page) * self.zoom
    }

    /// ページ左上の位置。ずれてにじまないよう、画面の画素にそろえる
    pub fn origin(&self) -> Point<f32> {
        self.pan.map(|v| (v * self.factor).round() / self.factor)
    }

    pub fn to_page(&self, p: Point<f32>) -> Point<f32> {
        let (o, s) = (self.origin(), self.scale());
        point((p.x - o.x) / s, (p.y - o.y) / s)
    }

    /// キャンバスの大きさが決まったときに呼ぶ
    pub fn set_view(&mut self, view: Size<f32>, factor: f32, cx: &mut Context<Self>) {
        if (view, factor) != (self.view, self.factor) {
            (self.view, self.factor) = (view, factor);
            if self.ready() {
                self.settle();
                self.draw_pages(cx);
            }
        }
    }

    /// 小さければ中央に置き、大きければ端で止める
    fn settle(&mut self) {
        let (p, s) = (self.pages[self.page], self.scale());
        let place = |pan: f32, page: f32, view: f32| {
            let rest = view - page;
            if rest >= SPACE {
                rest / 2.
            } else {
                pan.clamp((rest - SPACE / 2.).min(SPACE / 2.), SPACE / 2.)
            }
        };
        self.pan = point(place(self.pan.x, p.width * s, self.view.width), place(self.pan.y, p.height * s, self.view.height));
    }

    /// `at`（キャンバス上の位置）を動かさずに倍率を変える
    pub fn zoom_at(&mut self, zoom: f32, at: Option<Point<f32>>, cx: &mut Context<Self>) {
        if !self.ready() {
            return;
        }
        let at = at.unwrap_or(point(self.view.width / 2., self.view.height / 2.));
        let before = self.scale();
        self.zoom = zoom.clamp(*ZOOM.start(), *ZOOM.end());
        let ratio = self.scale() / before;
        self.pan = point(at.x - (at.x - self.pan.x) * ratio, at.y - (at.y - self.pan.y) * ratio);
        self.settle();
        self.draw_pages(cx);
        cx.notify();
    }

    pub fn move_to(&mut self, pan: Point<f32>, cx: &mut Context<Self>) {
        self.pan = pan;
        self.settle();
        self.draw_pages(cx);
        cx.notify();
    }

    pub fn start_pan(&mut self, from: Point<Pixels>) {
        self.drag = Some(Drag::Pan { from, pan: self.pan });
    }

    /// ホイール。ページ全体が見えているときはページを送る
    pub fn scroll(&mut self, delta: Point<f32>, cx: &mut Context<Self>) {
        let (p, s) = (self.pages[self.page], self.scale());
        if p.width * s <= self.view.width && p.height * s <= self.view.height {
            if self.wheel * delta.y < 0. {
                self.wheel = 0.;
            }
            self.wheel += delta.y;
            if self.wheel.abs() >= 40. {
                self.turn(if self.wheel < 0. { 1 } else { -1 }, cx);
                self.wheel = 0.;
            }
        } else {
            self.move_to(self.pan + delta, cx);
        }
    }

    pub fn turn(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(page) = self.page.checked_add_signed(by) {
            self.set_page(page, cx);
        }
    }

    pub fn set_page(&mut self, page: usize, cx: &mut Context<Self>) {
        if page >= self.pages.len() || page == self.page {
            return;
        }
        self.sheets.turned(self.page, page);
        self.rest = self.sheets.fast().then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(QUICK).await;
                let _ = this.update(cx, |this, cx| this.calm(cx));
            })
        });
        self.page = page;
        self.zoom = 1.;
        (self.selected, self.hovered, self.drag, self.message) = (None, None, None, None);
        self.suggest = None;
        self.stop_preview(cx);
        self.settle();
        self.draw_pages(cx);
        cx.emit(Ask::Moved);
        self.load_marks(cx);
        cx.notify();
    }

    /// 検索で見つけた所を出す。編集した後の文字から探す
    pub fn show_hit(&mut self, page: usize, nth: usize, query: &str, cx: &mut Context<Self>) {
        self.set_page(page, cx);
        self.found = None;
        let (path, state, query, revision) = (self.path.clone(), self.state.clone(), query.to_owned(), self.revision);
        cx.spawn(async move |this, cx| {
            let find = move || engine::run(move |e| e.preview_view(&path, &state, page)).ok()?.find(&query).ok()?.into_iter().nth(nth);
            let place = cx.background_executor().spawn(async move { find() }).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(place) = place.filter(|_| this.page == page && this.revision == revision) {
                    this.found = Some((page, place.areas));
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// 速くめくるのをやめた。普段の絵に描き直す
    fn calm(&mut self, cx: &mut Context<Self>) {
        self.rest = None;
        self.sheets.stop(self.page);
        self.draw_pages(cx);
    }

    // ------------------------------------------------------------ ページの絵

    fn want(&self, page: usize, zoom: f32) -> Want {
        let (p, o) = (self.pages[page], self.origin());
        let fit = self.fit(page) * self.factor;
        let scale = fit * zoom;
        let px = |v: f32| (v * self.factor).round() as i32;
        Want {
            scale,
            fit,
            visible: Area { x: -px(o.x), y: -px(o.y), w: px(self.view.width), h: px(self.view.height) },
            page: Area { x: 0, y: 0, w: (p.width * scale).ceil() as i32, h: (p.height * scale).ceil() as i32 },
        }
    }

    /// 足りない絵を、必要な順に1つずつ背景で描く
    pub fn draw_pages(&mut self, cx: &mut Context<Self>) {
        for image in self.sheets.discarded.drain(..) {
            cx.drop_image(image, None);
        }
        if !self.ready() || self.view.width <= SPACE || self.view.height <= SPACE {
            return;
        }
        self.load_pictures(cx);
        let want = self.want(self.page, self.zoom);
        self.sheets.swap_preview(&want);
        while !self.sheets.full()
            && let Some(job) = self.sheets.next(self.page, &want)
        {
            self.draw(job, cx);
        }
        while self.sheets.busy() < self.sheets.jobs_ahead()
            && let Some(page) = self.sheets.next_ahead(self.page, self.pages.len())
        {
            let want = self.want(page, 1.);
            let Some(job) = self.sheets.next_for(page, &want, true) else { break };
            self.draw(job, cx);
        }
    }

    fn draw(&mut self, job: Job, cx: &mut Context<Self>) {
        let path = self.path.clone();
        cx.spawn(async move |this, cx| {
            let (job, result) = cx
                .background_executor()
                .spawn(async move {
                    let page = match job.target {
                        Target::Page(page) => page,
                        Target::Preview(_) => 0,
                    };
                    let result = job.run(move |e| e.view(&path, page));
                    (job, result)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.sheets.put(this.page, job, result);
                this.draw_pages(cx);
                cx.notify();
            });
        })
        .detach();
    }

    // ------------------------------------------------------------ 貼った画像

    /// 今のページの画像の絵を用意し、ほかの絵は捨てる
    fn load_pictures(&mut self, cx: &mut Context<Self>) {
        let mut old = std::mem::take(&mut self.pictures);
        for p in self.state.images.iter().filter(|p| p.page == self.page) {
            let same = |s: &Shown| s.data.id() == p.data.id() && s.rotate == p.rotate;
            if self.pictures.iter().any(same) {
                continue;
            }
            if let Some(i) = old.iter().position(same) {
                self.pictures.push(old.swap_remove(i));
                continue;
            }
            let (data, rotate) = (p.data.clone(), p.rotate);
            self.pictures.push(Shown { data: data.clone(), rotate, image: None });
            cx.spawn(async move |this, cx| {
                let id = data.id();
                let task = cx.background_executor().spawn(async move { picture::screen(&data, rotate).and_then(to_texture) });
                let image = task.await;
                let _ = this.update(cx, |this, cx| {
                    match image {
                        Ok(image) => {
                            if let Some(s) = this.pictures.iter_mut().find(|s| s.data.id() == id && s.rotate == rotate) {
                                s.image = Some(image);
                            }
                        }
                        Err(e) => this.message = Some(format!("貼った画像を表示できませんでした: {e}").into()),
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        for image in old.into_iter().filter_map(|s| s.image) {
            cx.drop_image(image, None);
        }
    }

    pub fn picture(&self, p: &Picture) -> Option<Arc<RenderImage>> {
        self.pictures.iter().find(|s| s.data.id() == p.data.id() && s.rotate == p.rotate)?.image.clone()
    }

    /// 画像を`at`（ページ上の座標）を中心に貼る
    pub fn put_pictures(&mut self, paths: Vec<PathBuf>, at: Point<f32>, cx: &mut Context<Self>) {
        let page = self.page;
        self.message = Some("画像を読んでいます…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let task = cx.background_executor().spawn(async move { paths.iter().map(|p| picture::read(p)).collect::<Vec<_>>() });
            let read = task.await;
            let _ = this.update(cx, |this, cx| {
                this.message = None;
                if this.locked {
                    return cx.emit(Ask::Say("ページを組み立てている間は貼れません。もう一度落としてください".into()));
                }
                let info = this.pages[page];
                let (mut added, mut failed) = (Vec::new(), Vec::new());
                for loaded in read {
                    match loaded {
                        Ok(loaded) => {
                            let (w, h) = loaded.fit(info.width * PICTURE, info.height * PICTURE);
                            // 何枚もあるときは、下の画像が隠れないようにずらす
                            let step = added.len() as f32 * 15.;
                            let x = round2((at.x - w / 2. + step).clamp(0., info.width - w));
                            let y = round2((at.y - h / 2. + step).clamp(0., info.height - h));
                            let (x1, y1) = (round2(x + w), round2(y + h));
                            added.push(Picture { page, x0: x, y0: y, x1, y1, rotate: loaded.rotate, data: loaded.data });
                        }
                        Err(e) => failed.push(e.to_string()),
                    }
                }
                if !added.is_empty() {
                    // つかんでいる物の番号や、戻す先が変わらないようにする
                    this.drop_here(cx);
                    this.remember();
                    this.state.images.extend(added);
                    if this.page == page {
                        this.selected = Some(Item::Image(this.state.images.len() - 1));
                    }
                    this.changed(cx);
                }
                if !failed.is_empty() {
                    cx.emit(Ask::Say(failed.join("\n").into()));
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ------------------------------------------------------------ プレビュー

    pub fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        if self.preview_on {
            self.stop_preview(cx);
            self.message = None;
        } else {
            self.preview_on = true;
            self.refresh_preview(Duration::ZERO, cx);
        }
        self.draw_pages(cx);
        cx.notify();
    }

    fn stop_preview(&mut self, _: &mut Context<Self>) {
        self.preview_on = false;
        self.preview_task = None;
        self.baked.clear();
        self.sheets.clear_preview();
    }

    fn refresh_preview(&mut self, delay: Duration, cx: &mut Context<Self>) {
        if !self.preview_on {
            return;
        }
        self.preview_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let Ok((path, state, page)) = this.read_with(cx, |this, _| (this.path.clone(), this.state.clone(), this.page)) else {
                return;
            };
            let sent = state.clone();
            let view = cx
                .background_executor()
                .spawn(async move { engine::run(move |e| e.preview_view(&path, &sent, page)) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match view {
                    Ok(view) => {
                        this.preview_no += 1;
                        // 画面に出ている分と、これから出す分だけ覚えておく
                        let shown = this.sheets.shown(page).1;
                        this.baked.retain(|(no, _)| Some(*no) == shown);
                        this.baked.push((this.preview_no, state));
                        this.sheets.set_preview(this.preview_no, view);
                        this.draw_pages(cx);
                    }
                    Err(e) => this.message = Some(format!("プレビューできませんでした: {e}").into()),
                }
                cx.notify();
            });
        }));
    }

    /// 画面に出ているプレビューに反映済みの内容
    pub fn baked(&self) -> Option<&State> {
        let no = self.sheets.shown(self.page).1?;
        self.baked.iter().find(|(n, _)| *n == no).map(|(_, state)| state)
    }

    // ------------------------------------------------------------ 元からある文字

    /// 今の道具で選べる、ページに元からある物を調べる
    fn load_marks(&mut self, cx: &mut Context<Self>) {
        match self.tool {
            Tool::Edit => self.load_runs(cx),
            Tool::Length | Tool::Line => self.load_lines(cx),
            _ => {}
        }
    }

    pub fn load_runs(&mut self, cx: &mut Context<Self>) {
        let (page, path) = (self.page, self.path.clone());
        if !self.ready() || self.runs.contains_key(&page) {
            return;
        }
        let edits = self.state.edits.clone();
        cx.spawn(async move |this, cx| {
            let load = async move { engine::run(move |e| e.text_runs(&path, page, &edits)) };
            let runs = cx.background_executor().spawn(load).await;
            let _ = this.update(cx, |this, cx| {
                this.runs.insert(page, runs.map_err(|e| e.to_string()));
                cx.notify();
            });
        })
        .detach();
    }

    pub fn page_runs(&self) -> &[TextRun] {
        self.runs.get(&self.page).and_then(|r| r.as_ref().ok()).map_or(&[], |r| r)
    }

    /// その文字を直した内容の位置
    pub fn edit_of(&self, run: &TextRun) -> Option<usize> {
        self.state.edits.iter().position(|e| {
            e.page == self.page && e.old == run.text && (e.x - run.origin.x).hypot(e.y - run.origin.y) < 1.
        })
    }

    // ------------------------------------------------------------ 長さと縮尺

    fn load_lines(&mut self, cx: &mut Context<Self>) {
        let (page, path) = (self.page, self.path.clone());
        if !self.ready() || self.lines.contains_key(&page) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let load = async move { engine::run(move |e| e.lines(&path, page)) };
            let lines = cx.background_executor().spawn(load).await;
            let _ = this.update(cx, |this, cx| {
                this.lines.insert(page, lines.map_err(|e| e.to_string()));
                cx.notify();
            });
        })
        .detach();
    }

    pub fn page_lines(&self) -> Option<&Lines> {
        self.lines.get(&self.page)?.as_ref().ok()
    }

    /// 長さのある物の、端から端まで
    pub fn line_of(&self, item: Item) -> Option<Line> {
        match item {
            Item::Line(i) => self.page_lines()?.list().get(i).copied(),
            Item::Dim(i) => Some(self.state.dims[i].line.line()),
            Item::Arrow(i) => Some(self.state.arrows[i].line()),
            _ => None,
        }
    }

    /// 縮尺を決めるのに使える、選んでいる線の長さ（pt）
    pub fn measured(&self) -> Option<f64> {
        self.line_of(self.selected?).map(|line| line.length()).filter(|length| *length >= 1.)
    }

    /// 紙の上の長さ（pt）を、今の縮尺での実物の長さ（mm）で書く
    pub fn real_length(&self, points: f64) -> String {
        let scale = self.state.scale(self.page);
        ruler::show(ruler::real(points, self.pages[self.page].unit, scale), scale)
    }

    pub fn set_scale(&mut self, by: f64, all: bool, cx: &mut Context<Self>) {
        self.set_scale_of(self.page, by, all, cx);
    }

    /// `page`の縮尺を決める。`all`なら全部のページ
    pub fn set_scale_of(&mut self, page: usize, by: f64, all: bool, cx: &mut Context<Self>) {
        let before = self.state.clone();
        let pages = if all { 0..self.pages.len() } else { page..page + 1 };
        pages.for_each(|page| self.state.set_scale(page, by));
        self.suggest = None;
        if self.state != before {
            self.history.push(before);
            self.changed(cx);
        }
        cx.notify();
    }

    /// 選んだ線の実際の長さから、縮尺を決める。`error`は、書いた桁より下の分
    pub fn set_length(&mut self, points: f64, (mm, error): (f64, f64), all: bool, cx: &mut Context<Self>) {
        let unit = self.pages[self.page].unit;
        let Some((scale, common)) = ruler::decide_scale(points, unit, mm, error) else {
            return cx.emit(Ask::Say("長さが大きすぎるか小さすぎて、縮尺を決められません".into()));
        };
        self.set_scale(scale, all, cx);
        self.suggest = common.map(|by| (by, all));
        cx.emit(Ask::Say(format!("縮尺を {} にしました", ruler::scale_name(scale)).into()));
    }

    /// 閲覧の定規で測った長さを、寸法として足す
    pub fn add_dim(&mut self, page: usize, line: Line, cx: &mut Context<Self>) {
        let [x0, y0, x1, y1] = [line.from.x, line.from.y, line.to.x, line.to.y].map(round2);
        let color = Some(self.look.color.clone());
        self.remember();
        self.state.dims.push(Dim { line: Shape { page, x0, y0, x1, y1, color, width: self.look.width, round: false, plain: false, rings: Vec::new() }, size: self.look.size });
        self.changed(cx);
    }

    /// 図面の線の端や交点に合わせた位置。`keep`なら`from`から45度ごとの向きに限る
    pub fn snapped(&self, p: Point<f32>, from: Option<Point<f32>>, keep: bool) -> Point<f32> {
        let core = |p: Point<f32>| text_run::Point { x: p.x, y: p.y };
        let page = self.pages[self.page];
        let turned = from.filter(|_| keep).map(|from| reshape::swing(from, p, point(page.width, page.height), true));
        let along = from.zip(turned).map(|(from, to)| to - from).filter(|d| *d != point(0., 0.));
        let at = turned.unwrap_or(p);
        let found = self.page_lines().and_then(|lines| lines.snap(core(at), from.map(core), along.map(core), NEAR, self.scale()));
        found.map_or(at, |p| point(p.x, p.y))
    }

    // ------------------------------------------------------------ 編集

    pub fn remember(&mut self) {
        self.history.push(self.state.clone());
    }

    /// 内容を変えた後に呼ぶ
    pub fn changed(&mut self, cx: &mut Context<Self>) {
        self.revision += 1;
        (self.message, self.found, self.suggest) = (None, None, None);
        self.load_pictures(cx);
        self.schedule_save(cx);
        self.refresh_preview(Duration::from_millis(250), cx);
        cx.notify();
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        self.travel(History::undo, cx);
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        self.travel(History::redo, cx);
    }

    fn travel(&mut self, step: Step<State>, cx: &mut Context<Self>) {
        if self.drag.is_some() {
            return;
        }
        if let Some(state) = step(&mut self.history, self.state.clone()) {
            // レイヤーは戻さない
            self.state = State { groups: std::mem::take(&mut self.state.groups), ..state };
            self.selected = None;
            self.changed(cx);
        }
    }

    pub fn set_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        self.tool = tool;
        (self.hovered, self.message) = (None, None);
        // 画像を選んだままだと、画像の上に描けない
        if tool == Tool::Edit || matches!(self.selected, Some(Item::Run(_) | Item::Line(_) | Item::Image(_))) {
            self.selected = None;
        }
        // まとめて選んだままだと、縮尺の場所に合成のボタンが残る
        if tool == Tool::Length && self.picked().len() > 1 {
            self.selected = None;
        }
        self.load_marks(cx);
        if let (Tool::Region(mode), Some(Item::Region(i))) = (tool, self.selected)
            && self.state.regions[i].mode != mode
        {
            self.remember();
            self.state.regions[i].mode = mode;
            self.changed(cx);
        }
        cx.notify();
    }

    pub fn delete_selected(&mut self, cx: &mut Context<Self>) {
        if self.drag.is_some() {
            return;
        }
        let Some(item) = self.selected.filter(|item| !matches!(item, Item::Line(_))) else { return };
        if let Item::Run(i) = item {
            let Some(k) = self.page_runs().get(i).and_then(|r| self.edit_of(r)) else { return };
            self.remember();
            self.state.edits.remove(k);
        } else {
            let mut picked = self.picked();
            picked.sort_unstable();
            self.remember();
            match item {
                Item::Region(i) => drop(self.state.regions.remove(i)),
                Item::Box(_) => picked.iter().rev().for_each(|&i| drop(self.state.boxes.remove(i))),
                Item::Text(i) => drop(self.state.texts.remove(i)),
                Item::Arrow(i) => drop(self.state.arrows.remove(i)),
                Item::Image(i) => drop(self.state.images.remove(i)),
                Item::Dim(i) => drop(self.state.dims.remove(i)),
                Item::Run(_) | Item::Line(_) => {}
            }
            (self.selected, self.hovered) = (None, None);
        }
        self.changed(cx);
    }

    /// 選んだ物と同じ物を、少しずらして置く。続けて押すと、並べて増やせる
    pub fn duplicate(&mut self, cx: &mut Context<Self>) {
        if self.dialog.is_some() || self.drag.is_some() || !self.ready() || self.locked {
            return;
        }
        let page = self.pages[self.page];
        let before = self.state.clone();
        let items = self.moving(self.selected);
        let made = Self::twin(&mut self.state, &items, point(page.width, page.height));
        let Some((item, more)) = made.split_first() else {
            let why = if self.selected.is_some() { "元からある物は増やせません" } else { "増やす枠・文字・画像を選んでください" };
            return cx.emit(Ask::Say(why.into()));
        };
        self.history.push(before);
        self.select(*item, cx);
        self.also = more.iter().filter_map(|item| if let Item::Box(i) = item { Some(*i) } else { None }).collect();
        self.changed(cx);
    }

    /// 選んでいる枠と円。最初に選んだ物が先頭
    pub fn picked(&self) -> Vec<usize> {
        let Some(Item::Box(first)) = self.selected else { return Vec::new() };
        std::iter::once(first).chain(self.also.iter().copied()).collect()
    }

    /// `item`と一緒に動かす物
    fn moving(&self, item: Option<Item>) -> Vec<Item> {
        let picked = self.picked();
        match item {
            Some(Item::Box(i)) if picked.contains(&i) => picked.into_iter().map(Item::Box).collect(),
            _ => item.into_iter().collect(),
        }
    }

    /// 枠や円を、選んでいる物に足す。もう選んでいたら外す。1つも選んでいないときや、選んでいるのがそれだけなら何もしない
    pub fn pick_more(&mut self, i: usize, cx: &mut Context<Self>) -> bool {
        let mut picked = self.picked();
        if picked.is_empty() || picked == [i] {
            return false;
        }
        match picked.iter().position(|&k| k == i) {
            Some(at) => drop(picked.remove(at)),
            None => picked.push(i),
        }
        self.select(Item::Box(picked.remove(0)), cx);
        self.also = picked;
        true
    }

    /// 選んでいる図形を、1つの図形にする
    pub fn combine(&mut self, how: How, cx: &mut Context<Self>) {
        if self.drag.is_some() || !self.ready() || self.locked {
            return;
        }
        let mut picked = self.picked();
        let shapes: Vec<_> = picked.iter().map(|&i| &self.state.boxes[i]).collect();
        let made = match combine(&shapes, how) {
            Ok(made) => made,
            Err(why) => return cx.emit(Ask::Say(why.into())),
        };
        self.remember();
        picked.sort_unstable();
        picked.iter().rev().for_each(|&i| drop(self.state.boxes.remove(i)));
        self.state.boxes.insert(picked[0], made);
        self.select(Item::Box(picked[0]), cx);
        self.hovered = None;
        self.changed(cx);
    }

    /// 同じ物を足して、その番号を返す。紙の外に出るときは、反対へずらす
    fn twin(state: &mut State, items: &[Item], page: Point<f32>) -> Vec<Item> {
        fn copy<T: Clone>(all: &mut Vec<T>, i: usize) -> usize {
            all.push(all[i].clone());
            all.len() - 1
        }
        let mut copied = |item: &Item| Some(match *item {
            Item::Region(i) => (Item::Region(copy(&mut state.regions, i)), state.regions[i].x0.max(state.regions[i].x1), state.regions[i].y0.max(state.regions[i].y1)),
            Item::Box(i) => (Item::Box(copy(&mut state.boxes, i)), state.boxes[i].x0.max(state.boxes[i].x1), state.boxes[i].y0.max(state.boxes[i].y1)),
            Item::Arrow(i) => (Item::Arrow(copy(&mut state.arrows, i)), state.arrows[i].x0.max(state.arrows[i].x1), state.arrows[i].y0.max(state.arrows[i].y1)),
            Item::Image(i) => (Item::Image(copy(&mut state.images, i)), state.images[i].x1, state.images[i].y1),
            Item::Text(i) => (Item::Text(copy(&mut state.texts, i)), state.texts[i].x + state.texts[i].size, state.texts[i].y + state.texts[i].size),
            Item::Dim(i) => (Item::Dim(copy(&mut state.dims, i)), state.dims[i].line.x0.max(state.dims[i].line.x1), state.dims[i].line.y0.max(state.dims[i].line.y1)),
            Item::Run(_) | Item::Line(_) => return None,
        });
        let made: Vec<_> = items.iter().filter_map(&mut copied).collect();
        let (x, y) = made.iter().fold((0f32, 0f32), |(x, y), m| (x.max(m.1), y.max(m.2)));
        let step = |end: f32, limit: f32| if end + TWIN > limit { -TWIN } else { TWIN };
        let before = state.clone();
        let d = point(step(x, page.x), step(y, page.y));
        made.into_iter().map(|(item, ..)| item).inspect(|item| Self::move_item(state, &before, *item, d)).collect()
    }

    pub fn select(&mut self, item: Item, cx: &mut Context<Self>) {
        self.selected = Some(item);
        self.also.clear();
        // 選んだ物の見た目を、ツールバーに映す
        match item {
            Item::Text(i) => {
                let t = &self.state.texts[i];
                self.look.color = t.color.clone().unwrap_or_else(|| "#000000".into());
                self.look.bg = t.bg;
                self.look.size = t.size;
                self.show_size(cx);
            }
            Item::Box(i) | Item::Arrow(i) => {
                let shape = if matches!(item, Item::Box(_)) { &self.state.boxes[i] } else { &self.state.arrows[i] };
                self.look.color = shape.color.clone().unwrap_or_else(|| "#000000".into());
                self.look.width = shape.width;
            }
            Item::Dim(i) => {
                let d = &self.state.dims[i];
                self.look.color = d.line.color.clone().unwrap_or_else(|| "#000000".into());
                (self.look.width, self.look.size) = (d.line.width, d.size);
                self.show_size(cx);
            }
            Item::Region(_) | Item::Image(_) | Item::Run(_) | Item::Line(_) => {}
        }
        cx.notify();
    }

    /// つかんだ物を動かす。`before`は動かし始める前の内容
    pub fn move_item(state: &mut State, before: &State, item: Item, d: Point<f32>) {
        let shape = |to: &mut Shape, from: &Shape| {
            (to.x0, to.y0) = (shift(from.x0, d.x), shift(from.y0, d.y));
            (to.x1, to.y1) = (shift(from.x1, d.x), shift(from.y1, d.y));
        };
        match item {
            Item::Text(i) => {
                let from = &before.texts[i];
                (state.texts[i].x, state.texts[i].y) = (shift(from.x, d.x), shift(from.y, d.y));
            }
            Item::Box(i) => shape(&mut state.boxes[i], &before.boxes[i]),
            Item::Arrow(i) => shape(&mut state.arrows[i], &before.arrows[i]),
            Item::Dim(i) => shape(&mut state.dims[i].line, &before.dims[i].line),
            Item::Image(i) => {
                let (to, from) = (&mut state.images[i], &before.images[i]);
                (to.x0, to.y0) = (shift(from.x0, d.x), shift(from.y0, d.y));
                (to.x1, to.y1) = (shift(from.x1, d.x), shift(from.y1, d.y));
            }
            Item::Region(i) => {
                let (to, from) = (&mut state.regions[i], &before.regions[i]);
                (to.x0, to.y0) = (shift(from.x0, d.x), shift(from.y0, d.y));
                (to.x1, to.y1) = (shift(from.x1, d.x), shift(from.y1, d.y));
            }
            Item::Run(_) | Item::Line(_) => {}
        }
    }

    /// 選んでいる物のつまみ。画像は四隅、範囲と枠は隅と辺、矢印と寸法は両端
    pub fn grips(&self) -> Vec<Point<f32>> {
        let frame = |area: reshape::Area| {
            let (w, h) = ((area[2] - area[0]) * self.scale(), (area[3] - area[1]) * self.scale());
            let all = reshape::grips(area);
            // 小さい物は、辺のつまみを出すと隅がつかめない
            if w.min(h) < 36. { all[..4].to_vec() } else { all.to_vec() }
        };
        match self.selected {
            Some(Item::Image(i)) => corners(&self.state.images[i]).to_vec(),
            Some(Item::Region(i)) => {
                let r = &self.state.regions[i];
                frame(reshape::area(r.x0, r.y0, r.x1, r.y1))
            }
            // まとめて選んでいる間は、大きさは変えられない
            Some(Item::Box(i)) if self.picked().len() == 1 => {
                let b = &self.state.boxes[i];
                if let Some(corners) = b.triangle() {
                    return corners.map(|[x, y]| point(x, y)).to_vec();
                }
                frame(reshape::area(b.x0, b.y0, b.x1, b.y1))
            }
            Some(item @ (Item::Arrow(_) | Item::Dim(_))) => {
                self.line_of(item).map_or(Vec::new(), |l| [l.from, l.to].map(|p| point(p.x, p.y)).to_vec())
            }
            _ => Vec::new(),
        }
    }

    /// つまみを動かして、大きさを変える。`even`は比や向きをそろえる（Shift）ときの、正三角形に吸い付く近さ
    fn reshape(state: &mut State, before: &State, item: Item, grip: usize, d: Point<f32>, page: Point<f32>, even: Option<f32>) {
        let keep = even.is_some();
        let frame = |x0, y0, x1, y1| reshape::resize(reshape::area(x0, y0, x1, y1), grip, d, page, keep).map(round2);
        match item {
            Item::Image(i) => resize(&mut state.images[i], &before.images[i], grip, d),
            Item::Region(i) => {
                let (to, from) = (&mut state.regions[i], &before.regions[i]);
                [to.x0, to.y0, to.x1, to.y1] = frame(from.x0, from.y0, from.x1, from.y1);
            }
            Item::Box(i) => {
                let (to, from) = (&mut state.boxes[i], &before.boxes[i]);
                if let Some(corners) = from.triangle() {
                    let corners = corners.map(|[x, y]| point(x, y));
                    // つぶれる所では、その手前の形のままにする
                    if let Some(made) = triangle(from, reshape::corner(corners, grip, corners[grip] + d, page, even)) {
                        *to = made;
                    }
                    return;
                }
                [to.x0, to.y0, to.x1, to.y1] = frame(from.x0, from.y0, from.x1, from.y1);
            }
            Item::Arrow(i) => {
                let (to, from) = (&mut state.arrows[i], &before.arrows[i]);
                let (tail, head) = (point(from.x0, from.y0), point(from.x1, from.y1));
                if grip == 0 {
                    let p = reshape::swing(head, tail + d, page, keep).map(round2);
                    (to.x0, to.y0) = (p.x, p.y);
                } else {
                    let p = reshape::swing(tail, head + d, page, keep).map(round2);
                    (to.x1, to.y1) = (p.x, p.y);
                }
            }
            // 寸法は図面の線に吸い付かせるので、drag_to で決める
            Item::Dim(_) | Item::Text(_) | Item::Run(_) | Item::Line(_) => {}
        }
    }

    /// 測っている線の動かしている端を、`p`に合わせて決める
    fn measure_to(&self, p: Point<f32>, keep: bool) -> Option<Point<f32>> {
        match &self.drag {
            Some(Drag::New { from, .. }) if matches!(self.tool, Tool::Length | Tool::Line) => Some(self.snapped(p, Some(*from), keep)),
            Some(Drag::Move { item: item @ (Item::Dim(_) | Item::Arrow(_)), from, grip: Some(grip), before, .. }) => {
                let line = match *item {
                    Item::Dim(i) => &before.dims[i].line,
                    Item::Arrow(i) if before.arrows[i].plain => &before.arrows[i],
                    _ => return None,
                };
                let ends = [point(line.x0, line.y0), point(line.x1, line.y1)];
                let (fixed, end) = if *grip == 0 { (ends[1], ends[0]) } else { (ends[0], ends[1]) };
                Some(self.snapped(end + (p - *from), Some(fixed), keep))
            }
            _ => None,
        }
    }

    /// `keep`は、縦横の比や、矢印の向きをそろえる（Shift）
    pub fn drag_to(&mut self, p: Point<f32>, keep: bool, cx: &mut Context<Self>) {
        let page = self.pages[self.page];
        let near = NEAR / self.scale();
        let end = self.measure_to(p, keep);
        let moving = if let Some(Drag::Move { item, .. }) = &self.drag { self.moving(Some(*item)) } else { Vec::new() };
        match &mut self.drag {
            Some(Drag::New { from, to, .. }) => {
                *to = match self.tool {
                    Tool::Length | Tool::Line => end.unwrap_or(p),
                    Tool::Arrow | Tool::Triangle if keep => reshape::swing(*from, p, point(page.width, page.height), true),
                    _ if keep => reshape::square(*from, p),
                    _ => p,
                }
            }
            Some(Drag::Move { item, from, grip, before, moved }) => {
                let d = p - *from;
                if !*moved && d == point(0., 0.) {
                    return;
                }
                *moved = true;
                if let (Some(grip), Some(end)) = (*grip, end.map(|p| p.map(round2))) {
                    let line = match *item {
                        Item::Dim(i) => &mut self.state.dims[i].line,
                        Item::Arrow(i) => &mut self.state.arrows[i],
                        _ => return,
                    };
                    if grip == 0 {
                        (line.x0, line.y0) = (end.x, end.y);
                    } else {
                        (line.x1, line.y1) = (end.x, end.y);
                    }
                    return cx.notify();
                }
                match *grip {
                    Some(grip) => Self::reshape(&mut self.state, before, *item, grip, d, point(page.width, page.height), keep.then_some(near)),
                    None => moving.iter().for_each(|item| Self::move_item(&mut self.state, before, *item, d)),
                }
            }
            Some(Drag::Pan { .. }) | None => return,
        }
        cx.notify();
    }

    pub fn drop_here(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        let (mut from, mut to, place) = match self.drag.take() {
            Some(Drag::New { from, to, place }) => (from, to, place),
            Some(Drag::Move { before, moved: true, .. }) => {
                self.history.push(*before);
                return self.changed(cx);
            }
            _ => return,
        };
        let (page, s) = (self.page, self.scale());
        let sheet = point(self.pages[page].width, self.pages[page].height);
        let mut corners = reshape::on_side(from, to, sheet);
        let (dx, dy) = ((to.x - from.x) * s, (to.y - from.y) * s);
        // 小さすぎるものは、押しただけとみなす
        let big = if matches!(self.tool, Tool::Arrow | Tool::Line | Tool::Length | Tool::Triangle) { dx.hypot(dy) > 8. } else { dx.abs() > 3. && dy.abs() > 3. };
        if !big && self.tool == Tool::Length {
            // 押したときに選んだ線を、そのまま選んでおく
            return;
        }
        if !big {
            // 描く道具では、画像の上でも描き始められる。押しただけなら画像を選ぶ
            self.selected = self.picture_at(from).map(Item::Image);
            let click = dx.abs().max(dy.abs()) <= 3. && matches!(self.tool, Tool::Box | Tool::Round | Tool::Triangle);
            if !click || !place || self.selected.is_some() {
                return;
            }
            corners = reshape::regular(from, sheet);
            let [x0, y0, x1, y1] = reshape::placed(from, sheet);
            (from, to) = (point(x0, y0), point(x1, y1));
        }
        let (a, b) = (from.map(round2), to.map(round2));
        let (lo, hi) = (point(a.x.min(b.x), a.y.min(b.y)), point(a.x.max(b.x), a.y.max(b.y)));
        let shape = |a: Point<f32>, b: Point<f32>, look: &Look| Shape {
            page,
            x0: a.x,
            y0: a.y,
            x1: b.x,
            y1: b.y,
            color: Some(look.color.clone()),
            width: look.width,
            round: self.tool == Tool::Round,
            plain: self.tool == Tool::Line,
            rings: Vec::new(),
        };
        match self.tool {
            Tool::Region(mode) => {
                self.remember();
                let group = self.state.groups.get(self.group).map(|g| g.name.clone());
                self.state.regions.push(Region { page, x0: lo.x, y0: lo.y, x1: hi.x, y1: hi.y, mode, group });
                self.selected = Some(Item::Region(self.state.regions.len() - 1));
            }
            Tool::Box | Tool::Round | Tool::Triangle => {
                let mut made = shape(lo, hi, &self.look);
                if self.tool == Tool::Triangle {
                    let Some(three) = triangle(&made, corners) else { return };
                    made = three;
                }
                self.remember();
                self.state.boxes.push(made);
                self.selected = Some(Item::Box(self.state.boxes.len() - 1));
                self.also.clear();
            }
            Tool::Arrow | Tool::Line => {
                let made = shape(a, b, &self.look);
                self.remember();
                self.state.arrows.push(made);
                self.selected = Some(Item::Arrow(self.state.arrows.len() - 1));
            }
            Tool::Length => {
                let made = Dim { line: shape(a, b, &self.look), size: self.look.size };
                self.remember();
                self.state.dims.push(made);
                self.selected = Some(Item::Dim(self.state.dims.len() - 1));
            }
            Tool::Edit | Tool::Text => return,
        }
        self.changed(cx);
    }

    /// 文字を置く。空にしたら消す
    pub fn put_text(&mut self, index: Option<usize>, text: Text, cx: &mut Context<Self>) {
        if text.text.is_empty() {
            if let Some(i) = index {
                self.remember();
                self.state.texts.remove(i);
                self.selected = None;
                self.changed(cx);
            }
            return;
        }
        self.remember();
        let i = index.unwrap_or(self.state.texts.len());
        if index.is_some() {
            self.state.texts[i] = text;
        } else {
            self.state.texts.push(text);
        }
        self.select(Item::Text(i), cx);
        self.changed(cx);
    }

    /// ツールバーで変えた見た目を、選んでいる物にも反映する
    pub fn set_look(&mut self, look: Look, cx: &mut Context<Self>) {
        self.look = look;
        self.show_size(cx);
        let mut state = self.state.clone();
        let picked = self.picked();
        match self.selected {
            Some(Item::Text(i)) => {
                let t = &mut state.texts[i];
                (t.size, t.color, t.bg) = (self.look.size, Some(self.look.color.clone()), self.look.bg);
            }
            Some(Item::Box(_)) => {
                for i in picked {
                    (state.boxes[i].color, state.boxes[i].width) = (Some(self.look.color.clone()), self.look.width);
                }
            }
            Some(Item::Arrow(i)) => {
                (state.arrows[i].color, state.arrows[i].width) = (Some(self.look.color.clone()), self.look.width)
            }
            Some(Item::Dim(i)) => {
                let d = &mut state.dims[i];
                (d.line.color, d.line.width, d.size) = (Some(self.look.color.clone()), self.look.width, self.look.size);
            }
            _ => {}
        }
        if state != self.state {
            let before = std::mem::replace(&mut self.state, state);
            self.history.push(before);
            self.changed(cx);
        }
        cx.notify();
    }

    fn show_size(&self, cx: &mut Context<Self>) {
        let size = self.look.size.to_string();
        self.size_input.update(cx, |input, cx| input.set_text(&size, cx));
    }

    fn read_size(&mut self, cx: &mut Context<Self>) {
        let size = parse_size(self.size_input.read(cx).text()).unwrap_or(self.look.size);
        if size == self.look.size {
            self.show_size(cx);
        } else {
            self.set_look(Look { size, ..self.look.clone() }, cx);
        }
    }

    // ------------------------------------------------------------ レイヤー

    pub fn add_group(&mut self, name: &str, cx: &mut Context<Self>) {
        if let Some(i) = self.state.groups.iter().position(|g| g.name == name) {
            self.group = i;
        } else {
            let color = theme::PALETTE[self.state.groups.len() % 7].into();
            self.state.groups.push(itosiki_core::edit::Group { name: name.into(), color, on: true });
            self.group = self.state.groups.len() - 1;
            self.changed(cx);
        }
    }

    pub fn rename_group(&mut self, i: usize, name: &str, cx: &mut Context<Self>) {
        if self.state.groups[i].name == name {
            return;
        }
        if self.state.groups.iter().any(|g| g.name == name) {
            self.message = Some(format!("「{name}」はすでにあります").into());
            return;
        }
        let old = std::mem::replace(&mut self.state.groups[i].name, name.into());
        // 元に戻したときにレイヤーが外れないよう、履歴の中も直す
        for state in self.history.iter_mut().chain([&mut self.state]) {
            for region in state.regions.iter_mut().filter(|r| r.group.as_ref() == Some(&old)) {
                region.group = Some(name.into());
            }
        }
        self.changed(cx);
    }

    // ------------------------------------------------------------ 作業内容の保存

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            let _ = this.update(cx, Self::save_work);
        }));
    }

    /// 保存は1つずつ行う。古い内容が後から書かれるのを防ぐため
    fn save_work(&mut self, cx: &mut Context<Self>) {
        if self.saving || self.saved == self.revision {
            return;
        }
        self.saving = true;
        let (path, state, revision) = (self.path.clone(), self.state.clone(), self.revision);
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { workfile::save(&path, &state) }).await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(()) => {
                        this.saved = this.saved.max(revision);
                        this.save_work(cx);
                    }
                    Err(e) => this.message = Some(format!("作業内容を残せませんでした: {e}").into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 未保存の分をすぐに保存する
    pub fn flush(&mut self) -> itosiki_core::Result<()> {
        if self.saved != self.revision {
            workfile::save(&self.path, &self.state)?;
            self.saved = self.revision;
        }
        Ok(())
    }
}

/// 画像の四隅。左上から右回り
/// 3つの頂点から三角を作る。色と太さは`look`のもの。つぶれていれば`None`
pub fn triangle(look: &Shape, corners: reshape::Corners) -> Option<Shape> {
    let corners = corners.map(|p| p.map(round2));
    if reshape::is_open(corners) { look.with_rings(&[corners.map(|p| [p.x, p.y]).to_vec()]) } else { None }
}

fn corners(p: &Picture) -> [Point<f32>; 4] {
    [point(p.x0, p.y0), point(p.x1, p.y0), point(p.x1, p.y1), point(p.x0, p.y1)]
}

/// つかんだ角を`d`だけ動かす。縦横の比は変えず、向かいの角は動かさない
fn resize(to: &mut Picture, from: &Picture, grip: usize, d: Point<f32>) {
    let (corner, fixed) = (corners(from)[grip], corners(from)[(grip + 2) % 4]);
    let side = corner - fixed;
    let least = PICTURE_LEAST / side.x.abs().min(side.y.abs()).max(0.01);
    let scale = 1. + (d.x * side.x + d.y * side.y) / (side.x * side.x + side.y * side.y).max(0.01);
    let moved = fixed + side * scale.max(least.min(1.));
    (to.x0, to.x1) = (round2(moved.x.min(fixed.x)), round2(moved.x.max(fixed.x)));
    (to.y0, to.y1) = (round2(moved.y.min(fixed.y)), round2(moved.y.max(fixed.y)));
}

impl EventEmitter<Ask> for Editor {}

impl Focusable for Editor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

pub fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.to_string_lossy().into(), |n| n.to_string_lossy().into())
}

/// 全角の数字を半角にする
pub fn half_width(text: &str) -> String {
    let half = |c| match c {
        '０'..='９' => char::from(b'0' + (c as u32 - '０' as u32) as u8),
        '．' => '.',
        c => c,
    };
    text.trim().chars().map(half).collect()
}

pub fn parse_size(text: &str) -> Option<f32> {
    let size = half_width(text).parse::<f32>().ok().filter(|v| v.is_finite())?;
    Some(round2(size.clamp(*SIZES.start(), *SIZES.end())))
}

pub fn show_error(title: &str, detail: &str, window: &mut Window, cx: &mut App) {
    // 答えは1つしかないので待たない
    drop(ask(PromptLevel::Critical, title, detail, &["OK"], window, cx));
}

/// 選んでもらう窓を出し、選んだものの番号を返す。Escと✕は、1つ目の「戻る」などと同じ
pub fn ask(level: PromptLevel, title: &str, detail: &str, answers: &[&str], window: &mut Window, cx: &mut App) -> impl Future<Output = usize> + use<> {
    let answer = window.prompt(level, title, Some(detail), &buttons(answers), cx);
    async move { answer.await.unwrap_or(0) }
}

/// WindowsではCancelのボタンが無いと、Escと✕が効かない
fn buttons(answers: &[&str]) -> Vec<PromptButton> {
    let label = |(i, text): (usize, &&str)| match i {
        0 => PromptButton::cancel(text.to_string()),
        _ => PromptButton::new(text.to_string()),
    };
    answers.iter().enumerate().map(label).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    // gpui::* にも test があるので、標準の物を選ぶ
    use std::prelude::v1::test;

    #[test]
    fn the_first_answer_works_with_escape() {
        let made = buttons(&["戻る", "削除"]);
        assert_eq!(made.iter().map(|b| (b.label().as_ref(), b.is_cancel())).collect::<Vec<_>>(), [("戻る", true), ("削除", false)]);
    }

    #[test]
    fn a_twin_is_the_same_but_a_little_away() {
        let made = Shape { page: 3, x0: 90., y0: 80., x1: 10., y1: 20., color: Some("#ff0000".into()), width: 2., round: false, plain: false, rings: Vec::new() };
        let mut state = State { arrows: vec![made.clone()], ..Default::default() };
        let twin = |state: &mut State, i| Editor::twin(state, &[Item::Arrow(i)], point(200., 100.));
        assert_eq!(twin(&mut state, 0), [Item::Arrow(1)]);
        // 向きと見た目はそのまま
        assert_eq!(state.arrows, [made.clone(), Shape { x0: 102., y0: 92., x1: 22., y1: 32., ..made.clone() }]);
        // 下にはみ出すので、上へずらす
        assert_eq!(twin(&mut state, 1), [Item::Arrow(2)]);
        assert_eq!(state.arrows[2], Shape { x0: 114., y0: 80., x1: 34., y1: 20., ..made });
        assert_eq!(Editor::twin(&mut state, &[Item::Run(0)], point(200., 100.)), []);
        // まとめて増やすときは、並びを保つ
        let twins = Editor::twin(&mut state, &[Item::Arrow(0), Item::Arrow(2)], point(110., 200.));
        assert_eq!((twins, state.arrows[3].x0, state.arrows[4].x0), (vec![Item::Arrow(3), Item::Arrow(4)], 78., 102.));
    }

    #[test]
    fn pictures_keep_their_shape_when_resized() {
        let from = Picture { x0: 100., y0: 100., x1: 200., y1: 150., ..Default::default() };
        let resized = |grip, x, y| {
            let mut to = from.clone();
            resize(&mut to, &from, grip, point(x, y));
            (to.x0, to.y0, to.x1, to.y1)
        };
        assert_eq!(resized(2, 100., 50.), (100., 100., 300., 200.));
        assert_eq!(resized(0, 50., 25.), (150., 125., 200., 150.));
        assert_eq!(resized(1, 100., -50.), (100., 50., 300., 150.));
        // 裏返るほど動かしても、小さくなるだけ
        assert_eq!(resized(2, -500., -500.), (100., 100., 116., 108.));
    }
}
