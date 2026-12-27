//! ページに引かれた、まっすぐな線の場所を調べる。図面の線を選んで長さを測るためのもの。曲線は含まない。

use crate::text::interpret;
use crate::Error;
use hayro::hayro_interpret::font::GlyphRun;
use hayro::hayro_interpret::util::{RectExt, TransformExt};
use hayro::hayro_interpret::{BlendMode, ClipPath, Device, DrawMode, DrawProps, Image, ImageDrawProps, InterpreterSettings, Paint, SoftMask};
use hayro::hayro_syntax::Pdf;
use hayro::kurbo::{Affine, BezPath, Line, PathEl, PathSeg, Point, Rect, Shape};
use hayro::RenderCache;

/// 1ページで調べる線の数
const MAX: usize = 300_000;
/// これより短い線は測らない（pt）
const SHORTEST: f64 = 0.5;
/// 線の代わりに塗られた細い長方形とみなす、太さの上限（1mm）と、縦横比の下限
const THICKEST: f64 = 72. / 25.4;
const SLENDER: f64 = 10.;
/// 長方形とみなす、向かい合う辺のずれと、角の直角からのずれ
const SKEW: f64 = 0.02;

/// まっすぐな線。位置は太さの真ん中（見た目どおりのpt）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stroke {
    pub from: [f32; 2],
    pub to: [f32; 2],
    pub width: f32,
    pub color: [u8; 4],
}

/// 描かれる順に並べて返す。隠れたレイヤーの中と、切り抜かれて見えない分は含まない
pub(crate) fn strokes<'a>(pdf: &'a Pdf, cache: &RenderCache<'a>, settings: &InterpreterSettings, page: usize) -> Result<Vec<Stroke>, Error> {
    let shown = pdf.pages().get(page).ok_or(Error::NoSuchPage)?;
    let bounds = shown.initial_transform(true).to_kurbo().transform_rect_bbox(shown.intersected_crop_box().to_kurbo());
    let mut finder = Finder { seen: vec![bounds], found: Vec::new() };
    interpret(pdf, cache, settings, page, &mut finder)?;
    Ok(finder.found)
}

struct Finder {
    /// 切り抜きを重ねた、見える範囲の外接長方形。最後のものが今の範囲
    seen: Vec<Rect>,
    found: Vec<Stroke>,
}

impl Finder {
    fn add(&mut self, line: Line, width: f64, color: [u8; 4]) {
        let Some(line) = self.seen.last().and_then(|seen| cut(line, *seen)) else { return };
        if (line.p1 - line.p0).hypot() < SHORTEST || self.found.len() >= MAX {
            return;
        }
        let point = |p: Point| [p.x as f32, p.y as f32];
        self.found.push(Stroke { from: point(line.p0), to: point(line.p1), width: width as f32, color });
    }
}

impl<'a> Device<'a> for Finder {
    fn draw_path(&mut self, path: &BezPath, props: DrawProps<'a>, mode: &DrawMode) {
        let color = match &props.paint {
            Paint::Color(color) => color.to_rgba().to_rgba8(),
            Paint::Pattern(_) => [0, 0, 0, 255],
        };
        if color[3] == 0 {
            return;
        }
        match mode {
            DrawMode::Stroke(stroke) | DrawMode::FillAndStroke(_, stroke) => {
                let width = f64::from(stroke.line_width) * props.transform.determinant().abs().sqrt();
                for segment in path.segments() {
                    if let PathSeg::Line(line) = segment {
                        self.add(props.transform * line, width, color);
                    }
                }
            }
            DrawMode::Fill(_) => {
                for (line, width) in thin_bars(path, props.transform) {
                    self.add(line, width, color);
                }
            }
            DrawMode::Invisible => {}
        }
    }

    fn push_clip_path(&mut self, clip: &ClipPath) {
        let seen = self.seen.last().map_or(Rect::ZERO, |seen| seen.intersect(clip.path.bounding_box()));
        self.seen.push(seen);
    }

    fn pop_clip(&mut self) {
        if self.seen.len() > 1 {
            self.seen.pop();
        }
    }

    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn draw_glyph_run(&mut self, _: &GlyphRun<'_, 'a>, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode, _: bool, _: bool) {}
    fn pop_transparency_group(&mut self) {}
}

/// 塗られた形のうち、細い長方形の中心線と太さ。CADによっては、線をこの形で書き出す
fn thin_bars(path: &BezPath, transform: Affine) -> Vec<(Line, f64)> {
    let mut found = Vec::new();
    let mut corners: Vec<Point> = Vec::new();
    let mut straight = true;
    for element in path.elements().iter().chain([&PathEl::ClosePath]) {
        match *element {
            PathEl::MoveTo(p) => {
                found.extend(bar(&corners).filter(|_| straight));
                (corners, straight) = (vec![transform * p], true);
            }
            PathEl::LineTo(p) => corners.push(transform * p),
            PathEl::QuadTo(..) | PathEl::CurveTo(..) => straight = false,
            PathEl::ClosePath => {
                found.extend(bar(&corners).filter(|_| straight));
                corners.clear();
            }
        }
    }
    found
}

