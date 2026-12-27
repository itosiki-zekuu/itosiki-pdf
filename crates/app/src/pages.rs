//! ページの絵の管理。
//!
//! 絵は2枚重ねる。`whole`は画面に収まる大きさのページ全体、`detail`は今の倍率ちょうどで
//! 見えている範囲だけを描いたもの。拡大・移動の最中は手元の絵を伸縮して見せ、
//! 今の倍率の絵ができしだい差し替える。拡大しても絵の大きさは画面の分で済む。
//!
//! 速くめくっている間は、`whole`を小さく描いて間に合わせる。止まれば普段の大きさに描き直す。
//! 順番を待つ間に通り過ぎたページは描かない。

use crate::pace::Pace;
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use itosiki_core::document::{Image, PageView};
use itosiki_core::engine::{self, Engine};
use itosiki_core::Result;
use smallvec::smallvec;
use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

/// 同時に描く枚数
pub const JOBS: usize = 3;
/// 見えている範囲の外側に、余分に描く割合。少しの移動では描き直さずに済む
const MARGIN: f32 = 0.25;
/// 速くめくっている間の絵の大きさ（画素数）
const ROUGH: f32 = 5e5;

/// ページ左上からの画素で表した範囲
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Area {
    fn contains(&self, o: &Area) -> bool {
        self.x <= o.x && self.y <= o.y && self.x + self.w >= o.x + o.w && self.y + self.h >= o.y + o.h
    }

    fn clip(&self, o: &Area) -> Area {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let (right, bottom) = ((self.x + self.w).min(o.x + o.w), (self.y + self.h).min(o.y + o.h));
        Area { x, y, w: (right - x).max(0), h: (bottom - y).max(0) }
    }

    fn grow(&self, dx: i32, dy: i32) -> Area {
        Area { x: self.x - dx, y: self.y - dy, w: self.w + dx * 2, h: self.h + dy * 2 }
    }
}

/// 今の画面に必要な絵。倍率は1ptあたりの画素数
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Want {
    pub scale: f32,
    /// ページ全体が画面に収まる倍率
    pub fit: f32,
    /// 今の倍率での、見えている範囲とページ全体
    pub visible: Area,
    pub page: Area,
}

impl Want {
    /// 普段の、ページ全体の絵の倍率
    fn whole(&self) -> f32 {
        self.scale.min(self.fit)
    }

    /// 速くめくっている間の、ページ全体の絵の倍率
    fn rough(&self) -> f32 {
        let area = (self.page.w as f32 * self.page.h as f32).max(1.);
        self.whole().min(self.scale * (ROUGH / area).sqrt())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    Whole,
    Detail(Area),
}

pub struct Layer {
    pub scale: f32,
    pub area: Area,
    pub image: Arc<RenderImage>,
}

/// 1ページ分の描画手順と絵
#[derive(Default)]
pub struct Sheet {
    view: Option<Arc<PageView>>,
    whole: Option<Layer>,
    detail: Option<Layer>,
    /// 編集で古くなった。新しい絵ができるまでは今の絵を見せておく
    stale: bool,
    /// `whole`は、速くめくっている間の小さい絵
    rough: bool,
    pub error: Option<String>,
}

impl Sheet {
    pub fn new(view: Arc<PageView>) -> Self {
        Self { view: Some(view), ..Default::default() }
    }

    /// 次に描く絵。足りていれば None
    fn missing(&self, want: &Want, fast: bool) -> Option<(Part, f32)> {
        if self.error.is_some() {
            return None;
        }
        let whole = if fast { want.rough() } else { want.whole() };
        // 何も出ていない間は、速く描ける全体の絵を先に出す
        if self.whole.is_none() || self.stale {
            return Some((Part::Whole, whole));
        }
        // 速くめくっている間は、何か出ていれば足りる
        if fast {
            return None;
        }
        if want.scale > want.fit {
            let visible = want.visible.clip(&want.page);
            let ready = self.detail.as_ref().is_some_and(|d| d.scale == want.scale && d.area.contains(&visible));
            if !ready && visible.w > 0 && visible.h > 0 {
                let grown = visible.grow((visible.w as f32 * MARGIN) as i32, (visible.h as f32 * MARGIN) as i32);
                return Some((Part::Detail(grown.clip(&want.page)), want.scale));
            }
        } else if self.whole.as_ref().is_some_and(|w| w.scale != whole) {
            return Some((Part::Whole, whole));
        }
        self.rough.then_some((Part::Whole, whole))
    }

    /// 描画手順。文字の場所を調べるのにも使う
    pub fn view(&self) -> Option<&Arc<PageView>> {
        self.view.as_ref()
    }

