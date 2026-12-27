//! 閲覧。全ページを縦に続けて見せる。
//!
//! 位置は「文書の先頭からの長さ（pt）」で持ち、倍率は全ページ共通にする。見えているページを先に描き、
//! そろってから前後を先読みする。

use crate::canvas::shape;
use crate::grid::Grid;
use crate::menu::Menu;
use crate::pace::QUICK;
use crate::pages::{Area, JOBS, Job, Pages, Target, Want};
use crate::tab::Ask;
use crate::theme::{self, button, tip};
use gpui::{prelude::*, *};
use itosiki_core::document::{Figure, PageInfo};
use itosiki_core::edit::State;
use itosiki_core::engine::Engine;
use itosiki_core::places;
use itosiki_core::search::{Place, Spot};
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;

mod figures;
mod links;
mod ruler;
mod select;
mod table;

pub use links::Aim;
use links::Links;
use ruler::Ruler;
use select::{Grain, Pick};
use table::Picker;
use itosiki_core::table::Axis;

/// 先読みするページ数と、絵を残しておくページ数（前後それぞれ）
const AHEAD: usize = 6;
const KEEP: usize = 12;
const ZOOM: std::ops::RangeInclusive<f32> = 0.2..=8.;
/// 幅に合わせたときの、1ptあたりの画面の単位の上限
const WIDEST: f32 = 1.75;
/// ページのすき間（pt）と、左右の余白
const GAP: f64 = 12.;
const SIDE: f32 = 28.;
/// これより大きい絵は、見えている範囲だけを描く（画素数）
const WHOLE: f32 = 8e6;
/// スクロールバーのつかめる幅と、つまみの最小の長さ
const BAR: f32 = 14.;
const THUMB: f32 = 40.;
/// 検索中は、スクロールバーの代わりに、全ページを縦に縮めた帯を出す。その幅と、変えられる範囲
const MAP: f32 = 40.;
const MAPS: std::ops::RangeInclusive<f32> = 20. ..=260.;
/// 帯の左端で、幅を変えるためにつかめる範囲（左右それぞれ）
const GRIP: f32 = 5.;
/// 今見ている範囲の、帯での最小の長さ
const HERE: f32 = 8.;
/// 帯でこれより近い一致は、カーソルを当てたことにする
const NEAR: f32 = 8.;
/// 帯に当てたときに出す拡大の大きさと、1ptあたりの画面の単位
const LENS: Size<f32> = Size { width: 460., height: 240. };
const LENS_SCALE: f32 = 1.2;

/// 検索で一致した所の色。行を薄く、文字を濃く塗り、選んでいる一致は行の左にも印を付ける
const ROW: u32 = 0xffdf5a;
const MARK: u32 = 0xffb020;
const PICKED: u32 = 0xff6a1a;

/// 帯の幅。どのPDFでも同じにする
struct MapWidth(f32);

impl Global for MapWidth {}

enum Drag {
    Pan { from: Point<Pixels>, top: f64, left: f32 },
    /// 文字を選んでいる
    Select { grain: Grain, at: Point<f32> },
    /// リンク（ページ、その中の番号）を押した所。ここから動かすと、文字を選ぶか表示を動かす
    Link { link: (usize, usize), from: Point<Pixels> },
    /// 定規で測っている。`start`はページの中の位置（pt）、`from`は押した所
    Measure { page: usize, start: Point<f32>, from: Point<f32>, moved: bool },
    /// 表を囲んでいる
    Frame { page: usize, start: Point<f32> },
    /// 選んだ表の区切りを動かしている
    Border,
    /// つまみの上端からつかんだ所まで
    Bar(f32),
    /// 帯の一致を押した所。ここから動かすと`Bar`になる
    Spot(f32),
    /// 帯の左端。幅を変える
    Edge,
}

/// 絵の使い道
#[derive(Clone, Copy, PartialEq)]
enum For {
    Sheet,
    /// 帯に当てたときの拡大
    Lens,
    /// リンクの行き先の小窓
    Peep,
}

/// ページの並び。長さはpt
struct Layout {
    tops: Vec<f64>,
    total: f64,
    widest: f32,
}

impl Layout {
    fn new(pages: &[PageInfo]) -> Self {
        let mut at = GAP;
        let mut tops = Vec::with_capacity(pages.len());
        for page in pages {
            tops.push(at);
            at += f64::from(page.height) + GAP;
        }
        Self { tops, total: at, widest: pages.iter().map(|p| p.width).fold(1., f32::max) }
    }

    /// `y`にあるページ。すき間なら手前のページ
    fn page_at(&self, y: f64) -> usize {
        self.tops.partition_point(|top| *top <= y).saturating_sub(1)
    }

    fn pages_in(&self, from: f64, to: f64) -> Range<usize> {
        self.page_at(from)..self.tops.partition_point(|top| *top < to)
    }
}

pub struct Viewer {
    path: PathBuf,
    pages: Vec<PageInfo>,
    layout: Layout,
    /// 今見ているページ
    pub page: usize,
    pub zoom: f32,
    /// 画面の上端の位置（pt）と、横にずらした量（画面の単位）
    top: f64,
    left: f32,
    view: Size<f32>,
    corner: Point<Pixels>,
    factor: f32,
    drag: Option<Drag>,
    sheets: Pages,
    /// 速くめくるのをやめたか見張る
    rest: Option<Task<()>>,
    /// 右の一覧。描けるまでの間、小さい絵を借りる
    grid: Option<WeakEntity<Grid>>,
    /// ページごとの編集内容
    edits: BTreeMap<usize, State>,
    /// 検索中の文字（そろえた形）と、見つかった場所
    query: String,
    places: HashMap<usize, Option<Vec<Place>>>,
    /// 選んでいる一致（ページ、その中の番号）と、そこへ移動するのを待っているか
    hit: Option<(usize, usize)>,
    seek: bool,
    /// 一致した所の全部。`at`はページの高さに対する割合に直してある
    spots: Vec<Spot>,
    /// 帯で印を付ける高さ。重なる分は1つにまとめる
    marks: Vec<f32>,
    /// 帯に当てているカーソルの高さと、拡大して見せるページの絵
    peek: Option<f32>,
    lens: Pages,
    /// 帯の幅と、その左端にカーソルがあるか
    map: f32,
    edging: bool,
    links: Links,
    /// 選んでいる文字と、画面の外まで選ぶときに送るもの
    pick: Option<Pick>,
    roll: Option<Task<()>>,
    /// 選んでいる画像と、そのページ
    figure: Option<(usize, Figure)>,
    menu: Option<Entity<Menu>>,
    ruler: Ruler,
    table: Picker,
    /// カーソルが文字の上にあるか
    on_text: bool,
    pub focus: FocusHandle,
}

