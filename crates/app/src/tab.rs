//! 開いているPDF1つ分。閲覧・1ページ編集・ページの編集の3つの画面を持ち、同じ内容を見せる。
//!
//! 一覧での並べ替えは、ほかの画面へ移るときや保存・印刷のときに、作業用のPDFに組み立てて反映する
//! （`settle`）。開いたPDFに書き込むのは、上書き保存を選んだときだけ。

use crate::editor::{Editor, ask, file_name, show_error};
use crate::grid::{Dragged, Grid, cards_of};
use crate::icons::Icon;
use crate::outline::{Outline, Pick};
use crate::print_dialog::{Answer, PrintDialog};
use crate::printing::{self, Status};
use crate::text_input::{InputEvent, TextInput};
use crate::theme::{self, button, icon_button, label, pressed, tip};
use crate::viewer::{Aim, Viewer};
use gpui::{prelude::*, *};
use itosiki_cli::record::{Shot, Swap};
use itosiki_core::book::{self, Book, Card, Part, Shelf};
use itosiki_core::document::PageInfo;
use itosiki_core::edit::State;
use itosiki_core::links::Numbers;
use itosiki_core::places::{self, Places, Spot};
use itosiki_core::ruler::{self, Line};
use itosiki_core::search::{self, Index};
use itosiki_core::shrink::Shrunk;
use itosiki_core::{Result, engine, workfile};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

/// 前の索引と、今の各ページがそこで何番目だったか
type Known = (Arc<RwLock<Index>>, Vec<Option<usize>>);

/// 並べ替えを、自動で反映するまでの時間。本文の横で並べ替えたときは、すぐ本文に映す
const SETTLE: Duration = Duration::from_millis(500);
const SETTLE_BESIDE: Duration = Duration::from_millis(150);
/// 見ている所を残すまでの時間。送っている途中では書かない
const REMEMBER: Duration = Duration::from_secs(2);
/// 印刷の進み具合を見に行く間隔
const PRINT_CHECK: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    View,
    Edit,
    Arrange,
}

/// 上で切り替えるのは2つ。`Arrange`は、編集の中で一覧を大きく広げた所
const MODES: [(Mode, Icon, &str, &str); 2] = [
    (Mode::View, Icon::View, "閲覧", "読むだけ。PDFは変わりません (F3)"),
    (Mode::Edit, Icon::Edit, "編集", "文字・図形・消去、ページの並べ替えや追加 (F2)"),
];

/// 3つの画面からの知らせ
pub enum Ask {
    /// 見ているページが変わった
    Moved,
    /// 今のページを回す
    Rotate(i32),
    /// このページを1ページ編集で開く
    Edit(usize),
    /// 右の一覧で選んだページを本文に出す
    Go(usize),
    /// 並びが変わった
    Arranged,
    /// 選んでいるページをシェルフへ
    Shelve,
    Say(SharedString),
    /// 落とされたファイルを新しく開く
    Open(Vec<PathBuf>),
    /// 検索の一致（ページ、その中の番号）を選んだ
    Hit(usize, usize),
    /// リンクの行き先を別の所で開く。`side`なら左右に並べ、そうでなければ別のタブ
    Away { page: usize, top: Option<f32>, side: bool },
    /// ブラウザーなどで開く
    Web(String),
    /// 定規で決めた縮尺。`all`なら全部のページ
    Scale { page: usize, by: f64, all: bool },
    /// 定規で測った長さを、寸法として書き込む
    Dim(usize, Line),
}

/// 窓への知らせ
pub enum Note {
    /// マクロの記録に使う、今の内容と、ここまでの「すべて置き換え」
    Shot(Box<Shot>, Vec<Swap>),
    Say(SharedString),
    Saved { out: PathBuf, shrunk: Shrunk, drawn: bool },
    Open(Vec<PathBuf>),
    /// シェルフに入れるページ
    Shelve(Part, Place),
    /// シェルフの中身が変わった
    Shelf(Shelf),
    /// 開いているシェルフに、このページが入った
    Took(Part),
    /// 編集の続きをこのシェルフで行う。見せる画面とページ
    Continue(Shelf, Mode, usize),
    /// 検索できるページが増えたか、文字が変わった
    Indexed,
    /// 置き換えた数と、できずに残った数。1か所だけのときは、次に見せる一致の始まり（ページ、その中の番号）
    Replaced { count: usize, left: usize, next: Option<(usize, usize)> },
    /// 本文の側で、検索の一致（ページの印、その中の番号）を選んだ
    Hit(u64, usize),
    /// 同じPDFのこのページを、別のタブで開く
    Again { page: usize, top: Option<f32> },
    /// このしおりの名前を変えたい
    Mark(usize),
    Closed,
    /// 閉じるのをやめた
    Stay,
}

/// 入れるシェルフ
#[derive(Clone, PartialEq)]
pub enum Place {
    /// 使っているシェルフ。無ければ新しく作る
    Current,
    New,
    Dir(PathBuf),
}

/// 保存するときに、細かすぎる画像を縮めるか
struct Compact(bool);

impl Global for Compact {}

fn compact(cx: &App) -> bool {
    cx.try_global::<Compact>().is_none_or(|c| c.0)
}

type Then = Box<dyn FnOnce(&mut Tab, &mut Window, &mut Context<Tab>)>;

struct Doc {
    pdf: PathBuf,
    pages: Vec<PageInfo>,
    /// 閲覧の画面。左右に分けている間は2つ
    views: Vec<Entity<Viewer>>,
    /// そのうち、使っている方
    at: usize,
    editor: Entity<Editor>,
    grid: Entity<Grid>,
    /// `pdf`に反映してある並び
    settled: Vec<Card>,
    subscriptions: Vec<Subscription>,
}

impl Doc {
    fn viewer(&self) -> &Entity<Viewer> {
        &self.views[self.at]
    }
}

pub struct Tab {
    pub name: SharedString,
    /// 開いたPDFか画像。シェルフでは今のPDF
    pub origin: PathBuf,
    /// 最初に読んだPDF。画像を開いたときは、画像から作ったPDF
    base: PathBuf,
    pub shelf: Option<Shelf>,
    pub mode: Mode,
    pub merged: bool,
    doc: Option<Doc>,
    error: Option<SharedString>,
    /// 組み立てている間は None
    book: Option<Book>,
    waiting: Vec<Then>,
    settle_task: Option<Task<()>>,
    pub index: Arc<RwLock<Index>>,
    index_task: Option<Task<()>>,
    /// 索引に反映してある編集内容
    noted: BTreeMap<usize, State>,
    note_task: Option<Task<()>>,
    query: String,
    /// 置き換えるたびの、直後の内容。今と同じ間は、新しいものから順に元に戻せる
    replaced: Vec<State>,
    /// 開いてからの「すべて置き換え」の、前と後
    swaps: Vec<Swap>,
    /// 最後に書き出したときの並びと編集内容
    saved: Option<(Vec<Card>, State)>,
    /// シェルフに入れたページの、入れたときの編集内容
    kept: BTreeMap<usize, State>,
    /// 開いたときのページ数と、閲覧で回したページの角度。読むために回しただけなら、閉じるとき確かめない
    whole: usize,
    turned: HashMap<u64, i32>,
    exporting: bool,
    /// 左の目次としおり
    outline: Option<Entity<Outline>>,
    spot_task: Option<Task<()>>,
    /// 開いたときに見せるページ。無ければ、前に見ていた所
    start: Option<usize>,
    /// そのページの中の位置（上端からのpt）
    start_top: Option<f32>,
    printing: Option<(Entity<PrintDialog>, Subscription)>,
    /// 上のページ番号の欄。打っている間のほかは、今のページを出す
    number: Entity<TextInput>,
    _number: Subscription,
}

impl EventEmitter<Note> for Tab {}

/// 1つ分のPDFを開いた結果
struct Loaded {
    pdf: PathBuf,
    pages: Vec<PageInfo>,
    state: State,
}

fn load(e: &mut engine::Engine, pdf: PathBuf) -> Result<Loaded> {
    let pages = e.pages(&pdf)?;
    if pages.is_empty() {
        return Err("ページがありません".into());
    }
    Ok(Loaded { state: workfile::load(&pdf), pages, pdf })
}

/// 保存すると選び直せなくなる、書き足した物があるか
fn drawn(state: &State) -> bool {
    !(state.texts.is_empty() && state.boxes.is_empty() && state.arrows.is_empty() && state.dims.is_empty() && state.images.is_empty())
}

impl Tab {
    /// 複数のPDFは、つなげて1つとして開く
    pub fn open(paths: Vec<PathBuf>, mode: Mode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut name = file_name(&paths[0]);
        if paths.len() > 1 {
            name = format!("{} ほか{}件", workfile::stem(&paths[0]), paths.len() - 1);
        }
        let mut this = Self::new(name.into(), paths[0].clone(), None, mode, window, cx);
        this.merged = paths.len() > 1;
        this.load(paths, window, cx);
        this
    }

    pub fn open_shelf(shelf: Shelf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        shelf.tidy();
        let pdf = shelf.pdf.clone();
        let mut this = Self::new(shelf.name.clone().into(), pdf.clone(), Some(shelf), Mode::Arrange, window, cx);
        this.load(vec![pdf], window, cx);
        this
    }

    /// 加工中のまま残したシェルフを、同じ画面の同じページで開く
    pub fn go_on(shelf: Shelf, mode: Mode, page: usize, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self::open_shelf(shelf, window, cx);
        (this.mode, this.start) = (mode, Some(page));
        this
    }

    /// 同じPDFの`page`を、別のタブで見せる
    pub fn again(&self, page: usize, top: Option<f32>, window: &mut Window, cx: &mut App) -> Entity<Self> {
        let path = self.origin.clone();
        cx.new(|cx| {
            let mut this = Self::open(vec![path], Mode::View, window, cx);
            (this.start, this.start_top) = (Some(page), top);
            this
        })
    }

