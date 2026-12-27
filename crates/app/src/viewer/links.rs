//! 閲覧のリンク。行き先の小窓、移動、戻る・進む。
//!
//! 普通のクリックとドラッグは文字を選ぶのに使うので、移動は Ctrl＋クリックにする。

use super::*;
use std::collections::HashSet;
use std::time::Duration;
use itosiki_core::document::Figure;
use itosiki_core::links::{self, Link, Numbers, Target as To};
use itosiki_core::select::Text;

/// 小窓を出すまでの時間と、「Ctrl＋クリック」の案内を出しておく時間
const WAIT: Duration = Duration::from_millis(250);
const HINT: Duration = Duration::from_millis(2500);
/// 小窓の幅の上限と、高さの範囲
const WIDE: f32 = 620.;
const TALL: std::ops::RangeInclusive<f32> = 160. ..=460.;
/// 左の目次と検索の結果から出す小窓を、行の高さよりどれだけ上から始めるか。見つけた文字の上に見せる余白（pt）
const RISE: f32 = 70.;
const AHEAD: f32 = 60.;
/// 下に浮いている拡大のボタンを隠さないように空ける高さ
const TOOLS: f32 = 52.;
/// 戻れる回数
const STEPS: usize = 100;

/// 読んだページの文字・リンク・画像
pub(super) struct Read {
    pub text: Arc<Text>,
    links: Vec<Link>,
    pub figures: Vec<Figure>,
    /// どの番号の表で読んだか
    numbers: Arc<Numbers>,
}

/// 戻る・進むで帰る所
#[derive(Clone, Copy, PartialEq)]
struct Stay {
    page: usize,
    offset: f64,
    zoom: f32,
    left: f32,
}

/// 左の目次と検索の結果で、当てているか選んでいる行の行き先
#[derive(Clone)]
pub struct Aim {
    pub page: usize,
    pub top: Option<f32>,
    /// 検索の一致の番号
    pub nth: Option<usize>,
    /// 行の、窓の中での高さ
    pub y: Pixels,
    /// キーで選んだときは、ここがアクティブな間だけ出す
    pub focus: Option<FocusHandle>,
}

pub(super) struct Links {
    aim: Option<Aim>,
    aiming: Option<Task<()>>,
    pub read: HashMap<usize, Read>,
    reading: HashSet<usize>,
    numbers: Arc<Numbers>,
    /// カーソルを当てているリンク（ページ、その中の番号）
    over: Option<(usize, usize)>,
    open: bool,
    wait: Option<Task<()>>,
    /// Ctrlを押さずにリンクを押した所
    hint: Option<(Point<f32>, Task<()>)>,
    pub peep: Pages,
    back: Vec<Stay>,
    ahead: Vec<Stay>,
    /// 検索の一致などを続けて送っている間は、始めの所にだけ戻れるようにする
    stepping: bool,
    /// 大きさが決まったら移る所
    arrive: Option<f32>,
}

impl Links {
    pub(super) fn copy_from(&mut self, other: &Self) {
        self.numbers = other.numbers.clone();
    }

    pub fn new() -> Self {
        Self {
            aim: None,
            aiming: None,
            read: HashMap::new(),
            reading: HashSet::new(),
            numbers: Arc::default(),
            over: None,
            open: false,
            wait: None,
            hint: None,
            peep: Pages::new(0, 2),
            back: Vec::new(),
            ahead: Vec::new(),
            stepping: false,
            arrive: None,
        }
    }

    pub fn is_over(&self) -> bool {
        self.over.is_some()
    }

    pub fn forget(&mut self, page: usize) {
        self.read.remove(&page);
        self.reading.remove(&page);
        self.peep.renew(page);
    }

    pub fn keep_near(&mut self, page: usize) {
        self.read.retain(|p, _| p.abs_diff(page) <= KEEP);
    }

    /// 動かしたので、次に飛ぶときは今の所を覚える
    pub fn rest(&mut self) {
        self.stepping = false;
    }

