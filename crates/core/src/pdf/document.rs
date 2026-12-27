//! 開いたPDFとページ。読み込み・描画・文字の読み取りは itosiki-engine が行う。

use super::{edit, fonts};
use crate::document::{Image, PageInfo};
use crate::edit::{State, TextEdit};
use crate::headings;
use crate::links::{self, Link, Numbers};
use crate::ruler::Lines;
use crate::search::{self, Glyph};
use crate::text_run::{Point, TextRun};
use crate::Result;
use itosiki_engine::{Area, Editor, Figure, Line, PdfData, Run, Runs};
use std::ops::Range;
use std::sync::Arc;
use std::thread;

const MAX_THREADS: usize = 8;
/// 画像を写すときの、一番粗い倍率と画素数の上限
const COARSEST: f32 = 2.;
const MOST: f32 = 4e7;

/// 埋め込まれていないフォントを、PCのもので補って開く
pub fn open(data: impl Into<PdfData>) -> Result<itosiki_engine::Document> {
    let threads = thread::available_parallelism().map_or(1, |n| n.get()).min(MAX_THREADS);
    Ok(itosiki_engine::Document::from_bytes(data, fonts::system(), threads)?)
}

pub struct Document {
    pdf: Arc<itosiki_engine::Document>,
}

impl Document {
    /// `data`は複製せずに持ち続ける
    pub fn from_bytes(data: &Arc<Vec<u8>>) -> Result<Self> {
        Ok(Self { pdf: Arc::new(open(data.clone())?) })
    }

    pub fn page_count(&self) -> Result<usize> {
        Ok(self.pdf.page_count())
    }

    pub fn page_info(&self, page: usize) -> Result<PageInfo> {
        let info = self.pdf.page_info(page)?;
        Ok(PageInfo { width: info.width, height: info.height, rotation: info.rotation, unit: info.unit })
    }

    /// 描画用のページ。別のスレッドに渡して描画できる
    pub fn view(&mut self, page: usize) -> Result<Arc<PageView>> {
        self.pdf.page_info(page)?;
        Ok(Arc::new(PageView { pdf: self.pdf.clone(), page }))
    }

    /// `state`の編集を反映したページ
    pub fn preview(&mut self, _data: &[u8], state: &State, page: usize) -> Result<Arc<PageView>> {
        let mut pages = state.applied(None);
        pages.retain(|no, _| *no == page);
        if pages.is_empty() {
            return self.view(page);
        }
        let source = self.pdf.source();
        let data = edit::apply(&self.pdf, Editor::page(&source, page)?, &pages)?.finish();
        Self::from_bytes(&Arc::new(data))?.view(0)
    }

    /// 元からある文字（書き換えの対象にできるもの）
    pub fn text_runs(&mut self, page: usize, edits: &[TextEdit]) -> Result<Vec<TextRun>> {
        Ok(split(self.pdf.runs(page)?, page, edits).list.iter().map(text_run).collect())
    }

    /// 長さを測れる線
    pub fn lines(&self, page: usize) -> Result<Lines> {
        Ok(Lines::new(&self.pdf.strokes(page)?))
    }

    /// 検索用の文字
    pub fn page_text(&self, page: usize) -> Result<String> {
        Ok(search::page_text(&glyphs(&self.pdf.text(page)?)))
    }

    /// 何ページか分の検索用の文字。読めないページは空にして、ほかのページは探せるようにする
    pub fn page_texts(&self, pages: Range<usize>) -> Vec<String> {
        let texts = self.pdf.texts(pages).into_iter();
        texts.map(|lines| lines.map_or_else(|_| String::new(), |l| search::page_text(&glyphs(&l)))).collect()
    }

    /// 見出しを探すための行。読めないページは空にする
    pub fn rows(&self, pages: Range<usize>) -> Vec<Vec<headings::Row>> {
        self.pdf.texts(pages).into_iter().map(|lines| lines.map_or_else(|_| Vec::new(), |l| headings::rows(&l))).collect()
    }

    /// しおり
    pub fn outline(&self) -> Vec<links::Entry> {
        self.pdf.outline()
    }

    /// 文書のプロパティ（題名・作成者など）に書かれた文字
    pub fn properties(&self) -> Vec<String> {
        self.pdf.properties()
    }

    /// PDFに書かれた、全ページ分のページ番号。無ければ空
    pub fn labels(&self) -> Vec<String> {
        self.pdf.labels()
    }