    fn new(
        name: SharedString,
        origin: PathBuf,
        shelf: Option<Shelf>,
        mode: Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let number = cx.new(TextInput::picking_all);
        let typed = cx.subscribe_in(&number, window, |this: &mut Self, _, event, window, cx| match event {
            InputEvent::Changed | InputEvent::Previous => {}
            InputEvent::Confirm => this.go_to_typed(window, cx),
            InputEvent::Cancel => this.focus_body(window, cx),
        });
        Self {
            name,
            base: origin.clone(),
            origin,
            shelf,
            mode,
            merged: false,
            doc: None,
            error: None,
            book: None,
            waiting: Vec::new(),
            settle_task: None,
            index: Arc::default(),
            index_task: None,
            noted: BTreeMap::new(),
            note_task: None,
            replaced: Vec::new(),
            swaps: Vec::new(),
            query: String::new(),
            saved: None,
            kept: BTreeMap::new(),
            whole: 0,
            turned: HashMap::new(),
            exporting: false,
            outline: None,
            spot_task: None,
            start: None,
            start_top: None,
            printing: None,
            number,
            _number: typed,
        }
    }

    fn load(&mut self, mut paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.shelf.as_ref().map_or_else(Book::work_dir, |s| s.dir.clone());
        cx.spawn_in(window, async move |this, cx| {
            let made = dir.clone();
            // 最初に開けたものを土台にして、残りは後ろに加える
            let first = cx.background_executor().spawn(async move {
                let mut failed = Vec::new();
                while !paths.is_empty() {
                    let path = paths.remove(0);
                    let (file, dir) = (path.clone(), made.clone());
                    match engine::run(move |e| load(e, crate::as_pdf(file, &dir)?)) {
                        Ok(loaded) => return (Some((path, loaded)), paths, failed),
                        Err(e) => failed.push(format!("{} を開けませんでした: {e}", file_name(&path))),
                    }
                }
                (None, paths, failed)
            });
            let (loaded, rest, failed) = first.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let failed: SharedString = failed.join("\n").into();
                let Some((path, loaded)) = loaded else {
                    this.error = Some(failed);
                    this.waiting.clear();
                    return cx.notify();
                };
                if !failed.is_empty() {
                    cx.emit(Note::Say(failed));
                }
                (this.origin, this.base) = (path, loaded.pdf.clone());
                let cards = cards_of(&loaded.pdf, loaded.pages.len());
                this.whole = cards.len();
                this.book = Some(Book::new(dir, loaded.pdf.clone(), cards.clone()));
                if let Some(pdf) = this.kept_as() {
                    // 残せなくても、次に選び直すだけ
                    let _ = places::note_recent(&pdf);
                }
                let mut last = None;
                if this.start.is_none() && this.mode == Mode::View {
                    last = this.kept_as().and_then(|pdf| Places::load(&pdf).last).filter(|at| at.page < cards.len());
                }
                if let Some(at) = last {
                    (this.start, this.start_top) = (Some(at.page), Some(at.top));
                    if at.page > 0 {
                        cx.emit(Note::Say(format!("前に見ていた P.{} から開きました", at.page + 1).into()));
                    }
                }
                let page = this.start.take().unwrap_or(0).min(cards.len() - 1);
                this.show(loaded, cards, page, window, cx);
                if let (Some(top), Some(viewer)) = (this.start_top.take(), this.viewer().cloned()) {
                    viewer.update(cx, |viewer, cx| viewer.land(page, Some(top), cx));
                }
                this.focus_body(window, cx);
                if let Some(doc) = this.doc.as_ref().filter(|_| !rest.is_empty()) {
                    doc.grid.update(cx, |grid, cx| grid.add(rest, None, cx));
                }
                this.resume(window, cx);
            });
        })
        .detach();
    }

    /// 組み立てたPDFを3つの画面に渡す
    fn show(&mut self, loaded: Loaded, settled: Vec<Card>, page: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Loaded { pdf, pages, state } = loaded;
        let old = self.doc.take();
        let (edits, scales) = (state.by_page(), state.scales.clone());
        let seen = self.mode == Mode::View;
        // 向きも同じページは、描いた絵をそのまま使う
        let same = |c: &Card| old.as_ref()?.settled.iter().position(|o| (o.id, o.rotate) == (c.id, c.rotate));
        let from: Vec<_> = settled.iter().map(same).collect();
        let at = old.as_ref().map_or(0, |old| old.at);
        let mut views = Vec::new();
        for i in 0..old.as_ref().map_or(1, |old| old.views.len()) {
            let viewer = cx.new(|cx| Viewer::new(pdf.clone(), pages.clone(), edits.clone(), cx));
            viewer.update(cx, |viewer, cx| {
                let mut page = page;
                // 見ていたページが残っていれば、画面の位置も変えない
                let offset = old.as_ref().and_then(|old| {
                    old.views[i].update(cx, |before, _| {
                        viewer.follow(before, &from, seen);
                        let card = old.settled.get(before.page)?;
                        if i != at {
                            page = settled.iter().position(|c| c.id == card.id).unwrap_or(before.page.min(settled.len() - 1));
                        }
                        (seen && card.id == settled[page].id).then(|| before.offset())
                    })
                });
                match offset {
                    Some(offset) => viewer.go_to_offset(page, offset, cx),
                    None => viewer.go_to(page, cx),
                }
                viewer.set_scales(scales.clone(), cx);
                viewer.search(&self.query, cx);
            });
            views.push(viewer);
        }
        let editor = cx.new(|cx| Editor::new(pdf.clone(), pages.clone(), state, page, window, cx));
        if let Some(old) = &old {
            editor.update(cx, |editor, cx| old.editor.update(cx, |before, cx| editor.follow(before, &from, cx)));
        }
        let grid = match &old {
            Some(old) => old.grid.clone(),
            None => {
                // 加える画像は、組み立てたPDFと同じ所に置く
                let dir = self.book.as_ref().map_or_else(Book::work_dir, |b| b.dir().to_owned());
                cx.new(|cx| Grid::new(settled.clone(), dir, cx))
            }
        };
        grid.update(cx, |grid, cx| {
            grid.set_slim(self.mode != Mode::Arrange, cx);
            grid.set_locked(self.mode == Mode::View, cx);
            grid.set_source(&pdf, &settled, edits, cx);
        });
        let mut subscriptions = vec![
            cx.subscribe_in(&editor, window, |this, _, ask, window, cx| this.asked(ask, window, cx)),
            cx.subscribe_in(&grid, window, |this, _, ask, window, cx| this.asked(ask, window, cx)),
        ];
        for viewer in &views {
            viewer.update(cx, |viewer, _| viewer.borrow_from(&grid));
            subscriptions.extend(Self::listen(viewer, window, cx));
        }
        let known = old.map(|old| {
            // 編集を反映したページの文字は、元の文字から作り直す
            let at = |c: &Card| old.settled.iter().position(|o| o.id == c.id).filter(|p| !self.noted.contains_key(p));
            (self.index.clone(), settled.iter().map(at).collect())
        });
        self.start_index(pdf.clone(), pages.len(), known, cx);
        self.doc = Some(Doc { pdf, pages, views, at, editor, grid, settled, subscriptions });
        self.show_outline(window, cx);
        self.follow(cx);
        cx.notify();
    }

    fn listen(viewer: &Entity<Viewer>, window: &mut Window, cx: &mut Context<Self>) -> [Subscription; 2] {
        let (focus, id) = (viewer.read(cx).focus.clone(), viewer.entity_id());
        [
            cx.subscribe_in(viewer, window, |this, _, ask, window, cx| this.asked(ask, window, cx)),
            // 触った方が、番号や検索で動かす相手になる
            cx.on_focus(&focus, window, move |this, _, cx| {
                let Some(doc) = &mut this.doc else { return };
                let Some(at) = doc.views.iter().position(|v| v.entity_id() == id).filter(|at| *at != doc.at) else { return };
                doc.at = at;
                this.follow(cx);
                cx.notify();
            }),
        ]
    }

    // ------------------------------------------------------------ 左右に並べる

    /// 閲覧を左右に分ける。もう分けてあれば、使っている方だけに戻す
    pub fn split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.doc {
            Some(doc) if self.mode == Mode::View && doc.views.len() > 1 => self.close_view(1 - doc.at, window, cx),
            Some(doc) if self.mode == Mode::View => {
                let at = doc.viewer().read(cx).spot();
                self.show_beside(at.page, Some(at.top), window, cx);
            }
            Some(_) => cx.emit(Note::Say("左右に分けるのは閲覧だけです（F3 で閲覧へ）".into())),
            None => {}
        }
    }

    /// 使っていない方に行き先を出す。無ければ右に足す
    fn show_beside(&mut self, page: usize, top: Option<f32>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = &mut self.doc else { return };
        if let Some(other) = doc.views.get(1 - doc.at) {
            return other.update(cx, |viewer, cx| viewer.jump(page, top, cx));
        }
        let edits = doc.editor.read(cx).state.by_page();
        let now = doc.viewer().clone();
        let viewer = cx.new(|cx| {
            let mut viewer = Viewer::new(doc.pdf.clone(), doc.pages.clone(), edits, cx);
            viewer.copy_from(now.read(cx));
            viewer.land(page, top, cx);
            viewer
        });
        doc.subscriptions.extend(Self::listen(&viewer, window, cx));
        doc.views.push(viewer);
        cx.notify();
    }

    fn close_view(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.doc.as_mut().filter(|doc| doc.views.len() > 1) else { return };
        doc.views.remove(i);
        doc.at = 0;
        self.follow(cx);
        self.focus_body(window, cx);
        cx.notify();
    }

    /// 左右の片方。どちらを使っているか分かるよう、上にページ番号を付ける
    fn pane(&self, i: usize, viewer: &Entity<Viewer>, on: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let focus = viewer.read(cx).focus.clone();
        let close = icon_button(("close-view", i), Icon::Close)
            .size(px(22.))
            .tooltip(tip("こちらを閉じる"))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.close_view(i, window, cx);
            }));
        let head = div()
            .id(("view", i))
            .flex_none()
            .flex()
            .items_center()
            .h(px(28.))
            .pl(px(12.))
            .pr(px(4.))
            .text_color(rgb(if on { theme::BRAND } else { theme::MUTED }))
            .when(on, |d| d.font_weight(FontWeight::SEMIBOLD))
            .child(div().flex_1().child(format!("P.{}", viewer.read(cx).page + 1)))
            .child(close)
            .on_click(move |_, window, cx| focus.focus(window, cx));
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(theme::ROUND))
            .border_1()
            .border_color(rgb(if on { theme::BRAND } else { theme::LINE }))
            .bg(rgb(theme::PANEL))
            .child(head)
            .child(div().flex_1().min_h_0().child(viewer.clone()))
    }

    /// しおりと見ていた所を残す相手。つなげたPDFや画像、シェルフには無い
    fn kept_as(&self) -> Option<PathBuf> {
        (!self.merged && self.shelf.is_none() && self.base == self.origin).then(|| self.origin.clone())
    }

    // ------------------------------------------------------------ 目次としおり

    pub fn outline(&self) -> Option<&Entity<Outline>> {
        self.outline.as_ref()
    }

    /// 目次を、今の並びに合わせる。つなげたPDFとシェルフは、組み立てるたびに読み直す
    fn show_outline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = &self.doc else { return };
        let plain = !self.merged && self.shelf.is_none();
        let source = if plain { &self.base } else { &doc.pdf };
        let mut now = vec![None; if plain { self.whole } else { doc.settled.len() }];
        for (i, card) in doc.settled.iter().enumerate() {
            match now.get_mut(card.page) {
                Some(at) if plain && card.path == self.base => *at = Some((i, card.rotate == 0)),
                _ if !plain => now[i] = Some((i, true)),
                _ => {}
            }
        }
        let active = self.outline.as_ref().is_some_and(|o| o.read(cx).focus.is_focused(window));
        let old = self.outline.clone().filter(|o| o.read(cx).source() == source);
        let outline = old.unwrap_or_else(|| {
            let (source, key) = (source.clone(), self.kept_as());
            let outline = cx.new(|cx| Outline::new(source, key, cx));
            cx.subscribe_in(&outline, window, |this, _, pick, window, cx| this.outlined(pick, window, cx)).detach();
            outline
        });
        outline.update(cx, |outline, cx| {
            outline.arrange(now, cx);
            if active {
                outline.focus.focus(window, cx);
            }
        });
        self.outline = Some(outline);
    }

    fn outlined(&mut self, pick: &Pick, window: &mut Window, cx: &mut Context<Self>) {
        match pick {
            Pick::Go { page, top, stay } => {
                let (page, top, stay) = (*page, *top, *stay);
                self.settle(window, cx, move |this, window, cx| {
                    match this.viewer().filter(|_| this.mode == Mode::View) {
                        Some(viewer) => viewer.update(cx, |viewer, cx| viewer.jump(page, top, cx)),
                        None => this.turn_to(page, cx),
                    }
                    let now = this.page(cx);
                    if let Some(outline) = &this.outline {
                        outline.update(cx, |outline, _| outline.landed(now));
                    }
                    if !stay {
                        this.focus_body(window, cx);
                    }
                });
            }
            Pick::Web(uri) => self.open_web(uri, cx),
            Pick::Rename(nth) => cx.emit(Note::Mark(*nth)),
            Pick::Show(aim) => self.aim(aim.clone(), cx),
            Pick::Leave => self.focus_body(window, cx),
            Pick::Gone => cx.emit(Note::Say("このページは外してあります".into())),
        }
    }

    fn spot(&self, cx: &App) -> Spot {
        match self.viewer().filter(|_| self.mode == Mode::View) {
            Some(viewer) => viewer.read(cx).spot(),
            None => Spot { page: self.page(cx), top: 0. },
        }
    }

    /// Ctrl+D。閲覧ではしおり、編集では選んだ物を増やす
    pub fn mark_or_duplicate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match (self.mode, &self.doc) {
            (Mode::View, _) => self.mark(window, cx),
            (Mode::Edit, Some(doc)) => doc.editor.update(cx, |editor, cx| editor.duplicate(cx)),
            _ => {}
        }
    }

    /// 今の所にしおりを付ける
    pub fn mark(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settle(window, cx, |this, _, cx| {
            let at = this.spot(cx);
            let Some(outline) = &this.outline else { return };
            let text = match outline.update(cx, |outline, cx| outline.mark(at, cx)) {
                Ok(name) => format!("しおり「{name}」を付けました"),
                Err(why) => why,
            };
            cx.emit(Note::Say(text.into()));
        });
    }

    /// 次に開いたときのために、見ている所を残す
    fn remember(&mut self, cx: &mut Context<Self>) {
        self.spot_task = None;
        if self.doc.is_some() && let Some(outline) = &self.outline {
            let at = self.spot(cx);
            outline.update(cx, |outline, cx| outline.remember(at, cx));
        }
    }

    // ------------------------------------------------------------ 検索の索引

    /// 背景で全ページの文字を集める。`known`にあるページは読み直さない
    fn start_index(
        &mut self,
        pdf: PathBuf,
        count: usize,
        known: Option<Known>,
        cx: &mut Context<Self>,
    ) {
        let index = Arc::new(RwLock::new(Index::default()));
        self.index = index.clone();
        self.noted.clear();
        self.note_task = None;
        let keep = pdf == self.origin && self.shelf.is_none();
        self.index_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let (index, pdf) = (index.clone(), pdf.clone());
                let known = known.clone();
                let step = cx.background_executor().spawn(async move {
                    let from = index.read().unwrap().page_count();
                    if from == 0 && keep && let Some(ready) = Index::load(&pdf).filter(|i| i.page_count() == count) {
                        *index.write().unwrap() = ready;
                        return true;
                    }
                    let mut texts = Vec::new();
                    if let Some((old, places)) = &known {
                        let old = old.read().unwrap();
                        let text = |place: &Option<usize>| place.and_then(|p| old.page(p)).map(str::to_owned);
                        texts.extend(places[from..].iter().map_while(text));
                    }
                    if texts.is_empty() && from < count {
                        let source = pdf.clone();
                        // 読めないページは、文字が無いものとして進む
                        texts = engine::run(move |e| e.page_texts(&source, from)).unwrap_or_default();
                        if texts.is_empty() {
                            texts.push(String::new());
                        }
                    }
                    let mut index = index.write().unwrap();
                    texts.into_iter().take(count - from).for_each(|text| index.push(text));
                    let done = index.page_count() >= count;
                    if done && keep {
                        // 残せなくても、次に開いたときに作り直すだけ
                        let _ = index.save(&pdf);
                    }
                    done
                });
                let done = step.await;
                let told = this.update(cx, |this, cx| {
                    if done {
                        this.note_edits(cx);
                        this.number_pages(cx);
                        if let Some(outline) = &this.outline {
                            outline.update(cx, |outline, cx| outline.ready(cx));
                        }
                    }
                    cx.emit(Note::Indexed);
                });
                if told.is_err() || done {
                    return;
                }
            }
        }));
    }

    /// 全ページの文字から印刷上のページ番号を割り出し、「P.582」のような文字から移れるようにする
    fn number_pages(&mut self, cx: &mut Context<Self>) {
        let Some(doc) = &self.doc else { return };
        let (pdf, index, views) = (doc.pdf.clone(), self.index.clone(), doc.views.iter().map(Entity::downgrade).collect::<Vec<_>>());
        cx.spawn(async move |_, cx| {
            let task = cx.background_executor().spawn(async move {
                let labels = engine::run(move |e| e.labels(&pdf)).unwrap_or_default();
                Arc::new(Numbers::new(&index.read().unwrap(), &labels))
            });
            let numbers = task.await;
            for viewer in views {
                let _ = viewer.update(cx, |viewer, cx| viewer.set_numbers(numbers.clone(), cx));
            }
        })
        .detach();
    }

    /// 編集で変わった文字も探せるよう、そのページの索引を作り直す
    fn note_edits(&mut self, cx: &mut Context<Self>) {
        let (Some(doc), (ready, all)) = (&self.doc, self.indexed()) else { return };
        let edits = doc.editor.read(cx).state.by_page();
        let mut pages: Vec<usize> = self.noted.keys().chain(edits.keys()).copied().collect();
        pages.sort_unstable();
        pages.dedup();
        pages.retain(|p| *p < all && self.noted.get(p) != edits.get(p));
        if ready < all || pages.is_empty() {
            return;
        }
        let pdf = doc.pdf.clone();
        // 途中でまた変わったら、前の分はやめて、まとめてやり直す
        self.note_task = Some(cx.spawn(async move |this, cx| {
            let task = cx.background_executor().spawn(async move {
                let noted = edits.clone();
                let texts = engine::run(move |e| {
                    let mut text = |page: usize| e.edited_text(&pdf, edits.get(&page), page).ok().map(|text| (page, text));
                    Ok(pages.into_iter().filter_map(&mut text).collect::<Vec<_>>())
                });
                (texts.unwrap_or_default(), noted)
            });
            let (texts, edits) = task.await;
            let _ = this.update(cx, |this, cx| {
                this.index.write().unwrap().set_pages(texts);
                this.noted = edits;
                cx.emit(Note::Indexed);
            });
        }));
    }

    // ------------------------------------------------------------ 置き換え

    /// 検索している文字を`to`に置き換える。`only`（ページの印、その中の番号）があれば、その1か所だけ
    pub fn replace(&mut self, to: String, only: Option<(u64, usize)>, window: &mut Window, cx: &mut Context<Self>) {
        self.settle(window, cx, move |this, window, cx| {
            let only = match only.map(|(card, nth)| (this.place(card), nth)) {
                Some((None, _)) => return cx.emit(Note::Say("このページは外してあります".into())),
                Some((Some(page), nth)) => Some((page, nth)),
                None => None,
            };
            let Some(doc) = &this.doc else { return };
            let (ready, all) = this.indexed();
            if ready < all {
                return cx.emit(Note::Say("全ページの文字を集めています。終わってから、もう一度押してください".into()));
            }
            let (query, pdf) = (this.query.clone(), doc.pdf.clone());
            let state = doc.editor.read(cx).state.clone();
            let spots = this.index.read().unwrap().search(&query, 0).spots;
            let (total, mut pages) = match only {
                Some((page, _)) => (1, vec![page]),
                None => (spots.len(), spots.iter().map(|s| s.page).collect()),
            };
            pages.dedup();
            if pages.is_empty() {
                return cx.emit(Note::Say("置き換える文字が見つかりません".into()));
            }
            // 次は、置き換えた後の文字の中の一致を飛ばした所から
            let next = only.map(|(page, nth)| (page, nth + search::normalize(&to).matches(&query).count()));
            let swap = only.is_none().then(|| (query.clone(), to.clone()));
            this.lock(true, cx);
            cx.spawn_in(window, async move |this, cx| {
                let (source, before) = (pdf.clone(), state.clone());
                let task = cx.background_executor().spawn(async move {
                    engine::run(move |e| e.replace(&source, &before, &pages, &query, &to, only.map(|(_, nth)| nth)))
                });
                let result = task.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.lock(false, cx);
                    let (edits, count) = match result {
                        Ok(result) => result,
                        Err(e) => return show_error("置き換えられませんでした", &e.to_string(), window, cx),
                    };
                    let Some(doc) = this.doc.as_ref().filter(|d| d.pdf == pdf && d.editor.read(cx).state == state) else {
                        return cx.emit(Note::Say("途中で内容が変わったので、置き換えをやめました。もう一度押してください".into()));
                    };
                    if count > 0 {
                        let now = doc.editor.update(cx, |editor, cx| {
                            editor.remember();
                            editor.state.edits = edits;
                            editor.selected = None;
                            editor.changed(cx);
                            editor.state.clone()
                        });
                        this.replaced.push(now);
                        this.swaps.extend(swap);
                        this.sync(cx);
                    }
                    cx.emit(Note::Replaced { count, left: total.saturating_sub(count), next });
                    cx.notify();
                });
            })
            .detach();
        });
    }

    /// 置き換えた直後なら、元に戻す
    pub fn undo_replace(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(doc) = &self.doc else { return false };
        let editor = doc.editor.clone();
        if self.mode == Mode::View || editor.read(cx).locked || self.replaced.last() != Some(&editor.read(cx).state) {
            return false;
        }
        self.replaced.pop();
        editor.update(cx, |editor, cx| editor.undo(cx));
        self.sync(cx);
        true
    }

    /// 索引の並びでの、ページの印。並べ替えても、同じページなら同じ
    pub fn cards(&self) -> Vec<u64> {
        self.doc.iter().flat_map(|d| &d.settled).map(|c| c.id).collect()
    }

    /// その印のページが、今どこにあるか
    pub fn place(&self, card: u64) -> Option<usize> {
        self.doc.as_ref()?.settled.iter().position(|c| c.id == card)
    }

    /// 検索できるページ数と、全体のページ数
    pub fn indexed(&self) -> (usize, usize) {
        (self.index.read().unwrap().page_count(), self.doc.as_ref().map_or(0, |d| d.pages.len()))
    }

    pub fn search(&mut self, query: &str, cx: &mut Context<Self>) {
        self.query = query.into();
        if let Some(doc) = &self.doc {
            doc.views.iter().for_each(|v| v.update(cx, |viewer, cx| viewer.search(query, cx)));
        }
    }

    pub fn set_spots(&self, spots: &[search::Spot], cx: &mut Context<Self>) {
        for viewer in self.doc.iter().flat_map(|doc| &doc.views) {
            viewer.update(cx, |viewer, cx| viewer.set_spots(spots.to_vec(), cx));
        }
    }

    fn viewer(&self) -> Option<&Entity<Viewer>> {
        self.doc.as_ref().map(Doc::viewer)
    }

    /// 閲覧で選んでいる文字を、探すために取り出す
    pub fn take_picked(&self, cx: &mut App) -> Option<String> {
        self.viewer().filter(|_| self.mode == Mode::View)?.update(cx, |viewer, cx| viewer.take_picked(cx))
    }

    /// 閲覧で、前に見ていた所へ戻る・進む
    pub fn step(&mut self, back: bool, cx: &mut Context<Self>) {
        if let Some(viewer) = self.viewer().filter(|_| self.mode == Mode::View) {
            viewer.update(cx, |viewer, cx| viewer.step(back, cx));
        }
    }

    /// 左で当てているか選んでいる行の行き先を、閲覧の小窓で見せる
    pub fn aim(&self, aim: Option<Aim>, cx: &mut Context<Self>) {
        if let Some(viewer) = self.viewer().filter(|_| self.mode == Mode::View) {
            viewer.update(cx, |viewer, cx| viewer.aim(aim, cx));
        }
    }

    /// 検索で見つけた所を見せる。探した後に並べ替えていても、同じページへ移る
    pub fn show_hit(&mut self, card: u64, nth: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.settle(window, cx, move |this, _, cx| {
            let Some(page) = this.place(card) else {
                return cx.emit(Note::Say("このページは外してあります".into()));
            };
            if this.mode == Mode::Arrange {
                this.enter(Mode::Edit, Some(page), cx);
            }
            let Some(doc) = &this.doc else { return };
            match this.mode {
                Mode::View => doc.viewer().update(cx, |v, cx| v.show_hit(page, nth, cx)),
                _ => doc.editor.update(cx, |e, cx| e.show_hit(page, nth, &this.query, cx)),
            }
        });
    }

    pub fn go_to(&mut self, page: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.turn_to(page, cx);
        self.focus_body(window, cx);
    }

    /// ページ番号を打てるようにする
    pub fn ask_page(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.doc.is_some() {
            self.number.update(cx, |number, cx| number.enter_all(window, cx));
        }
    }

    /// 打ったページへ。範囲の外なら端のページ、数字でなければ今の番号に戻して打ち直してもらう
    fn go_to_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match page_of(self.number.read(cx).text(), self.count(cx)) {
            Some(page) => self.go_to(page, window, cx),
            None => {
                let now = (self.page(cx) + 1).to_string();
                self.number.update(cx, |number, cx| {
                    number.set_text(&now, cx);
                    number.enter_all(window, cx);
                });
            }
        }
    }

    /// フォーカスは動かさずに、ページを出す
    fn turn_to(&self, page: usize, cx: &mut Context<Self>) {
        let Some(doc) = &self.doc else { return };
        match self.mode {
            Mode::View => doc.viewer().update(cx, |v, cx| v.visit(page, cx)),
            Mode::Edit => doc.editor.update(cx, |e, cx| e.set_page(page, cx)),
            Mode::Arrange => doc.grid.update(cx, |g, cx| g.select(page.min(g.cards.len() - 1), cx)),
        }
    }

    /// 右の一覧と左の目次を、今のページに合わせる
    fn follow(&mut self, cx: &mut Context<Self>) {
        let page = self.page(cx);
        if let Some(outline) = &self.outline {
            outline.update(cx, |outline, cx| outline.follow(page, cx));
        }
        self.spot_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REMEMBER).await;
            let _ = this.update(cx, |this, cx| this.remember(cx));
        }));
        let Some(doc) = self.doc.as_ref().filter(|_| self.mode != Mode::Arrange) else { return };
        let quiet = self.mode == Mode::View && doc.viewer().read(cx).behind();
        doc.grid.update(cx, |grid, cx| grid.set_quiet(quiet, cx));
        if let Some(id) = doc.settled.get(page).map(|c| c.id) {
            doc.grid.update(cx, |grid, cx| grid.follow(id, cx));
        }
    }

    /// 本文の右に出す一覧。ページ編集では、本文そのものが一覧になる
    pub fn beside(&self) -> Option<Entity<Grid>> {
        self.doc.as_ref().filter(|_| self.mode != Mode::Arrange).map(|doc| doc.grid.clone())
    }

    /// 右の一覧を隠すとき。見えない所で選んだままにしない
    pub fn unpick(&self, cx: &mut Context<Self>) {
        let page = self.page(cx);
        if let Some(grid) = self.beside() {
            grid.update(cx, |grid, cx| grid.select(page, cx));
        }
    }

    // ------------------------------------------------------------ マクロの記録

    /// 今の内容を`Note::Shot`で知らせる
    pub fn snapshot(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settle(window, cx, |this, _, cx| {
            let Some(doc) = &this.doc else { return };
            let shot = Shot {
                pdf: doc.pdf.clone(),
                cards: doc.settled.clone(),
                state: doc.editor.read(cx).state.clone(),
                sizes: doc.pages.iter().map(|p| (p.width, p.height)).collect(),
            };
            cx.emit(Note::Shot(Box::new(shot), this.swaps.clone()));
        });
    }

    /// 開けなかったか
    pub fn failed(&self) -> bool {
        self.error.is_some()
    }

    /// 開いたときのPDFと、そのページ数
    pub fn first(&self) -> (PathBuf, usize) {
        (self.base.clone(), self.whole)
    }

    // ------------------------------------------------------------ 並びの反映

    /// 一覧での並びをPDFに反映してから`then`を行う。反映するものが無ければすぐに行う
    fn settle(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(doc) = &self.doc else {
            if self.error.is_none() {
                self.waiting.push(Box::new(then));
            }
            return;
        };
        let Some(mut book) = self.book.take_if(|_| doc.grid.read(cx).cards != doc.settled) else {
            if self.book.is_none() {
                self.waiting.push(Box::new(then));
                return;
            }
            return then(self, window, cx);
        };
        let cards = doc.grid.read(cx).cards.clone();
        // 組み立てに失敗した編集内容を失わないよう、先に保存しておく
        if let Err(e) = doc.editor.update(cx, |editor, _| editor.flush()) {
            self.book = Some(book);
            cx.emit(Note::Stay);
            return show_error("編集内容を保存できませんでした", &e.to_string(), window, cx);
        }
        self.waiting.push(Box::new(then));
        self.sync(cx);
        let Some(doc) = &self.doc else { return };
        self.lock(true, cx);
        let (current, state) = (doc.pdf.clone(), doc.editor.read(cx).state.clone());
        let (dir, settled) = (book.dir().to_owned(), doc.settled.clone());
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let order = cards.clone();
            let task = cx.background_executor().spawn(async move {
                engine::run(move |e| {
                    let made = book.arrange(e, &current, &state, order).and_then(|pdf| load(e, pdf));
                    Ok((book, made))
                })
            });
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let made = match result {
                    Ok((book, made)) => {
                        this.book = Some(book);
                        made
                    }
                    Err(e) => {
                        this.book = Some(Book::new(dir, this.base.clone(), settled));
                        Err(e)
                    }
                };
                match made {
                    Ok(loaded) => this.settled(loaded, cards, window, cx),
                    Err(e) => {
                        this.waiting.clear();
                        cx.emit(Note::Stay);
                        this.lock(false, cx);
                        show_error("並べ替えを反映できませんでした", &e.to_string(), window, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn settled(&mut self, loaded: Loaded, cards: Vec<Card>, window: &mut Window, cx: &mut Context<Self>) {
        // 見ていたページに留まる。外したページなら、同じ番号の所
        let page = self.page(cx);
        let id = self.doc.as_ref().and_then(|d| if self.mode == Mode::Arrange { None } else { d.settled.get(page) }).map(|c| c.id);
        let page = id.and_then(|id| cards.iter().position(|c| c.id == id)).unwrap_or(page).min(cards.len() - 1);
        let focused = self.body_focused(window, cx);
        if let Some(shelf) = &mut self.shelf {
            shelf.pdf = loaded.pdf.clone();
            if let Err(e) = shelf.save() {
                show_error("シェルフを保存できませんでした", &e.to_string(), window, cx);
            }
            cx.emit(Note::Shelf(shelf.clone()));
        }
        self.show(loaded, cards, page, window, cx);
        if focused {
            self.focus_body(window, cx);
        }
        self.resume(window, cx);
    }

    /// 待たせていたことを行う
    fn resume(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for then in std::mem::take(&mut self.waiting) {
            self.settle(window, cx, then);
        }
    }

    /// 編集画面での変更を、閲覧と一覧に映す
    fn sync(&mut self, cx: &mut Context<Self>) {
        let Some(doc) = &self.doc else { return };
        let state = &doc.editor.read(cx).state;
        let (edits, scales) = (state.by_page(), state.scales.clone());
        doc.views.iter().for_each(|v| v.update(cx, |viewer, cx| {
            viewer.set_edits(edits.clone(), cx);
            viewer.set_scales(scales.clone(), cx);
        }));
        doc.grid.update(cx, |grid, cx| grid.set_source(&doc.pdf, &doc.settled, edits, cx));
        self.note_edits(cx);
    }

    /// 組み立てている間の編集は失われるので、受け付けない
    fn lock(&self, on: bool, cx: &mut Context<Self>) {
        if let Some(doc) = &self.doc {
            doc.editor.update(cx, |editor, _| editor.locked = on);
        }
    }

    /// PDFを組み立てているか、加えるPDFを開いているか
    pub fn busy(&self, cx: &App) -> bool {
        self.doc.as_ref().is_some_and(|d| self.book.is_none() || d.grid.read(cx).loading())
    }

    pub fn shows(&self, pdf: &Path) -> bool {
        self.doc.as_ref().is_some_and(|d| d.pdf == pdf)
    }

    // ------------------------------------------------------------ 画面の切り替え

    /// 今のページ
    pub fn page(&self, cx: &App) -> usize {
        let Some(doc) = &self.doc else { return 0 };
        match self.mode {
            Mode::View => doc.viewer().read(cx).page,
            Mode::Edit => doc.editor.read(cx).page,
            Mode::Arrange => doc.grid.read(cx).picked().first().copied().unwrap_or(doc.viewer().read(cx).page),
        }
    }

    pub fn count(&self, cx: &App) -> usize {
        self.doc.as_ref().map_or(0, |d| d.grid.read(cx).cards.len())
    }

    pub fn set_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if self.doc.is_none() {
            self.mode = mode;
            return cx.notify();
        }
        self.switch(mode, None, window, cx);
    }

    /// 編集の中で、一覧を広げる・元に戻す
    pub fn spread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = if self.mode == Mode::Arrange { Mode::Edit } else { Mode::Arrange };
        self.set_mode(mode, window, cx);
    }

    fn switch(&mut self, mode: Mode, page: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if mode == Mode::Arrange {
            self.enter(mode, page, cx);
            return self.focus_body(window, cx);
        }
        self.settle(window, cx, move |this, window, cx| {
            this.enter(mode, page, cx);
            this.focus_body(window, cx);
        });
    }

    fn enter(&mut self, mode: Mode, page: Option<usize>, cx: &mut Context<Self>) {
        let page = page.unwrap_or_else(|| self.page(cx));
        let changed = mode != self.mode;
        self.sync(cx);
        let before = std::mem::replace(&mut self.mode, mode);
        let Some(doc) = &self.doc else { return };
        doc.grid.update(cx, |grid, cx| {
            grid.set_slim(mode != Mode::Arrange, cx);
            grid.set_locked(mode == Mode::View, cx);
            if changed && before == Mode::Arrange {
                grid.select(page, cx);
            }
        });
        match mode {
            Mode::View if changed && doc.viewer().read(cx).page != page => doc.viewer().update(cx, |v, cx| v.go_to(page, cx)),
            Mode::View => {}
            Mode::Edit => doc.editor.update(cx, |e, cx| e.set_page(page, cx)),
            Mode::Arrange if changed => doc.grid.update(cx, |g, cx| g.select(page, cx)),
            Mode::Arrange => {}
        }
        self.follow(cx);
        cx.notify();
    }

    fn body(&self, cx: &App) -> Option<FocusHandle> {
        self.doc.as_ref().map(|doc| match self.mode {
            Mode::View => doc.viewer().read(cx).focus.clone(),
            Mode::Edit => doc.editor.read(cx).focus.clone(),
            Mode::Arrange => doc.grid.read(cx).focus.clone(),
        })
    }

    /// 編集画面の小窓に入力しているなら、その欄
    pub fn typing(&self, cx: &App) -> Option<FocusHandle> {
        self.doc.as_ref().filter(|_| self.mode == Mode::Edit)?.editor.read(cx).typing(cx)
    }

    pub fn focus_body(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(focus) = self.typing(cx).or_else(|| self.body(cx)) {
            focus.focus(window, cx);
        }
    }

    fn body_focused(&self, window: &Window, cx: &App) -> bool {
        self.body(cx).is_some_and(|focus| focus.is_focused(window))
    }

    /// 本文か一覧か目次にフォーカスがあるか。文字を入力している間は違う
    pub fn focused(&self, window: &Window, cx: &App) -> bool {
        let outline = self.outline.as_ref().map(|o| &o.read(cx).focus);
        self.body_focused(window, cx)
            || outline.is_some_and(|focus| focus.is_focused(window))
            || self.beside().is_some_and(|grid| grid.read(cx).focus.is_focused(window))
    }

    /// 本文の横がアクティブなときも、拡大や元に戻すなどのCtrlのキーは本文に効かせる
    pub fn press(&self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.doc.as_ref().filter(|_| !self.body_focused(window, cx)) else { return };
        match self.mode {
            Mode::View => doc.viewer().update(cx, |viewer, cx| viewer.press(event, window, cx)),
            Mode::Edit => doc.editor.update(cx, |editor, cx| editor.press(event, window, cx)),
            Mode::Arrange => {}
        }
    }

    fn asked(&mut self, ask: &Ask, window: &mut Window, cx: &mut Context<Self>) {
        match ask {
            Ask::Moved => {
                self.follow(cx);
                cx.notify();
            }
            Ask::Go(page) => {
                let page = *page;
                self.settle(window, cx, move |this, _, cx| this.turn_to(page, cx));
            }
            Ask::Rotate(by) => {
                self.turn(*by, window, cx);
            }
            Ask::Edit(page) => self.switch(Mode::Edit, Some(*page), window, cx),
            Ask::Arranged => {
                let beside = self.mode != Mode::Arrange;
                if beside || self.shelf.is_some() {
                    let wait = if beside { SETTLE_BESIDE } else { SETTLE };
                    self.settle_task = Some(cx.spawn_in(window, async move |this, cx| {
                        cx.background_executor().timer(wait).await;
                        let _ = this.update_in(cx, |this, window, cx| this.settle(window, cx, |_, _, _| {}));
                    }));
                }
                cx.notify();
            }
            Ask::Scale { .. } | Ask::Dim(..) => {
                let Some(doc) = &self.doc else { return };
                if doc.editor.read(cx).locked {
                    return cx.emit(Note::Say("PDFを組み立てています。終わってからもう一度押してください".into()));
                }
                let text = doc.editor.update(cx, |editor, cx| match ask {
                    Ask::Dim(page, line) => {
                        editor.add_dim(*page, *line, cx);
                        "寸法を書き込みました。直す・消すのは編集（F2）で".into()
                    }
                    Ask::Scale { page, by, all } => {
                        editor.set_scale_of(*page, *by, *all, cx);
                        format!("縮尺を {} にしました", ruler::scale_name(*by))
                    }
                    _ => String::new(),
                });
                self.sync(cx);
                cx.emit(Note::Say(text.into()));
            }
            Ask::Shelve => self.shelve(None, Place::Current, window, cx),
            Ask::Say(text) => cx.emit(Note::Say(text.clone())),
            Ask::Open(paths) => cx.emit(Note::Open(paths.clone())),
            Ask::Hit(page, nth) => {
                if let Some(card) = self.cards().get(*page) {
                    cx.emit(Note::Hit(*card, *nth));
                }
            }
            Ask::Away { page, top, side: true } => self.show_beside(*page, *top, window, cx),
            Ask::Away { page, top, .. } => {
                let plain = !self.merged && self.shelf.is_none() && self.doc.as_ref().is_some_and(|doc| doc.pdf == self.base);
                if plain {
                    return cx.emit(Note::Again { page: *page, top: *top });
                }
                // 並べ替えた後のPDFは、このタブだけの作業用
                cx.emit(Note::Say("並べ替えたPDFとシェルフは別のタブで開けないので、ここで移動しました".into()));
                if let Some(viewer) = self.viewer() {
                    viewer.update(cx, |viewer, cx| viewer.jump(*page, *top, cx));
                }
            }
            Ask::Web(uri) => self.open_web(uri, cx),
        }
    }

    /// ファイルやほかのアプリを開く行き先は、PDFの作り手の思いどおりに動かさない
    fn open_web(&self, uri: &str, cx: &mut Context<Self>) {
        let safe = ["http://", "https://", "mailto:"].iter().any(|s| uri.get(..s.len()).is_some_and(|u| u.eq_ignore_ascii_case(s)));
        if safe { cx.open_url(uri) } else { cx.emit(Note::Say(format!("この行き先は開けません: {uri}").into())) }
    }

    /// 今のページ（一覧を広げているときは選んだページ）を回す。元のPDFは変えない
    pub fn turn(&mut self, by: i32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = &self.doc else { return };
        if self.mode == Mode::Arrange {
            return doc.grid.update(cx, |grid, cx| grid.rotate(&grid.picked(), by, cx));
        }
        let page = self.page(cx);
        self.settle(window, cx, move |this, window, cx| {
            let Some(doc) = &this.doc else { return };
            if let Some(card) = doc.settled.get(page).filter(|_| this.mode == Mode::View) {
                this.turned.insert(card.id, (card.rotate + by).rem_euclid(360));
            }
            doc.grid.update(cx, |grid, cx| grid.rotate(&[page], by, cx));
            this.settle(window, cx, |_, _, _| {});
        });
    }

    /// 開いたときの並びのままか。閲覧で回しただけのページは、変えたうちに入れない
    fn as_opened(&self, cards: &[Card]) -> bool {
        let same = |(i, c): (usize, &Card)| {
            c.path == self.base && c.page == i && (c.rotate == 0 || self.turned.get(&c.id) == Some(&c.rotate))
        };
        cards.len() == self.whole && cards.iter().enumerate().all(same)
    }

    // ------------------------------------------------------------ シェルフ

    /// ページをシェルフへ送る。指定が無ければ、選んでいるページか今のページ
    pub fn shelve(&mut self, pages: Option<Vec<usize>>, to: Place, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = &self.doc else { return };
        let picked = || {
            let picked = doc.grid.read(cx).picked();
            if self.mode == Mode::Arrange || picked.len() > 1 { picked } else { vec![self.page(cx)] }
        };
        let pages = pages.unwrap_or_else(picked);
        if pages.is_empty() {
            return cx.emit(Note::Say("シェルフに入れるページを選んでください".into()));
        }
        self.settle(window, cx, move |this, _, cx| {
            if let Some(part) = this.part(Some(pages), cx) {
                cx.emit(Note::Shelve(part, to));
            }
        });
    }

    pub fn shelve_dragged(&mut self, dragged: &Dragged, to: Place, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = &self.doc else { return };
        let pages = doc.grid.read(cx).dragged(dragged);
        self.shelve(Some(pages), to, window, cx);
    }

    /// 編集内容を含むページの束。指定が無ければ全ページ
    fn part(&self, pages: Option<Vec<usize>>, cx: &App) -> Option<Part> {
        let doc = self.doc.as_ref()?;
        let mut pages = pages.unwrap_or_else(|| (0..doc.pages.len()).collect());
        pages.retain(|p| *p < doc.pages.len());
        (!pages.is_empty()).then(|| Part { path: doc.pdf.clone(), state: doc.editor.read(cx).state.clone(), pages })
    }

    /// 開いているシェルフの末尾にページを加える
    pub fn take_in(&mut self, part: Part, window: &mut Window, cx: &mut Context<Self>) {
        self.settle(window, cx, move |this, window, cx| {
            let (Some(own), Some(shelf)) = (this.part(None, cx), this.shelf.clone()) else { return };
            this.sync(cx);
            this.lock(true, cx);
            let book = this.book.take();
            let took = part.clone();
            let start = own.pages.len();
            cx.spawn_in(window, async move |this, cx| {
                let dir = shelf.dir.clone();
                let task = cx.background_executor().spawn(async move {
                    engine::run(move |e| {
                        let pdf = book::combine(e, &[own, part], &dir)?;
                        load(e, pdf)
                    })
                });
                let result = task.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.book = book;
                    match result {
                        Ok(loaded) => {
                            // これまでのページは同じカードのまま、増えた分だけ加える
                            let mut cards = cards_of(&loaded.pdf, loaded.pages.len());
                            let Some(doc) = &this.doc else { return };
                            cards.iter_mut().zip(&doc.settled).for_each(|(new, old)| new.id = old.id);
                            // 組み立てている間の並べ替えは、次の反映に回す
                            let moved = |c: &Card| match doc.settled.iter().position(|o| o.id == c.id) {
                                Some(i) => Card { rotate: (c.rotate - doc.settled[i].rotate).rem_euclid(360), ..cards[i].clone() },
                                None => c.clone(),
                            };
                            let mut order: Vec<Card> = doc.grid.read(cx).cards.iter().map(moved).collect();
                            let from = order.len();
                            order.extend_from_slice(&cards[start..]);
                            this.book = Some(Book::new(shelf.dir.clone(), loaded.pdf.clone(), cards.clone()));
                            doc.grid.update(cx, |grid, cx| grid.reset(order, from, cx));
                            this.settled(loaded, cards, window, cx);
                            cx.emit(Note::Took(took));
                        }
                        Err(e) => {
                            this.lock(false, cx);
                            show_error("シェルフに入れられませんでした", &e.to_string(), window, cx);
                            this.resume(window, cx);
                        }
                    }
                });
            })
            .detach();
        });
    }

    // ------------------------------------------------------------ 保存・印刷

    /// 書き出すファイル名の元
    pub fn stem(&self) -> String {
        let name = match &self.shelf {
            Some(shelf) => shelf.name.clone(),
            None => workfile::stem(&self.origin),
        };
        workfile::clean_name(&name, "PDF").trim_end_matches(".pdf").to_owned()
    }

    /// 開いたPDFを上書きできるか。つないだもの・シェルフ・画像には、上書きする相手が無い
    fn can_overwrite(&self) -> bool {
        self.shelf.is_none() && !self.merged && self.base == self.origin
    }

    /// 開いたPDFを今の内容で置き換える。シェルフや結合のように元が無い物は、名前を付けて保存する
    pub fn save_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        if !self.can_overwrite() {
            return self.save_as(false, window, cx);
        }
        if !self.changed(cx) {
            return cx.emit(Note::Say("変更はありません。別の名前で保存するときは F12".into()));
        }
        self.overwrite(false, window, cx);
    }

    /// 名前を付けて保存
    pub fn save_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.exporting {
            self.save_as(false, window, cx);
        }
    }

    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.choose(false, window, cx);
    }

    /// 別の名前か、上書きかを選んでもらう。`leave`なら、保存できたら閉じる
    fn choose(&mut self, leave: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.exporting {
            return cx.emit(Note::Stay);
        }
        if !self.can_overwrite() {
            return self.save_as(leave, window, cx);
        }
        let title = format!("「{}」をどう保存しますか？", self.name);
        let detail = "上書きすると、元のPDFは編集した内容に置き換わり、元に戻せません。\nどちらの保存でも、書き足した図形や文字はPDFに書き込まれ、選び直せません。\nシェルフに残すと、元のPDFはそのままで、加工の続きがいつでもできます。";
        let answer = ask(PromptLevel::Info, &title, detail, &["戻る", "別の名前で保存", "上書き保存", "シェルフに残す"], window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| match answer {
                1 => this.save_as(leave, window, cx),
                2 => this.overwrite(leave, window, cx),
                3 => this.keep(leave, window, cx),
                _ => cx.emit(Note::Stay),
            });
        })
        .detach();
    }

    fn save_as(&mut self, leave: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.settle(window, cx, move |this, window, cx| {
            let tail = if this.merged { "_結合" } else { "_編集済" };
            let (from, stem) = match &this.shelf {
                Some(shelf) => shelf.save_as(),
                None => (None, format!("{}{tail}", this.stem())),
            };
            let name = format!("{}.pdf", workfile::clean_name(&stem, "PDF").trim_end_matches(".pdf"));
            let documents = || std::env::var_os("USERPROFILE").map(|home| PathBuf::from(home).join("Documents"));
            let dir = match &this.shelf {
                Some(_) => from.or_else(documents).filter(|d| d.is_dir()).unwrap_or_else(std::env::temp_dir),
                None => this.origin.parent().unwrap_or(Path::new(".")).to_owned(),
            };
            let picked = cx.prompt_for_new_path(&dir, Some(&name));
            cx.spawn_in(window, async move |this, cx| {
                let out = match picked.await {
                    Ok(Ok(Some(out))) => out,
                    Ok(Ok(None)) => {
                        let _ = this.update(cx, |_, cx| cx.emit(Note::Stay));
                        return;
                    }
                    // 選ぶ画面を出せないときは、元のPDFの隣に保存する
                    _ => dir.join(name),
                };
                let _ = this.update_in(cx, |this, window, cx| this.save_to(out, leave, window, cx));
            })
            .detach();
        });
    }

    fn save_to(&mut self, mut out: PathBuf, leave: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !crate::is_pdf(&out) {
            out.as_mut_os_string().push(".pdf");
        }
        // 保存先を選ぶ画面で元のPDFを選んだら、置き換えてよいかはそこで確かめてある
        if self.can_overwrite() && workfile::same_path(&self.origin, &out) {
            return self.overwrite(leave, window, cx);
        }
        let Some(doc) = &self.doc else { return };
        let cards = &doc.grid.read(cx).cards;
        if cards.iter().any(|c| workfile::same_path(&c.path, &out)) || workfile::same_path(&self.origin, &out) {
            cx.emit(Note::Stay);
            return show_error("使っているPDFと同じ名前には保存できません", &out.to_string_lossy(), window, cx);
        }
        self.export(out, compact(cx), window, cx, move |this, out, state, shrunk, _, cx| {
            let drawn = drawn(&state.1);
            this.saved = Some(state);
            cx.emit(Note::Saved { out, shrunk, drawn });
            if leave {
                cx.emit(Note::Closed);
            }
        });
    }

    /// 開いたPDFを、今の内容で置き換える。その後は、置き換えたPDFを開き直す
    fn overwrite(&mut self, leave: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.settle(window, cx, move |this, window, cx| {
            let Some(doc) = this.doc.as_ref().filter(|_| !this.exporting) else { return cx.emit(Note::Stay) };
            let (pdf, state, out) = (doc.pdf.clone(), doc.editor.read(cx).state.clone(), this.origin.clone());
            // 書いている間の編集や並べ替えは失われるので、受け付けない
            let Some(book) = this.book.take() else { return cx.emit(Note::Stay) };
            this.lock(true, cx);
            this.exporting = true;
            cx.notify();
            cx.spawn_in(window, async move |this, cx| {
                let to = out.clone();
                let task = cx.background_executor().spawn(async move {
                    engine::run(move |e| e.overwrite(&pdf, &state, &to).map(|()| state))
                });
                let result = task.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.exporting = false;
                    cx.notify();
                    let state = match result {
                        Ok(state) => state,
                        Err(e) => {
                            this.book = Some(book);
                            this.lock(false, cx);
                            cx.emit(Note::Stay);
                            let detail = format!("元のPDFはそのままです。ほかのアプリで開いているなら、閉じてからもう一度試してください。\n{e}");
                            show_error("上書きできませんでした", &detail, window, cx);
                            return this.resume(window, cx);
                        }
                    };
                    cx.emit(Note::Saved { out: out.clone(), shrunk: Shrunk::default(), drawn: drawn(&state) });
                    this.remember(cx);
                    if let Some(outline) = this.outline.take() {
                        outline.update(cx, |outline, cx| outline.renumber(cx));
                    }
                    if leave {
                        this.book = Some(book);
                        return cx.emit(Note::Closed);
                    }
                    book::discard(book.dir());
                    workfile::written(&out, state);
                    this.start = Some(this.page(cx));
                    this.doc = None;
                    (this.index_task, this.note_task, this.saved) = (None, None, None);
                    this.noted.clear();
                    this.kept.clear();
                    this.replaced.clear();
                    this.load(vec![out], window, cx);
                });
            })
            .detach();
        });
    }

    /// 印刷の画面。開いている間は、窓全体にかぶせて見せる
    pub fn printing(&self) -> Option<&Entity<PrintDialog>> {
        self.printing.as_ref().map(|(dialog, _)| dialog)
    }

    /// 今の内容を印刷用に書き出して、印刷の画面を開く
    pub fn print(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.doc.is_none() || self.printing.is_some() {
            return;
        }
        self.settle(window, cx, |this, window, cx| {
            let dir = crate::print_dir();
            if let Err(e) = std::fs::create_dir_all(&dir) {
                return show_error("印刷用のPDFを作れませんでした", &e.to_string(), window, cx);
            }
            // 前の印刷が続いていても書けるよう、毎回別の名前にする
            let name = this.stem();
            let out = (1..).map(|n| dir.join(format!("{name}_印刷用{n}.pdf"))).find(|p| !p.exists());
            let Some(out) = out else { return };
            let page = this.page(cx);
            this.export(out, false, window, cx, move |this, pdf, _, _, window, cx| {
                let Some(pages) = this.doc.as_ref().map(|doc| doc.pages.clone()) else { return };
                let dialog = cx.new(|cx| PrintDialog::new(pdf.clone(), name, pages, page, window, cx));
                let answer = cx.subscribe_in(&dialog, window, move |this, _, answer, window, cx| {
                    this.printing = None;
                    this.focus_body(window, cx);
                    match answer {
                        Answer::Print(job) => Self::watch(printing::start((**job).clone()), window, cx),
                        // 開かれていて消せないときは、古い印刷用のPDFと一緒に後で片付く
                        Answer::Cancel => _ = std::fs::remove_file(&pdf),
                    }
                    cx.notify();
                });
                this.printing = Some((dialog, answer));
            });
        });
    }

    /// 印刷の進み具合と結果を知らせる。タブを閉じても、印刷は最後まで続く
    fn watch(status: Arc<Mutex<Status>>, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let mut told = Status::Preparing;
            while !told.is_over() {
                cx.background_executor().timer(PRINT_CHECK).await;
                let now = status.lock().unwrap().clone();
                if now == told {
                    continue;
                }
                let text = match &now {
                    Status::Sending(done, count) => format!("印刷しています…（{} / {count}ページ）", done + 1),
                    Status::Sent(count) => format!("{count}ページをプリンターに送りました"),
                    Status::Cancelled => "印刷を取りやめました".to_owned(),
                    Status::Failed(reason) => {
                        let _ = cx.update(|window, cx| show_error("印刷できませんでした", reason, window, cx));
                        return;
                    }
                    Status::Preparing => return,
                };
                let _ = this.update(cx, |_, cx| cx.emit(Note::Say(text.into())));
                told = now;
            }
        })
        .detach();
    }

    /// 今の内容を書き出してから`then`を行う。`compact`なら、細かすぎる画像を縮める
    fn export(
        &mut self,
        out: PathBuf,
        compact: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, (Vec<Card>, State), Shrunk, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(doc) = self.doc.as_ref().filter(|_| !self.exporting) else { return cx.emit(Note::Stay) };
        let (pdf, state, cards) = (doc.pdf.clone(), doc.editor.read(cx).state.clone(), doc.settled.clone());
        self.exporting = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let (to, edits) = (out.clone(), state.clone());
            let task = cx.background_executor().spawn(async move { engine::run(move |e| e.export(&pdf, &edits, None, &to, compact)) });
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.exporting = false;
                match result {
                    Ok(shrunk) => then(this, out, (cards, state), shrunk, window, cx),
                    Err(e) => {
                        cx.emit(Note::Stay);
                        show_error("書き出せませんでした", &e.to_string(), window, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ------------------------------------------------------------ 閉じる

    /// 開いたときと違うか。閲覧で回しただけのページも、違ううちに入れる
    fn changed(&self, cx: &App) -> bool {
        let Some(doc) = &self.doc else { return false };
        let state = State { groups: Vec::new(), ..doc.editor.read(cx).state.drawn() };
        doc.pdf != self.base || doc.grid.read(cx).cards != doc.settled || state != State::default()
    }

    /// 書き込みや、並べ替え・追加・回転をして、まだ保存していないか
    fn unsaved(&self, cx: &App) -> bool {
        let Some(doc) = self.doc.as_ref().filter(|_| self.shelf.is_none()) else { return false };
        let cards = &doc.grid.read(cx).cards;
        let state = &doc.editor.read(cx).state;
        let moved = (doc.pdf != self.base || *cards != doc.settled) && !self.as_opened(cards);
        // 隠しているレイヤーの分も、編集のうち
        let drawn = State { groups: Vec::new(), ..state.drawn() } != State::default();
        let kept = !moved && !self.kept.is_empty() && state.by_page().iter().all(|(page, edits)| self.kept.get(page) == Some(edits));
        (moved || drawn) && !kept && self.saved.as_ref().is_none_or(|(c, s)| c != cards || s.drawn() != state.drawn())
    }

    /// ページが編集内容ごとシェルフに入ったので、閉じるときに確かめなくてよい
    pub fn mark_kept(&mut self, part: &Part) {
        if part.path == self.base {
            let mut edits = part.state.by_page();
            self.kept.extend(part.pages.iter().map(|page| (*page, edits.remove(page).unwrap_or_default())));
        }
    }

    /// シェルフを削除したら、入れたページもまた確かめる
    pub fn unmark_kept(&mut self) {
        self.kept.clear();
    }

    /// 確認が要ればしてから閉じる
    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remember(cx);
        let flushed = self.doc.as_ref().map_or(Ok(()), |doc| doc.editor.update(cx, |editor, _| editor.flush()));
        let (title, detail, answers): (_, _, &[&str]) = if let Err(e) = flushed {
            let title = format!("「{}」の編集内容を保存できませんでした", self.name);
            (title, e.to_string(), &["戻る", "保存せずに閉じる"])
        } else if self.unsaved(cx) {
            let title = format!("「{}」の変更を保存しますか？", self.name);
            let detail = "保存せずに閉じると、変更した内容は残りません。\nシェルフに残すと、加工の続きがいつでもできます。";
            (title, detail.to_owned(), &["戻る", "保存する", "シェルフに残す", "保存せずに閉じる"])
        } else if self.shelf.is_some() {
            // シェルフの並べ替えは、反映してから閉じる
            return self.settle_or_close(window, cx);
        } else {
            return cx.emit(Note::Closed);
        };
        let whole = answers.len() == 4;
        let answer = ask(PromptLevel::Warning, &title, &detail, answers, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            let _ = this.update_in(cx, |this, window, cx| match answer {
                0 => cx.emit(Note::Stay),
                1 if whole => this.choose(true, window, cx),
                2 if whole => this.keep(true, window, cx),
                _ => cx.emit(Note::Closed),
            });
        })
        .detach();
    }

    fn settle_or_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.doc.is_none() {
            return cx.emit(Note::Closed);
        }
        self.settle(window, cx, |_, _, cx| cx.emit(Note::Closed));
    }

    /// 加工中の全ページを、新しいシェルフに残す。`leave`なら閉じ、そうでなければシェルフで続ける
    pub fn keep(&mut self, leave: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.settle(window, cx, move |this, window, cx| {
            let Some(part) = this.part(None, cx).filter(|_| !this.exporting) else { return cx.emit(Note::Stay) };
            let from = this.origin.clone();
            let base = Shelf::working_name(&from);
            // 残している間の編集は失われるので、受け付けない
            this.lock(true, cx);
            this.exporting = true;
            cx.notify();
            cx.spawn_in(window, async move |this, cx| {
                let made = cx.background_executor().spawn(async move {
                    let shelves = Shelf::list();
                    let names = std::iter::once(base.clone()).chain((2..).map(|n| format!("{base} {n}")));
                    let name = names.into_iter().find(|name| !shelves.iter().any(|s| s.name == *name)).unwrap_or(base);
                    let mut shelf = new_shelf(name, part)?;
                    shelf.from = Some(from);
                    shelf.save()?;
                    Result::Ok(shelf)
                });
                let shelf = made.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.exporting = false;
                    cx.notify();
                    match shelf {
                        Ok(shelf) if leave => {
                            cx.emit(Note::Shelf(shelf));
                            cx.emit(Note::Closed);
                        }
                        Ok(shelf) => cx.emit(Note::Continue(shelf, this.mode, this.page(cx))),
                        Err(e) => {
                            this.lock(false, cx);
                            cx.emit(Note::Stay);
                            show_error("シェルフに残せませんでした", &e.to_string(), window, cx);
                        }
                    }
                });
            })
            .detach();
        });
    }

    /// 書き足した物をまだ直せる、シェルフでないPDFか
    pub fn can_keep(&self, cx: &App) -> bool {
        self.shelf.is_none() && !self.exporting && self.doc.as_ref().is_some_and(|doc| drawn(&doc.editor.read(cx).state))
    }

    /// シェルフの名前を変える
    pub fn rename(&mut self, name: &str, cx: &mut Context<Self>) {
        self.name = name.to_owned().into();
        if let Some(shelf) = &mut self.shelf {
            shelf.name = name.into();
        }
        cx.notify();
    }

    /// 保存しなかった編集を捨てる
    pub fn forget(&self) {
        workfile::forget(&self.origin);
    }

    /// 作業用のPDFを片付ける
    pub fn discard(&self) {
        if let Some(book) = self.book.as_ref().filter(|_| self.shelf.is_none()) {
            book::discard(book.dir());
        }
    }

    // ------------------------------------------------------------ 画面

    /// 窓の最上段に出す部品
    pub fn bar(&mut self, small: bool, shelf: AnyElement, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let modes = div().flex().flex_none().gap(px(2.)).p(px(3.)).rounded(px(11.)).bg(black().opacity(0.06)).occlude().children(
            MODES.map(|(mode, icon, name, help)| {
                let on = (self.mode == Mode::View) == (mode == Mode::View);
                button(name, "")
                    .h(px(26.))
                    .child(theme::glyph(icon, 15.))
                    .when(!small, |b| b.child(name))
                    .when(on, |b| b.bg(rgb(theme::PANEL)).text_color(rgb(theme::BRAND)).shadow_sm().hover(|s| s.bg(rgb(theme::PANEL))))
                    .tooltip(tip(help))
                    .on_click(cx.listener(move |this, _, window, cx| this.set_mode(mode, window, cx)))
            }),
        );
        let (page, count) = (self.page(cx), self.count(cx));
        let now = (page + 1).to_string();
        let typing = self.number.focus_handle(cx).is_focused(window);
        if !typing && self.number.read(cx).text() != now {
            self.number.update(cx, |number, cx| number.set_text(&now, cx));
        }
        let digits = count.to_string().len().max(3) as f32;
        let turn = |id, icon, help, by: isize| {
            icon_button(id, icon).w(px(24.)).tooltip(tip(help)).on_click(cx.listener(move |this, _, window, cx| {
                let page = this.page(cx).saturating_add_signed(by).min(this.count(cx).saturating_sub(1));
                this.go_to(page, window, cx);
            }))
        };
        let pages = div()
            .flex()
            .flex_none()
            .items_center()
            .occlude()
            .child(turn("before", Icon::Left, "前のページ", -1))
            .child(
                div()
                    .id("number")
                    .tooltip(tip("ページ番号を打って Enter で移動 (Ctrl+J)"))
                    .child(
                        theme::input_box(&self.number)
                            .h(px(26.))
                            .py(px(2.))
                            .w(px(digits * 8.5 + 20.))
                            .when(typing, |d| d.border_color(rgb(theme::BRAND))),
                    ),
            )
            .child(div().px(px(6.)).child(format!("/ {count}")))
            .child(turn("after", Icon::Right, "次のページ", 1));
        let step = |id, icon, help, back: bool| {
            let on = self.viewer().is_some_and(|v| v.read(cx).can_step(back));
            icon_button(id, icon)
                .w(px(26.))
                .tooltip(tip(help))
                .when(!on, |b| b.opacity(0.35))
                .on_click(cx.listener(move |this, _, _, cx| this.step(back, cx)))
        };
        let steps = (self.mode == Mode::View).then(|| {
            div()
                .flex()
                .flex_none()
                .occlude()
                .child(step("back", Icon::Back, "前に見ていた所へ戻る (Alt+←)", true))
                .child(step("forward", Icon::Forward, "進む (Alt+→)", false))
                .child(
                    theme::pressed(icon_button("split", Icon::Split).w(px(26.)), self.doc.as_ref().is_some_and(|d| d.views.len() > 1))
                        .tooltip(tip("左右に分ける・1つに戻す (Ctrl+\\)"))
                        .on_click(cx.listener(|this, _, window, cx| this.split(window, cx))),
                )
        });
        let wide = self.mode == Mode::Arrange;
        let spread = (self.mode != Mode::View).then(|| {
            pressed(button("spread", ""), wide)
                .occlude()
                .child(theme::glyph(Icon::Arrange, 16.))
                .when(!small, |b| b.child("ページ一覧"))
                .tooltip(tip(if wide { "1ページの編集に戻る (Ctrl+3)" } else { "全ページを大きく並べて、入れ替え・回転・外す (Ctrl+3)" }))
                .on_click(cx.listener(|this, _, window, cx| this.spread(window, cx)))
        });
        let busy = self.exporting || self.busy(cx);
        let actions = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .occlude()
            .when(busy, |d| d.child(label("処理しています…").px(px(6.))))
            .child(shelf)
            .child(
                icon_button("print", Icon::Print)
                    .tooltip(tip("印刷 (Ctrl+P)"))
                    .on_click(cx.listener(|this, _, window, cx| this.print(window, cx))),
            )
            .when(self.mode != Mode::View, |d| d.child(
                button("compact", "")
                    .gap(px(5.))
                    .child(theme::check(compact(cx)))
                    .child(if small { "軽く" } else { "画像を軽く" })
                    .tooltip(tip("保存するとき、細かすぎる画像を印刷に困らない大きさ（250dpi）に縮める。上書き保存では縮めません"))
                    .on_click(cx.listener(|_, _, _, cx| {
                        let on = compact(cx);
                        cx.set_global(Compact(!on));
                        cx.notify();
                    })),
            ))
            .child(
                pressed(button("save", ""), true)
                    .child(theme::glyph(Icon::Save, 16.))
                    .child("保存")
                    .tooltip(tip("保存のしかたを選ぶ（上書きは Ctrl+S、別の名前では F12）"))
                    .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            );
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(10.))
            .child(div().flex_1().min_w(px(40.)).truncate().font_weight(FontWeight::SEMIBOLD).child(self.name.clone()))
            .child(modes)
            .children(spread)
            .children(steps)
            .when(count > 0, |d| d.child(pages))
            .child(actions)
            .into_any_element()
    }
}