    /// 作り直した画面に、戻る所を引き継ぐ
    pub fn follow(&mut self, old: &mut Self, from: &[Option<usize>]) {
        let moved = |stays: &mut Vec<Stay>| {
            let at = |s: Stay| from.iter().position(|f| *f == Some(s.page)).map(|page| Stay { page, ..s });
            std::mem::take(stays).into_iter().filter_map(at).collect()
        };
        (self.back, self.ahead) = (moved(&mut old.back), moved(&mut old.ahead));
    }
}

/// ページの文字。編集があれば、反映した後のもの
pub(super) fn view_of(e: &mut Engine, path: &std::path::Path, edits: Option<&State>, page: usize) -> itosiki_core::Result<Arc<itosiki_core::document::PageView>> {
    match edits {
        Some(edits) => e.preview_view(path, edits, page),
        None => e.view(path, page),
    }
}

impl Viewer {
    /// 印刷上のページ番号の表を受け取り、「P.582」のような文字の行き先を調べ直す
    pub fn set_numbers(&mut self, numbers: Arc<Numbers>, cx: &mut Context<Self>) {
        self.links.numbers = numbers;
        self.links.reading.clear();
        self.draw_pages(cx);
    }

    /// 文字とリンク、画像の場所を背景で読む
    pub(super) fn read_page(&mut self, page: usize, cx: &mut Context<Self>) {
        let numbers = self.links.numbers.clone();
        let known = self.links.read.get(&page).is_some_and(|r| Arc::ptr_eq(&r.numbers, &numbers));
        if known || self.sheets.fast() || !self.links.reading.insert(page) {
            return;
        }
        let (path, edits) = (self.path.clone(), self.edits.get(&page).cloned());
        cx.spawn(async move |this, cx| {
            let (used, sent) = (numbers.clone(), edits.clone());
            let read = cx.background_executor().spawn(async move {
                itosiki_core::engine::run(move |e| {
                    let shown = view_of(e, &path, sent.as_ref(), page)?;
                    // 編集を反映したPDFはこのページだけなので、行き先は元のPDFから読む
                    let links = e.view(&path, page)?.links(&shown.glyphs()?, &used);
                    Ok((Text::new(shown.letters()?), links, shown.figures().unwrap_or_default()))
                })
            });
            let (text, links, figures) = read.await.unwrap_or_default();
            let _ = this.update(cx, |this, cx| {
                if Arc::ptr_eq(&this.links.numbers, &numbers) && this.edits.get(&page) == edits.as_ref() {
                    this.links.reading.remove(&page);
                    this.links.read.insert(page, Read { text: Arc::new(text), links, figures, numbers });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    // ------------------------------------------------------------ カーソル

    /// `p`（画面の左上から）にあるページと、その中の位置（pt）
    pub(super) fn on_page(&self, p: Point<f32>) -> Option<(usize, Point<f32>)> {
        let page = self.visible().find(|page| self.place(*page).contains(&p))?;
        Some((page, (p - self.place(page).origin).map(|v| v / self.scale())))
    }

    pub(super) fn link_at(&self, p: Point<f32>) -> Option<(usize, usize)> {
        let (page, at) = self.on_page(p)?;
        Some((page, links::at(&self.links.read.get(&page)?.links, at.x, at.y)?))
    }

    pub(super) fn link(&self, (page, nth): (usize, usize)) -> Option<&Link> {
        self.links.read.get(&page)?.links.get(nth)
    }

    pub(super) fn hover(&mut self, over: Option<(usize, usize)>, cx: &mut Context<Self>) {
        if self.links.over == over {
            return;
        }
        // 出ている間に隣のリンクへ移ったら、すぐに替える
        self.links.open &= over.is_some();
        self.links.over = over;
        self.links.wait = over.filter(|_| !self.links.open).map(|_| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(WAIT).await;
                let _ = this.update(cx, |this, cx| {
                    this.links.open = true;
                    this.draw_peep(cx);
                    cx.notify();
                });
            })
        });
        self.draw_peep(cx);
        cx.notify();
    }

    /// Ctrlを押さずにリンクを押した
    pub(super) fn hint(&mut self, at: Point<f32>, cx: &mut Context<Self>) {
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HINT).await;
            let _ = this.update(cx, |this, cx| {
                this.links.hint = None;
                cx.notify();
            });
        });
        self.links.hint = Some((at, timer));
        cx.notify();
    }