    /// 下から順に重ねる絵
    pub fn layers(&self) -> impl Iterator<Item = &Layer> {
        self.whole.iter().chain(&self.detail)
    }

    fn put(&mut self, part: Part, layer: Layer, old: &mut Vec<Arc<RenderImage>>) {
        let place = match part {
            Part::Whole => {
                // 縮小して全体が収まったら、拡大した絵はもう要らない
                if std::mem::take(&mut self.stale) || self.detail.as_ref().is_some_and(|d| d.scale <= layer.scale) {
                    old.extend(self.detail.take().map(|l| l.image));
                }
                &mut self.whole
            }
            Part::Detail(_) => &mut self.detail,
        };
        old.extend(place.replace(layer).map(|l| l.image));
    }

    fn images(self) -> impl Iterator<Item = Arc<RenderImage>> {
        self.whole.into_iter().chain(self.detail).map(|l| l.image)
    }
}

/// どの絵か
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    Page(usize),
    /// 編集を反映した絵（番号は作った順）
    Preview(u64),
}

/// 背景で行う1回分の描画
pub struct Job {
    pub target: Target,
    pub part: Part,
    pub scale: f32,
    pub view: Option<Arc<PageView>>,
    /// 1つのスレッドで描く。先読みで見えているページの邪魔をしないためと、
    /// 速くめくっている間に何ページも並べて描くため
    alone: bool,
    rough: bool,
    version: u64,
    near: Near,
    asked: Instant,
}

/// 描く意味のあるページの範囲。背景のスレッドからも見る
#[derive(Clone)]
struct Near(Arc<Mutex<RangeInclusive<usize>>>);

impl Near {
    fn has(&self, target: Target) -> bool {
        match target {
            Target::Page(page) => self.0.lock().unwrap_or_else(PoisonError::into_inner).contains(&page),
            Target::Preview(_) => true,
        }
    }

    fn set(&self, range: RangeInclusive<usize>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = range;
    }

    /// `page`も入るように広げる
    fn add(&self, page: usize) {
        let mut range = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        *range = page.min(*range.start())..=page.max(*range.end());
    }
}

pub struct Drawn {
    view: Arc<PageView>,
    layer: Layer,
}

impl Job {
    /// 背景のスレッドで呼ぶ。描画手順が無ければ`load`で作る。
    /// 順番を待つ間に、離れて要らなくなったら None
    pub fn run(&self, load: impl FnOnce(&mut Engine) -> Result<Arc<PageView>> + Send + 'static) -> Result<Option<Drawn>> {
        let view = match &self.view {
            Some(view) => view.clone(),
            None => {
                let (near, target) = (self.near.clone(), self.target);
                let Some(view) = engine::run(move |e| near.has(target).then(|| load(e)).transpose())? else { return Ok(None) };
                view
            }
        };
        if !self.near.has(self.target) {
            return Ok(None);
        }
        let (image, x, y) = match self.part {
            Part::Whole if self.alone => (view.render_with(self.scale, 1)?, 0, 0),
            Part::Whole => (view.render(self.scale)?, 0, 0),
            Part::Detail(a) => (view.render_area(self.scale, a.x, a.y, a.w, a.h)?, a.x, a.y),
        };
        let area = Area { x, y, w: image.width as i32, h: image.height as i32 };
        Ok(Some(Drawn { view, layer: Layer { scale: self.scale, area, image: to_texture(image)? } }))
    }
}

/// GPUに渡す形にする
pub fn to_texture(image: Image) -> Result<Arc<RenderImage>> {
    let buffer = RgbaImage::from_raw(image.width, image.height, image.bgra).ok_or("画像の大きさが合いません")?;
    Ok(Arc::new(RenderImage::new(smallvec![Frame::new(buffer)])))
}

/// 全ページの絵と、プレビューの絵
pub struct Pages {
    /// 先読みするページ数と、絵を残しておくページ数（前後それぞれ）
    ahead: usize,
    keep: usize,
    sheets: HashMap<usize, Sheet>,
    /// 編集で描き直しになった回数
    versions: HashMap<usize, u64>,
    /// 背景で描いている最中の物
    busy: Vec<Target>,
    pace: Pace,
    near: Near,
    /// 見せているプレビュー
    preview: Option<(u64, Sheet)>,
    /// 用意中の新しいプレビュー。必要な絵がそろったら差し替える
    incoming: Option<(u64, Sheet)>,
    /// 用が済んだ絵。GPUのメモリから外す必要がある
    pub discarded: Vec<Arc<RenderImage>>,
}

