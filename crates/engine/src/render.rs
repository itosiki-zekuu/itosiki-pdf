//! 描画と文字の読み取りをするスレッド。フォントや字形の控えを全スレッドで共用し、ページをまたいで使い回す。

use crate::figures::{self, Figure};
use crate::cuts::{self, Cuts, Region};
use crate::runs::{self, Runs};
use crate::shrink::{self, Sizes};
use crate::strokes::{self, Stroke};
use crate::text::{self, Line};
use crate::widths::{self, Places};
use crate::{Area, Error, Image};
use bytes::BytesMut;
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::{PixmapMut, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{DisplayList, ImageCache, RenderCache, RenderSettings};
use std::collections::VecDeque;
use std::ops::Range;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::channel;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;

/// これより低い帯には分けない（分ける手間の方が大きくなるため）
const MIN_BAND: i32 = 64;
/// 控えは消す手段がないので、このページ数を描いたら作り直す
const PAGES_PER_CACHE: usize = 512;
/// 展開した画像を残しておく量（バイト）。文書の全スレッドで共用する
const IMAGE_CACHE: usize = 512 << 20;
/// ページの描画手順を残しておく量（バイト）
const LISTS: usize = 512 << 20;
/// これよりページの多い文書の文字は、スレッドごとの控えで読む。
/// フォントを読む手間はスレッドの数だけ増えるが、共用すると字ごとの取り合いの方が長くなる
const MANY_PAGES: usize = 64;
/// 1つの帯の縦横の上限（画素）
const MAX_SIDE: i32 = u16::MAX as i32;
/// 1画素より細い線は、この太さまでは細さに応じて薄く描く
const MIN_LINE_WIDTH: f32 = 0.2;

type Work = Box<dyn for<'a> FnOnce(&'a Pdf, &mut Local<'a, '_>, &InterpreterSettings) + Send>;

/// 仕事の列。まとめて入れて、全スレッドを同時に起こす
#[derive(Default)]
struct Queue {
    /// 仕事と、もう増えないかどうか
    jobs: Mutex<(VecDeque<Work>, bool)>,
    changed: Condvar,
}

impl Queue {
    fn push(&self, jobs: Vec<Work>) {
        lock(&self.jobs).0.extend(jobs);
        self.changed.notify_all();
    }

    fn pop(&self) -> Option<Work> {
        let waiting = |(jobs, closed): &mut (VecDeque<Work>, bool)| jobs.is_empty() && !*closed;
        let mut jobs = self.changed.wait_while(lock(&self.jobs), waiting).unwrap_or_else(PoisonError::into_inner);
        jobs.0.pop_front()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) struct Pool {
    queue: Arc<Queue>,
    threads: usize,
}

impl Drop for Pool {
    fn drop(&mut self) {
        lock(&self.queue.jobs).1 = true;
        self.queue.changed.notify_all();
    }
}

impl Pool {
    pub fn new(pdf: Arc<Pdf>, settings: InterpreterSettings, threads: usize) -> Self {
        let threads = threads.max(1);
        let queue = Arc::<Queue>::default();
        let jobs = queue.clone();
        thread::spawn(move || {
            let shared = Shared::default();
            let run = || work(&pdf, &shared, &settings, &jobs);
            thread::scope(|scope| {
                for _ in 1..threads {
                    scope.spawn(run);
                }
                run();
            });
        });
        Self { queue, threads }
    }

    pub fn render(&self, page: usize, scale: f32, area: Area, threads: usize) -> Result<Image, Error> {
        if area.width <= 0 || area.height <= 0 {
            return Err(Error::EmptyArea);
        }
        let bands = (area.height / MIN_BAND).clamp(1, threads.clamp(1, self.threads) as i32);
        if area.width > MAX_SIDE || area.height / bands >= MAX_SIDE {
            return Err(Error::EmptyArea);
        }
        let edge = |i: i32| (i64::from(area.height) * i64::from(i) / i64::from(bands)) as i32;
        let row = area.width as usize * 4;
        // 1枚の絵を帯に切り分けて渡し、それぞれのスレッドが自分の所へ直接描く
        let mut rest = BytesMut::with_capacity(row * area.height as usize);
        let parts = (0..bands).map(|i| {
            let (top, height) = (edge(i), edge(i + 1) - edge(i));
            let after = rest.split_off(row * height as usize);
            let pixels = std::mem::replace(&mut rest, after);
            (page, (Area { y: area.y + top, height, ..area }, pixels))
        });
        let parts = self.each(parts, move |(band, mut pixels), page, pdf, local, settings| {
            pixels.resize(row * band.height as usize, 0);
            draw(pdf, local, settings, page, scale, band, &mut pixels)?;
            Ok(pixels)
        });
        // 残った端切れが同じ場所を指していると、`Vec`にするときに絵全体が写される
        drop(rest);
        let mut bgra = BytesMut::new();
        for part in parts {
            bgra.unsplit(part?);
        }
        Ok(Image { width: area.width as u32, height: area.height as u32, bgra: bgra.into() })
    }

