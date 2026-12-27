//! 文字の読み取り。描画と同じ解釈をして、塗る代わりに文字と場所を集める。

use crate::Error;
use hayro::hayro_interpret::font::{GlyphRun, PositionedGlyph};
use hayro::hayro_interpret::hayro_cmap::{BfString, WritingMode};
use hayro::hayro_interpret::util::{RectExt, TransformExt};
use hayro::hayro_interpret::{interpret_page, BlendMode, ClipPath, Context, Device, DrawMode, DrawProps};
use hayro::hayro_interpret::{FormInvocation, Image, ImageDrawProps, InterpreterSettings, SoftMask};
use hayro::hayro_syntax::Pdf;
use hayro::kurbo::{Affine, BezPath, Point, Vec2};
use hayro::RenderCache;

/// 字形の座標での文字枠の上と下。フォントごとの値は使わず、和文に合わせてそろえる
const TOP: f64 = 880.;
const BOTTOM: f64 = -120.;
/// 縦書きの文字枠の幅の半分
const HALF: f64 = 500.;
/// 前の文字との間がこれ（文字の大きさに対する割合）より広ければ空白を補う
pub(crate) const SPACE: f64 = 0.2;
/// これより離れていたら別の行にする
pub(crate) const APART: f64 = 0.8;
/// 行の向きと直角にこれよりずれていたら別の行にする
const SHIFT: f64 = 0.5;
/// 太く見せるために重ねて書いた文字を探す、さかのぼる文字数
pub(crate) const LOOK_BACK: usize = 128;

pub type Line = Vec<Letter>;

/// 1文字と、それを囲む四隅
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Letter {
    /// 分からない文字は U+FFFD
    pub c: char,
    /// 左上・右上・右下・左下（文字から見た向き）。見た目どおり（回転後）のページの左上からの pt
    pub quad: [[f32; 2]; 4],
    pub vertical: bool,
    /// スキャン画像に重ねた文字認識の結果などは見えない
    pub visible: bool,
}

impl Letter {
    /// 縦横の向きがページと同じ、囲む範囲（左・上・右・下）
    pub fn area(&self) -> [f32; 4] {
        let edge = |i: usize, pick: fn(f32, f32) -> f32| self.quad.iter().map(|p| p[i]).reduce(pick).unwrap_or(0.);
        [edge(0, f32::min), edge(1, f32::min), edge(0, f32::max), edge(1, f32::max)]
    }
}

pub(crate) fn read<'a>(
    pdf: &'a Pdf,
    cache: &RenderCache<'a>,
    settings: &InterpreterSettings,
    page: usize,
) -> Result<Vec<Line>, Error> {
    let mut reader = Reader::default();
    interpret(pdf, cache, settings, page, &mut reader)?;
    Ok(reader.lines)
}

/// 描くときと同じ順に、ページの中身を`device`に渡す。返すのは、途中で呼び出した図形（Form XObject）
pub(crate) fn interpret<'a>(
    pdf: &'a Pdf,
    cache: &RenderCache<'a>,
    settings: &InterpreterSettings,
    page: usize,
    device: &mut impl Device<'a>,
) -> Result<Vec<FormInvocation>, Error> {
    let page = pdf.pages().get(page).ok_or(Error::NoSuchPage)?;
    let transform = page.initial_transform(true).to_kurbo();
    let bounds = transform.transform_rect_bbox(page.intersected_crop_box().to_kurbo());
    let mut context = Context::new(transform, bounds, cache.interpreter_cache(), page.xref(), settings.clone());
    interpret_page(page, &mut context, device);
    Ok(context.forms().to_vec())
}

/// 行の続きかどうかを決めるための、最後の文字
struct Last {
    /// 文字の終わり（次の文字の始まり）
    end: Point,
    /// 進む向き（長さ1）
    dir: Vec2,
}

#[derive(Default)]
struct Reader {
    lines: Vec<Line>,
    last: Option<Last>,
}

impl Reader {
    fn add(&mut self, c: char, quad: [Point; 4], vertical: bool, visible: bool) {
        let [ul, ur, lr, ll] = quad;
        let (start, end) = if vertical { (ul, ll) } else { (ll, lr) };
        let size = if vertical { ur - ul } else { ul - ll }.hypot();
        let along = end - start;
        // 幅の無い文字は、前の文字と同じ向きとみなす
        let dir = match &self.last {
            _ if along.hypot() > 0. => along / along.hypot(),
            Some(last) => last.dir,
            None => Vec2::new(1., 0.),
        };
        let quad = quad.map(|p| [p.x as f32, p.y as f32]);
        let near = |a: [f32; 2], b: [f32; 2]| f64::from((a[0] - b[0]).hypot(a[1] - b[1])) < size * 0.1;
        let mut before = self.lines.iter().rev().flat_map(|l| l.iter().rev()).take(LOOK_BACK);
        if c != ' ' && before.any(|l| l.c == c && near(l.quad[0], quad[0]) && near(l.quad[2], quad[2])) {
            return;
        }
        let gap = self.last.as_ref().and_then(|last| {
            let moved = start - last.end;
            let same = dir.dot(last.dir) > 0.99 && dir.cross(moved).abs() < size * SHIFT;
            Some(dir.dot(moved)).filter(|gap| same && gap.abs() < size * APART)
        });
        match (gap, self.lines.last_mut()) {
            (Some(gap), Some(line)) => {
                if gap > size * SPACE && c != ' ' && line.last().is_some_and(|l| l.c != ' ') {
                    line.push(Letter { c: ' ', quad, vertical, visible });
                }
                line.push(Letter { c, quad, vertical, visible });
            }
            _ => self.lines.push(vec![Letter { c, quad, vertical, visible }]),
        }
        self.last = Some(Last { end, dir });
    }
}

/// 1文字ずつ、文字・始まりの位置（横書きならベースライン上）・四隅（`Letter::quad`と同じ順）・元の字形を`add`に渡す
pub(crate) fn each_letter<'a>(
    run: &GlyphRun<'_, 'a>,
    transform: Affine,
    mut add: impl FnMut(char, Point, [Point; 4], &PositionedGlyph<'a>),
) {
    let vertical = run.writing_mode() == WritingMode::Vertical;
    for glyph in run.glyphs() {
        let advance = glyph.advance();
        let text = match glyph.as_unicode() {
            Some(BfString::Char(c)) => c.to_string(),
            Some(BfString::String(s)) if !s.is_empty() => s,
            _ => char::REPLACEMENT_CHARACTER.to_string(),
        };
        let transform = transform * glyph.origin();
        // 合字などは、幅を文字数で分ける
        let count = text.chars().count() as f64;
        for (i, c) in text.chars().enumerate() {
            let (from, to) = (advance * (i as f64 / count), advance * ((i + 1) as f64 / count));
            let corners = if vertical {
                [(-HALF, from.y), (HALF, from.y), (HALF, to.y), (-HALF, to.y)]
            } else {
                [(from.x, TOP), (to.x, TOP), (to.x, BOTTOM), (from.x, BOTTOM)]
            };
            add(c, transform * from.to_point(), corners.map(|p| transform * Point::from(p)), glyph);
        }
    }
}

impl<'a> Device<'a> for Reader {
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, mode: &DrawMode) {
        let vertical = run.writing_mode() == WritingMode::Vertical;
        let visible = !matches!(mode, DrawMode::Invisible);
        each_letter(run, props.transform, |c, _, quad, _| self.add(c, quad, vertical, visible));
    }

    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode, _: bool, _: bool) {}
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}
