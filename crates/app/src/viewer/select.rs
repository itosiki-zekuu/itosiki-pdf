//! 閲覧の文字の選択とコピー。文字の上からのドラッグで選び、余白からのドラッグは表示を動かす。

use super::links::view_of;
use super::*;
use std::time::Duration;
use itosiki_core::select::Text;

/// 画面の外までドラッグしたときに送る間隔と、1回に送る量の上限
const ROLL: Duration = Duration::from_millis(16);
const FASTEST: f32 = 60.;

/// 何を単位に選ぶか
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Grain {
    Letter,
    Word,
    Row,
}

/// ページと、その中の文字の間の番号
type Spot = (usize, usize);

/// 選んでいる文字。押した所と、今の所。それぞれ単位の始めと終わりを持つ
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Pick {
    from: (Spot, Spot),
    to: (Spot, Spot),
}

impl Pick {
    fn ends(&self) -> (Spot, Spot) {
        (self.from.0.min(self.to.0), self.from.1.max(self.to.1))
    }

    /// `page`の中で選んでいる所
    fn within(&self, page: usize) -> Range<usize> {
        let (from, to) = self.ends();
        let start = if page == from.0 { from.1 } else { 0 };
        let end = if page == to.0 { to.1 } else { usize::MAX };
        if (from.0..=to.0).contains(&page) { start..end.max(start) } else { 0..0 }
    }
}

impl Viewer {
    fn text(&self, page: usize) -> Option<&Arc<Text>> {
        self.links.read.get(&page).map(|r| &r.text)
    }

    /// 文字の上か
    pub(super) fn on_text(&self, p: Point<f32>) -> bool {
        self.on_page(p).is_some_and(|(page, at)| self.text(page).is_some_and(|t| t.near(at.x, at.y)))
    }

    /// `p`に最も近い、文字の間・語・行
    fn grab(&self, p: Point<f32>, grain: Grain) -> Option<(Spot, Spot)> {
        let y = self.top + f64::from(p.y / self.scale());
        let page = self.layout.page_at(y);
        let at = (p - self.place(page).origin).map(|v| v / self.scale());
        let text = self.text(page)?;
        let caret = text.caret(at.x, at.y);
        let range = match grain {
            Grain::Letter => caret..caret,
            // 文字の右半分を押しても、その文字を含める
            _ => {
                let letter = text.over(at.x, at.y).unwrap_or(caret);
                if grain == Grain::Word { text.word(letter) } else { text.row(letter) }
            }
        };
        Some(((page, range.start), (page, range.end)))
    }

    pub(super) fn start_pick(&mut self, p: Point<f32>, clicks: usize, extend: bool, cx: &mut Context<Self>) {
        let grain = match clicks {
            0 | 1 => Grain::Letter,
            2 => Grain::Word,
            _ => Grain::Row,
        };
        let Some(at) = self.grab(p, grain) else { return };
        self.pick = Some(Pick { from: self.pick.filter(|_| extend).map_or(at, |old| old.from), to: at });
        self.drag = Some(Drag::Select { grain, at: p });
        self.figure = None;
        cx.notify();
    }

    pub(super) fn drag_pick(&mut self, p: Point<f32>, grain: Grain, cx: &mut Context<Self>) {
        self.drag = Some(Drag::Select { grain, at: p });
        self.extend_pick(p, grain, cx);
        if self.beyond(p) != 0. && self.roll.is_none() {
            self.roll = Some(cx.spawn(async move |this, cx| {
                while let Ok(true) = this.update(cx, |this, cx| this.roll(cx)) {
                    cx.background_executor().timer(ROLL).await;
                }
            }));
        }
    }

    fn extend_pick(&mut self, p: Point<f32>, grain: Grain, cx: &mut Context<Self>) {
        if let (Some(to), Some(pick)) = (self.grab(p, grain), &mut self.pick)
            && pick.to != to
        {
            pick.to = to;
            cx.notify();
        }
    }

