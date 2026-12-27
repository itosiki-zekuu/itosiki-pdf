//! 線と塗りのうち、範囲に入った部分パスを選ぶ。
//!
//! 部分パスを1つ除くと、塗りの穴が埋まったり、重なって抜けていた所が塗られたりすることがある。
//! 点pのまわりを各部分パスが回る数の和をW、除く分の和をSとすると、除いた後の数はW-Sになるので、
//! 「Wで塗られない所は、W-Sでも塗られない」ことを、巡回数の変わらない領域ごとに確かめる。

use crate::cuts::Region;
use hayro::hayro_syntax::content::ops::TypedInstruction;
use hayro::hayro_syntax::object::Number;
use hayro::kurbo::{flatten, stroke, Affine, BezPath, Cap, Join, PathEl, Point, Rect, Shape, Stroke, StrokeOpts};
use std::collections::HashSet;
use std::ops::Range;

/// 収まるとみなす、範囲からのはみ出し（pt）
const SLACK: f64 = 0.01;
/// 曲線を折れ線にするときの誤差（pt）
const TOLERANCE: f64 = 0.01;
/// これより狭い領域は、計算の誤差とみなす（pt）
const THIN: f64 = 1e-6;
/// 1つの塗りを調べる手間の上限。これを超えたら決められないとする
const MAX_WORK: usize = 100_000_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Rule {
    NonZero,
    EvenOdd,
}

impl Rule {
    fn is_inside(self, winding: i32) -> bool {
        match self {
            Self::NonZero => winding != 0,
            Self::EvenOdd => winding % 2 != 0,
        }
    }
}

/// 凸多角形（線分や点でもよい）が、`area`の内側にかかっているか。縁が接するだけなら含めない
pub(crate) fn overlaps(points: &[Point], area: Rect) -> bool {
    let bounds = bounds(points);
    if bounds.x1 <= area.x0 || bounds.x0 >= area.x1 || bounds.y1 <= area.y0 || bounds.y0 >= area.y1 {
        return false;
    }
    let corners = [(area.x0, area.y0), (area.x1, area.y0), (area.x1, area.y1), (area.x0, area.y1)].map(Point::from);
    (0..points.len()).all(|i| {
        let edge = points[(i + 1) % points.len()] - points[i];
        let range = |points: &[Point]| {
            let along = points.iter().map(|p| p.to_vec2().cross(edge));
            along.fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), v| (low.min(v), high.max(v)))
        };
        let (a, b) = (range(points), range(&corners));
        edge.hypot2() == 0. || a.1 > b.0 && b.1 > a.0
    })
}

pub(crate) fn bounds(points: &[Point]) -> Rect {
    let first = points.first().copied().unwrap_or_default();
    points.iter().fold(Rect::from_points(first, first), |r, &p| r.union_pt(p))
}

/// `part`が、わずかなはみ出しを除いて`area`に収まる
pub(crate) fn holds(area: Rect, part: Rect) -> bool {
    let area = area.inflate(SLACK, SLACK);
    part.x0 >= area.x0 && part.x1 <= area.x1 && part.y0 >= area.y0 && part.y1 <= area.y1
}

/// 何で描くか。切り抜きの範囲にするだけなら、どちらも無し
#[derive(Clone, Copy)]
pub(crate) struct Paint<'a> {
    /// 塗り（か切り抜き）の規則
    pub fill: Option<Rule>,
    /// 線。太さは`ctm`を掛ける前の値
    pub pen: Option<&'a Stroke>,
}