    // ------------------------------------------------------------ 移動

    /// リンクを開く。Ctrlだけなら移動、Shiftだけなら左右に並べ、両方なら別のタブ
    pub(super) fn open_link(&mut self, link: (usize, usize), m: Modifiers, cx: &mut Context<Self>) {
        self.links.hint = None;
        let Some(link) = self.link(link) else { return };
        match link.to.clone() {
            To::Uri(uri) => cx.emit(Ask::Web(uri)),
            To::Page { page, top } if m.shift => cx.emit(Ask::Away { page, top, side: !m.control }),
            To::Page { page, top } => self.jump(page, top, cx),
        }
    }

    /// 今の所を覚えて、`page`の上端から`top`の所へ
    pub fn jump(&mut self, page: usize, top: Option<f32>, cx: &mut Context<Self>) {
        self.leave(false);
        self.land(page, top, cx);
    }

    pub fn land(&mut self, page: usize, top: Option<f32>, cx: &mut Context<Self>) {
        let page = page.min(self.pages.len() - 1);
        self.aim(None, cx);
        match top {
            Some(top) if self.view.width > 0. => self.go_to_offset(page, f64::from(top) - GAP, cx),
            _ => {
                self.links.arrive = top;
                self.go_to(page, cx);
            }
        }
    }

    /// 大きさが決まった
    pub(super) fn arrive(&mut self, cx: &mut Context<Self>) {
        let top = self.links.arrive.take();
        self.land(self.page, top, cx);
    }

    /// 番号や一覧で選んだページへ。隣のページに送るだけなら覚えない
    pub fn visit(&mut self, page: usize, cx: &mut Context<Self>) {
        if page.abs_diff(self.page) > 1 {
            self.leave(true);
        }
        self.go_to(page, cx);
    }

    fn here(&self) -> Stay {
        Stay { page: self.page, offset: self.offset(), zoom: self.zoom, left: self.left }
    }

    /// 今の所を、戻る先に加える。`step`は、続けて送っている途中かもしれない
    pub(super) fn leave(&mut self, step: bool) {
        let here = self.here();
        if step && self.links.stepping || self.links.back.last() == Some(&here) || self.view.width == 0. {
            return;
        }
        self.links.stepping = step;
        self.links.ahead.clear();
        self.links.back.push(here);
        if self.links.back.len() > STEPS {
            self.links.back.remove(0);
        }
    }

    pub fn can_step(&self, back: bool) -> bool {
        !if back { &self.links.back } else { &self.links.ahead }.is_empty()
    }

    /// 戻る・進む。倍率と横の位置も元どおりにする
    pub fn step(&mut self, back: bool, cx: &mut Context<Self>) {
        let here = self.here();
        let links = &mut self.links;
        let (from, to) = if back { (&mut links.back, &mut links.ahead) } else { (&mut links.ahead, &mut links.back) };
        let Some(stay) = from.pop() else { return };
        to.push(here);
        links.stepping = false;
        (self.zoom, self.left, self.seek) = (stay.zoom, stay.left, false);
        self.go_to_offset(stay.page, stay.offset, cx);
        // ツールバーの戻る・進むを描き直す
        cx.emit(Ask::Moved);
    }

    // ------------------------------------------------------------ 行き先の小窓

