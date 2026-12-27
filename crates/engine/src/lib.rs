//! RustだけでPDFを読んで描き、ページを組み替えて書き出す。
//!
//! 読み込みと解釈は hayro、塗りは vello_cpu が行い、書き出しは自前。このcrateは「ページの見えている範囲だけを、
//! 横長の帯に分けて並列に、どのスレッドからでも描ける」形にまとめる。

mod blank;
mod combine;
mod cuts;
mod edit;
mod figures;
mod leaks;
mod lines;
mod links;
mod marks;
pub mod object;
mod parallel;
mod render;
mod rewrite;
mod runs;
mod shrink;
mod strokes;
mod text;
mod tiles;
mod widths;
mod write;

pub use combine::{combine, Pick, Source};
pub use cuts::{Cuts, Region};
pub use edit::{Built, Editor};
pub use figures::Figure;
pub use links::{Entry, Link, Target};
pub use runs::{Run, Runs};
pub use shrink::{Jpeg, Pixels, Shrunk};
pub use strokes::Stroke;
pub use text::{Letter, Line};
pub use write::Output;

pub use hayro::hayro_interpret::hayro_cmap::CidFamily;
pub use hayro::hayro_interpret::font::{FallbackFontQuery, FontData, FontQuery};
pub use hayro::hayro_syntax::PdfData;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::page::Rotation;
use hayro::hayro_syntax::{DecryptionError, LoadPdfError, Pdf};
use std::fmt;
use std::ops::Range;
use std::sync::{Arc, OnceLock};

/// 埋め込まれていないフォントの探し方。フォントのデータと、その中の何番目の書体かを返す
pub type FindFont = Arc<dyn Fn(&FontQuery) -> Option<(FontData, u32)> + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NotPdf,
    /// パスワードが要る、または対応していない暗号
    Encrypted,
    NoSuchPage,
    /// 描く範囲がページの外
    EmptyArea,
    /// 元のPDFの書き方が特殊で、その文字だけを取り除けない
    NotRemovable,
    /// 元のPDFの書き方が特殊で、範囲の中身が残らず消えると確かめられない
    NotErasable,
    /// 壊れたPDFなどで、描画の途中で止まった
    Stopped,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::NotPdf => "PDFとして開けません",
            Self::Encrypted => "パスワード付きのPDFは開けません",
            Self::NoSuchPage => "そのページはありません",
            Self::EmptyArea => "描画する範囲がありません",
            Self::NotRemovable => "この文字は書き換えられません",
            Self::NotErasable => "この範囲は確実には消せません",
            Self::Stopped => "描画が途中で止まりました",
        })
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageInfo {
    /// 見た目どおり（回転後）の大きさ。単位は pt
    pub width: f32,
    pub height: f32,
    pub rotation: i32,
    /// 大きさの1が、紙の上で1/72インチの何倍か。ほとんどのPDFで1
    pub unit: f32,
}

/// 1画素4バイト（BGRA、不透明）の画像
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// 画素で表した範囲。左上がページの左上
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

fn load(data: impl Into<PdfData>) -> Result<Pdf, Error> {
    Pdf::new(data).map_err(|e| match e {
        LoadPdfError::Decryption(DecryptionError::PasswordProtected | DecryptionError::UnsupportedAlgorithm) => {
            Error::Encrypted
        }
        _ => Error::NotPdf,
    })
}

/// 開いたPDF。描画と文字の読み取りのスレッドを持ち、どのスレッドからでも使える
pub struct Document {
    pdf: Arc<Pdf>,
    pub(crate) pool: render::Pool,
    /// 行き先のページを引く表。初めて使うときに作る
    numbers: OnceLock<links::Numbers>,
}

impl Document {
    pub fn from_bytes(
        data: impl Into<PdfData>,
        find_font: Option<FindFont>,
        threads: usize,
    ) -> Result<Self, Error> {
        let mut settings = InterpreterSettings::default();
        if let Some(find) = find_font {
            let bundled = settings.font_resolver;
            settings.font_resolver = Arc::new(move |query| find(query).or_else(|| bundled(query)));
        }
        let pdf = Arc::new(load(data)?);
        Ok(Self { pool: render::Pool::new(pdf.clone(), settings, threads), pdf, numbers: OnceLock::new() })
    }

    /// 書き足したり、ページを取り出したりするためのもの。読み込み直さない
    pub fn source(&self) -> Source {
        Source(self.pdf.clone())
    }

    pub fn page_count(&self) -> usize {
        self.pdf.pages().len()
    }