/// 除く部分パスを選ぶ。座標は`ctm`でページの見た目どおりの座標になる。決められなければ無し
pub(crate) fn pick(parts: &[&BezPath], ctm: Affine, paint: Paint, regions: &[Region]) -> Option<Vec<bool>> {
    if !ctm.is_finite() || parts.iter().any(|p| !p.is_finite()) {
        return None;
    }
    let shapes: Vec<BezPath> = parts.iter().map(|&p| ctm * p).collect();
    let boxes: Vec<Rect> = shapes.iter().map(|s| s.control_box()).collect();
    let mut hits = vec![false; parts.len()];
    // 「触れたら消す」範囲に当たったもの。残りは、収まるものだけを消す
    let mut touched = vec![false; parts.len()];
    for region in regions {
        let area = region.rect();
        for i in 0..parts.len() {
            let line = |pen| Line { part: parts[i], ctm, pen, shape: &shapes[i], bounds: boxes[i] };
            if region.touch {
                touched[i] |= paint.pen.is_some_and(|pen| line(pen).touches(area));
            } else {
                hits[i] |= holds(area, boxes[i]) && paint.pen.is_none_or(|pen| line(pen).fits(area));
            }
        }
        if let Some(rule) = paint.fill.filter(|_| region.touch) {
            let center = area.center();
            let around = |i: usize| if boxes[i].contains(center) { winding(&shapes[i], center) } else { 0 };
            let is_painted = rule.is_inside((0..parts.len()).map(around).sum());
            for i in 0..parts.len() {
                let near = area.inflate(TOLERANCE, TOLERANCE);
                let crosses = || edges(&shapes[i], true).iter().any(|e| overlaps(e, near));
                touched[i] |= overlap(boxes[i], near) && (is_painted && around(i) != 0 || crosses());
            }
        }
    }
    if let Some(rule) = paint.fill {
        settle(&shapes, &boxes, rule, &mut hits, &mut touched)?;
    }
    Some(hits.iter().zip(touched).map(|(&hit, touched)| hit || touched).collect())
}

/// 書きかけの線。部分パスごとに分けて持つ
#[derive(Default)]
pub(crate) struct Path {
    pub parts: Vec<Part>,
    start: Point,
    last: Point,
    /// 最後の部分が閉じている。続きを書くと、閉じた点から始まる
    is_closed: bool,
}

#[derive(Default)]
pub(crate) struct Part {
    pub shape: BezPath,
    /// 中身のどこに書かれているか
    pub ranges: Vec<Range<usize>>,
}

impl Path {
    /// `op`が線を書く命令なら続きに足す。読み方は描画（hayro）と同じ
    pub fn add(&mut self, op: &TypedInstruction, range: Range<usize>) -> bool {
        use TypedInstruction::{ClosePath, CubicEndTo, CubicStartTo, CubicTo, LineTo, MoveTo, RectPath};
        let point = |x: &Number, y: &Number| Point::new(x.as_f64(), y.as_f64());
        let starts = matches!(op, MoveTo(_) | RectPath(_));
        if starts {
            self.parts.push(Part::default());
        } else if !matches!(op, LineTo(_) | CubicTo(_) | CubicStartTo(_) | CubicEndTo(_) | ClosePath(_)) {
            return false;
        }
        // 始まりの無い線は描かれない
        let Some(part) = self.parts.last_mut() else { return true };
        part.ranges.push(range);
        if self.is_closed && !starts && !matches!(op, ClosePath(_)) {
            part.shape.move_to(self.start);
        }
        self.is_closed = matches!(op, RectPath(_) | ClosePath(_));
        let shape = &mut part.shape;
        match op {
            MoveTo(m) => {
                self.start = point(&m.0, &m.1);
                self.last = self.start;
                shape.move_to(self.start);
            }
            RectPath(r) => {
                self.start = point(&r.0, &r.1);
                self.last = self.start;
                let size = (r.2.as_f64(), r.3.as_f64());
                let (x1, y1) = (self.start.x + size.0, self.start.y + size.1);
                shape.move_to(self.start);
                [(x1, self.start.y), (x1, y1), (self.start.x, y1)].into_iter().for_each(|p| shape.line_to(p));
                shape.close_path();
            }
            LineTo(l) => {
                self.last = point(&l.0, &l.1);
                shape.line_to(self.last);
            }
            CubicTo(c) => {
                self.last = point(&c.4, &c.5);
                shape.curve_to(point(&c.0, &c.1), point(&c.2, &c.3), self.last);
            }
            CubicStartTo(c) => {
                let from = std::mem::replace(&mut self.last, point(&c.2, &c.3));
                shape.curve_to(from, point(&c.0, &c.1), self.last);
            }
            CubicEndTo(c) => {
                self.last = point(&c.2, &c.3);
                shape.curve_to(point(&c.0, &c.1), self.last, self.last);
            }
            _ => self.close(),
        }
        true
    }