impl Pages {
    pub fn new(ahead: usize, keep: usize) -> Self {
        Self {
            ahead,
            keep,
            sheets: HashMap::new(),
            versions: HashMap::new(),
            busy: Vec::new(),
            pace: Pace::default(),
            near: Near(Arc::new(Mutex::new(0..=keep))),
            preview: None,
            incoming: None,
            discarded: Vec::new(),
        }
    }

    /// 画面に出す絵。2つ目はプレビューの番号
    pub fn shown(&self, page: usize) -> (Option<&Sheet>, Option<u64>) {
        match &self.preview {
            Some((no, sheet)) => (Some(sheet), Some(*no)),
            None => (self.sheets.get(&page), None),
        }
    }

    pub fn set_preview(&mut self, no: u64, view: Arc<PageView>) {
        if let Some((_, old)) = self.incoming.replace((no, Sheet::new(view))) {
            self.discarded.extend(old.images());
        }
    }

    pub fn clear_preview(&mut self) {
        for (_, old) in self.preview.take().into_iter().chain(self.incoming.take()) {
            self.discarded.extend(old.images());
        }
    }

    /// 描いている最中の枚数
    pub fn busy(&self) -> usize {
        self.busy.len()
    }

    /// 同時に描ける枚数に達した
    pub fn full(&self) -> bool {
        self.busy.len() >= JOBS
    }

    /// 編集したページを描き直しにする
    pub fn renew(&mut self, page: usize) {
        *self.versions.entry(page).or_default() += 1;
        if let Some(sheet) = self.sheets.get_mut(&page) {
            sheet.view = None;
            sheet.error = None;
            sheet.stale = true;
        }
    }

    /// 表示中のページのために、次に描くもの
    pub fn next(&mut self, page: usize, want: &Want) -> Option<Job> {
        let Some((no, sheet)) = self.incoming.as_ref().or(self.preview.as_ref()) else {
            return self.next_for(page, want, false);
        };
        let target = Target::Preview(*no);
        if self.busy.contains(&target) {
            return None;
        }
        let (part, scale) = sheet.missing(want, false)?;
        let view = sheet.view.clone();
        let near = self.near.clone();
        let job = Job { target, part, scale, view, alone: false, rough: false, version: 0, near, asked: Instant::now() };
        self.busy.push(target);
        Some(job)
    }

    /// `page`のために、次に描くもの。渡した分は描いている最中として覚える
    pub fn next_for(&mut self, page: usize, want: &Want, ahead: bool) -> Option<Job> {
        let target = Target::Page(page);
        if self.busy.contains(&target) {
            return None;
        }
        let fast = self.pace.fast();
        if !ahead && self.pace.late() {
            return None;
        }
        let sheet = self.sheets.get(&page);
        let (part, scale) = sheet.unwrap_or(&Sheet::default()).missing(want, fast)?;
        let view = sheet.and_then(|s| s.view.clone());
        self.busy.push(target);
        self.near.add(page);
        Some(Job {
            target,
            part,
            scale,
            view,
            alone: ahead || fast,
            rough: part == Part::Whole && scale < want.whole(),
            version: self.version(page),
            near: self.near.clone(),
            asked: Instant::now(),
        })
    }

    /// 先読みするページのうち、まだ絵が無いもの。普段は前後を近い順に、速くめくっている間は行き先を選ぶ
    pub fn next_ahead(&self, page: usize, count: usize) -> Option<usize> {
        let fast = self.pace.fast();
        let lacks = |p: &usize| {
            let short = |s: &Sheet| s.error.is_none() && (s.whole.is_none() || s.rough && !fast);
            !self.busy.contains(&Target::Page(*p)) && self.sheets.get(p).is_none_or(short)
        };
        if fast {
            return self.pace.ahead(page, count, JOBS, self.keep * 2).find(lacks);
        }
        let near = (1..=self.ahead).flat_map(|d| [Some(page + d).filter(|p| *p < count), page.checked_sub(d)]);
        near.flatten().find(lacks)
    }

    /// 先読みで同時に描く枚数
    pub fn jobs_ahead(&self) -> usize {
        if self.pace.fast() { JOBS } else { JOBS - 1 }
    }

    /// 見ているページが`from`から変わった
    pub fn turned(&mut self, from: usize, page: usize) {
        self.pace.turned(Instant::now(), page as isize - from as isize);
        self.keep_near(page);
    }

    /// 速くめくっている最中か
    pub fn fast(&self) -> bool {
        self.pace.fast()
    }

    /// 描くのが追いついていないか
    pub fn behind(&self) -> bool {
        self.pace.behind()
    }

