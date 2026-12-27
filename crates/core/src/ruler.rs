//! 長さと縮尺。線をつなぎ直し、選び、端に吸い付かせ、紙の上の長さを実物の長さ（mm）にする。
//!
//! 縮尺は、紙の上の1mmが実物の何mmか。1なら紙の実寸で、1:50なら50。

use crate::text_run::Point;
use std::collections::HashMap;
use itosiki_engine::Stroke;

/// 離れていても続きの線とみなす幅と、1本の直線とみなすずれ（pt）
const JOIN: f64 = 0.02;
/// 紙の上で測った長さの誤差（pt）。普通の縮尺とみなすかを決める
const ERROR: f64 = 0.1;
/// 図面でよく使う縮尺。これの10倍・100倍なども使う
const COMMON: [f64; 8] = [1., 1.5, 2., 2.5, 3., 4., 5., 6.];
/// 縮尺として受け付ける範囲
const SCALES: std::ops::RangeInclusive<f64> = 1e-4..=1e7;

/// 吸い付く先。点どうしでは、近さに画面でのこの分（px）を足して比べる
const CROSS: f64 = 0.5;
const FOOT: f64 = 1.;
const MIDDLE: f64 = 1.5;
/// 一度に交点を調べる線の数
const CROSSING: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Vector {
    x: f64,
    y: f64,
}

impl Vector {
    fn of(p: Point) -> Self {
        Self { x: p.x.into(), y: p.y.into() }
    }

    fn to(self, other: Self) -> Self {
        Self { x: other.x - self.x, y: other.y - self.y }
    }

    fn moved(self, by: Self, times: f64) -> Self {
        Self { x: self.x + by.x * times, y: self.y + by.y * times }
    }

    fn dot(self, other: Self) -> f64 {
        self.x * other.x + self.y * other.y
    }

    fn cross(self, other: Self) -> f64 {
        self.x * other.y - self.y * other.x
    }

    fn length(self) -> f64 {
        self.x.hypot(self.y)
    }

    fn point(self) -> Point {
        Point { x: self.x as f32, y: self.y as f32 }
    }
}

/// まっすぐな線
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Line {
    pub from: Point,
    pub to: Point,
}

impl Line {
    pub fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self { from: Point { x: x0, y: y0 }, to: Point { x: x1, y: y1 } }
    }

    /// 紙の上の長さ（pt）
    pub fn length(&self) -> f64 {
        Vector::of(self.from).to(Vector::of(self.to)).length()
    }

    /// 線の上で`at`に一番近い点までの距離
    fn distance(&self, at: Vector) -> f64 {
        let (a, v) = self.vectors();
        let t = if v.dot(v) > 0. { (a.to(at).dot(v) / v.dot(v)).clamp(0., 1.) } else { 0. };
        a.moved(v, t).to(at).length()
    }

    /// 始点と、終点までの向き
    fn vectors(&self) -> (Vector, Vector) {
        let from = Vector::of(self.from);
        (from, from.to(Vector::of(self.to)))
    }
}

/// ページに元からある線。細切れに書かれた続きの線は、1本にしてある
#[derive(Default)]
pub struct Lines(Vec<Line>);

impl Lines {
    pub fn new(strokes: &[Stroke]) -> Self {
        Self(join(strokes))
    }

    pub fn list(&self) -> &[Line] {
        &self.0
    }