    pub fn texts(&self, pages: Range<usize>) -> Vec<Result<Vec<Line>, Error>> {
        self.each(pages.map(|page| (page, ())), |(), page, pdf, local, settings| {
            local.with_cache(pdf, page, |cache| text::read(pdf, cache, settings, page))
        })
    }

    pub fn runs(&self, pages: Vec<usize>) -> Vec<Result<Runs, Error>> {
        self.each(pages.into_iter().map(|page| (page, ())), |(), page, pdf, local, settings| {
            local.with_cache(pdf, page, |cache| runs::read(pdf, cache, settings, page))
        })
    }

    /// それぞれのページで、範囲に入った文字を探す。隠れたレイヤーの中や、描けない文字も含む
    pub fn cuts(&self, pages: Vec<(usize, Vec<Region>)>) -> Vec<Result<Cuts, Error>> {
        self.each(pages.into_iter(), |regions, page, pdf, local, settings| {
            let settings = InterpreterSettings { show_all: true, ..settings.clone() };
            local.with_cache(pdf, page, |cache| cuts::read(pdf, cache, &settings, page, &regions))
        })
    }

    pub fn figures(&self, page: usize) -> Result<Vec<Figure>, Error> {
        let mut found = self.each([(page, ())].into_iter(), |(), page, pdf, local, settings| {
            local.with_cache(pdf, page, |cache| figures::figures(pdf, cache, settings, page))
        });
        found.pop().unwrap_or(Err(Error::Stopped))
    }

    pub fn strokes(&self, page: usize) -> Result<Vec<Stroke>, Error> {
        let mut found = self.each([(page, ())].into_iter(), |(), page, pdf, local, settings| {
            local.with_cache(pdf, page, |cache| strokes::strokes(pdf, cache, settings, page))
        });
        found.pop().unwrap_or(Err(Error::Stopped))
    }

    /// それぞれのページで、画像がどの大きさで使われているかを調べる。隠れたレイヤーの中も含む
    pub fn image_sizes(&self, pages: Range<usize>) -> Vec<Result<Sizes, Error>> {
        self.each(pages.map(|page| (page, ())), |(), page, pdf, local, settings| {
            let settings = InterpreterSettings { show_all: true, ..settings.clone() };
            local.with_cache(pdf, page, |cache| shrink::sizes(pdf, cache, &settings, page))
        })
    }

    /// それぞれのページで、文字の場所と代わりのフォントでの幅を調べる。隠れたレイヤーの中も含む
    pub fn places(&self, pages: Range<usize>) -> Vec<Result<Places, Error>> {
        self.each(pages.map(|page| (page, ())), |(), page, pdf, local, settings| {
            let settings = InterpreterSettings { show_all: true, ..settings.clone() };
            local.with_cache(pdf, page, |cache| widths::places(pdf, cache, &settings, page))
        })
    }

    /// それぞれのページの仕事を手の空いたスレッドに渡し、頼んだ順に結果を並べる。`f`には仕事ごとの材料とページを渡す
    fn each<I: Send + 'static, T: Send + 'static, F>(&self, jobs: impl Iterator<Item = (usize, I)>, f: F) -> Vec<Result<T, Error>>
    where
        F: for<'a> Fn(I, usize, &'a Pdf, &mut Local<'a, '_>, &InterpreterSettings) -> Result<T, Error>,
        F: Clone + Send + 'static,
    {
        let (done, finished) = channel::<()>();
        let results = Arc::new(Mutex::new(Vec::new()));
        let make = |(index, (page, input))| {
            let (done, results, f) = (done.clone(), results.clone(), f.clone());
            // 途中で止まった仕事は結果が届かない
            lock(&results).push(Err(Error::Stopped));
            let work: Work = Box::new(move |pdf, local, settings| {
                let _done = done;
                let result = f(input, page, pdf, local, settings);
                lock(&results)[index] = result;
            });
            work
        };
        let jobs = jobs.enumerate().map(make).collect();
        drop(done);
        self.queue.push(jobs);
        // 全部の仕事が`done`を手放すと戻る
        let _ = finished.recv();
        let results = std::mem::take(&mut *lock(&results));
        results
    }
}

/// 1つのスレッドの持ち物
struct Local<'a, 's> {
    shared: &'s Shared<'a>,
    /// このスレッドだけの控え
    own: RenderCache<'a>,
    /// 描くための作業場所。毎回確保し直すと、その時間が描く時間に近くなる
    ctx: RenderContext,
}

impl<'a> Local<'a, '_> {
    /// 描かずに読むだけのときの控え
    fn with_cache<T>(&self, pdf: &Pdf, page: usize, read: impl FnOnce(&RenderCache<'a>) -> T) -> T {
        if pdf.pages().len() > MANY_PAGES {
            read(&self.own)
        } else {
            read(&self.shared.cache(page).render)
        }
    }
}

/// 全スレッドで共用する控え
struct Shared<'a>(Mutex<Pages<'a>>);

struct Pages<'a> {
    cache: Arc<Cache<'a>>,
    images: Arc<ImageCache>,
    /// 最後に渡したページと、この控えで描いたページの数
    last: usize,
    count: usize,
}