    /// めくり終えた。次の描画から普段の絵にする
    pub fn stop(&mut self, page: usize) {
        self.pace.stop();
        self.keep_near(page);
    }

    fn version(&self, page: usize) -> u64 {
        self.versions.get(&page).copied().unwrap_or_default()
    }

    /// 描けた絵をしまう
    pub fn put(&mut self, page: usize, job: Job, result: Result<Option<Drawn>>) {
        self.busy.retain(|t| *t != job.target);
        let Some(result) = result.transpose() else { return };
        self.pace.took(job.asked.elapsed());
        let sheet = match job.target {
            // 離れたページと、描いている間に編集されたページの絵は使わない
            Target::Page(p) if (p.abs_diff(page) <= self.keep || self.near.has(job.target)) && self.version(p) == job.version => {
                Some(self.sheets.entry(p).or_default())
            }
            Target::Page(_) => None,
            Target::Preview(no) => {
                self.incoming.iter_mut().chain(&mut self.preview).find(|(n, _)| *n == no).map(|(_, sheet)| sheet)
            }
        };
        match (sheet, result) {
            (Some(sheet), Ok(drawn)) => {
                sheet.view = Some(drawn.view);
                if job.part == Part::Whole {
                    sheet.rough = job.rough;
                }
                sheet.put(job.part, drawn.layer, &mut self.discarded);
            }
            (Some(sheet), Err(e)) => sheet.error = Some(e.to_string()),
            // もう使わない絵。まだGPUには送っていないので、そのまま捨てる
            (None, _) => {}
        }
    }

    /// 新しいプレビューの絵がそろっていれば、今のプレビューと差し替える
    pub fn swap_preview(&mut self, want: &Want) {
        if self.incoming.as_ref().is_some_and(|(_, sheet)| sheet.missing(want, false).is_none())
            && let Some((_, old)) = std::mem::replace(&mut self.preview, self.incoming.take())
        {
            self.discarded.extend(old.images());
        }
    }

    /// 作り直す前の絵を引き継ぐ。`from`は新しい並びの各ページが、前は何番目だったか
    pub fn follow(&mut self, old: &mut Self, from: &[Option<usize>]) {
        for (page, before) in from.iter().enumerate() {
            if let Some(before) = before
                && old.sheets.get(before).is_some_and(|s| !s.stale && s.error.is_none())
                && let Some(sheet) = old.sheets.remove(before)
            {
                self.sheets.insert(page, sheet);
            }
        }
    }

    /// 全部の絵を手放す
    pub fn clear(&mut self) -> Vec<Arc<RenderImage>> {
        self.clear_preview();
        self.discarded.extend(self.sheets.drain().flat_map(|(_, sheet)| sheet.images()));
        std::mem::take(&mut self.discarded)
    }