    /// 最後の部分を閉じる
    pub fn close(&mut self) {
        if let Some(part) = self.parts.last_mut() {
            part.shape.close_path();
            (self.last, self.is_closed) = (self.start, true);
        }
    }
}

fn overlap(a: Rect, b: Rect) -> bool {
    a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1
}

struct Line<'a> {
    part: &'a BezPath,
    ctm: Affine,
    pen: &'a Stroke,
    /// `part`に`ctm`を掛けたものと、その囲み
    shape: &'a BezPath,
    bounds: Rect,
}

impl Line<'_> {
    /// 太さと角・端の飛び出しがどんな形でも収まる囲み
    fn widest(&self) -> Rect {
        let [a, b, c, d, ..] = self.ctm.as_coeffs();
        let corner = if self.pen.join == Join::Miter { self.pen.miter_limit.max(1.) } else { 1. };
        let end = if self.pen.start_cap == Cap::Square { std::f64::consts::SQRT_2 } else { 1. };
        let reach = self.pen.width / 2. * corner.max(end);
        self.bounds.inflate(reach * a.hypot(c), reach * b.hypot(d))
    }

    /// 線の輪郭。破線は、切れ目の無い線とみなす
    fn outline(&self) -> BezPath {
        let scale = self.ctm.determinant().abs().sqrt().max(1e-6);
        self.ctm * stroke(self.part, self.pen, &StrokeOpts::default(), TOLERANCE / scale)
    }

    fn fits(&self, area: Rect) -> bool {
        holds(area, self.widest()) || {
            let outline = self.outline();
            !outline.is_empty() && holds(area, outline.bounding_box())
        }
    }

    fn touches(&self, area: Rect) -> bool {
        let area = area.inflate(TOLERANCE, TOLERANCE);
        // 太さ0の線も、画面と紙では見える太さで描かれる
        if !overlap(self.widest().inflate(TOLERANCE, TOLERANCE), area) {
            return false;
        }
        let crosses = |path, closed| edges(path, closed).iter().any(|e| overlaps(e, area));
        crosses(self.shape, false) || {
            let outline = self.outline();
            outline.is_empty() || outline.winding(area.center()) != 0 || crosses(&outline, true)
        }
    }
}

/// 折れ線にしたときの辺。塗りでは、開いた部分も閉じているとみなす
fn edges(path: &BezPath, closed: bool) -> Vec<[Point; 2]> {
    let mut out = Vec::new();
    let (mut start, mut last) = (Point::ZERO, Point::ZERO);
    flatten(path, TOLERANCE, |el| match el {
        PathEl::MoveTo(p) => {
            if closed {
                out.push([last, start]);
            }
            (start, last) = (p, p);
        }
        PathEl::LineTo(p) => {
            out.push([last, p]);
            last = p;
        }
        _ => {
            out.push([last, start]);
            last = start;
        }
    });
    if closed {
        out.push([last, start]);
    }
    out.retain(|[a, b]| a != b);
    out
}

/// 塗りでの巡回数。kurboのものは、開いた部分を閉じずに数える
fn winding(path: &BezPath, p: Point) -> i32 {
    let edges = edges(path, true);
    let left = edges.iter().filter(|[a, b]| (a.y <= p.y) != (b.y <= p.y)).filter_map(|&[a, b]| {
        let turn = if a.y < b.y { 1 } else { -1 };
        (a.x + (b.x - a.x) * ((p.y - a.y) / (b.y - a.y)) < p.x).then_some(turn)
    });
    left.sum()
}

/// 塗られていなかった所が塗られないよう、除く部分パスを直す。
/// 触れたものは相手も一緒に除き、収まっただけのものは残す
fn settle(shapes: &[BezPath], boxes: &[Rect], rule: Rule, hits: &mut [bool], touched: &mut [bool]) -> Option<()> {
    for group in groups(boxes)? {
        let picked = group.iter().filter(|&&i| hits[i] || touched[i]).count();
        if picked == 0 || picked == group.len() {
            continue;
        }
        let cells = cells(shapes, &group)?;
        loop {
            let mut changed = false;
            for cell in &cells {
                let before: i32 = cell.iter().map(|(_, w)| w).sum();
                let after: i32 = cell.iter().filter(|(i, _)| !hits[*i] && !touched[*i]).map(|(_, w)| w).sum();
                if rule.is_inside(before) || !rule.is_inside(after) {
                    continue;
                }
                let together = cell.iter().any(|&(i, _)| touched[i]);
                cell.iter().for_each(|&(i, _)| if together { touched[i] = true } else { hits[i] = false });
                changed = true;
            }
            if !changed {
                break;
            }
        }
    }
    Some(())
}