    pub fn page_info(&self, page: usize) -> Result<PageInfo, Error> {
        let page = self.pdf.pages().get(page).ok_or(Error::NoSuchPage)?;
        let (width, height) = page.render_dimensions();
        let rotation = match page.rotation() {
            Rotation::None => 0,
            Rotation::Horizontal => 90,
            Rotation::Flipped => 180,
            Rotation::FlippedHorizontal => 270,
        };
        Ok(PageInfo { width, height, rotation, unit: edit::user_unit(page) as f32 })
    }

    fn numbers(&self) -> &links::Numbers {
        self.numbers.get_or_init(|| links::numbers(&self.pdf))
    }

    /// ページのリンク。奥にあるものから順に
    pub fn links(&self, page: usize) -> Vec<Link> {
        links::links(&self.pdf, self.numbers(), page)
    }

    /// しおりを、上から順に
    pub fn outline(&self) -> Vec<Entry> {
        links::outline(&self.pdf, self.numbers())
    }

    /// 文書のプロパティ（題名・作成者など）に書かれた文字
    pub fn properties(&self) -> Vec<String> {
        links::properties(&self.pdf)
    }

    /// 全ページの、印刷上のページ番号。書かれていないPDFでは空
    pub fn labels(&self) -> Vec<String> {
        links::labels(&self.pdf)
    }

    /// ページ全体を描く。`scale`は1ptあたりの画素数
    pub fn render(&self, page: usize, scale: f32) -> Result<Image, Error> {
        self.render_with(page, scale, usize::MAX)
    }

    /// 使うスレッドを`threads`までにして、ページ全体を描く。何ページも同時に描くときは1にする
    pub fn render_with(&self, page: usize, scale: f32, threads: usize) -> Result<Image, Error> {
        let area = self.pixel_area(page, scale)?;
        self.pool.render(page, scale, area, threads)
    }

    /// 見えている範囲だけを描く。ページの外にはみ出した分は除く
    pub fn render_area(&self, page: usize, scale: f32, area: Area) -> Result<Image, Error> {
        let full = self.pixel_area(page, scale)?;
        let (x, y) = (area.x.max(0), area.y.max(0));
        let right = area.x.saturating_add(area.width).min(full.width);
        let bottom = area.y.saturating_add(area.height).min(full.height);
        self.pool.render(page, scale, Area { x, y, width: right - x, height: bottom - y }, usize::MAX)
    }

    /// ページの文字を、書かれている順に行ごとに取り出す
    pub fn text(&self, page: usize) -> Result<Vec<Line>, Error> {
        self.texts(page..page.saturating_add(1)).pop().unwrap_or(Err(Error::NoSuchPage))
    }

    /// 続いたページの文字を並列に取り出す
    pub fn texts(&self, pages: Range<usize>) -> Vec<Result<Vec<Line>, Error>> {
        self.pool.texts(pages)
    }

    /// ページに見えている画像を、描かれる順に並べる
    pub fn figures(&self, page: usize) -> Result<Vec<Figure>, Error> {
        self.pool.figures(page)
    }

    /// ページに見えているまっすぐな線を、描かれる順に並べる
    pub fn strokes(&self, page: usize) -> Result<Vec<Stroke>, Error> {
        self.pool.strokes(page)
    }

    /// ページの文字を、`Runs::cuts`で取り除く文字を選べる、ひと続きの文字列に分ける
    pub fn runs(&self, page: usize) -> Result<Runs, Error> {
        self.runs_of(vec![page]).pop().unwrap_or(Err(Error::Stopped))
    }

    /// 何ページもの`runs`を並列に作る
    pub fn runs_of(&self, pages: Vec<usize>) -> Vec<Result<Runs, Error>> {
        self.pool.runs(pages)
    }

    /// それぞれのページの範囲に入ったものを、`Editor::remove`で取り除くための指定。何ページも並列に調べる
    pub fn cuts(&self, pages: Vec<(usize, Vec<Region>)>) -> Vec<Result<Cuts, Error>> {
        self.pool.cuts(pages)
    }

    fn pixel_area(&self, page: usize, scale: f32) -> Result<Area, Error> {
        let info = self.page_info(page)?;
        // 計算の誤差で1画素増えないよう、わずかな端数は切り捨てる
        let pixels = |pt: f32| (pt * scale - 0.001).ceil() as i32;
        Ok(Area { x: 0, y: 0, width: pixels(info.width), height: pixels(info.height) })
    }
}