    /// `near`（pt）より近くにある線のうち、一番近いもの。同じ近さなら短い方、それも同じなら手前
    pub fn hit(&self, at: Point, near: f32) -> Option<usize> {
        let (at, near) = (Vector::of(at), f64::from(near));
        let close = self.0.iter().enumerate().filter_map(|(i, line)| {
            let distance = line.distance(at);
            // 同じ所を通る線の、わずかな計算の差は比べない
            (distance <= near).then(|| ((distance / JOIN).round() as i64, line.length(), i))
        });
        close.min_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(b.2.cmp(&a.2))).map(|found| found.2)
    }

    /// 近くの端・交点・真ん中・`from`からの垂線の足に、無ければ線の上に吸い付いた位置。`scale`は1ptあたりの画素数、`near`は画素。
    /// `along`があれば`from`からその向きに限り、近くの点の真横や、線とぶつかる所に合わせる
    pub fn snap(&self, at: Point, from: Option<Point>, along: Option<Point>, near: f32, scale: f32) -> Option<Point> {
        let (at, near, scale) = (Vector::of(at), f64::from(near), f64::from(scale));
        let reach = near / scale;
        let close: Vec<&Line> = self.0.iter().filter(|line| line.distance(at) <= reach).collect();
        let ray = from.zip(along).map(|(from, along)| (Vector::of(from), Vector::of(along)));

        let mut points = Vec::new();
        for line in &close {
            let (a, v) = line.vectors();
            points.extend([(a, 0.), (a.moved(v, 1.), 0.), (a.moved(v, 0.5), MIDDLE)]);
            if let Some(from) = from.map(Vector::of) {
                let t = a.to(from).dot(v) / v.dot(v);
                let foot = a.moved(v, t);
                if (0. ..=1.).contains(&t) && foot.to(from).length() > reach {
                    points.push((foot, FOOT));
                }
            }
        }
        for (i, a) in close.iter().take(CROSSING).enumerate() {
            points.extend(close[..i].iter().filter_map(|b| cross(a.vectors(), b.vectors())).map(|p| (p, CROSS)));
        }
        let best = |points: Vec<(Vector, f64)>| {
            let far = points.into_iter().map(|(p, more)| (p, p.to(at).length() * scale, more)).filter(|(_, far, _)| *far <= near);
            far.min_by(|a, b| (a.1 + a.2).total_cmp(&(b.1 + b.2))).map(|(p, ..)| p)
        };
        let Some((from, along)) = ray else {
            let on = |line: &&Line| {
                let (a, v) = line.vectors();
                (a.moved(v, (a.to(at).dot(v) / v.dot(v)).clamp(0., 1.)), 0.)
            };
            return best(points).or_else(|| best(close.iter().map(on).collect())).map(Vector::point);
        };
        let onto = |p: Vector| from.moved(along, from.to(p).dot(along) / along.dot(along));
        let hits = close.iter().filter_map(|line| {
            let (a, v) = line.vectors();
            // 向きには長さの限りが無いので、線の方だけ範囲を見る
            let turn = along.cross(v);
            let t = from.to(a).cross(along) / turn;
            (turn.abs() > 1e-3 * along.length() * v.length() && (-1e-9..=1. + 1e-9).contains(&t)).then(|| (a.moved(v, t), 0.))
        });
        best(hits.collect()).or_else(|| best(points).map(onto)).map(Vector::point)
    }
}

/// 2本の線が交わる所。ほとんど平行なものは、少しのずれで大きく動くので使わない
fn cross((a, u): (Vector, Vector), (b, v): (Vector, Vector)) -> Option<Vector> {
    let turn = u.cross(v);
    if turn.abs() <= 0.02 * u.length() * v.length() {
        return None;
    }
    let between = a.to(b);
    let (s, t) = (between.cross(v) / turn, between.cross(u) / turn);
    let within = |t: f64, v: Vector| (-JOIN..=v.length() + JOIN).contains(&(t * v.length()));
    (within(s, u) && within(t, v)).then(|| a.moved(u, s))
}