/// 囲みの重なる部分パスをつないだ組。別の組は互いの塗りに影響しない
fn groups(boxes: &[Rect]) -> Option<Vec<Vec<usize>>> {
    let mut order: Vec<usize> = (0..boxes.len()).collect();
    order.sort_by(|&a, &b| boxes[a].x0.total_cmp(&boxes[b].x0));
    let mut group_of: Vec<usize> = (0..boxes.len()).collect();
    let mut groups: Vec<Vec<usize>> = group_of.iter().map(|&i| vec![i]).collect();
    let mut open: Vec<usize> = Vec::new();
    let mut work = 0;
    for i in order {
        open.retain(|&o| boxes[o].x1 > boxes[i].x0);
        work += open.len();
        if work > MAX_WORK {
            return None;
        }
        for &o in &open {
            let (mut from, mut to) = (group_of[i], group_of[o]);
            if from == to || !overlap(boxes[i], boxes[o]) {
                continue;
            }
            if groups[from].len() > groups[to].len() {
                (from, to) = (to, from);
            }
            let moved = std::mem::take(&mut groups[from]);
            moved.iter().for_each(|&m| group_of[m] = to);
            groups[to].extend(moved);
        }
        open.push(i);
    }
    groups.retain(|g| !g.is_empty());
    Some(groups)
}