/// 打ち込んだページ番号。全角の数字でもよい。範囲の外は端のページにする
fn page_of(text: &str, count: usize) -> Option<usize> {
    let half = |c: char| if ('０'..='９').contains(&c) { char::from(b'0' + (c as u32 - '０' as u32) as u8) } else { c };
    let digits: String = text.trim().chars().map(half).collect();
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    // 桁が多すぎて読めない数も、最後のページ
    Some(digits.parse().unwrap_or(usize::MAX).clamp(1, count.max(1)) - 1)
}

/// `part`だけを入れた新しいシェルフを作る
pub fn new_shelf(name: String, part: Part) -> Result<Shelf> {
    let dir = Shelf::new_dir()?;
    let to = dir.clone();
    let pdf = engine::run(move |e| book::combine(e, &[part], &to))?;
    let shelf = Shelf { dir, name, pdf, from: None };
    shelf.save()?;
    Ok(shelf)
}

/// 開いていないシェルフの末尾に加える
pub fn add_to_shelf(mut shelf: Shelf, part: Part) -> Result<Shelf> {
    let (pdf, dir) = ((!shelf.is_empty()).then(|| shelf.pdf.clone()), shelf.dir.clone());
    shelf.pdf = engine::run(move |e| {
        let mut parts = Vec::new();
        if let Some(pdf) = pdf {
            let pages = (0..e.pages(&pdf)?.len()).collect();
            parts.push(Part { state: workfile::load(&pdf), path: pdf, pages });
        }
        parts.push(part);
        book::combine(e, &parts, &dir)
    })?;
    shelf.save()?;
    Ok(shelf)
}