    /// 描くための控えは itosiki-engine が量を決めて持つので、ページごとに捨てるものは無い
    pub fn keep_near(&mut self, _page: usize, _radius: usize) {}
}

pub struct PageView {
    pdf: Arc<itosiki_engine::Document>,
    page: usize,
}

impl PageView {
    /// ページの文字とその範囲（書かれている順）
    pub fn glyphs(&self) -> Result<Vec<Glyph>> {
        Ok(glyphs(&self.pdf.text(self.page)?))
    }

    /// 選んでコピーするための文字。`glyphs`と違い、書かれているままの形で返す
    pub fn letters(&self) -> Result<Vec<Glyph>> {
        let lines = self.pdf.text(self.page)?;
        let ended = |line: &Line| line.iter().map(|l| (l.c, l.area())).chain(line.last().map(|l| (' ', l.area()))).collect::<Vec<_>>();
        Ok(lines.iter().flat_map(ended).collect())
    }

    /// 書かれているままの文字を、行ごとに
    pub fn lines(&self) -> Result<Vec<String>> {
        Ok(self.pdf.text(self.page)?.iter().map(|line| line.iter().map(|l| l.c).collect()).collect())
    }

    /// 検索用の文字
    pub fn text(&self) -> Result<String> {
        Ok(search::page_text(&self.glyphs()?))
    }

    /// 一致した場所。`query`は`search::normalize`したもの
    pub fn find(&self, query: &str) -> Result<Vec<search::Place>> {
        Ok(search::locate(&self.glyphs()?, query))
    }

    /// 設定されたリンクと、文字`glyphs`の中に書かれた行き先
    pub fn links(&self, glyphs: &[Glyph], numbers: &Numbers) -> Vec<Link> {
        links::join(self.pdf.links(self.page), &links::mentions(glyphs), numbers, self.page)
    }

    /// ページ全体を描く。`scale`は1ptあたりの画素数で、どんな値でもよい
    pub fn render(&self, scale: f32) -> Result<Image> {
        Ok(image(self.pdf.render(self.page, scale)?))
    }

    pub fn render_with(&self, scale: f32, threads: usize) -> Result<Image> {
        Ok(image(self.pdf.render_with(self.page, scale, threads)?))
    }

    /// 見えている範囲だけを描く。範囲は、その倍率でのページ左上からの画素数。ページの外にはみ出した分は除く
    pub fn render_area(&self, scale: f32, x: i32, y: i32, width: i32, height: i32) -> Result<Image> {
        Ok(image(self.pdf.render_area(self.page, scale, Area { x, y, width, height })?))
    }

    /// 見えている画像を、描かれる順に並べる
    pub fn figures(&self) -> Result<Vec<Figure>> {
        Ok(self.pdf.figures(self.page)?)
    }

    /// 画像を、見えているとおりに元の細かさで写したPNG。大きすぎる物は粗くする
    pub fn picture(&self, figure: &Figure) -> Result<Vec<u8>> {
        let [left, top, right, bottom] = figure.area;
        let scale = figure.scale.max(COARSEST).min((MOST / ((right - left) * (bottom - top))).sqrt());
        let [x0, y0, x1, y1] = figure.pixels(scale);
        self.render_area(scale, x0, y0, x1 - x0, y1 - y0)?.to_png()
    }
}

/// ページの文字。前の版などで直した文字は区切り方が違うことがあるので、直した所で分ける
pub fn split(mut runs: Runs, page: usize, edits: &[TextEdit]) -> Runs {
    edits.iter().filter(|e| e.page == page).for_each(|e| runs.split(&e.old, [e.x, e.y]));
    runs
}

pub fn text_run(run: &Run) -> TextRun {
    let point = |[x, y]: [f32; 2]| Point { x, y };
    TextRun {
        text: run.text.clone(),
        origin: point(run.origin),
        dir: point(run.dir),
        size: run.size,
        width: run.width,
        color: run.color,
        font: fonts::name(&run.font),
        bold: run.font.is_bold,
        italic: run.font.is_italic,
        serif: run.font.is_serif,
        quad: run.quad.map(point),
        centers: run.centers.iter().map(|&(center, size)| (point(center), size)).collect(),
    }
}

fn image(image: itosiki_engine::Image) -> Image {
    Image { width: image.width, height: image.height, bgra: image.bgra }
}

fn glyphs(lines: &[Line]) -> Vec<Glyph> {
    let mut out = Vec::new();
    for line in lines {
        search::push_line(&mut out, line.iter().map(|l| (l.c, l.area())));
    }
    out
}
