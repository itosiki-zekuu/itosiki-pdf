//! ページの編集。ページを一覧に並べ、順番の変更・回転・削除・追加をする。
//!
//! ここで変えるのは並び（`cards`）だけ。PDFの組み立ては、ほかの画面へ移るときなどに`Tab`が行う。

use crate::editor::file_name;
use crate::history::{History, Step};
use crate::icons::Icon;
use crate::menu::{Items, Menu};
use crate::pages::to_texture;
use crate::tab::Ask;
use crate::theme::{self, button, icon_button, label, tip};
use gpui::{prelude::*, *};
use itosiki_core::book::Card;
use itosiki_core::document::Image;
use itosiki_core::edit::State;
use itosiki_core::{Result, engine};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// カードの幅・高さと、すき間。右の細い一覧では`SLIM`の割合に縮める
const CARD: Size<f32> = Size { width: 176., height: 226. };
const GAP: f32 = 18.;
const SLIM: f32 = 0.67;
/// サムネイルの長い辺
const THUMB: f32 = 172.;
/// 見えている範囲の前後に、サムネイルを残しておく数
const KEEP: usize = 300;
/// 同時に描く数
const JOBS: usize = 5;
/// ドラッグ中に、上下の端からこの距離まで近づいたら送る
const EDGE: f32 = 56.;

/// 絵は、ページと追加で回した角度で見分ける
type Key = (u64, i32);

/// ドラッグ中のページ
#[derive(Clone)]
pub struct Dragged {
    id: u64,
    count: usize,
}

impl Render for Dragged {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(12.))
            .py(px(7.))
            .rounded(px(10.))
            .bg(rgb(theme::BRAND))
            .text_color(white())
            .font_family(theme::FONT)
            .text_size(px(12.))
            .shadow_lg()
            .child(format!("{} ページ", self.count))
    }
}

pub struct Grid {
    pub cards: Vec<Card>,
    /// 加えた画像から作ったPDFを置く場所
    dir: PathBuf,
    history: History<Vec<Card>>,
    selected: HashSet<u64>,
    /// Shiftで選ぶときの起点
    anchor: usize,
    /// 今のPDFとその並び、ページごとの編集内容
    pdf: PathBuf,
    settled: Vec<Card>,
    edits: BTreeMap<usize, State>,
    /// ドラッグした物が入る位置
    target: Option<usize>,
    loading: usize,
    thumbs: HashMap<Key, Option<Arc<RenderImage>>>,
    drawing: HashSet<Key>,
    /// 絵を捨てた回数。捨てる前に描き始めた絵は使わない
    round: usize,
    visible: Range<usize>,
    factor: f32,
    width: f32,
    /// 次に描くときに見せるカード
    reveal: Option<(usize, ScrollStrategy)>,
    /// 本文の右に細く出しているか。選んだページを本文に出す
    slim: bool,
    /// 閲覧の間。選んで移るだけで、並びは変えない
    locked: bool,
    /// 本文を描くのが追いついていない。本文を先にするため、一覧は描かずに待つ
    quiet: bool,
    menu: Option<Entity<Menu>>,
    /// 一覧がアクティブか
    active: bool,
    scroll: UniformListScrollHandle,
    pub focus: FocusHandle,
}

impl EventEmitter<Ask> for Grid {}

/// ページを並べるためのカード
pub fn cards_of(path: &Path, count: usize) -> Vec<Card> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = || NEXT.fetch_add(1, Ordering::Relaxed);
    (0..count).map(|page| Card { id: id(), path: path.into(), page, rotate: 0 }).collect()
}

/// `picked`を、元の並びの`to`番目の前へまとめて動かす
fn move_cards<T: Clone>(cards: &mut Vec<T>, picked: impl Fn(&T) -> bool, to: usize) {
    let at = cards[..to].iter().filter(|c| !picked(c)).count();
    let moved: Vec<_> = cards.extract_if(.., |c| picked(c)).collect();
    cards.splice(at..at, moved);
}