impl EventEmitter<Ask> for Viewer {}

impl Viewer {
    pub fn new(path: PathBuf, pages: Vec<PageInfo>, edits: BTreeMap<usize, State>, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            let images = this.sheets.clear().into_iter().chain(this.lens.clear()).chain(this.links.peep.clear());
            images.for_each(|image| cx.drop_image(image, None));
        })
        .detach();
        Self {
            path,
            layout: Layout::new(&pages),
            pages,
            page: 0,
            zoom: 1.,
            top: 0.,
            left: 0.,
            view: size(0., 0.),
            corner: point(px(0.), px(0.)),
            factor: 1.,
            drag: None,
            sheets: Pages::new(AHEAD, KEEP),
            rest: None,
            grid: None,
            edits,
            query: String::new(),
            places: HashMap::new(),
            hit: None,
            seek: false,
            spots: Vec::new(),
            marks: Vec::new(),
            peek: None,
            lens: Pages::new(0, 2),
            map: MAP,
            edging: false,
            links: Links::new(),
            pick: None,
            roll: None,
            figure: None,
            menu: None,
            ruler: Ruler::default(),
            table: Picker::default(),
            on_text: false,
            focus: cx.focus_handle(),
        }
    }

    /// 作り直した画面に、倍率・検索・描いた絵を引き継ぐ。`from`は各ページが前は何番目だったか。
    /// 今見せている画面なら、表示の位置もそのままにできるよう大きさも引き継ぐ
    pub fn follow(&mut self, old: &mut Self, from: &[Option<usize>], seen: bool) {
        (self.zoom, self.query, self.left) = (old.zoom, old.query.clone(), old.left);
        if seen {
            (self.view, self.factor, self.corner) = (old.view, old.factor, old.corner);
        }
        self.sheets.follow(&mut old.sheets, from);
        self.links.follow(&mut old.links, from);
        self.ruler.copy_from(&old.ruler);
    }

    /// 同じPDFを隣にもう1つ出すときに、検索と印刷上の番号を写す
    pub fn copy_from(&mut self, other: &Self) {
        (self.query, self.spots, self.map) = (other.query.clone(), other.spots.clone(), other.map);
        self.links.copy_from(&other.links);
        self.ruler.copy_from(&other.ruler);
        self.grid = other.grid.clone();
    }

    /// 今のページの先頭から、画面の上端までの長さ（pt）
    pub fn offset(&self) -> f64 {
        self.top - self.layout.tops[self.page]
    }

    /// 今の所。`land`に渡すと、同じ所へ戻る
    pub fn spot(&self) -> places::Spot {
        places::Spot { page: self.page, top: (self.offset() + GAP) as f32 }
    }

    /// `page`の、先頭から`offset`の所を画面の上端にする
    pub fn go_to_offset(&mut self, page: usize, offset: f64, cx: &mut Context<Self>) {
        if self.view.width == 0. {
            return self.go_to(page, cx);
        }
        self.top = self.layout.tops[page] + offset;
        self.moved(cx);
    }

    // ------------------------------------------------------------ 位置と倍率

    /// 本文に使える幅。帯の下にページが隠れないようにする
    fn room(&self) -> f32 {
        if self.has_map() { self.view.width - (self.map_width() - BAR).max(0.) } else { self.view.width }
    }

    /// 帯の幅。狭い窓では、本文が見えなくならないようにする
    fn map_width(&self) -> f32 {
        self.map.min((self.view.width * 0.4).max(*MAPS.start()))
    }

    /// 1ptあたりの画面の単位
    fn scale(&self) -> f32 {
        ((self.room() - SIDE * 2.) / self.layout.widest).clamp(0.05, WIDEST) * self.zoom
    }

    /// 画面に入る長さ（pt）
    fn span(&self) -> f64 {
        f64::from(self.view.height / self.scale())
    }

    fn settle(&mut self) {
        self.top = self.top.clamp(0., (self.layout.total - self.span()).max(0.));
        let over = ((self.layout.widest * self.scale() + SIDE * 2. - self.room()) / 2.).max(0.);
        self.left = self.left.clamp(-over, over);
    }

    /// 位置が変わった後に呼ぶ
    fn moved(&mut self, cx: &mut Context<Self>) {
        self.settle();
        let end = self.top + self.span() >= self.layout.total - 1. && self.top > 0.;
        let page = if end { self.pages.len() - 1 } else { self.layout.page_at(self.top + self.span() * 0.35) };
        self.turned(page, cx);
    }

    fn turned(&mut self, page: usize, cx: &mut Context<Self>) {
        if page != self.page {
            self.sheets.turned(self.page, page);
            self.page = page;
            self.rest = self.sheets.fast().then(|| {
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(QUICK).await;
                    let _ = this.update(cx, |this, cx| this.calm(cx));
                })
            });
            cx.emit(Ask::Moved);
        }
        self.places.retain(|p, _| p.abs_diff(page) <= KEEP);
        self.links.keep_near(page);
        self.ruler.leave(page);
        self.hover(None, cx);
        self.draw_pages(cx);
        cx.notify();
    }

    /// 速くめくるのをやめた。普段の絵に描き直す
    fn calm(&mut self, cx: &mut Context<Self>) {
        self.rest = None;
        if self.sheets.fast() {
            self.sheets.stop(self.page);
            self.draw_pages(cx);
            cx.emit(Ask::Moved);
        }
    }

    /// 描くのが追いつかないほど速くめくっている
    pub fn behind(&self) -> bool {
        self.sheets.behind()
    }

    pub fn borrow_from(&mut self, grid: &Entity<Grid>) {
        self.grid = Some(grid.downgrade());
    }

    pub fn go_to(&mut self, page: usize, cx: &mut Context<Self>) {
        let page = page.min(self.pages.len().saturating_sub(1));
        self.top = self.layout.tops[page] - GAP / 2.;
        self.seek = false;
        self.settle();
        self.turned(page, cx);
    }

    fn scroll(&mut self, x: f32, y: f32, cx: &mut Context<Self>) {
        self.top -= f64::from(y / self.scale());
        self.left += x;
        self.seek = false;
        self.links.rest();
        self.moved(cx);
    }

    /// `at`（画面上の位置）を動かさずに倍率を変える
    fn zoom_at(&mut self, zoom: f32, at: Option<Point<f32>>, cx: &mut Context<Self>) {
        let at = at.unwrap_or(point(self.room() / 2., self.view.height / 2.));
        let before = self.scale();
        self.zoom = zoom.clamp(*ZOOM.start(), *ZOOM.end());
        let after = self.scale();
        self.top += f64::from(at.y / before) - f64::from(at.y / after);
        let x = at.x - self.room() / 2.;
        self.left = x - (x - self.left) * after / before;
        self.moved(cx);
    }

    /// 今のページ全体が入る倍率にする
    fn fit_page(&mut self, cx: &mut Context<Self>) {
        let height = self.pages[self.page].height + GAP as f32;
        let page = self.page;
        self.zoom = (self.zoom * self.view.height / (height * self.scale())).clamp(*ZOOM.start(), *ZOOM.end());
        self.go_to(page, cx);
    }

    fn set_view(&mut self, view: Size<f32>, factor: f32, cx: &mut Context<Self>) {
        if (view, factor) != (self.view, self.factor) {
            let first = self.view.width == 0.;
            (self.view, self.factor) = (view, factor);
            self.mark_map();
            if first {
                self.arrive(cx);
            } else {
                self.moved(cx);
            }
        }
    }

    /// ページの場所（画面の左上から）。にじまないよう画素にそろえる
    fn place(&self, page: usize) -> Bounds<f32> {
        let (s, info) = (self.scale(), self.pages[page]);
        let snap = |v: f32| (v * self.factor).round() / self.factor;
        Bounds {
            origin: point(
                snap(self.room() / 2. + self.left - info.width * s / 2.),
                snap(((self.layout.tops[page] - self.top) * f64::from(s)) as f32),
            ),
            size: size(info.width * s, info.height * s),
        }
    }

    fn visible(&self) -> Range<usize> {
        self.layout.pages_in(self.top, self.top + self.span())
    }

    // ------------------------------------------------------------ ページの絵

    fn want(&self, page: usize, seen: bool) -> Want {
        let width = if seen { self.view.width } else { 0. };
        self.want_in(page, self.place(page), self.scale(), size(width, self.view.height))
    }

    /// `view`の大きさの画面の、`place`にページを出すのに要る絵
    fn want_in(&self, page: usize, place: Bounds<f32>, scale: f32, view: Size<f32>) -> Want {
        let (info, scale) = (self.pages[page], scale * self.factor);
        let px = |v: f32| (v * self.factor).round() as i32;
        Want {
            scale,
            fit: (WHOLE / (info.width * info.height)).sqrt(),
            visible: Area { x: -px(place.origin.x), y: -px(place.origin.y), w: px(view.width), h: px(view.height) },
            page: Area { x: 0, y: 0, w: (info.width * scale).ceil() as i32, h: (info.height * scale).ceil() as i32 },
        }
    }

    fn draw_pages(&mut self, cx: &mut Context<Self>) {
        for image in self.sheets.discarded.drain(..).chain(self.lens.discarded.drain(..)) {
            cx.drop_image(image, None);
        }
        if self.view.width <= SIDE * 2. || self.view.height <= 0. {
            return;
        }
        // 今のページから近い順に描く
        let mut seen: Vec<_> = self.visible().collect();
        seen.sort_by_key(|p| p.abs_diff(self.page));
        for &page in &seen {
            while self.sheets.busy() < JOBS {
                let want = self.want(page, true);
                let Some(job) = self.sheets.next_for(page, &want, false) else { break };
                self.draw(job, For::Sheet, cx);
            }
            self.find_places(page, cx);
            self.read_page(page, cx);
            self.read_lines(page, cx);
        }
        while self.sheets.busy() < self.sheets.jobs_ahead()
            && let Some(page) = self.sheets.next_ahead(self.page, self.pages.len())
        {
            let want = self.want(page, false);
            let Some(job) = self.sheets.next_for(page, &want, true) else { break };
            self.draw(job, For::Sheet, cx);
        }
    }

    fn draw(&mut self, job: Job, to: For, cx: &mut Context<Self>) {
        let Target::Page(page) = job.target else { return };
        let (path, edits) = (self.path.clone(), self.edits.get(&page).cloned());
        cx.spawn(async move |this, cx| {
            let load = move |e: &mut Engine| links::view_of(e, &path, edits.as_ref(), page);
            let (job, result) = cx
                .background_executor()
                .spawn(async move {
                    let result = job.run(load);
                    (job, result)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                // 先へ動いていたら、離れたページの絵は使わない
                match to {
                    For::Sheet => {
                        this.sheets.put(this.page, job, result);
                        this.draw_pages(cx);
                    }
                    For::Lens => {
                        let page = this.peeked().map_or(this.page, |(page, ..)| page);
                        this.lens.put(page, job, result);
                        this.draw_lens(cx);
                    }
                    For::Peep => {
                        this.links.peep.put(this.peep_page(), job, result);
                        this.draw_peep(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 編集画面での変更を映す
    pub fn set_edits(&mut self, edits: BTreeMap<usize, State>, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.edits, edits);
        for page in (0..self.pages.len()).filter(|p| old.get(p) != self.edits.get(p)) {
            self.sheets.renew(page);
            self.lens.renew(page);
            self.places.remove(&page);
            self.links.forget(page);
            self.figure.take_if(|(p, _)| *p == page);
        }
        self.draw_pages(cx);
        cx.notify();
    }

    // ------------------------------------------------------------ 検索した文字

    pub fn search(&mut self, query: &str, cx: &mut Context<Self>) {
        if self.query != query {
            self.query = query.into();
            self.places.clear();
            (self.hit, self.seek) = (None, false);
            if query.is_empty() {
                (self.spots, self.marks, self.peek) = Default::default();
            }
            self.draw_pages(cx);
            cx.notify();
        }
    }

    /// 一致した所を見せる。場所が分かるまでは、そのページの先頭を出しておく
    pub fn show_hit(&mut self, page: usize, nth: usize, cx: &mut Context<Self>) {
        self.hit = Some((page, nth));
        self.aim(None, cx);
        self.leave(true);
        if !self.visible().contains(&page) {
            self.go_to(page, cx);
        }
        self.seek = true;
        self.seek_hit(cx);
        self.draw_pages(cx);
        cx.notify();
    }

    fn seek_hit(&mut self, cx: &mut Context<Self>) {
        let Some((page, nth)) = self.hit.filter(|_| self.seek) else { return };
        let Some(Some(places)) = self.places.get(&page) else { return };
        self.seek = false;
        let Some(area) = places.get(nth).and_then(|place| place.areas.first()).copied() else { return };
        let y = self.layout.tops[page] + f64::from(area[1]);
        let margin = self.span() * 0.12;
        if y < self.top + margin || y > self.top + self.span() - margin * 2. {
            self.top = y - self.span() * 0.35;
        }
        let x = self.place(page).origin.x + area[0] * self.scale();
        if !(20. ..self.room() - 80.).contains(&x) {
            self.left += self.room() / 2. - x;
        }
        self.settle();
        self.turned(page, cx);
    }

    /// 一致した場所を背景で調べる
    fn find_places(&mut self, page: usize, cx: &mut Context<Self>) {
        if self.query.is_empty() || self.places.contains_key(&page) {
            return;
        }
        let sheets = [&self.sheets, &self.lens, &self.links.peep];
        let Some(view) = sheets.iter().find_map(|s| s.shown(page).0?.view()).cloned() else { return };
        let query = self.query.clone();
        self.places.insert(page, None);
        cx.spawn(async move |this, cx| {
            let sent = query.clone();
            let places = cx.background_executor().spawn(async move { view.find(&sent) }).await;
            let _ = this.update(cx, |this, cx| {
                if this.query == query {
                    this.places.insert(page, Some(places.unwrap_or_default()));
                    this.locate_spots(page);
                    this.mark_map();
                    this.seek_hit(cx);
                    this.draw_peep(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // ------------------------------------------------------------ 検索中の帯

    pub fn set_spots(&mut self, spots: Vec<Spot>, cx: &mut Context<Self>) {
        // 場所を調べていないページは、文字の順番から見当を付ける。上下の余白の分は寄せる
        let before = self.room();
        self.spots = spots.into_iter().filter(|s| s.page < self.pages.len()).map(|s| Spot { at: 0.06 + s.at * 0.88, ..s }).collect();
        let known: Vec<_> = self.places.keys().copied().collect();
        known.into_iter().for_each(|page| self.locate_spots(page));
        self.mark_map();
        cx.notify();
        // 帯の分だけ本文の幅が変わる
        if self.view.width > 0. && self.room() != before {
            self.moved(cx);
        }
    }

    fn spots_in(&self, page: usize) -> Range<usize> {
        self.spots.partition_point(|s| s.page < page)..self.spots.partition_point(|s| s.page <= page)
    }

    /// 場所が分かったページは、正しい高さに直す
    fn locate_spots(&mut self, page: usize) {
        let (range, height) = (self.spots_in(page), self.pages[page].height);
        let Some(Some(places)) = self.places.get(&page) else { return };
        for spot in &mut self.spots[range] {
            if let Some(area) = places.get(spot.nth).and_then(|p| p.areas.first()) {
                spot.at = (area[1] + area[3]) / 2. / height;
            }
        }
    }

    /// 文書の先頭からの長さ（pt）の、帯での高さ
    fn on_map(&self, y: f64) -> f32 {
        (y / self.layout.total) as f32 * self.view.height
    }

    fn spot_on_map(&self, spot: &Spot) -> f32 {
        self.on_map(self.layout.tops[spot.page] + f64::from(spot.at * self.pages[spot.page].height))
    }

    fn mark_map(&mut self) {
        let mut marks: Vec<f32> = self.spots.iter().map(|s| self.spot_on_map(s).round()).collect();
        marks.sort_unstable_by(f32::total_cmp);
        marks.dedup();
        self.marks = marks;
    }

    fn has_map(&self) -> bool {
        !self.spots.is_empty()
    }

    /// スクロールバーか帯の幅
    fn edge(&self) -> f32 {
        if self.has_map() { self.map_width() } else { BAR }
    }

    /// 帯の左端。ここをつかむと幅を変えられる
    fn on_edge(&self, p: Point<f32>) -> bool {
        self.has_map() && (p.x - (self.view.width - self.map_width())).abs() <= GRIP && (0. ..=self.view.height).contains(&p.y)
    }

    fn resize_map(&mut self, x: f32, cx: &mut Context<Self>) {
        self.map = (self.view.width - x).clamp(*MAPS.start(), *MAPS.end());
        cx.set_global(MapWidth(self.map));
        self.moved(cx);
    }

    /// カーソルを当てている所の、ページ・その中の高さ（pt）・一致の番号
    fn peeked(&self) -> Option<(usize, f32, Option<usize>)> {
        let y = self.peek.filter(|_| self.has_map())?;
        let far = |s: &Spot| (self.spot_on_map(s) - y).abs();
        let near = self.spots.iter().map(|s| (far(s), s)).min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, spot)) = near.filter(|(far, _)| *far <= NEAR) {
            return Some((spot.page, spot.at * self.pages[spot.page].height, Some(spot.nth)));
        }
        let at = f64::from(y / self.view.height) * self.layout.total;
        let page = self.layout.page_at(at);
        Some((page, (at - self.layout.tops[page]).max(0.) as f32, None))
    }

    fn peek_at(&mut self, y: Option<f32>, cx: &mut Context<Self>) {
        if self.peek != y {
            self.peek = y;
            self.draw_lens(cx);
            cx.notify();
        }
    }

    /// 拡大の中での、ページの場所。一致があれば真中に来るようにする
    fn lens_place(&self, page: usize, y: f32, nth: Option<usize>) -> Bounds<f32> {
        let info = self.pages[page];
        let found = self.places.get(&page).and_then(|p| p.as_ref()?.get(nth?)?.areas.first());
        let (x, y) = found.map_or((info.width / 2., y), |a| ((a[0] + a[2]) / 2., (a[1] + a[3]) / 2.));
        let page = size(info.width * LENS_SCALE, info.height * LENS_SCALE);
        // ページの端より外は見せない。ページのほうが小さければ真中に置く
        let shift = |at: f32, long: f32, room: f32| {
            if long <= room { (room - long) / 2. } else { (room / 2. - at * LENS_SCALE).clamp(room - long, 0.) }
        };
        let snap = |v: f32| (v * self.factor).round() / self.factor;
        Bounds { origin: point(snap(shift(x, page.width, LENS.width)), snap(shift(y, page.height, LENS.height))), size: page }
    }

    fn draw_lens(&mut self, cx: &mut Context<Self>) {
        for image in self.lens.discarded.drain(..) {
            cx.drop_image(image, None);
        }
        let Some((page, y, nth)) = self.peeked() else { return };
        self.lens.keep_near(page);
        self.find_places(page, cx);
        // 速く動かしている間に通り過ぎたページは描かない
        if self.lens.busy() == 0 {
            let want = self.want_in(page, self.lens_place(page, y, nth), LENS_SCALE, LENS);
            if let Some(job) = self.lens.next_for(page, &want, false) {
                self.draw(job, For::Lens, cx);
            }
        }
    }

    // ------------------------------------------------------------ 操作

    /// スクロールバーのつまみの位置と長さ
    fn thumb(&self) -> Option<(f32, f32)> {
        let rest = self.layout.total - self.span();
        let length = self.on_map(self.span()).max(if self.has_map() { HERE } else { THUMB });
        (rest > 0. && self.view.height > THUMB * 2.)
            .then(|| ((self.top / rest) as f32 * (self.view.height - length), length))
    }

    fn drag_bar(&mut self, y: f32, cx: &mut Context<Self>) {
        let (Some((_, length)), Some(Drag::Bar(grip))) = (self.thumb(), &self.drag) else { return };
        let ratio = (y - grip) / (self.view.height - length);
        self.top = f64::from(ratio) * (self.layout.total - self.span());
        self.seek = false;
        self.moved(cx);
    }

    fn local(&self, p: Point<Pixels>) -> Point<f32> {
        (p - self.corner).map(f32::from)
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let p = self.local(event.position);
        if self.on_edge(p) {
            (self.drag, self.peek) = (Some(Drag::Edge), None);
            return cx.notify();
        }
        if self.has_map() && p.x > self.view.width - self.map_width() {
            self.peek = Some(p.y);
            if let Some((page, _, Some(nth))) = self.peeked() {
                self.show_hit(page, nth, cx);
                cx.emit(Ask::Hit(page, nth));
                self.drag = Some(Drag::Spot(p.y));
                return;
            }
        }
        if let Some((at, length)) = self.thumb().filter(|_| p.x > self.view.width - self.edge()) {
            let grip = if (at..at + length).contains(&p.y) { p.y - at } else { length / 2. };
            (self.drag, self.peek) = (Some(Drag::Bar(grip)), None);
            return self.drag_bar(p.y, cx);
        }
        self.hover(None, cx);
        let left = event.button == MouseButton::Left;
        let m = event.modifiers;
        if left && self.ruler.on
            && let Some(drag) = self.start_ruler(p)
        {
            self.drag = Some(drag);
            return cx.notify();
        }
        if left && self.table.on
            && let Some(drag) = self.start_table(p, cx)
        {
            self.drag = Some(drag);
            return cx.notify();
        }
        if let Some(link) = self.link_at(p).filter(|_| event.click_count == 1 && !(left && m.shift && self.has_pick() && !m.control)) {
            self.drag = Some(Drag::Link { link, from: event.position });
            return cx.notify();
        }
        if left && (self.on_text(p) || m.shift && self.has_pick()) {
            return self.start_pick(p, event.click_count, m.shift, cx);
        }
        if left {
            self.drop_pick(cx);
        }
        self.drag = Some(Drag::Pan { from: event.position, top: self.top, left: self.left });
        cx.notify();
    }

    /// `over`は、カーソルがこの画面の上にあるか
    fn mouse_move(&mut self, event: &MouseMoveEvent, over: bool, cx: &mut Context<Self>) {
        match self.drag {
            None => {
                let p = self.local(event.position);
                if over {
                    self.end_hover(cx);
                }
                let edging = over && self.on_edge(p) && event.pressed_button.is_none();
                if edging != self.edging {
                    self.edging = edging;
                    cx.notify();
                }
                let on = over && !edging && self.has_map() && p.x > self.view.width - self.map_width() && event.pressed_button.is_none();
                self.peek_at(on.then_some(p.y), cx);
                let free = over && !edging && !on && event.pressed_button.is_none() && !(self.view.width - self.edge()..).contains(&p.x);
                if self.ruler.on {
                    return self.touch_line(free.then_some(p), cx);
                }
                if self.table.on {
                    return self.touch_border(free.then_some(p), cx);
                }
                self.hover(self.link_at(p).filter(|_| free), cx);
                let on_text = free && self.on_text(p);
                if on_text != self.on_text {
                    self.on_text = on_text;
                    cx.notify();
                }
            }
            Some(_) if event.pressed_button.is_none() => self.release(None, cx),
            Some(Drag::Select { grain, .. }) => self.drag_pick(self.local(event.position), grain, cx),
            Some(Drag::Link { from, .. }) => {
                let d = (event.position - from).map(f32::from);
                if d.x.hypot(d.y) > 4. {
                    let start = self.local(from);
                    if event.pressed_button == Some(MouseButton::Left) && self.on_text(start) {
                        self.start_pick(start, 1, false, cx);
                        self.drag_pick(self.local(event.position), Grain::Letter, cx);
                    } else {
                        self.drag = Some(Drag::Pan { from, top: self.top, left: self.left });
                    }
                }
            }
            Some(Drag::Pan { from, top, left }) => {
                let d = (event.position - from).map(f32::from);
                (self.top, self.left) = (top - f64::from(d.y / self.scale()), left + d.x);
                self.moved(cx);
            }
            Some(Drag::Measure { .. }) => self.drag_ruler(self.local(event.position), event.modifiers.shift, cx),
            Some(Drag::Frame { .. } | Drag::Border) => self.drag_table(self.local(event.position), cx),
            Some(Drag::Bar(_)) => self.drag_bar(self.local(event.position).y, cx),
            Some(Drag::Edge) => self.resize_map(self.local(event.position).x, cx),
            Some(Drag::Spot(from)) => {
                let y = self.local(event.position).y;
                if let Some((at, _)) = self.thumb().filter(|_| (y - from).abs() > 4.) {
                    (self.drag, self.peek) = (Some(Drag::Bar(from - at)), None);
                    self.drag_bar(y, cx);
                }
            }
        }
    }

    fn release(&mut self, event: Option<&MouseUpEvent>, cx: &mut Context<Self>) {
        if let Some(drag) = self.drag.take() {
            self.links.rest();
            match (drag, event) {
                (Drag::Link { link, .. }, Some(event)) => {
                    let m = event.modifiers;
                    if event.button == MouseButton::Middle {
                        self.open_link(link, Modifiers { shift: true, control: true, ..m }, cx);
                    } else if m.control || m.shift {
                        self.open_link(link, m, cx);
                    } else {
                        self.drop_pick(cx);
                        self.hint(self.local(event.position), cx);
                    }
                }
                (Drag::Pan { from, .. }, Some(event)) if event.button == MouseButton::Left => {
                    let d = (event.position - from).map(f32::from);
                    if d.x.hypot(d.y) <= 4. {
                        self.pick_figure(self.local(from), cx);
                    }
                }
                (Drag::Measure { from, moved, .. }, _) => self.end_ruler(from, moved),
                (Drag::Frame { .. }, _) => self.end_table(cx),
                // 押しただけなら、選んだ所を外す
                (Drag::Select { .. }, _) if !self.has_pick() => self.pick = None,
                _ => {}
            }
            self.calm(cx);
            cx.notify();
        }
    }

    fn wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.drag.is_some() {
            return;
        }
        let d = event.delta.pixel_delta(px(36.)).map(f32::from);
        if event.modifiers.control {
            if d.y != 0. {
                let at = self.local(event.position);
                self.zoom_at(self.zoom * 1.2f32.powf((d.y / 100.).clamp(-1., 1.)), Some(at), cx);
            }
        } else if event.modifiers.shift && d.x == 0. {
            self.scroll(d.y, 0., cx);
        } else {
            self.scroll(d.x, d.y, cx);
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = event.keystroke.modifiers;
        if self.focus.is_focused(window) && !m.alt && !m.platform {
            self.press(event, window, cx);
        }
    }

    pub fn press(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (key, m) = (event.keystroke.key.as_str(), event.keystroke.modifiers);
        let page = self.view.height * 0.9;
        match key {
            "+" | "=" | ";" if m.control => self.zoom_at(self.zoom * 1.2, None, cx),
            "-" if m.control => self.zoom_at(self.zoom / 1.2, None, cx),
            "0" if m.control => self.zoom_at(1., None, cx),
            "c" if m.control && self.has_pick() => self.copy(cx),
            "c" if m.control && self.figure.is_some() => {
                if let Some(figure) = self.figure.clone() {
                    self.copy_figure(figure, cx);
                }
            }
            "c" if m.control && self.table.on => self.copy_table(cx),
            "a" if m.control => self.pick_all(cx),
            "escape" if self.pick.is_some() || self.figure.is_some() => self.drop_pick(cx),
            "escape" if self.ruler.on => self.back_ruler(cx),
            "escape" if self.table.on => self.back_table(cx),
            "home" => self.visit(0, cx),
            "end" => self.visit(self.pages.len() - 1, cx),
            _ if m.control => return,
            "l" if !event.is_held => self.toggle_ruler(cx),
            "t" if !event.is_held => self.toggle_table(cx),
            "enter" if self.table.on => self.copy_table(cx),
            "delete" | "backspace" if self.table.on => self.remove_border(cx),
            "enter" if self.ruler.on => self.ask_length(window, cx),
            "d" if self.ruler.on && !event.is_held => self.keep_length(cx),
            "up" => self.scroll(0., 80., cx),
            "down" => self.scroll(0., -80., cx),
            "left" => self.go_to(self.page.saturating_sub(1), cx),
            "right" => self.go_to(self.page + 1, cx),
            "space" if m.shift => self.scroll(0., page, cx),
            "pageup" => self.scroll(0., page, cx),
            "pagedown" | "space" => self.scroll(0., -page, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    // ------------------------------------------------------------ 画面

    fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        let corner = bounds.origin.map(f32::from);
        let moved = |b: Bounds<f32>| Bounds { origin: b.origin + corner, size: b.size }.map(px);
        for page in self.visible() {
            let place = self.place(page);
            window.paint_drop_shadows(
                moved(place),
                Corners::default(),
                &[BoxShadow {
                    color: black().opacity(0.13),
                    offset: point(px(0.), px(2.)),
                    blur_radius: px(10.),
                    spread_radius: px(0.),
                    inset: false,
                }],
            );
            window.paint_quad(fill(moved(place), white()));
            if self.sheets.shown(page).0.is_none_or(|s| s.error.is_none() && s.layers().next().is_none()) {
                self.paint_stand_in(page, moved(place), window, cx);
            }
            self.paint_page(page, &self.sheets, self.hit, place, self.scale(), corner, window);
            self.paint_links(page, place, corner, window);
            self.paint_pick(page, place, corner, window);
            self.paint_figure(page, place, corner, window);
        }
        self.paint_ruler(corner, window, cx);
        self.paint_table(corner, window);
        if self.has_map() {
            self.paint_map(corner, window);
        } else if let Some((at, length)) = self.thumb() {
            let on = matches!(self.drag, Some(Drag::Bar(_)));
            let width = if on { 9. } else { 6. };
            let bar = Bounds { origin: point(self.view.width - width - 3., at + 2.), size: size(width, length - 4.) };
            window.paint_quad(fill(moved(bar), black().opacity(if on { 0.45 } else { 0.25 })).corner_radii(px(width / 2.)));
        }
    }

    /// 絵ができるまでの代わり。一覧の小さい絵か、速くめくっている間はページ番号
    fn paint_stand_in(&self, page: usize, place: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        if let Some(thumb) = self.grid.as_ref().and_then(|g| g.upgrade()?.read(cx).thumb(page)) {
            let _ = window.paint_image(place, place, Corners::default(), thumb, 0, false);
        } else if self.sheets.fast() {
            let height = (f32::from(place.size.width) * 0.12).min(120.);
            let line = shape((page + 1).to_string().into(), height, black().opacity(0.22), window);
            // ページの見えている所の真ん中
            let seen = place.intersect(&window.content_mask().bounds);
            let at = seen.center() - point(line.width() / 2., px(height * 0.65));
            let _ = line.paint(at, px(height * 1.3), TextAlign::Left, None, window, cx);
        }
    }

    /// ページの絵と、検索で一致した所。`s`は1ptあたりの画面の単位
    #[allow(clippy::too_many_arguments)]
    fn paint_page(&self, page: usize, sheets: &Pages, hit: Option<(usize, usize)>, place: Bounds<f32>, s: f32, corner: Point<f32>, window: &mut Window) {
        let moved = |b: Bounds<f32>| Bounds { origin: b.origin + corner, size: b.size }.map(px);
        let Some(sheet) = sheets.shown(page).0 else { return };
        for layer in sheet.layers() {
            let (ratio, a) = (s / layer.scale, layer.area);
            let area = Bounds {
                origin: place.origin + point(a.x as f32 * ratio, a.y as f32 * ratio),
                size: size(a.w as f32 * ratio, a.h as f32 * ratio),
            };
            // 描けなくても、次の描画でやり直される
            let _ = window.paint_image(moved(area), moved(area), Corners::default(), layer.image.clone(), 0, false);
        }
        let Some(Some(places)) = self.places.get(&page) else { return };
        let picked = hit.filter(|(p, _)| *p == page).and_then(|(_, nth)| places.get(nth));
        let mark = |l: &[f32; 4], around: f32| Bounds {
            origin: place.origin + point(l[0] * s - around, l[1] * s - around),
            size: size((l[2] - l[0]) * s + around * 2., (l[3] - l[1]) * s + around * 2.),
        };
        let mut paint = |area: Bounds<f32>, color: u32, opacity: f32| {
            window.paint_quad(fill(moved(area), Hsla::from(rgb(color)).opacity(opacity)).corner_radii(px(2.)));
        };
        // 同じ行に何か所あっても、行は1回だけ塗る
        let mut rows: Vec<&[f32; 4]> = Vec::new();
        for row in places.iter().flat_map(|p| &p.rows) {
            if !rows.contains(&row) {
                rows.push(row);
                let on = picked.is_some_and(|p| p.rows.contains(row));
                paint(mark(row, 3.), ROW, if on { 0.42 } else { 0.26 });
            }
        }
        for area in places.iter().flat_map(|p| &p.areas) {
            paint(mark(area, 1.), MARK, 0.42);
        }
        if let Some(picked) = picked {
            for row in &picked.rows {
                let b = mark(row, 3.);
                paint(Bounds { origin: b.origin - point(5., 0.), size: size(3., b.size.height) }, theme::BRAND, 1.);
            }
            // 文字が読めるよう、塗り重ねずに囲む
            for area in &picked.areas {
                let area = moved(mark(area, 2.));
                window.paint_quad(outline(area, rgb(PICKED), BorderStyle::Solid).corner_radii(px(3.)).border_widths(px(2.)));
            }
        }
    }

    /// 全ページを縦に縮めた帯。一致した所を光らせ、今見ている範囲を囲む
    fn paint_map(&self, corner: Point<f32>, window: &mut Window) {
        let wide = self.map_width();
        let left = self.view.width - wide;
        let mut paint = |x: f32, y: f32, w: f32, h: f32, color: Hsla| {
            window.paint_quad(fill(Bounds { origin: corner + point(left + x, y), size: size(w, h) }.map(px), color));
        };
        paint(0., 0., wide, self.view.height, rgb(theme::LINE).into());
        // ページの境目は、見分けられる大きさのときだけ
        if self.view.height / self.pages.len() as f32 >= 5. {
            for (top, page) in self.layout.tops.iter().zip(&self.pages) {
                let (from, to) = (self.on_map(*top), self.on_map(top + f64::from(page.height)));
                paint(3., from, wide - 6., (to - from - 1.).max(1.), white());
            }
        } else {
            paint(3., 0., wide - 6., self.view.height, white());
        }
        if let Some((at, length)) = self.thumb() {
            let on = matches!(self.drag, Some(Drag::Bar(_)));
            paint(0., at, wide, length, black().opacity(if on { 0.28 } else { 0.16 }));
        }
        for y in &self.marks {
            paint(3., y - 1.5, wide - 6., 3., rgb(MARK).into());
        }
        let on_map = |(page, nth): (usize, usize)| self.spots[self.spots_in(page)].get(nth).map(|s| self.spot_on_map(s));
        if let Some(y) = self.hit.and_then(on_map) {
            paint(0., y - 2., wide, 4., rgb(PICKED).into());
        }
        if let Some((page, _, Some(nth))) = self.peeked()
            && let Some(y) = on_map((page, nth))
        {
            paint(0., y - 1.5, wide, 3., rgb(theme::INK).into());
        }
        // つかめることを知らせる
        if self.edging || matches!(self.drag, Some(Drag::Edge)) {
            paint(-1., 0., 3., self.view.height, rgb(theme::BRAND).into());
        }
    }

    /// 帯に当てた所の拡大
    fn lens(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (page, y, nth) = self.peeked().filter(|_| self.view.width > LENS.width + self.map_width() + 48. && self.view.height > LENS.height)?;
        let entity = cx.entity();
        let drawing = canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                let this = entity.read(cx);
                let place = this.lens_place(page, y, nth);
                let corner = bounds.origin.map(f32::from);
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    this.paint_page(page, &this.lens, this.hit, place, LENS_SCALE, corner, window);
                });
            },
        );
        let count = self.spots_in(page).len();
        let mut text = format!("{} / {} ページ", page + 1, self.pages.len());
        if count > 0 {
            text += &format!("　{count} 件");
        }
        let top = (self.peek? - LENS.height / 2.).clamp(8., (self.view.height - LENS.height - 8.).max(8.));
        let card = div()
            .absolute()
            .right(px(self.map_width() + 10.))
            .top(px(top))
            .w(px(LENS.width))
            .h(px(LENS.height))
            .bg(white())
            .border_1()
            .border_color(rgb(theme::LINE))
            .shadow_lg()
            .child(drawing.size_full())
            .child(
                div()
                    .absolute()
                    .right(px(8.))
                    .bottom(px(8.))
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(8.))
                    .bg(rgb(theme::INK))
                    .text_color(white())
                    .child(text),
            );
        Some(card)
    }

    fn tools(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        theme::pill()
            .child(button("out", "－").on_click(cx.listener(|this, _, _, cx| this.zoom_at(this.zoom / 1.2, None, cx))))
            .child(div().w(px(46.)).text_center().child(format!("{:.0}%", self.scale() * 75.)))
            .child(button("in", "＋").on_click(cx.listener(|this, _, _, cx| this.zoom_at(this.zoom * 1.2, None, cx))))
            .child(
                button("width", "幅")
                    .tooltip(tip("幅に合わせる (Ctrl+0)"))
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_at(1., None, cx))),
            )
            .child(
                button("page", "全体")
                    .tooltip(tip("1ページが収まる大きさにする"))
                    .on_click(cx.listener(|this, _, _, cx| this.fit_page(cx))),
            )
    }
}

impl Render for Viewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.check_aim(window);
        let entity = cx.entity();
        let before = entity.clone();
        let drawing = canvas(
            move |bounds, window, cx| {
                let factor = window.scale_factor();
                before.update(cx, |this, cx| {
                    this.corner = bounds.origin;
                    // ほかの画面で変えた幅に合わせる
                    this.map = cx.try_global::<MapWidth>().map_or(MAP, |w| w.0);
                    this.set_view(bounds.size.map(f32::from), factor, cx);
                });
                window.insert_hitbox(bounds, HitboxBehavior::Normal)
            },
            move |bounds, hitbox, window, cx| {
                let this = entity.read(cx);
                let cursor = match this.drag {
                    Some(Drag::Pan { .. }) => CursorStyle::ClosedHand,
                    Some(Drag::Edge) => CursorStyle::ResizeLeftRight,
                    None if this.edging => CursorStyle::ResizeLeftRight,
                    None if this.peek.is_some() || this.links.is_over() => CursorStyle::PointingHand,
                    Some(Drag::Measure { .. }) => CursorStyle::Crosshair,
                    None if this.ruler.on => CursorStyle::Crosshair,
                    None | Some(Drag::Border) if this.table.on => match this.table.axis() {
                        Some(Axis::Column) => CursorStyle::ResizeLeftRight,
                        Some(Axis::Row) => CursorStyle::ResizeUpDown,
                        None => CursorStyle::Crosshair,
                    },
                    Some(Drag::Frame { .. }) => CursorStyle::Crosshair,
                    Some(Drag::Select { .. }) => CursorStyle::IBeam,
                    None if this.on_text => CursorStyle::IBeam,
                    _ => CursorStyle::Arrow,
                };
                window.set_cursor_style(cursor, &hitbox);
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    entity.update(cx, |this, cx| this.paint(bounds, window, cx));
                });
                // ドラッグ中は外に出ても受け取る
                let this = entity.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble {
                        let over = hitbox.is_hovered(window);
                        this.update(cx, |this, cx| this.mouse_move(event, over, cx));
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        entity.update(cx, |this, cx| this.release(Some(event), cx));
                    }
                });
            },
        );
        let bubble = self.thumb().filter(|_| matches!(self.drag, Some(Drag::Bar(_)))).map(|(at, length)| {
            div()
                .absolute()
                .right(px(self.edge() + 8.))
                .top(px(at + length / 2. - 17.))
                .px(px(12.))
                .py(px(7.))
                .rounded(px(10.))
                .bg(rgb(theme::INK))
                .text_color(white())
                .child(format!("{} / {}", self.page + 1, self.pages.len()))
        });
        let error = self.sheets.shown(self.page).0.and_then(|s| s.error.as_ref());
        div()
            .id("viewer")
            .relative()
            .size_full()
            .overflow_hidden()
            .rounded(px(theme::ROUND))
            .bg(rgb(theme::DESK))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(|this, _, _, cx| this.calm(cx)))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::open_menu))
            .on_scroll(cx.listener(Self::wheel))
            .child(drawing.size_full())
            .children(bubble)
            .children(self.lens(cx))
            .children(self.peep(cx))
            .children(self.hint_view())
            .children(self.menu.clone())
            .children(error.map(|e| {
                div()
                    .absolute()
                    .top(px(16.))
                    .left(px(16.))
                    .text_color(rgb(theme::WARN))
                    .child(format!("{}ページ目を表示できませんでした: {e}", self.page + 1))
            }))
            .child(div().absolute().bottom(px(14.)).left_0().right_0().flex().flex_col().items_center().gap(px(8.)).children(self.ruler_bar(cx)).children(self.table_bar(cx)).child(self.tools(cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // gpui::* にも test があるので、標準の物を選ぶ
    use std::prelude::v1::test;

    #[test]
    fn finds_the_pages_on_screen() {
        let page = |width, height| PageInfo { width, height, rotation: 0, unit: 1. };
        let layout = Layout::new(&[page(600., 800.), page(800., 600.), page(600., 800.)]);
        assert_eq!((layout.tops.clone(), layout.total, layout.widest), (vec![12., 824., 1436.], 2248., 800.));
        assert_eq!((layout.page_at(0.), layout.page_at(823.), layout.page_at(824.), layout.page_at(9999.)), (0, 0, 1, 2));
        assert_eq!((layout.pages_in(0., 500.), layout.pages_in(800., 1500.)), (0..1, 0..3));
    }
}