/// 平面を辺で分けた領域ごとの、部分パスの番号と巡回数（0でないものだけ）。
/// 頂点と交点の高さで帯に分けると、帯の中では辺が交わらないので、中央の高さだけ見ればよい
fn cells(shapes: &[BezPath], group: &[usize]) -> Option<HashSet<Vec<(usize, i32)>>> {
    let mut all: Vec<(usize, i32, [Point; 2])> = Vec::new();
    for &i in group {
        all.extend(edges(&shapes[i], true).into_iter().filter(|[a, b]| a.y != b.y).map(|[a, b]| {
            if a.y < b.y { (i, 1, [a, b]) } else { (i, -1, [b, a]) }
        }));
    }
    all.sort_by(|a, b| a.2[0].y.total_cmp(&b.2[0].y));
    let mut ys: Vec<f64> = all.iter().flat_map(|(_, _, e)| e.map(|p| p.y)).collect();
    let mut work = 0;
    for (i, (_, _, [a, b])) in all.iter().enumerate() {
        for (_, _, [c, d]) in all[i + 1..].iter().take_while(|e| e.2[0].y < b.y) {
            work += 1;
            let (u, v) = (*b - *a, *d - *c);
            let across = u.cross(v);
            let t = (*c - *a).cross(v) / across;
            let s = (*c - *a).cross(u) / across;
            if across != 0. && (0. ..=1.).contains(&t) && (0. ..=1.).contains(&s) {
                ys.push(a.y + u.y * t);
            }
        }
        if work > MAX_WORK {
            return None;
        }
    }
    ys.sort_by(f64::total_cmp);
    ys.dedup_by(|a, b| *a - *b < THIN);

    let mut found = HashSet::new();
    let mut open: Vec<usize> = Vec::new();
    let mut next = 0;
    for band in ys.windows(2) {
        let y = f64::midpoint(band[0], band[1]);
        open.retain(|&e| all[e].2[1].y > y);
        while next < all.len() && all[next].2[0].y < y {
            if all[next].2[1].y > y {
                open.push(next);
            }
            next += 1;
        }
        work += open.len();
        if work > MAX_WORK {
            return None;
        }
        let mut crossings: Vec<_> = open
            .iter()
            .map(|&e| {
                let (part, turn, [a, b]) = all[e];
                (a.x + (b.x - a.x) * ((y - a.y) / (b.y - a.y)), part, turn)
            })
            .collect();
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut cell: Vec<(usize, i32)> = Vec::new();
        for (i, &(x, part, turn)) in crossings.iter().enumerate() {
            match cell.binary_search_by_key(&part, |c| c.0) {
                Ok(at) => {
                    cell[at].1 += turn;
                    if cell[at].1 == 0 {
                        cell.remove(at);
                    }
                }
                Err(at) => cell.insert(at, (part, turn)),
            }
            if !cell.is_empty() && crossings.get(i + 1).is_some_and(|next| next.0 - x > THIN) && !found.contains(&cell) {
                found.insert(cell.clone());
            }
        }
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: Rect = Rect::new(0., 0., 10., 10.);

    fn points<const N: usize>(list: [(f64, f64); N]) -> [Point; N] {
        list.map(Point::from)
    }

    /// `s`から始まる正方形。`turn`が負なら逆回り
    fn square(s: f64, size: f64, turn: i32) -> BezPath {
        let e = s + size;
        path(&if turn > 0 { [(s, s), (e, s), (e, e), (s, e)] } else { [(s, s), (s, e), (e, e), (e, s)] })
    }

    fn path(points: &[(f64, f64)]) -> BezPath {
        let mut path = BezPath::new();
        path.move_to(points[0]);
        points[1..].iter().for_each(|&p| path.line_to(p));
        path
    }

    fn filled(parts: &[BezPath], rule: Rule, area: [f32; 4], touch: bool) -> Vec<bool> {
        let paint = Paint { fill: Some(rule), pen: None };
        pick(&parts.iter().collect::<Vec<_>>(), Affine::IDENTITY, paint, &[Region { area, touch }]).unwrap()
    }

    fn drawn(part: &BezPath, pen: &Stroke, touch: bool) -> bool {
        let paint = Paint { fill: None, pen: Some(pen) };
        pick(&[part], Affine::IDENTITY, paint, &[Region { area: [0., 0., 10., 10.], touch }]).unwrap()[0]
    }

    #[test]
    fn overlap_of_convex_shapes() {
        assert!(!overlaps(&points([(10., 2.), (12., 2.), (12., 4.), (10., 4.)]), AREA));
        assert!(overlaps(&points([(-1., 5.), (11., 5.)]), AREA));
        assert!(!overlaps(&points([(0., 5.)]), AREA) && overlaps(&points([(1., 5.)]), AREA));
        // 囲みは重なるが、角の外を斜めに通る
        assert!(!overlaps(&points([(-6., 3.), (3., -6.)]), AREA));
        assert!(!overlaps(&points([(-6., 3.), (3., -6.), (2., -7.), (-7., 2.)]), AREA));
    }

    #[test]
    fn lines_by_their_width_and_ends() {
        let pen = |width, cap, join| Stroke::new(width).with_caps(cap).with_join(join).with_miter_limit(10.);
        let across = path(&[(1., 5.), (9., 5.)]);
        for (cap, from, fits) in [(Cap::Round, 1., true), (Cap::Round, 0.9, false), (Cap::Butt, 0., true), (Cap::Square, 0.9, false)] {
            let line = path(&[(from, 5.), (9., 5.)]);
            assert_eq!(drawn(&line, &pen(2., cap, Join::Round), false), fits, "{cap:?} {from}");
        }
        // 尖った角は、線の太さより外まで出る
        let sharp = path(&[(1., 4.), (8.5, 5.), (1., 6.)]);
        assert!(drawn(&sharp, &pen(1., Cap::Butt, Join::Round), false) && !drawn(&sharp, &pen(1., Cap::Butt, Join::Miter), false));
        // 太さ1の四角は、直角の角なので限度いっぱいには出ない
        assert!(drawn(&square(1., 8., 1), &pen(1., Cap::Butt, Join::Miter), false));

        // 角の近くを通るだけで、触れてはいない
        let near = path(&[(-3., -0.9), (-0.9, -0.9)]);
        assert!(!drawn(&near, &pen(2., Cap::Round, Join::Round), true));
        assert!(drawn(&path(&[(-3., -0.9), (5., -0.9)]), &pen(2., Cap::Round, Join::Round), true));
        assert!(drawn(&across, &pen(0., Cap::Butt, Join::Miter), true) && drawn(&across, &pen(40., Cap::Butt, Join::Miter), true));
        // 始まりと終わりを結ぶ所には、線は無い
        let open = path(&[(-3., 8.), (-3., 20.), (20., 20.), (20., -3.), (8., -3.)]);
        assert!(!drawn(&open, &pen(1., Cap::Butt, Join::Miter), true));
        // 端点を結ぶ直線は範囲に入らないが、折り返す所が入る
        let mut back = BezPath::new();
        back.move_to((-2., 5.));
        back.curve_to((20., 5.), (20., 5.), (-1., 5.));
        assert!(drawn(&back, &pen(1., Cap::Butt, Join::Miter), true));
    }

    #[test]
    fn holes_go_with_what_is_around_them() {
        use Rule::{EvenOdd, NonZero};
        let [all, inner] = [[0., 0., 10., 10.], [2.5, 2.5, 7.5, 7.5]];
        let nested = |turns: [i32; 4]| [0, 1, 2, 3].map(|i| square(1. + f64::from(i), 8. - 2. * f64::from(i), turns[i as usize]));
        // 外から巡回数 1 2 1 0。真ん中は空白で、一番内側だけを除くと塗られる
        let parts = nested([1, 1, -1, -1]);
        assert_eq!(filled(&parts, NonZero, all, false), [true; 4]);
        assert_eq!(filled(&parts, NonZero, [3.5, 3.5, 6.5, 6.5], false), [false; 4]);
        assert_eq!(filled(&parts, NonZero, [3.5, 3.5, 6.5, 6.5], true), [true; 4]);
        // 内側の2つは一緒に除いても、塗られている所のまま
        assert_eq!(filled(&nested([1, 1, 1, -1]), NonZero, inner, false), [false, false, true, true]);
        // 同じ向きなら穴ではない
        let same = [square(-5., 20., 1), square(2., 6., 1)];
        assert_eq!(filled(&same, NonZero, all, false), [false, true]);
        // 塗りの穴は、範囲に収まっていても埋めない。触れた時は、まわりごと除く
        assert_eq!(filled(&same, EvenOdd, all, false), [false, false]);
        assert_eq!(filled(&same, EvenOdd, all, true), [true, true]);
        // 穴の中だけの範囲は、どこにも触れていない
        assert_eq!(filled(&same, EvenOdd, [3., 3., 7., 7.], true), [false, false]);
        assert_eq!(filled(&same[..1], EvenOdd, all, true), [true]);
    }

    #[test]
    fn overlapping_and_crossing_shapes() {
        use Rule::{EvenOdd, NonZero};
        // 重なった所が抜けている
        let pair = [square(0., 6., 1), square(3., 9., 1)];
        assert_eq!(filled(&pair, EvenOdd, [0., 0., 10., 10.], false), [false, false]);
        assert_eq!(filled(&pair, EvenOdd, [0., 0., 1., 1.], true), [true, true]);
        assert_eq!(filled(&pair, NonZero, [0., 0., 10., 10.], false), [true, false]);
        // 2周する四角の中の四角
        let twice = path(&[(0., 0.), (9., 0.), (9., 9.), (0., 9.), (0., 0.), (9., 0.), (9., 9.), (0., 9.)]);
        let parts = [twice, square(3., 2., 1)];
        assert_eq!(filled(&parts, EvenOdd, [2., 2., 6., 6.], false), [false, true]);
        assert_eq!(filled(&parts, NonZero, [2., 2., 6., 6.], false), [false, true]);
        // 8の字は、符号付きの面積が0でも塗られている
        let eight = path(&[(1., 1.), (5., 5.), (1., 5.), (5., 1.)]);
        assert_eq!(filled(&[eight], NonZero, [2.8, 1.5, 3.2, 1.9], true), [true]);
        // 離れた図形どうしは影響しない
        let apart = [square(1., 2., 1), square(20., 2., -1)];
        assert_eq!(filled(&apart, NonZero, [0., 0., 10., 10.], false), [true, false]);
    }
}
