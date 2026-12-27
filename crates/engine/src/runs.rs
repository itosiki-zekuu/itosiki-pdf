//! ページに元からある文字を、書き換えの単位（ひと続きの文字列）で読み取る。

use crate::cuts::Cuts;
use crate::text::{each_letter, interpret, APART, LOOK_BACK, SPACE};
use crate::Error;
use hayro::hayro_interpret::font::{FallbackFontQuery, GlyphRun, GlyphSource};
use hayro::hayro_interpret::hayro_cmap::WritingMode;
use hayro::hayro_interpret::{BlendMode, ClipPath, Device, DrawMode, DrawProps, FormInvocation, Image};
use hayro::hayro_interpret::{ImageDrawProps, InterpreterSettings, Paint, SoftMask};
use hayro::hayro_syntax::Pdf;
use hayro::kurbo::{BezPath, Point, Vec2};
use hayro::RenderCache;
use std::ops::Range;

/// 行の向きと直角に、文字の大きさのこの割合よりずれていたら別の文字列にする
const SHIFT: f64 = 0.1;
/// 文字の大きさの、同じとみなす差の割合
const SAME_SIZE: f64 = 1e-3;

/// 同じフォント・大きさ・色で、横書きにひと続きに書かれた文字。位置は見た目どおり（回転後）のページの左上からの pt
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub text: String,
    /// 1文字目の左下（ベースライン上）
    pub origin: [f32; 2],
    /// 文字の進む向き（長さ1）
    pub dir: [f32; 2],
    /// 縦の大きさ。長体や平体でも、詰める前の大きさになる
    pub size: f32,
    pub width: f32,
    pub color: [f32; 3],
    pub font: FallbackFontQuery,
    /// 文字列を囲む四隅（左上・右上・右下・左下）
    pub quad: [[f32; 2]; 4],
    /// 空白を除く各文字の中心と、その幅と高さの小さい方
    pub centers: Vec<([f32; 2], f32)>,
    /// `Runs::marks`のどこか
    marks: Range<usize>,
}

/// 1ページ分の文字列
#[derive(Clone, Debug, Default)]
pub struct Runs {
    pub list: Vec<Run>,
    marks: Vec<Mark>,
    fonts: Vec<FallbackFontQuery>,
    forms: Vec<FormInvocation>,
}

pub(crate) fn read<'a>(
    pdf: &'a Pdf,
    cache: &RenderCache<'a>,
    settings: &InterpreterSettings,
    page: usize,
) -> Result<Runs, Error> {
    let mut reader = Reader::default();
    let forms = interpret(pdf, cache, settings, page, &mut reader)?;
    let Reader { marks, fonts } = reader;
    let mut list = Vec::new();
    let mut start = 0;
    let mut last: Option<&Mark> = None;
    for (i, mark) in marks.iter().enumerate() {
        // 空白の文字が書かれていても、広く空いた所は表の列などの切れ目
        let wide = last.is_some_and(|l| !mark.c.is_whitespace() && (mark.quad[3] - l.quad[2]).hypot() > mark.size * APART);
        if i > start && (wide || mark.gap_from(&marks[i - 1]).is_none()) {
            list.extend(join(&marks, start..i, &fonts));
            (start, last) = (i, None);
        }
        if !mark.c.is_whitespace() {
            last = Some(mark);
        }
    }
    list.extend(join(&marks, start..marks.len(), &fonts));
    Ok(Runs { list, marks, fonts, forms })
}

impl Runs {
    /// `origin`から書かれている`text`を、1つの文字列に分ける。空白の違いは問わない。
    /// 別の読み方で区切った文字列を指すときに使う。見つからなければ何もしない
    pub fn split(&mut self, text: &str, origin: [f32; 2]) {
        let near = |p: Point| (p.x - f64::from(origin[0])).hypot(p.y - f64::from(origin[1])) < 1.;
        let found = self.list.iter().enumerate().find_map(|(i, run)| {
            let mut starts = run.marks.clone().filter(|&m| near(self.marks[m].origin));
            starts.find_map(|start| Some((i, start..self.end_of(text, start..run.marks.end)?)))
        });
        let Some((i, part)) = found else { return };
        let all = self.list[i].marks.clone();
        let mut parts = [all.start..part.start, part.clone(), part.end..all.end].map(|r| join(&self.marks, r, &self.fonts));
        if let Some(run) = &mut parts[1] {
            run.text = text.to_owned();
        }
        self.list.splice(i..=i, parts.into_iter().flatten());
    }

    /// `within`の先頭から`text`が書かれていれば、その終わり
    fn end_of(&self, text: &str, within: Range<usize>) -> Option<usize> {
        let mut wanted = text.chars().filter(|c| !c.is_whitespace()).peekable();
        wanted.peek()?;
        for i in within.filter(|&i| !self.marks[i].c.is_whitespace()) {
            if wanted.next()? != self.marks[i].c {
                return None;
            }
            if wanted.peek().is_none() {
                return Some(i + 1);
            }
        }
        None
    }