fn bar(corners: &[Point]) -> Option<(Line, f64)> {
    let (&first, &last) = (corners.first()?, corners.last()?);
    let corners = if corners.len() == 5 && first.distance(last) < 1e-3 { &corners[..4] } else { corners };
    let &[a, b, c, d] = corners else { return None };
    let (u, v) = (b - a, c - b);
    let (long, thin) = (u.hypot().max(v.hypot()), u.hypot().min(v.hypot()));
    let square = u.dot(v).abs() <= SKEW * long * thin && ((c - d) - u).hypot() <= SKEW * thin.max(1e-3);
    if thin > THICKEST || long < SLENDER * thin || !square {
        return None;
    }
    let ends = if u.hypot() < v.hypot() { (a.midpoint(b), c.midpoint(d)) } else { (b.midpoint(c), d.midpoint(a)) };
    Some((Line::new(ends.0, ends.1), thin))
}

/// 線の、`area`の中にある分
fn cut(line: Line, area: Rect) -> Option<Line> {
    let (p, v) = (line.p0, line.p1 - line.p0);
    let (mut from, mut to) = (0f64, 1f64);
    for (at, by, low, high) in [(p.x, v.x, area.x0, area.x1), (p.y, v.y, area.y0, area.y1)] {
        if by == 0. {
            if at < low || at > high {
                return None;
            }
            continue;
        }
        let (a, b) = ((low - at) / by, (high - at) / by);
        (from, to) = (from.max(a.min(b)), to.min(a.max(b)));
    }
    // 切らない端は、計算し直さずに元の値のまま使う
    let point = |t: f64| if t == 0. { p } else if t == 1. { line.p1 } else { p + v * t };
    (from < to && line.is_finite()).then(|| Line::new(point(from), point(to)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::{Dict, Object};
    use crate::write::Output;
    use crate::Document;

    /// 200×100ptのページ
    fn found(content: &str, rotate: i64) -> Vec<Stroke> {
        let mut out = Output::default();
        let content = out.add(Object::Stream(Dict::default(), content.as_bytes().to_vec().into()));
        let page = out.add(Object::Dict(Dict::new([
            ("Type", Object::name("Page")),
            ("MediaBox", Object::numbers([0., 0., 200., 100.])),
            ("Rotate", Object::Int(rotate)),
            ("Contents", Object::Ref(content)),
        ])));
        Document::from_bytes(out.finish(&[page], Dict::default()), None, 1).unwrap().strokes(0).unwrap()
    }

    fn ends(content: &str, rotate: i64) -> Vec<[f32; 4]> {
        found(content, rotate).iter().map(|s| [s.from[0], s.from[1], s.to[0], s.to[1]]).collect()
    }

    #[test]
    fn finds_lines_where_they_show() {
        let line = "1 0 0 RG 2 w 10 20 m 110 20 l S";
        assert_eq!(found(line, 0), [Stroke { from: [10., 80.], to: [110., 80.], width: 2., color: [255, 0, 0, 255] }]);
        assert_eq!(ends(line, 90), [[20., 10., 20., 110.]]);
        // 座標の倍率は、太さにも掛かる
        assert_eq!(found("0.5 0 0 0.5 0 0 cm 2 w 0 0 m 100 0 l S", 0)[0].width, 1.);
        // 四角は4本。曲線と、0.5ptより短い線は入らない
        assert_eq!(ends("10 10 40 20 re S", 0).len(), 4);
        assert!(ends("10 10 m 20 50 60 50 70 10 c S 5 5 m 5.3 5 l S", 0).is_empty());
        // 描かないもの、広く塗ったもの
        assert!(ends("10 10 m 90 10 l n 10 10 40 20 re f", 0).is_empty());
    }

    #[test]
    fn leaves_out_what_is_clipped_away() {
        assert_eq!(ends("0 0 50 100 re W n 10 20 m 110 20 l S 60 5 m 90 5 l S", 0), [[10., 80., 50., 80.]]);
        assert_eq!(ends("-50 20 m 300 20 l S", 0), [[0., 80., 200., 80.]]);
        // 切り抜きは、Qで元に戻る
        assert_eq!(ends("q 0 0 50 100 re W n Q 10 20 m 110 20 l S", 0), [[10., 80., 110., 80.]]);
    }

    #[test]
    fn thin_bars_count_as_lines() {
        assert_eq!(ends("10 20 100 1 re f", 0), [[110., 79.5, 10., 79.5]]);
        assert_eq!(found("10 20 1 60 re f", 0)[0].width, 1.);
        // 太いもの、短いもの、斜めにつぶれたもの
        assert!(ends("10 20 100 5 re f 10 20 5 1 re f 0 0 m 100 0 l 130 1 l 30 1 l f", 0).is_empty());
    }
}