    /// 離れたページの絵を捨て、描き始めていない分もやめる
    pub fn keep_near(&mut self, page: usize) {
        self.near.set(match (self.pace.fast(), self.pace.back()) {
            (true, false) => page..=page + self.keep * 2,
            (true, true) => page.saturating_sub(self.keep * 2)..=page,
            _ => page.saturating_sub(self.keep)..=page + self.keep,
        });
        for (_, sheet) in self.sheets.extract_if(|p, _| p.abs_diff(page) > self.keep && !self.near.has(Target::Page(*p))) {
            self.discarded.extend(sheet.images());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(scale: f32, area: Area) -> Layer {
        let image = Image { width: 1, height: 1, bgra: vec![3, 2, 1, 255] };
        Layer { scale, area, image: to_texture(image).unwrap() }
    }

    fn want(scale: f32, x: i32, y: i32) -> Want {
        let page = Area { x: 0, y: 0, w: (600. * scale) as i32, h: (800. * scale) as i32 };
        Want { scale, fit: 1., visible: Area { x, y, w: 800, h: 800 }, page }
    }

    #[test]
    fn texture_is_bgra() {
        assert_eq!(layer(1., Area::default()).image.as_bytes(0).unwrap(), [3, 2, 1, 255]);
    }

    #[test]
    fn draws_the_whole_first_then_only_what_is_visible() {
        let mut sheet = Sheet::default();
        let mut old = Vec::new();
        assert_eq!(sheet.missing(&want(4., 400, 400), false), Some((Part::Whole, 1.)));
        sheet.put(Part::Whole, layer(1., Area { x: 0, y: 0, w: 600, h: 800 }), &mut old);

        let (part, scale) = sheet.missing(&want(4., 100, 400), false).unwrap();
        // 余分に描くが、ページの外には出ない
        assert_eq!((part, scale), (Part::Detail(Area { x: 0, y: 200, w: 1100, h: 1200 }), 4.));
        let Part::Detail(area) = part else { unreachable!() };
        sheet.put(part, layer(4., area), &mut old);
        assert_eq!(sheet.missing(&want(4., 100, 400), false), None);
        assert_eq!(sheet.missing(&want(4., 200, 500), false), None, "少しの移動では描き直さない");
        assert!(sheet.missing(&want(4., 900, 400), false).is_some());
        assert_eq!(sheet.missing(&want(4.1, 100, 400), false).unwrap().1, 4.1, "倍率は段階に丸めない");

        assert_eq!(sheet.missing(&want(0.5, 0, 0), false), Some((Part::Whole, 0.5)));
        assert!(old.is_empty());
        sheet.put(Part::Whole, layer(0.5, Area::default()), &mut old);
        assert_eq!(old.len(), 1);
    }

    fn drawn() -> Sheet {
        let mut sheet = Sheet::default();
        sheet.put(Part::Whole, layer(1., Area::default()), &mut Vec::new());
        sheet
    }

    #[test]
    fn keeps_only_near_pages() {
        let mut pages = Pages::new(1, 2);
        assert_eq!(pages.next_ahead(0, 3), Some(1));
        assert_eq!(pages.next_ahead(2, 3), Some(1));
        assert_eq!(pages.next_ahead(0, 1), None);
        pages.sheets.extend((0..6).map(|p| (p, drawn())));
        assert_eq!(pages.next_ahead(3, 6), None);
        pages.keep_near(5);
        let mut left: Vec<_> = pages.sheets.keys().copied().collect();
        left.sort_unstable();
        assert_eq!((left, pages.discarded.len()), (vec![3, 4, 5], 3));
    }

    #[test]
    fn carries_images_over_to_a_new_order() {
        let (mut old, mut new) = (Pages::new(1, 2), Pages::new(1, 2));
        old.sheets.extend((0..3).map(|p| (p, drawn())));
        old.renew(1);
        new.follow(&mut old, &[Some(2), None, Some(1), Some(9)]);
        assert_eq!(new.sheets.keys().collect::<Vec<_>>(), [&0], "描き直しになる絵は引き継がない");
        assert_eq!((new.clear().len(), old.clear().len()), (1, 2));
    }

    #[test]
    fn redraws_an_edited_page_while_showing_the_old_one() {
        let mut pages = Pages::new(1, 2);
        let want = want(1., 0, 0);
        let first = pages.next_for(0, &want, false).unwrap();
        assert!(pages.next_for(0, &want, false).is_none(), "同じページを二重に描かない");
        pages.renew(0);
        pages.put(0, first, Err("古い結果".into()));
        assert!(pages.shown(0).0.is_none(), "描いている間に編集されたら使わない");

        pages.sheets.insert(0, drawn());
        assert!(pages.next_for(0, &want, false).is_none());
        pages.renew(0);
        assert_eq!(pages.shown(0).0.unwrap().layers().count(), 1);
        assert_eq!(pages.next_for(0, &want, false).unwrap().part, Part::Whole);
    }
    #[test]
    fn shows_a_small_image_while_turning_fast() {
        let (near, far) = (want(1., 0, 0), want(4., 400, 400));
        let mut sheet = Sheet::default();
        assert_eq!(sheet.missing(&want(2., 0, 0), true), Some((Part::Whole, 1.)), "全体の絵より細かくはしない");
        sheet.put(Part::Whole, layer(0.5, Area::default()), &mut Vec::new());
        sheet.rough = true;
        assert_eq!(sheet.missing(&near, true), None, "何か出ていれば足りる");
        assert_eq!(sheet.missing(&near, false), Some((Part::Whole, 1.)), "止まれば描き直す");
        // 拡大していれば、見えている所を先に、全体を後に描き直す
        let (part, scale) = sheet.missing(&far, false).unwrap();
        assert!(matches!(part, Part::Detail(_)));
        let Part::Detail(area) = part else { unreachable!() };
        sheet.put(part, layer(scale, area), &mut Vec::new());
        assert_eq!(sheet.missing(&far, false), Some((Part::Whole, 1.)));
    }

    #[test]
    fn gives_up_pages_already_passed() {
        let mut pages = Pages::new(1, 2);
        let want = want(1., 0, 0);
        let job = pages.next_for(0, &want, false).unwrap();
        pages.turned(0, 50);
        assert!(job.run(|_| panic!("描かない")).unwrap().is_none());
        pages.put(50, job, Ok(None));
        assert_eq!(pages.busy(), 0, "やめた分の枠を空ける");
        let job = pages.next_for(50, &want, false).unwrap();
        assert!(job.near.has(job.target));
    }
}