    /// `picked`番目の文字列を取り除くための指定
    pub fn cuts(&self, picked: &[usize]) -> Cuts {
        let runs = picked.iter().filter_map(|&i| self.list.get(i));
        let glyphs = runs.flat_map(|run| &self.marks[run.marks.clone()]).flat_map(|m| &m.sources);
        Cuts::new(glyphs.map(|&glyph| (glyph, true)), &self.forms, &[])
    }
}

/// 1文字
#[derive(Clone, Debug)]
struct Mark {
    c: char,
    origin: Point,
    /// 左上・右上・右下・左下
    quad: [Point; 4],
    dir: Vec2,
    size: f64,
    color: [u8; 3],
    /// `Reader::fonts`の番号
    font: usize,
    /// 重ねて書かれていれば、その全部
    sources: Vec<GlyphSource>,
}

impl Mark {
    /// `last`に続く文字なら、その間の幅
    fn gap_from(&self, last: &Self) -> Option<f64> {
        let moved = self.quad[3] - last.quad[2];
        let gap = self.dir.dot(moved);
        let same = self.font == last.font
            && self.color == last.color
            && (self.size - last.size).abs() <= self.size * SAME_SIZE
            && self.dir.dot(last.dir) > 0.99;
        (same && gap.abs() < self.size * APART && self.dir.cross(moved).abs() < self.size * SHIFT).then_some(gap)
    }

    fn is_same_place(&self, other: &Self) -> bool {
        let near = |i: usize| (self.quad[i] - other.quad[i]).hypot() < self.size * 0.1;
        self.c == other.c && near(0) && near(2)
    }
}

#[derive(Default)]
struct Reader {
    marks: Vec<Mark>,
    fonts: Vec<FallbackFontQuery>,
}

impl<'a> Device<'a> for Reader {
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, mode: &DrawMode) {
        // 見えない文字（スキャン画像に重ねた文字認識の結果など）は、書き換えても見た目が変わらない
        if run.writing_mode() == WritingMode::Vertical || matches!(mode, DrawMode::Invisible) {
            return;
        }
        let font = run.font_description().cloned().unwrap_or_default();
        let font = self.fonts.iter().rposition(|f| *f == font).unwrap_or_else(|| {
            self.fonts.push(font);
            self.fonts.len() - 1
        });
        let color = match &props.paint {
            Paint::Color(color) => {
                let [r, g, b, _] = color.to_rgba().to_rgba8();
                [r, g, b]
            }
            Paint::Pattern(_) => [0; 3],
        };
        each_letter(run, props.transform, |c, origin, quad, glyph| {
            let Some(source) = glyph.source() else { return };
            let [ul, _, lr, ll] = quad;
            let (along, up) = (lr - ll, ul - ll);
            let dir = match (along.hypot(), self.marks.last()) {
                (length, _) if length > 0. => along / length,
                (_, Some(last)) => last.dir,
                _ => Vec2::new(1., 0.),
            };
            let mark = Mark { c, origin, quad, dir, size: up.cross(dir).abs(), color, font, sources: vec![source] };
            // 太く見せたり縁を付けたりするために、重ねて書いた文字
            match self.marks.iter_mut().rev().take(LOOK_BACK).find(|m| mark.is_same_place(m)) {
                Some(same) => {
                    same.sources.push(source);
                    if !matches!(mode, DrawMode::Stroke(_)) {
                        same.color = color;
                    }
                }
                None => self.marks.push(mark),
            }
        });
    }

    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode, _: bool, _: bool) {}
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

fn join(all: &[Mark], within: Range<usize>, fonts: &[FallbackFontQuery]) -> Option<Run> {
    let start = within.clone().find(|&i| !all[i].c.is_whitespace())?;
    let end = within.rev().find(|&i| !all[i].c.is_whitespace())?;
    let marks = &all[start..=end];
    let (first, last) = (&marks[0], &marks[marks.len() - 1]);
    let mut text = String::new();
    for (i, mark) in marks.iter().enumerate() {
        let before = i.checked_sub(1).map(|i| &marks[i]).filter(|b| !b.c.is_whitespace() && !mark.c.is_whitespace());
        if before.and_then(|b| mark.gap_from(b)).is_some_and(|gap| gap > mark.size * SPACE) {
            text.push(' ');
        }
        text.push(mark.c);
    }
    let point = |p: Point| [p.x as f32, p.y as f32];
    let center = |m: &Mark| {
        let [ul, _, lr, ll] = m.quad;
        (point(ul.midpoint(lr)), (lr - ll).hypot().min((ul - ll).hypot()) as f32)
    };
    Some(Run {
        text,
        origin: point(first.origin),
        dir: [first.dir.x as f32, first.dir.y as f32],
        size: first.size as f32,
        width: (last.quad[2] - first.quad[3]).hypot() as f32,
        color: first.color.map(|v| f32::from(v) / 255.),
        font: fonts[first.font].clone(),
        quad: [first.quad[0], last.quad[1], last.quad[2], first.quad[3]].map(point),
        centers: marks.iter().filter(|m| !m.c.is_whitespace()).map(center).collect(),
        marks: start..end + 1,
    })
}