impl Render for Tab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = div().size_full().flex().items_center().justify_center().rounded(px(theme::ROUND)).bg(rgb(theme::DESK));
        match (&self.doc, &self.error) {
            (Some(doc), _) => match self.mode {
                Mode::View if doc.views.len() > 1 => {
                    let panes: Vec<_> = doc.views.iter().enumerate().map(|(i, v)| self.pane(i, v, i == doc.at, cx)).collect();
                    div().size_full().flex().gap(px(6.)).children(panes)
                }
                Mode::View => body.child(doc.viewer().clone()),
                Mode::Edit => body.child(doc.editor.clone()),
                Mode::Arrange => body.child(doc.grid.clone()),
            },
            (None, Some(error)) => body.p(px(24.)).text_color(rgb(theme::WARN)).child(error.clone()),
            (None, None) => body.child(label("開いています…")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::page_of;
    use std::prelude::v1::test;

    #[test]
    fn reads_a_typed_page_number() {
        let page = |text| page_of(text, 1000);
        assert_eq!((page("1"), page(" 125 "), page("１２５")), (Some(0), Some(124), Some(124)));
        assert_eq!((page("0"), page("1001"), page("99999999999999999999999")), (Some(0), Some(999), Some(999)));
        assert_eq!((page(""), page("abc"), page("-5"), page("1.5"), page("12 3")), (None, None, None, None, None));
    }
}