impl Default for Shared<'_> {
    fn default() -> Self {
        let images = Arc::new(ImageCache::new(IMAGE_CACHE));
        let cache = Arc::new(Cache::new(images.clone()));
        Self(Mutex::new(Pages { cache, images, last: usize::MAX, count: 0 }))
    }
}

impl<'a> Shared<'a> {
    fn cache(&self, page: usize) -> Arc<Cache<'a>> {
        let mut pages = lock(&self.0);
        if pages.last != page {
            if pages.count == PAGES_PER_CACHE {
                pages.renew();
            }
            (pages.last, pages.count) = (page, pages.count + 1);
        }
        pages.cache.clone()
    }
}

impl Pages<'_> {
    fn renew(&mut self) {
        self.cache = Arc::new(Cache::new(self.images.clone()));
        self.count = 0;
    }
}

pub(crate) struct Cache<'a> {
    render: RenderCache<'a>,
    lists: Mutex<Lists<'a>>,
}

/// ページの描画手順。1回作れば、どの倍率・どの帯にも使える
#[derive(Default)]
struct Lists<'a> {
    /// 古い順
    pages: VecDeque<(usize, List<'a>)>,
    bytes: usize,
}

type List<'a> = Arc<OnceLock<DisplayList<'a>>>;

impl<'a> Cache<'a> {
    fn new(images: Arc<ImageCache>) -> Self {
        Self { render: RenderCache::with_images(images), lists: Mutex::default() }
    }

    /// 同じページを同時に頼まれても、作るのは1回だけ
    fn list(&self, pdf: &'a Pdf, settings: &InterpreterSettings, index: usize) -> Result<List<'a>, Error> {
        let page = pdf.pages().get(index).ok_or(Error::NoSuchPage)?;
        let list = {
            let pages = &mut lock(&self.lists).pages;
            match pages.iter().rfind(|(i, _)| *i == index) {
                Some((_, list)) => list.clone(),
                None => {
                    let list = List::default();
                    pages.push_back((index, list.clone()));
                    list
                }
            }
        };
        let mut made = 0;
        list.get_or_init(|| {
            let list = DisplayList::new(page, &self.render, settings);
            made = list.bytes();
            list
        });
        if made > 0 {
            let mut lists = lock(&self.lists);
            lists.bytes += made;
            while lists.bytes > LISTS && lists.pages.len() > 1 {
                let Some((_, old)) = lists.pages.pop_front() else { break };
                lists.bytes = lists.bytes.saturating_sub(old.get().map_or(0, DisplayList::bytes));
            }
        }
        Ok(list)
    }
}

/// `Pool`が無くなり、残りの仕事も済むと終わる
fn work<'a>(pdf: &'a Pdf, shared: &Shared<'a>, settings: &InterpreterSettings, queue: &Queue) {
    let new = || Local { shared, own: RenderCache::new(), ctx: RenderContext::new(1, 1) };
    let mut local = new();
    let mut count = 0;
    while let Some(work) = queue.pop() {
        let failed = catch_unwind(AssertUnwindSafe(|| work(pdf, &mut local, settings))).is_err();
        if failed {
            lock(&shared.0).renew();
        }
        count += 1;
        if failed || count == PAGES_PER_CACHE {
            (local, count) = (new(), 0);
        }
    }
}

/// `area`の範囲を`pixels`に描く
fn draw<'a>(
    pdf: &'a Pdf,
    local: &mut Local<'a, '_>,
    settings: &InterpreterSettings,
    page: usize,
    scale: f32,
    area: Area,
    pixels: &mut [u8],
) -> Result<(), Error> {
    let cache = local.shared.cache(page);
    let list = cache.list(pdf, settings, page)?;
    let list = list.get().ok_or(Error::Stopped)?;
    let size = |n: i32| u16::try_from(n).map_err(|_| Error::EmptyArea);
    let (width, height) = (size(area.width)?, size(area.height)?);
    let ctx = &mut local.ctx;
    ctx.reset_and_resize(width, height);
    let transform = Affine::translate((-f64::from(area.x), -f64::from(area.y))) * Affine::scale(f64::from(scale));
    let render = RenderSettings { min_line_width: MIN_LINE_WIDTH, ..Default::default() };
    list.draw_band(&cache.render, &render, ctx, transform, area.y);
    ctx.flush();
    let target = PixmapMut::new(width, height, pixels).ok_or(Error::EmptyArea)?;
    let raster = RasterizerSettings { target_init: TargetInit::Clear(WHITE), ..Default::default() };
    ctx.render_with(target, &mut Resources::default(), raster);
    for pixel in pixels.as_chunks_mut::<4>().0 {
        // 赤と青を入れ替える。1画素を1つの数として扱うと、何画素もまとめて計算できる
        let rgba = u32::from_le_bytes(*pixel);
        *pixel = (rgba & 0xff00_ff00 | rgba.rotate_left(16) & 0x00ff_00ff).to_le_bytes();
    }
    Ok(())
}