/// 端どうしが触れていて、まっすぐ続いている同じ太さと色の線を、1本にする
fn join(strokes: &[Stroke]) -> Vec<Line> {
    let cell = |p: Vector| ((p.x / JOIN).floor() as i64, (p.y / JOIN).floor() as i64);
    let ends = |s: &Stroke| [s.from, s.to].map(|[x, y]| Vector { x: x.into(), y: y.into() });
    let mut by_end: HashMap<(i64, i64), Vec<usize>> = HashMap::with_capacity(strokes.len() * 2);
    for (i, stroke) in strokes.iter().enumerate() {
        ends(stroke).iter().for_each(|p| by_end.entry(cell(*p)).or_default().push(i));
    }
    let mut used = vec![false; strokes.len()];
    let mut lines = Vec::new();
    for (i, first) in strokes.iter().enumerate() {
        if std::mem::replace(&mut used[i], true) {
            continue;
        }
        // 端から端までの点。両端に足していき、足すたびに全部が1本の直線に載るかを確かめる
        let mut chain = std::collections::VecDeque::from(ends(first));
        for forward in [true, false] {
            while let (Some(&front), Some(&back)) = (chain.front(), chain.back()) {
                let (start, end) = if forward { (front, back) } else { (back, front) };
                let (x, y) = cell(end);
                let around = (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| (x + dx, y + dy)));
                let next = around.filter_map(|at| by_end.get(&at)).flatten().find_map(|&j| {
                    let stroke = &strokes[j];
                    if used[j] || stroke.color != first.color || (stroke.width - first.width).abs() > 1e-3 {
                        return None;
                    }
                    let [a, b] = ends(stroke);
                    let [near, far] = if a.to(end).length() <= b.to(end).length() { [a, b] } else { [b, a] };
                    let (whole, step) = (start.to(far), near.to(far));
                    let straight = |p: Vector| start.to(p).cross(whole).abs() <= JOIN * whole.length();
                    let fits = near.to(end).length() <= JOIN
                        && step.dot(start.to(end)) > 0.
                        && straight(near)
                        && chain.iter().all(|p| straight(*p));
                    fits.then_some((j, near, far))
                });
                let Some((j, near, far)) = next else { break };
                used[j] = true;
                if forward {
                    chain.extend([near, far]);
                } else {
                    chain.push_front(near);
                    chain.push_front(far);
                }
            }
        }
        if let (Some(from), Some(to)) = (chain.front(), chain.back()) {
            lines.push(Line { from: from.point(), to: to.point() });
        }
    }
    lines
}

/// 紙の上のpt（ページの座標）を、mmにする倍率
fn paper(unit: f32) -> f64 {
    25.4 / 72. * f64::from(unit)
}

/// 実物の長さ（mm）
pub fn real(points: f64, unit: f32, scale: f64) -> f64 {
    points * paper(unit) * scale
}

/// 紙の上の長さが`points`の線を、実物の`mm`とする縮尺
pub fn scale_for(points: f64, unit: f32, mm: f64) -> Option<f64> {
    Some(mm / (points * paper(unit))).filter(|scale| SCALES.contains(scale))
}

/// 紙の上で測れる細かさに合わせた桁で書いた、実物の長さ
pub fn show(mm: f64, scale: f64) -> String {
    // PDFの座標の丸め（紙の上で約0.005mm）が数字に出ない、いちばん細かい桁
    let digits = -((0.005 * scale).log10() - 1e-9).ceil().clamp(-2., 9.) as i32;
    let step = 10f64.powi(digits);
    trimmed((mm * step).round() / step, digits.max(0) as usize)
}

/// 小数点より後ろの、余った0を除く
fn trimmed(value: f64, digits: usize) -> String {
    let text = format!("{value:.digits$}");
    if digits == 0 { text } else { text.trim_end_matches('0').trim_end_matches('.').to_owned() }
}

/// 「1:50」「2:1」の形。半端な縮尺は有効数字4桁まで
pub fn scale_name(scale: f64) -> String {
    let short = |v: f64| trimmed(v, (3 - v.log10().floor() as i32).clamp(0, 6) as usize);
    if scale >= 1. { format!("1:{}", short(scale)) } else { format!("{}:1", short(1. / scale)) }
}