/// 右回りに`degrees`度回した絵
fn rotated(image: Image, degrees: i32) -> Image {
    let (w, h) = (image.width as usize, image.height as usize);
    let pixels = image.bgra.as_chunks::<4>().0;
    let turn = |width: usize, height: usize, from: &dyn Fn(usize, usize) -> usize| Image {
        width: width as u32,
        height: height as u32,
        bgra: (0..height).flat_map(|y| (0..width).map(move |x| (x, y))).flat_map(|(x, y)| pixels[from(x, y)]).collect(),
    };
    match degrees.rem_euclid(360) {
        90 => turn(h, w, &|x, y| (h - 1 - x) * w + y),
        180 => turn(w, h, &|x, y| (h - 1 - y) * w + (w - 1 - x)),
        270 => turn(h, w, &|x, y| x * w + (w - 1 - y)),
        _ => image,
    }
}

impl Grid {
    pub fn new(cards: Vec<Card>, dir: PathBuf, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| this.drop_thumbs(|_| true, cx)).detach();
        Self {
            cards,
            dir,
            history: History::default(),
            selected: HashSet::new(),
            anchor: 0,
            pdf: PathBuf::new(),
            settled: Vec::new(),
            edits: BTreeMap::new(),
            target: None,
            loading: 0,
            thumbs: HashMap::new(),
            drawing: HashSet::new(),
            round: 0,
            visible: 0..0,
            factor: 1.,
            width: 0.,
            reveal: None,
            slim: false,
            locked: false,
            menu: None,
            active: false,
            quiet: false,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
        }
    }

    /// 今のPDFを知らせる。並びが同じなら、編集内容が変わったページだけ描き直す
    pub fn set_source(&mut self, pdf: &Path, settled: &[Card], edits: BTreeMap<usize, State>, cx: &mut Context<Self>) {
        if self.pdf == pdf {
            let changed = |page: &usize| self.edits.get(page) != edits.get(page);
            let ids: HashSet<u64> = (0..settled.len()).filter(changed).map(|page| settled[page].id).collect();
            if !ids.is_empty() {
                self.drop_thumbs(|key| ids.contains(&key.0), cx);
            }
        }
        (self.pdf, self.settled, self.edits) = (pdf.into(), settled.to_vec(), edits);
        cx.notify();
    }

    /// ページを加えて作り直したPDFに合わせる。`from`番目からが増えた分
    pub fn reset(&mut self, cards: Vec<Card>, from: usize, cx: &mut Context<Self>) {
        self.cards = cards;
        self.history = History::default();
        self.drop_thumbs(|_| true, cx);
        self.select(from, cx);
    }

    // ------------------------------------------------------------ 選択

    /// 選んでいるページの番号。先頭から順
    pub fn picked(&self) -> Vec<usize> {
        (0..self.cards.len()).filter(|i| self.selected.contains(&self.cards[*i].id)).collect()
    }

    /// ドラッグしているページの番号
    pub fn dragged(&self, dragged: &Dragged) -> Vec<usize> {
        (0..self.cards.len()).filter(|i| self.carried(&self.cards[*i], dragged.id)).collect()
    }

    /// `id`をつかんだとき、`card`も一緒に動くか
    fn carried(&self, card: &Card, id: u64) -> bool {
        card.id == id || self.selected.contains(&id) && self.selected.contains(&card.id)
    }

    /// 1つだけ選んで、見える所へ送る
    pub fn select(&mut self, i: usize, cx: &mut Context<Self>) {
        self.selected = self.cards.get(i).map(|c| c.id).into_iter().collect();
        (self.anchor, self.reveal) = (i, Some((i, ScrollStrategy::Center)));
        cx.notify();
    }

    pub fn set_slim(&mut self, slim: bool, cx: &mut Context<Self>) {
        if self.slim != slim {
            // 幅は並べてから測り直す
            (self.slim, self.width) = (slim, 0.);
            cx.notify();
        }
    }

    pub fn set_locked(&mut self, locked: bool, cx: &mut Context<Self>) {
        self.locked = locked;
        cx.notify();
    }

    /// 閲覧の間は変えられないことを知らせる
    fn refuse(&mut self, cx: &mut Context<Self>) -> bool {
        if self.locked {
            cx.emit(Ask::Say("閲覧ではPDFを変更できません。F2 で編集に切り替えられます".into()));
        }
        self.locked
    }

    /// 本文で見ているページに合わせる。いくつか選んでいる間は、選んだまま
    pub fn follow(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.selected.len() > 1 || self.selected.contains(&id) {
            return;
        }
        if let Some(i) = self.cards.iter().position(|c| c.id == id) {
            self.selected = [id].into();
            (self.anchor, self.reveal) = (i, Some((i, ScrollStrategy::Nearest)));
            cx.notify();
        }
    }

    /// 本文の絵が追いつくまで待つ
    pub fn set_quiet(&mut self, quiet: bool, cx: &mut Context<Self>) {
        if self.quiet != quiet {
            self.quiet = quiet;
            cx.notify();
        }
    }

    /// 今のPDFの`page`番目の小さい絵。向きを変えている最中の物は渡さない
    pub fn thumb(&self, page: usize) -> Option<Arc<RenderImage>> {
        let card = self.settled.get(page)?;
        self.thumbs.get(&(card.id, card.rotate))?.clone()
    }

    /// キーで選ぶ
    fn walk(&mut self, i: usize, cx: &mut Context<Self>) {
        self.select(i, cx);
        self.reveal = Some((i, ScrollStrategy::Nearest));
        if self.slim {
            cx.emit(Ask::Go(i));
        }
    }

    /// 今の大きさでの長さ
    fn len(&self, v: f32) -> f32 {
        if self.slim { (v * SLIM).round() } else { v }
    }

    fn click(&mut self, i: usize, event: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let m = event.modifiers();
        let id = self.cards[i].id;
        if event.click_count() == 2 {
            if !self.locked {
                cx.emit(Ask::Edit(i));
            }
        } else if m.shift {
            let range = self.anchor.min(i)..=self.anchor.max(i).min(self.cards.len() - 1);
            if !m.control {
                self.selected.clear();
            }
            self.selected.extend(self.cards[range].iter().map(|c| c.id));
        } else {
            if !m.control {
                self.selected = [id].into();
                if self.slim {
                    cx.emit(Ask::Go(i));
                }
            } else if !self.selected.remove(&id) {
                self.selected.insert(id);
            }
            self.anchor = i;
        }
        cx.notify();
    }

    /// 右クリックのメニュー。選んでいないページなら、それを選んでから出す
    fn open_menu(&mut self, i: usize, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let id = self.cards[i].id;
        if !self.selected.contains(&id) {
            (self.selected, self.anchor) = ([id].into(), i);
            if self.slim {
                cx.emit(Ask::Go(i));
            }
        }
        let me = cx.entity();
        let mut items = Items::default();
        items.add("シェルフへ入れる", "S", {
            let me = me.clone();
            move |_, cx| me.update(cx, |_, cx| cx.emit(Ask::Shelve))
        });
        items.key("全部選ぶ", "Ctrl+A", "ctrl-a");
        if !self.locked {
            items.part();
            for (text, by) in [("右に回す", 90), ("左に回す", -90)] {
                let me = me.clone();
                items.add(text, "", move |_, cx| me.update(cx, |this, cx| this.rotate(&this.picked(), by, cx)));
            }
            items.key("外す", "Delete", "delete");
        }
        let menu = Menu::open(event.position, items, &self.focus, window, cx);
        cx.subscribe(&menu, |this, menu, _: &DismissEvent, cx| {
            // 別の所の右クリックで閉じたときは、もう次のメニューになっている
            this.menu.take_if(|m| *m == menu);
            cx.notify();
        })
        .detach();
        self.menu = Some(menu);
        cx.notify();
    }

    // ------------------------------------------------------------ 並びの変更

    fn edit(&mut self, change: impl FnOnce(&mut Vec<Card>), cx: &mut Context<Self>) {
        let before = self.cards.clone();
        change(&mut self.cards);
        if self.cards != before {
            self.history.push(before);
            cx.emit(Ask::Arranged);
        }
        cx.notify();
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        self.travel(History::undo, cx);
    }

    fn redo(&mut self, cx: &mut Context<Self>) {
        self.travel(History::redo, cx);
    }

    fn travel(&mut self, step: Step<Vec<Card>>, cx: &mut Context<Self>) {
        if let Some(cards) = step(&mut self.history, self.cards.clone()) {
            self.cards = cards;
            cx.emit(Ask::Arranged);
            cx.notify();
        }
    }

    pub fn rotate(&mut self, pages: &[usize], by: i32, cx: &mut Context<Self>) {
        self.edit(|cards| pages.iter().for_each(|&i| cards[i].rotate = (cards[i].rotate + by).rem_euclid(360)), cx);
    }

    fn remove(&mut self, pages: &[usize], cx: &mut Context<Self>) {
        if pages.is_empty() {
            return;
        }
        if pages.len() == self.cards.len() {
            return cx.emit(Ask::Say("すべてのページは外せません".into()));
        }
        let next = pages[0];
        self.edit(|cards| pages.iter().rev().for_each(|&i| _ = cards.remove(i)), cx);
        self.select(next.min(self.cards.len() - 1), cx);
    }

    /// PDFのページや画像を、`at`番目の前（無ければ末尾）に加える
    pub fn add(&mut self, mut paths: Vec<PathBuf>, at: Option<usize>, cx: &mut Context<Self>) {
        let all = paths.len();
        paths.retain(|p| crate::can_open(p));
        if paths.len() < all {
            cx.emit(Ask::Say("PDFと画像以外は追加できません".into()));
        }
        if paths.is_empty() {
            return;
        }
        self.loading += 1;
        cx.notify();
        // 読んでいる間に並びが変わっても、同じカードの前に入れる
        let before = at.and_then(|at| self.cards.get(at)).map(|c| c.id);
        let dir = self.dir.clone();
        cx.spawn(async move |this, cx| {
            let read = |path: PathBuf, dir: PathBuf| {
                engine::run(move |e| {
                    let path = crate::as_pdf(path, &dir)?;
                    Ok((e.pages(&path)?.len(), path))
                })
            };
            let task = cx.background_executor().spawn(async move { paths.into_iter().map(|p| (file_name(&p), read(p, dir.clone()))).collect::<Vec<_>>() });
            let files = task.await;
            let _ = this.update(cx, |this, cx| {
                this.loading -= 1;
                let mut added = Vec::new();
                for (name, file) in files {
                    match file {
                        Ok((count, path)) => added.extend(cards_of(&path, count)),
                        Err(e) => cx.emit(Ask::Say(format!("{name} を開けませんでした: {e}").into())),
                    }
                }
                let at = before.and_then(|id| this.cards.iter().position(|c| c.id == id)).unwrap_or(this.cards.len());
                if !added.is_empty() {
                    this.selected = added.iter().map(|c| c.id).collect();
                    (this.anchor, this.reveal) = (at, Some((at, ScrollStrategy::Center)));
                }
                this.edit(|cards| _ = cards.splice(at..at, added), cx);
            });
        })
        .detach();
    }

    fn pick_files(&mut self, cx: &mut Context<Self>) {
        let options = PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("追加".into()) };
        let picked = cx.prompt_for_paths(options);
        let at = self.picked().last().map(|i| i + 1);
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                let _ = this.update(cx, |this, cx| this.add(paths, at, cx));
            }
        })
        .detach();
    }

    pub fn loading(&self) -> bool {
        self.loading > 0
    }

    // ------------------------------------------------------------ サムネイル

    fn drop_thumbs(&mut self, old: impl Fn(&Key) -> bool, cx: &mut App) {
        for (_, image) in self.thumbs.extract_if(|key, _| old(key)) {
            if let Some(image) = image {
                cx.drop_image(image, None);
            }
        }
        self.round += 1;
        self.drawing.clear();
    }

    /// 見えている所から順に描き、遠い所の絵は捨てる
    fn draw_thumbs(&mut self, cx: &mut Context<Self>) {
        let count = self.cards.len();
        let visible = self.visible.start.min(count)..self.visible.end.min(count);
        let near = visible.start.saturating_sub(KEEP)..(visible.end + KEEP).min(count);
        if self.thumbs.len() > near.len() + KEEP {
            let keep: HashSet<Key> = self.cards[near].iter().map(|c| (c.id, c.rotate)).collect();
            for (_, image) in self.thumbs.extract_if(|key, _| !keep.contains(key)) {
                if let Some(image) = image {
                    cx.drop_image(image, None);
                }
            }
        }
        // 前後1画面分も用意しておく
        let ahead = visible.end..(visible.end + visible.len()).min(count);
        let behind = visible.start.saturating_sub(visible.len())..visible.start;
        for i in visible.chain(ahead).chain(behind) {
            if self.quiet || self.drawing.len() >= JOBS {
                return;
            }
            let card = &self.cards[i];
            let key = (card.id, card.rotate);
            if !self.thumbs.contains_key(&key) && !self.drawing.contains(&key) {
                self.draw_thumb(card.clone(), cx);
            }
        }
    }

    fn draw_thumb(&mut self, card: Card, cx: &mut Context<Self>) {
        let (key, round, long) = ((card.id, card.rotate), self.round, THUMB * self.factor);
        // 組み立て済みのページは、編集内容を入れて描く
        let (path, page, rotate, edits) = match self.settled.iter().position(|c| c.id == card.id) {
            Some(page) => (self.pdf.clone(), page, card.rotate - self.settled[page].rotate, self.edits.get(&page).cloned()),
            None => (card.path, card.page, card.rotate, None),
        };
        self.drawing.insert(key);
        cx.spawn(async move |this, cx| {
            let draw = move || -> Result<Arc<RenderImage>> {
                let (info, view) = engine::run(move |e| {
                    let info = e.page_info(&path, page)?;
                    Ok((info, match edits {
                        Some(edits) => e.preview_view(&path, &edits, page)?,
                        None => e.view(&path, page)?,
                    }))
                })?;
                to_texture(rotated(view.render_with(long / info.width.max(info.height), 1)?, rotate))
            };
            let image = cx.background_executor().spawn(async move { draw() }).await;
            let _ = this.update(cx, |this, cx| {
                if this.round != round {
                    return;
                }
                this.drawing.remove(&key);
                this.thumbs.insert(key, image.ok());
                this.draw_thumbs(cx);
                cx.notify();
            });
        })
        .detach();
    }

    // ------------------------------------------------------------ ドラッグ

    /// `i`番目のカードの上（すき間も含む）にあるとき、入る位置を決める
    fn aim(&mut self, i: usize, bounds: Bounds<Pixels>, at: Point<Pixels>, cx: &mut Context<Self>) {
        let bounds = bounds.dilate(px(self.len(GAP) / 2.));
        if bounds.contains(&at) {
            self.target = Some(if at.x < bounds.center().x { i } else { i + 1 });
            cx.notify();
        }
    }

    /// 最後のカードより右と下は、末尾に入れる
    fn aim_rest(&mut self, bounds: Bounds<Pixels>, at: Point<Pixels>, cx: &mut Context<Self>) {
        if bounds.contains(&at) {
            self.target = Some(self.cards.len());
            cx.notify();
        }
    }

    /// カードより先に呼ばれる。端に近ければ送る
    fn aim_start(&mut self, bounds: Bounds<Pixels>, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.target = bounds.contains(&at).then_some(self.cards.len());
        if !bounds.contains(&at) {
            return cx.notify();
        }
        let (top, bottom) = (f32::from(at.y - bounds.top()), f32::from(bounds.bottom() - at.y));
        let step = if top < EDGE { EDGE - top } else if bottom < EDGE { bottom - EDGE } else { 0. };
        if step != 0. {
            let handle = self.scroll.0.borrow().base_handle.clone();
            let offset = handle.offset();
            let y = (offset.y + px(step * 0.6)).clamp(-handle.max_offset().y, px(0.));
            handle.set_offset(point(offset.x, y));
        }
        cx.notify();
    }

    // ------------------------------------------------------------ 画面

    fn row(&self, row: usize, columns: usize, cx: &mut Context<Self>) -> AnyElement {
        let start = row * columns;
        let end = (start + columns).min(self.cards.len());
        let rest = div().flex_1().h_full().when(end == self.cards.len(), |d| {
            d.on_drag_move(cx.listener(|this, e: &DragMoveEvent<Dragged>, _, cx| this.aim_rest(e.bounds, e.event.position, cx)))
                .on_drag_move(cx.listener(|this, e: &DragMoveEvent<ExternalPaths>, _, cx| this.aim_rest(e.bounds, e.event.position, cx)))
        });
        // 余りは左右に分けて、中央に寄せる
        let gap = self.len(GAP);
        let used = columns as f32 * (self.len(CARD.width) + gap) - gap;
        div()
            .flex()
            .gap(px(gap))
            .pl(px(((self.width - used) / 2.).max(gap)))
            .pt(px(gap))
            .h(px(self.len(CARD.height) + gap))
            .children((start..end).map(|i| self.card(i, cx)))
            .child(rest)
            .into_any_element()
    }

    fn card(&self, i: usize, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let card = &self.cards[i];
        let on = self.selected.contains(&card.id);
        // 矢印キーが効く間だけ、色を付ける
        let back: Hsla = if self.active { rgb(theme::TINT).into() } else { black().opacity(0.06) };
        let edge = px(-self.len(GAP) / 2. - 2.);
        let line = |left: bool| {
            let bar = div().absolute().top_0().bottom_0().w(px(4.)).rounded(px(2.)).bg(rgb(theme::BRAND));
            if left { bar.left(edge) } else { bar.right(edge) }
        };
        let target = self.target.filter(|_| cx.has_active_drag() && !self.locked);
        let id = card.id;
        let turn = |name: &'static str, icon, by: i32, help| {
            icon_button((name, id), icon).size(px(26.)).tooltip(tip(help)).on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.rotate(&[i], by, cx);
            }))
        };
        let thumb = match self.thumbs.get(&(card.id, card.rotate)) {
            Some(Some(image)) => {
                let size = image.size(0).map(|v| px(self.len(v.0 as f32 / self.factor)));
                div()
                    .rounded(px(3.))
                    .shadow_md()
                    .when(on, |d| d.shadow(vec![ring()]))
                    .child(img(ImageSource::Render(image.clone())).w(size.width).h(size.height).rounded(px(3.)))
            }
            Some(None) => label("表示できません"),
            None => div().w(px(self.len(THUMB * 0.7))).h(px(self.len(THUMB))).rounded(px(3.)).bg(white().opacity(0.6)),
        };
        // 別のPDFから入れたページには、元の名前を添える
        let other = self.settled.first().or(self.cards.first()).filter(|c| c.path != card.path);
        let count = if on { self.selected.len() } else { 1 };
        div()
            .id(("card", card.id))
            .group("card")
            .relative()
            .flex_none()
            .w(px(self.len(CARD.width)))
            .h(px(self.len(CARD.height)))
            .flex()
            .flex_col()
            .items_center()
            .rounded(px(12.))
            .when(on, |d| d.bg(back))
            .hover(|s| s.bg(if on { back } else { black().opacity(0.04) }))
            .cursor(CursorStyle::PointingHand)
            .child(div().h(px(self.len(CARD.height) - 32.)).flex_none().flex().items_center().justify_center().child(thumb))
            .child(
                div()
                    .h(px(26.))
                    .max_w_full()
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        div()
                            .px(px(8.))
                            .rounded(px(8.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .when(on, |d| d.bg(rgb(theme::BRAND)).text_color(white()))
                            .child((i + 1).to_string()),
                    )
                    .when_some(other, |d, _| d.child(label(format!("{} {}p", file_name(&card.path), card.page + 1)).min_w_0().truncate())),
            )
            .when(!self.locked, |d| d.child(
                div()
                    .absolute()
                    .top(px(6.))
                    .right(px(6.))
                    .flex()
                    .rounded(px(9.))
                    .bg(rgb(theme::PANEL))
                    .shadow_md()
                    .opacity(0.)
                    .group_hover("card", |s| s.opacity(1.))
                    .child(turn("left", Icon::TurnLeft, -90, "左に回す"))
                    .child(turn("right", Icon::TurnRight, 90, "右に回す"))
                    .child(
                        icon_button(("remove", id), Icon::Close)
                            .size(px(26.))
                            .text_color(rgb(theme::WARN))
                            .tooltip(tip("このページを外す"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.remove(&[i], cx);
                            })),
                    ),
            ))
            .when(target == Some(i), |d| d.child(line(true)))
            .when(target == Some(i + 1) && i + 1 == self.cards.len(), |d| d.child(line(false)))
            .on_click(cx.listener(move |this, event, window, cx| this.click(i, event, window, cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, event, window, cx| this.open_menu(i, event, window, cx)))
            .on_drag(Dragged { id, count }, |dragged, _, _, cx| cx.new(|_| dragged.clone()))
            .on_drag_move(cx.listener(move |this, e: &DragMoveEvent<Dragged>, _, cx| this.aim(i, e.bounds, e.event.position, cx)))
            .on_drag_move(cx.listener(move |this, e: &DragMoveEvent<ExternalPaths>, _, cx| this.aim(i, e.bounds, e.event.position, cx)))
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (key, m) = (event.keystroke.key.as_str(), event.keystroke.modifiers);
        if !self.focus.is_focused(window) || m.alt || m.platform {
            return;
        }
        let last = self.cards.len().saturating_sub(1);
        match key {
            "y" | "z" if m.control && self.locked => return,
            "y" if m.control => self.redo(cx),
            "z" if m.control && m.shift => self.redo(cx),
            "z" if m.control => self.undo(cx),
            "a" if m.control => {
                self.selected = self.cards.iter().map(|c| c.id).collect();
                cx.notify();
            }
            _ if m.control => return,
            "delete" | "backspace" if self.refuse(cx) => {}
            "delete" | "backspace" => self.remove(&self.picked(), cx),
            "escape" => {
                self.selected.clear();
                cx.notify();
            }
            "enter" if !self.locked => cx.emit(Ask::Edit(self.anchor.min(last))),
            "left" => self.walk(self.anchor.saturating_sub(1), cx),
            "right" => self.walk((self.anchor + 1).min(last), cx),
            "up" => self.walk(self.anchor.checked_sub(self.columns()).unwrap_or(self.anchor), cx),
            "down" => self.walk((self.anchor + self.columns()).min(last), cx),
            "home" => self.walk(0, cx),
            "end" => self.walk(last, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn columns(&self) -> usize {
        let gap = self.len(GAP);
        (((self.width - gap) / (self.len(CARD.width) + gap)) as usize).max(1)
    }

    fn tools(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let picked = self.picked().len();
        let rule = || div().w(px(1.)).h(px(18.)).mx(px(4.)).bg(rgb(theme::LINE));
        let turn = |id, icon, by, help| {
            icon_button(id, icon).tooltip(tip(help)).on_click(cx.listener(move |this, _, _, cx| {
                let picked = this.picked();
                this.rotate(&picked, by, cx);
            }))
        };
        let text = match picked {
            _ if self.loading > 0 => "読み込んでいます…".into(),
            0 => format!("{} ページ", self.cards.len()),
            // 1つだけのときは、今のページと同じ
            1 if self.slim => String::new(),
            n if self.slim => format!("{n} 選択"),
            n => format!("{n} ページを選択中"),
        };
        let shelve = || {
            button("shelve", "")
                .child(if self.slim { theme::glyph(Icon::Shelf, 17.).into_any_element() } else { "シェルフへ".into_any_element() })
                .tooltip(tip("選んだページだけをシェルフに入れる (S)"))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(Ask::Shelve)))
        };
        let pill = theme::pill()
            .max_w_full()
            .flex_wrap()
            .justify_center()
            .when(!text.is_empty(), |d| d.child(div().px(px(10.)).text_color(rgb(theme::MUTED)).child(text)));
        if self.locked {
            return pill.when(picked > 0, |d| d.child(shelve()));
        }
        pill
            .when(picked > 0, |d| {
                d.child(turn("left", Icon::TurnLeft, -90, "選んだページを左に回す"))
                    .child(turn("right", Icon::TurnRight, 90, "選んだページを右に回す"))
                    .child(
                        icon_button("remove", Icon::Trash)
                            .text_color(rgb(theme::WARN))
                            .tooltip(tip("選んだページを外す (Delete)"))
                            .on_click(cx.listener(|this, _, _, cx| this.remove(&this.picked(), cx))),
                    )
                    .child(shelve())
            })
            .when(!self.slim, |d| d.child(rule()))
            .child(
                icon_button("undo", Icon::Undo)
                    .map(|b| theme::unusable(b, !self.history.can_undo()))
                    .tooltip(tip("元に戻す (Ctrl+Z)"))
                    .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
            )
            // 細い一覧には入りきらないので、キーだけにする
            .when(!self.slim, |d| {
                d.child(
                    icon_button("redo", Icon::Redo)
                        .map(|b| theme::unusable(b, !self.history.can_redo()))
                        .tooltip(tip("やり直す (Ctrl+Y)"))
                        .on_click(cx.listener(|this, _, _, cx| this.redo(cx))),
                )
            })
            .child(
                button("add", "")
                    .child(if self.slim { theme::glyph(Icon::Plus, 17.).into_any_element() } else { "PDFを追加".into_any_element() })
                    .tooltip(tip("選んだページの後ろに加える。エクスプローラーからここへ落としても入ります"))
                    .on_click(cx.listener(|this, _, _, cx| this.pick_files(cx))),
            )
    }
}