    /// 画面の上下にはみ出した長さ
    fn beyond(&self, p: Point<f32>) -> f32 {
        p.y.min(0.) + (p.y - self.view.height).max(0.)
    }

    /// 画面の外へドラッグしている間、送りながら選ぶ。続けるなら true
    fn roll(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(Drag::Select { grain, at }) = self.drag else {
            self.roll = None;
            return false;
        };
        let by = self.beyond(at);
        if by == 0. {
            self.roll = None;
            return false;
        }
        self.scroll(0., -(by * 0.4).clamp(-FASTEST, FASTEST), cx);
        self.extend_pick(at, grain, cx);
        true
    }

    pub fn has_pick(&self) -> bool {
        self.pick.is_some_and(|p| p.ends().0 < p.ends().1)
    }

    pub(super) fn drop_pick(&mut self, cx: &mut Context<Self>) {
        if self.pick.take().is_some() | self.figure.take().is_some() {
            cx.notify();
        }
    }

    /// 今のページの文字を全部選ぶ
    pub(super) fn pick_all(&mut self, cx: &mut Context<Self>) {
        let (from, to) = ((self.page, 0), (self.page, usize::MAX));
        self.pick = Some(Pick { from: (from, from), to: (to, to) });
        self.figure = None;
        cx.notify();
    }

    /// 検索に使う、選んでいる文字。行をまたいでいれば続けて読む
    pub fn take_picked(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let pick = self.pick.filter(|_| self.has_pick())?;
        let page = pick.ends().0.0;
        let text: String = self.text(page)?.copy(pick.within(page)).replace('\n', "").chars().take(100).collect();
        // 見つかった所の色と重ならないよう、選んだ所は外す
        self.drop_pick(cx);
        Some(text.trim().to_owned()).filter(|t| !t.is_empty())
    }

    pub fn copy(&mut self, cx: &mut Context<Self>) {
        let Some(pick) = self.pick.filter(|_| self.has_pick()) else { return };
        let (from, to) = pick.ends();
        let pages = from.0..=to.0;
        let known: HashMap<usize, Arc<Text>> = pages.clone().filter_map(|p| Some((p, self.text(p)?.clone()))).collect();
        let join = move |text: &mut dyn FnMut(usize) -> Arc<Text>| {
            let parts: Vec<String> = pages.clone().map(|p| text(p).copy(pick.within(p))).filter(|t| !t.is_empty()).collect();
            parts.join("\n")
        };
        if known.len() == to.0 - from.0 + 1 {
            return cx.write_to_clipboard(ClipboardItem::new_string(join(&mut |p| known[&p].clone())));
        }
        // 離れたページの文字は、ここで読む
        let (path, edits) = (self.path.clone(), self.edits.clone());
        cx.spawn(async move |_, cx| {
            let read = cx.background_executor().spawn(async move {
                itosiki_core::engine::run(move |e| {
                    let mut text = |p: usize| {
                        let read = |e: &mut Engine| Ok::<_, Box<dyn std::error::Error + Send + Sync>>(Text::new(view_of(e, &path, edits.get(&p), p)?.letters()?));
                        known.get(&p).cloned().unwrap_or_else(|| Arc::new(read(e).unwrap_or_default()))
                    };
                    Ok(join(&mut text))
                })
            });
            if let Ok(text) = read.await {
                cx.update(|cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
            }
        })
        .detach();
    }

    pub(super) fn paint_pick(&self, page: usize, place: Bounds<f32>, corner: Point<f32>, window: &mut Window) {
        let (Some(pick), Some(text), s) = (self.pick, self.text(page), self.scale()) else { return };
        for a in text.areas(pick.within(page)) {
            let area = Bounds {
                origin: corner + place.origin + point(a[0] * s, a[1] * s),
                size: size((a[2] - a[0]) * s, (a[3] - a[1]) * s),
            };
            window.paint_quad(fill(area.map(px), Hsla::from(rgb(theme::ACCENT)).opacity(0.28)));
        }
    }
}