/// 全角で入れた数字や記号も読めるようにし、空白と桁区切りを除く
fn plain(text: &str) -> String {
    let half = |c: char| match c {
        '！'..='～' => char::from_u32(c as u32 - 0xfee0).unwrap_or(c),
        '。' => '.',
        _ => c,
    };
    let text: String = text.chars().map(half).filter(|c| !c.is_whitespace() && *c != ',').collect();
    text.replace('㎜', "mm").replace('㎝', "cm").to_lowercase()
}

fn positive(text: &str) -> Option<f64> {
    let digits = text.chars().all(|c| c.is_ascii_digit() || c == '.');
    text.parse().ok().filter(|v: &f64| digits && *v > 0. && v.is_finite())
}

/// 入れた長さ（mm）と、書いた桁より下の分の誤差。単位を書かなければmm
pub fn parse_length(text: &str) -> Option<(f64, f64)> {
    let text = plain(text);
    let (number, unit) = [("mm", 1.), ("cm", 10.), ("m", 1000.)]
        .into_iter()
        .find_map(|(name, unit)| Some((text.strip_suffix(name)?, unit)))
        .unwrap_or((&text, 1.));
    let after = number.split_once('.').map_or(0, |(_, after)| after.len());
    Some((positive(number)? * unit, 0.5 * unit * 0.1f64.powi(after as i32)))
}

/// 「1:50」「1/50」「50」「2:1」のどれでも読む
pub fn parse_scale(text: &str) -> Option<f64> {
    let text = plain(text);
    let text = text.trim_start_matches("s=");
    let scale = match text.split_once([':', '/']) {
        Some((paper, real)) => positive(real)? / positive(paper)?,
        None => positive(text)?,
    };
    SCALES.contains(&scale).then_some(scale)
}

/// 測った長さと入れた長さの誤差の中に、普通の縮尺があればそれ。もうその縮尺なら無し
pub fn common_scale(points: f64, unit: f32, mm: f64, error: f64) -> Option<f64> {
    let scale = scale_for(points, unit, mm)?;
    let tens = scale.log10().floor() as i32;
    // 桁の境目では、上の桁の1が一番近いことがある
    let all = (tens..=tens + 1).flat_map(|m| {
        // 2:1のような拡大は、紙の方が整った数になる
        COMMON.iter().map(move |c| if m < 0 { 1. / (c * 10f64.powi(-m - 1)) } else { c * 10f64.powi(m) })
    });
    let near = all.min_by(|a, b| (a / scale).ln().abs().total_cmp(&(b / scale).ln().abs()))?;
    let fits = (real(points, unit, near) - mm).abs() <= real(ERROR, unit, near) + error;
    (fits && (near / scale - 1.).abs() > 1e-9).then_some(near)
}

/// 線の実際の長さから決めた縮尺と、代わりにすすめる普通の縮尺。同じ書き方になるほど近ければ、初めから普通の縮尺にする
pub fn decide_scale(points: f64, unit: f32, mm: f64, error: f64) -> Option<(f64, Option<f64>)> {
    let scale = scale_for(points, unit, mm)?;
    let common = common_scale(points, unit, mm, error);
    Some(match common {
        Some(near) if scale_name(near) == scale_name(scale) => (near, None),
        _ => (scale, common),
    })
}

/// 寸法の数字を置く位置（真ん中）。`width`と`height`は数字の大きさ、`head`は矢の長さ。
/// 数字は横書きのまま線の上に置き、線が短ければ横にずらす
pub fn label_center(line: &Line, width: f32, height: f32, head: f32) -> Point {
    let (from, v) = line.vectors();
    let (middle, length) = (from.moved(v, 0.5), v.length().max(1e-6));
    let along = Vector { x: v.x / length, y: v.y / length };
    let (width, height) = (f64::from(width), f64::from(height));
    if along.x.abs() * width + along.y.abs() * height + 2. * f64::from(head) + 4. <= length {
        return middle.point();
    }
    // 上か右へずらす
    let side = Vector { x: -along.y, y: along.x };
    let turn = if side.y > 1e-6 || (side.y.abs() <= 1e-6 && side.x < 0.) { -1. } else { 1. };
    middle.moved(side, turn * ((side.x.abs() * width + side.y.abs() * height) / 2. + 2.)).point()
}