    /// 左の行の行き先を見せる。カーソルを当てただけなら、少し待ってから出す
    pub fn aim(&mut self, aim: Option<Aim>, cx: &mut Context<Self>) {
        self.links.aiming = None;
        match aim {
            Some(aim) if aim.focus.is_none() && self.links.aim.is_none() => {
                self.links.aiming = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(WAIT).await;
                    let _ = this.update(cx, |this, cx| {
                        this.links.aim = Some(aim);
                        this.draw_peep(cx);
                        cx.notify();
                    });
                }));
            }
            aim if aim.is_some() || self.links.aim.is_some() => {
                self.links.aim = aim;
                self.draw_peep(cx);
                cx.notify();
            }
            _ => {}
        }
    }

    /// アクティブでなくなった所の小窓をしまう
    pub(super) fn check_aim(&mut self, window: &Window) {
        self.links.aim.take_if(|aim| aim.focus.as_ref().is_some_and(|focus| !focus.is_focused(window)));
    }

    /// カーソルが本文に来たので、当てて出した小窓をしまう
    pub(super) fn end_hover(&mut self, cx: &mut Context<Self>) {
        if self.links.aiming.is_some() || self.links.aim.as_ref().is_some_and(|aim| aim.focus.is_none()) {
            self.aim(None, cx);
        }
    }

    /// 小窓で囲む一致
    fn peep_hit(&self) -> Option<(usize, usize)> {
        match &self.links.aim {
            Some(aim) => Some((aim.page, aim.nth?)),
            None => self.hit,
        }
    }

    fn aimed(&self, aim: &Aim) -> Option<(usize, Option<f32>, Bounds<f32>, f32)> {
        let info = self.pages.get(aim.page)?;
        let wide = (self.view.width - 32.).min(WIDE);
        let s = wide / info.width;
        let tall = (info.height * s).clamp(*TALL.start(), *TALL.end()).min(self.view.height - 16.);
        let y = (f32::from(aim.y - self.corner.y) - RISE).clamp(8., (self.view.height - tall - TOOLS).max(8.));
        let found = || {
            let area = self.places.get(&aim.page)?.as_ref()?.get(aim.nth?)?.areas.first()?;
            Some((area[1] - AHEAD).max(0.))
        };
        Some((aim.page, aim.top.or_else(found), Bounds { origin: point(16., y), size: size(wide, tall) }, s))
    }

    /// 小窓に出すページ・上端からの位置・画面での範囲・倍率
    fn peeped(&self) -> Option<(usize, Option<f32>, Bounds<f32>, f32)> {
        if let Some(aim) = &self.links.aim {
            return self.aimed(aim);
        }
        let over = self.links.over.filter(|_| self.links.open && self.drag.is_none())?;
        let To::Page { page, top } = self.link(over)?.to else { return None };
        let info = self.pages.get(page)?;
        let (from, to) = self.link_rows(over)?;
        let wide = (self.view.width - 32.).min(WIDE);
        let s = wide / info.width;
        let (above, below) = (from.y - 16., self.view.height - to.y - 16.);
        let tall = above.max(below).min(info.height * s).clamp(*TALL.start(), *TALL.end());
        let y = if below >= tall || below >= above { to.y + 8. } else { from.y - 8. - tall };
        let x = (from.x - 24.).clamp(16., (self.view.width - wide - 16.).max(16.));
        Some((page, top, Bounds { origin: point(x, y), size: size(wide, tall) }, s))
    }

    /// リンクの、画面での左上と右下
    fn link_rows(&self, over: (usize, usize)) -> Option<(Point<f32>, Point<f32>)> {
        let (s, corner) = (self.scale(), self.place(over.0).origin);
        let all = self.link(over)?.areas.iter().copied().reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])?;
        Some((corner + point(all[0] * s, all[1] * s), corner + point(all[2] * s, all[3] * s)))
    }

    /// 小窓の中での、ページの場所。行き先を上に寄せる
    fn peep_place(&self, page: usize, top: Option<f32>, room: Size<f32>, s: f32) -> Bounds<f32> {
        let info = self.pages[page];
        let up = ((top.unwrap_or(0.) - 10.) * s).min(info.height * s - room.height).max(0.);
        let snap = |v: f32| (v * self.factor).round() / self.factor;
        Bounds { origin: point(0., -snap(up)), size: size(info.width * s, info.height * s) }
    }

    pub(super) fn draw_peep(&mut self, cx: &mut Context<Self>) {
        for image in self.links.peep.discarded.drain(..) {
            cx.drop_image(image, None);
        }
        let Some((page, top, room, s)) = self.peeped() else { return };
        self.links.peep.keep_near(page);
        self.find_places(page, cx);
        if self.links.peep.busy() == 0 {
            let want = self.want_in(page, self.peep_place(page, top, room.size, s), s, room.size);
            if let Some(job) = self.links.peep.next_for(page, &want, false) {
                self.draw(job, For::Peep, cx);
            }
        }
    }

    /// 小窓に出しているページ
    pub(super) fn peep_page(&self) -> usize {
        self.peeped().map_or(self.page, |(page, ..)| page)
    }

    /// 行き先の小窓。外部へのリンクは、行き先の文字だけ出す
    pub(super) fn peep(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let chip = || div().px(px(10.)).py(px(4.)).rounded(px(8.)).bg(rgb(theme::INK)).text_color(white());
        let over = self.links.over.filter(|_| self.links.aim.is_none() && self.links.open && self.drag.is_none());
        if let Some(over) = over
            && let To::Uri(uri) = &self.link(over)?.to
        {
            let (from, to) = self.link_rows(over)?;
            let text = format!("{uri}　Ctrl＋クリックで開く");
            let card = chip().absolute().left(px(from.x.max(8.))).top(px(to.y + 8.)).max_w(px(WIDE)).child(text);
            return Some(card.into_any_element());
        }
        let (page, top, room, s) = self.peeped()?;
        let entity = cx.entity();
        let drawing = canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                let this = entity.read(cx);
                let place = this.peep_place(page, top, room.size, s);
                let corner = bounds.origin.map(f32::from);
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    this.paint_page(page, &this.links.peep, this.peep_hit(), place, s, corner, window);
                });
            },
        );
        let printed = self.links.numbers.printed(page).filter(|p| *p != (page + 1).to_string());
        let printed = printed.map_or(String::new(), |p| format!("（紙面 P.{p}）"));
        let how = match &self.links.aim {
            Some(Aim { focus: Some(_), .. }) => "Enterで移動",
            Some(_) => "クリックで移動",
            None => "Ctrl＋クリックで移動",
        };
        let text = format!("{} / {} ページ{printed}　{how}", page + 1, self.pages.len());
        let card = div()
            .absolute()
            .left(px(room.origin.x))
            .top(px(room.origin.y))
            .w(px(room.size.width))
            .h(px(room.size.height))
            .bg(white())
            .border_1()
            .border_color(rgb(theme::LINE))
            .rounded(px(6.))
            .overflow_hidden()
            .shadow_lg()
            .child(drawing.size_full())
            .child(chip().absolute().right(px(8.)).bottom(px(8.)).child(text));
        Some(card.into_any_element())
    }

    /// 「Ctrl＋クリックで移動」の案内
    pub(super) fn hint_view(&self) -> Option<impl IntoElement + use<>> {
        let (at, _) = self.links.hint.as_ref()?;
        let left = (at.x - 90.).clamp(8., (self.view.width - 400.).max(8.));
        let card = div()
            .absolute()
            .left(px(left))
            .top(px((at.y - 52.).max(8.)))
            .px(px(12.))
            .py(px(7.))
            .rounded(px(10.))
            .bg(rgb(theme::ACCENT))
            .text_color(white())
            .shadow_lg()
            .child("Ctrl＋クリックで移動　（Shift＋クリックで隣に並べる）");
        Some(card)
    }

    /// 文字から見つけた行き先には下線を引く。カーソルを当てたリンクは塗る
    pub(super) fn paint_links(&self, page: usize, place: Bounds<f32>, corner: Point<f32>, window: &mut Window) {
        let (Some(read), s) = (self.links.read.get(&page), self.scale()) else { return };
        for (nth, link) in read.links.iter().enumerate() {
            let on = self.links.over == Some((page, nth));
            for a in &link.areas {
                let from = corner + place.origin + point(a[0] * s, a[1] * s);
                let (w, h) = ((a[2] - a[0]) * s, (a[3] - a[1]) * s);
                let mut paint = |y: f32, h: f32, opacity: f32| {
                    let area = Bounds { origin: from + point(0., y), size: size(w, h) }.map(px);
                    window.paint_quad(fill(area, Hsla::from(rgb(theme::ACCENT)).opacity(opacity)));
                };
                if on {
                    paint(0., h, 0.16);
                }
                if on || link.guessed {
                    paint(h, 1., if on { 0.9 } else { 0.55 });
                }
            }
        }
    }
}