/// 選んだページの縁取り
fn ring() -> BoxShadow {
    BoxShadow {
        color: rgb(theme::BRAND).into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(2.),
        inset: false,
    }
}

impl Render for Grid {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.active = self.focus.is_focused(window);
        if self.factor != window.scale_factor() {
            self.factor = window.scale_factor();
            self.drop_thumbs(|_| true, cx);
        }
        let columns = self.columns();
        if let Some((i, place)) = self.reveal.take_if(|_| self.width > 0.) {
            self.scroll.scroll_to_item(i / columns, place);
        }
        // 幅が分かるのは並べた後なので、変わったら描き直す
        let entity = cx.entity();
        let measure = canvas(
            move |bounds, _, cx| {
                let width = f32::from(bounds.size.width);
                if entity.read(cx).width != width {
                    cx.defer(move |cx| {
                        entity.update(cx, |this, cx| {
                            this.width = width;
                            cx.notify();
                        })
                    });
                }
            },
            |_, _, _, _| {},
        );
        let rows = self.cards.len().div_ceil(columns);
        let list = uniform_list(
            "pages",
            rows,
            cx.processor(move |this, range: Range<usize>, _, cx| {
                this.visible = range.start * columns..range.end * columns;
                this.draw_thumbs(cx);
                range.map(|row| this.row(row, columns, cx)).collect::<Vec<_>>()
            }),
        );
        div()
            .id("grid")
            .relative()
            .size_full()
            .rounded(px(theme::ROUND))
            .bg(rgb(theme::DESK))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.focus.focus(window, cx)))
            .on_drag_move(cx.listener(|this, e: &DragMoveEvent<Dragged>, _, cx| this.aim_start(e.bounds, e.event.position, cx)))
            .on_drag_move(cx.listener(|this, e: &DragMoveEvent<ExternalPaths>, _, cx| this.aim_start(e.bounds, e.event.position, cx)))
            .on_drop(cx.listener(|this, dragged: &Dragged, _, cx| {
                if let Some(to) = this.target.take().filter(|_| !this.refuse(cx)) {
                    let ids: HashSet<u64> = this.dragged(dragged).into_iter().map(|i| this.cards[i].id).collect();
                    this.edit(|cards| move_cards(cards, |c| ids.contains(&c.id), to), cx);
                }
            }))
            .on_drop(cx.listener(|this, files: &ExternalPaths, _, cx| {
                let at = this.target.take();
                if this.locked {
                    return cx.emit(Ask::Open(files.paths().to_vec()));
                }
                this.add(files.paths().to_vec(), at, cx);
            }))
            .child(measure.absolute().size_full())
            .when(self.width > 0., |d| d.child(list.track_scroll(&self.scroll).size_full().pb(px(70.))))
            .child(div().absolute().bottom(px(14.)).left_0().right_0().flex().justify_center().child(self.tools(cx)))
            .children(self.menu.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // gpui::* にも test があるので、標準の物を選ぶ
    use std::prelude::v1::test;

    #[test]
    fn moves_to_the_place_shown_by_the_line() {
        let moved = |from: &[i32], to| {
            let mut cards = vec![0, 1, 2, 3];
            move_cards(&mut cards, |c| from.contains(c), to);
            cards
        };
        assert_eq!(moved(&[0], 3), [1, 2, 0, 3]);
        assert_eq!(moved(&[0], 4), [1, 2, 3, 0]);
        assert_eq!(moved(&[3], 1), [0, 3, 1, 2]);
        assert_eq!((moved(&[2], 2), moved(&[2], 3)), (vec![0, 1, 2, 3], vec![0, 1, 2, 3]));
        assert_eq!((moved(&[0, 2], 4), moved(&[1, 3], 0)), (vec![1, 3, 0, 2], vec![1, 3, 0, 2]));
    }

    #[test]
    fn rotates_clockwise() {
        // 1 2 3
        // 4 5 6
        let turn = |degrees| {
            let image = Image { width: 3, height: 2, bgra: (1..=6).flat_map(|v| [v; 4]).collect() };
            let image = rotated(image, degrees);
            (image.width, image.bgra.chunks(4).map(|p| p[0]).collect::<Vec<_>>())
        };
        assert_eq!(turn(90), (2, vec![4, 1, 5, 2, 6, 3]));
        assert_eq!(turn(180), (3, vec![6, 5, 4, 3, 2, 1]));
        assert_eq!(turn(-90), (2, vec![3, 6, 2, 5, 1, 4]));
        assert_eq!(turn(360).0, 3);
    }
}