/// 寸法の両端の矢の長さ
pub fn head_length(line: &Line, width: f32) -> f32 {
    (width * 3.5).max(5.).min(line.length() as f32 * 0.35)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke(x0: f32, y0: f32, x1: f32, y1: f32) -> Stroke {
        Stroke { from: [x0, y0], to: [x1, y1], width: 1., color: [0, 0, 0, 255] }
    }

    fn at(x: f32, y: f32) -> Point {
        Point { x, y }
    }

    #[test]
    fn pieces_become_one_line() {
        // 逆向きや順不同でも続きの線は1本。曲がり角、すき間、色違いは別
        let pieces = [stroke(50., 0., 10., 0.), stroke(90., 0., 50.01, 0.), stroke(90., 0., 90., 40.), stroke(91., 0., 99., 0.)];
        let lines = Lines::new(&pieces);
        assert_eq!(lines.list(), [Line::new(90., 0., 10., 0.), Line::new(90., 0., 90., 40.), Line::new(91., 0., 99., 0.)]);
        let red = Stroke { color: [255, 0, 0, 255], ..stroke(50., 0., 90., 0.) };
        assert_eq!(Lines::new(&[stroke(10., 0., 50., 0.), red]).list().len(), 2);
        // 少しずつ曲がる線は、直線とみなせる所までで切れる
        let round: Vec<_> = (0..90).map(|i| {
            let p = |i: i32| (f64::from(i).to_radians().cos() as f32 * 100., f64::from(i).to_radians().sin() as f32 * 100.);
            let ((x0, y0), (x1, y1)) = (p(i), p(i + 1));
            stroke(x0, y0, x1, y1)
        }).collect();
        assert_eq!(Lines::new(&round).list().len(), 45);
    }

    #[test]
    fn picks_the_nearest_line() {
        let lines = Lines::new(&[stroke(0., 0., 100., 0.), stroke(0., 5., 100., 5.), stroke(40., 5., 60., 5.)]);
        assert_eq!(lines.hit(at(10., 1.), 4.), Some(0));
        assert_eq!(lines.hit(at(10., 4.), 4.), Some(1));
        assert_eq!(lines.hit(at(50., 4.), 4.), Some(2));
        assert_eq!(lines.hit(at(50., 20.), 4.), None);
    }

    #[test]
    fn snaps_to_points_before_lines() {
        let lines = Lines::new(&[stroke(0., 0., 100., 0.), stroke(30., -50., 30., 50.)]);
        let snap = |x, y, from, along| lines.snap(at(x, y), from, along, 6., 1.);
        assert_eq!(snap(3., 3., None, None), Some(at(0., 0.)));
        assert_eq!(snap(32., 3., None, None), Some(at(30., 0.)));
        assert_eq!(snap(51., 2., None, None), Some(at(50., 0.)));
        assert_eq!(snap(70., 2., None, None), Some(at(70., 0.)));
        assert_eq!(snap(70., 9., None, None), None);
        // 垂線の足
        assert_eq!(snap(72., 2., Some(at(70., 40.)), None), Some(at(70., 0.)));
        // 向きを決めていれば、その向きの上で線とぶつかる所
        assert_eq!(snap(70., 3., Some(at(70., 40.)), Some(at(0., -1.))), Some(at(70., 0.)));
        assert_eq!(snap(98., 4., Some(at(50., 4.)), Some(at(1., 0.))), Some(at(100., 4.)));
        // 倍率が高いほど、近くだけに効く
        assert_eq!(lines.snap(at(70., 2.), None, None, 6., 4.), None);
    }

    #[test]
    fn paper_is_real_size_by_default() {
        // A4の幅
        let points = 210. * 72. / 25.4;
        assert_eq!(show(real(points, 1., 1.), 1.), "210");
        assert_eq!(show(real(points, 1., 50.), 50.), "10500");
        assert_eq!(show(real(points / 2., 2., 1.), 1.), "210");
        assert_eq!([show(12.3456, 1.), show(12.3456, 50.), show(12.3456, 100.), show(1234., 10_000.)], ["12.35", "12", "12", "1200"]);
    }

    #[test]
    fn a_length_decides_the_scale() {
        let points = 100. * 72. / 25.4;
        let scale = scale_for(points, 1., 5000.).unwrap();
        assert!((scale - 50.).abs() < 1e-9);
        assert_eq!(scale_name(scale), "1:50");
        assert_eq!(show(real(points, 1., scale), scale), "5000");
        assert_eq!(common_scale(points, 1., 5000., 0.5), None);
        // 少しずれた線なら、入れた長さを守ったまま、普通の縮尺をすすめる
        let off = 100.02 * 72. / 25.4;
        let scale = scale_for(off, 1., 5000.).unwrap();
        assert_eq!(show(real(off, 1., scale), scale), "5000");
        assert_eq!(common_scale(off, 1., 5000., 0.5), Some(50.));
        assert_eq!(decide_scale(off, 1., 5000., 0.5), Some((scale, Some(50.))));
        assert_eq!(decide_scale(100.002 * 72. / 25.4, 1., 5000., 0.5), Some((50., None)));
        assert_eq!(common_scale(off, 1., 200., 0.5), Some(2.));
        assert_eq!(common_scale(off, 1., 50., 0.05), Some(0.5));
        assert_eq!(common_scale(off, 1., 100., 0.05), Some(1.));
        assert_eq!(common_scale(points * 1.3, 1., 5000., 0.5), None);
        assert_eq!(scale_for(0., 1., 5.), None);
    }

    #[test]
    fn reads_what_people_type() {
        assert_eq!(parse_length("１，２００"), Some((1200., 0.5)));
        assert_eq!(parse_length("12.5 cm"), Some((125., 0.5)));
        assert_eq!(parse_length("3m"), Some((3000., 500.)));
        assert_eq!(parse_length("4.50㎜").map(|v| v.0), Some(4.5));
        assert_eq!([parse_length("0"), parse_length("-3"), parse_length("abc"), parse_length(""), parse_length("1e5")], [None; 5]);
        for text in ["1:50", "1/50", "50", "１：５０", "S=1/50"] {
            assert_eq!(parse_scale(text), Some(50.), "{text}");
        }
        assert_eq!(parse_scale("2:1"), Some(0.5));
        assert_eq!([parse_scale("0:1"), parse_scale("1:0"), parse_scale("1:"), parse_scale("1e9")], [None; 4]);
        assert_eq!([scale_name(1.), scale_name(0.5), scale_name(49.8765), scale_name(2500.)], ["1:1", "2:1", "1:49.88", "1:2500"]);
    }

    #[test]
    fn labels_move_off_short_lines() {
        assert_eq!(label_center(&Line::new(0., 10., 100., 10.), 20., 10., 5.), at(50., 10.));
        assert_eq!(label_center(&Line::new(0., 10., 20., 10.), 20., 10., 5.), at(10., 3.));
        assert_eq!(label_center(&Line::new(20., 10., 0., 10.), 20., 10., 5.), at(10., 3.));
        assert_eq!(label_center(&Line::new(10., 0., 10., 10.), 20., 10., 5.), at(22., 5.));
        assert_eq!(label_center(&Line::new(10., 10., 10., 0.), 20., 10., 5.), at(22., 5.));
    }
}
