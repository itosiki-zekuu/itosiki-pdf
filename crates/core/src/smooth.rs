//! 点の列を、少ない直線と3次ベジェ曲線に直す。PDFを軽くし、拡大しても滑らかに見えるように。
//! 元の折れ線とのずれは、どこでも`ERROR`以内。収まらない所は、元の直線のまま残す。

use crate::curve::point;

/// 元の折れ線からのずれの上限（pt）
const ERROR: f64 = 0.02;
/// 点を格子に合わせた分のずれ。これ以内なら、まっすぐとみなす
const STRAIGHT: f64 = 0.002;
/// 折れ線が曲線の代わりなら、曲線とのふくらみの差はこれより小さい。大きければ、もとから直線の辺
const BULGE: f64 = 0.03;
/// これより大きく曲がる点は、角（ラジアン。30度）
const CORNER: f64 = std::f64::consts::FRAC_PI_6;
/// 曲線を点に寄せ直す回数の上限
const ROUNDS: usize = 30;

type P = [f64; 2];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Line(P),
    Curve([P; 3]),
}

fn add(a: P, b: P) -> P {
    [a[0] + b[0], a[1] + b[1]]
}

fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}

fn mul(a: P, by: f64) -> P {
    a.map(|v| v * by)
}

fn dot(a: P, b: P) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn len(a: P) -> f64 {
    a[0].hypot(a[1])
}

fn unit(a: P) -> P {
    mul(a, 1. / len(a))
}

/// 始まりの点と、そこからの線
pub fn smooth(points: &[[f32; 2]], closed: bool) -> Option<(P, Vec<Step>)> {
    let mut q: Vec<P> = points.iter().map(|p| p.map(f64::from)).collect();
    q.dedup();
    if closed && q.len() > 1 && q.first() == q.last() {
        q.pop();
    }
    if q.len() < 2 {
        return q.first().map(|p| (*p, Vec::new()));
    }
    let mut breaks = breaks(&q, closed);
    if closed {
        // 角から始める。無ければ、4つに分ける
        let first = breaks.first().copied().unwrap_or(0);
        q.rotate_left(first);
        breaks.iter_mut().for_each(|b| *b -= first);
        q.push(q[0]);
        if breaks.is_empty() {
            breaks = (0..4).map(|i| i * (q.len() - 1) / 4).collect();
            breaks.dedup();
        }
        breaks.push(q.len() - 1);
    }
    let mut out = Out { q: &q, steps: Vec::new() };
    for pair in breaks.windows(2) {
        let (i, j) = (pair[0], pair[1]);
        let (from, to) = (out.leave(i, j, closed), out.arrive(i, j, closed));
        out.fit(i, j, from, to);
    }
    Some((q[0], out.steps))
}

/// 点から辺`a→b`までの近さ
fn away(p: P, a: P, b: P) -> f64 {
    let (v, u) = (sub(b, a), sub(p, a));
    len(sub(u, mul(v, (dot(u, v) / dot(v, v)).clamp(0., 1.))))
}

/// 点`b`で曲がる角度
fn turn(a: P, b: P, c: P) -> f64 {
    let (u, v) = (sub(b, a), sub(c, b));
    (u[0] * v[1] - u[1] * v[0]).abs().atan2(dot(u, v))
}

/// 曲線を続けてはいけない点。角と、直線の辺の両端
fn breaks(q: &[P], closed: bool) -> Vec<usize> {
    let n = q.len();
    let bend = |i: usize| {
        if !closed && (i == 0 || i == n - 1) { std::f64::consts::PI } else { turn(q[(i + n - 1) % n], q[i], q[(i + 1) % n]) }
    };
    let bends: Vec<_> = (0..n).map(bend).collect();
    let straight = |i: usize| {
        let j = (i + 1) % n;
        (closed || i + 1 < n) && len(sub(q[j], q[i])) * bends[i].min(bends[j]) / 8. > BULGE
    };
    (0..n).filter(|&i| bends[i] >= CORNER || straight(i) || straight((i + n - 1) % n)).collect()
}

struct Out<'a> {
    /// 閉じた輪なら、最後に最初の点をもう一度
    q: &'a [P],
    steps: Vec<Step>,
}

impl Out<'_> {
    /// 点`i`の前後の向き。長さの違う辺でも、曲線に接する向きになるように
    fn along(&self, before: P, at: P, after: P) -> P {
        let (u, v) = (sub(at, before), sub(after, at));
        unit(add(mul(unit(u), len(v)), mul(unit(v), len(u))))
    }

    /// 端の辺`a→b`と次の点から、端での向き
    fn end(&self, a: P, b: P, c: P) -> P {
        let (u, v) = (sub(b, a), sub(c, b));
        let by = len(u) / (len(u) + len(v));
        unit(sub(mul(unit(u), 1. + by), mul(unit(v), by)))
    }

    /// `i`から`j`までの曲線が、`i`を出る向き
    fn leave(&self, i: usize, j: usize, closed: bool) -> P {
        let (q, last) = (self.q, self.q.len() - 1);
        let before = if i > 0 { Some(q[i - 1]) } else { closed.then(|| q[last - 1]) };
        self.joint(before, q[i], q[i + 1], (i + 2 <= j).then(|| q[i + 2]))
    }

    /// `i`から`j`までの曲線が、`j`に着く向き
    fn arrive(&self, i: usize, j: usize, closed: bool) -> P {
        let (q, last) = (self.q, self.q.len() - 1);
        let after = if j < last { Some(q[j + 1]) } else { closed.then(|| q[1]) };
        mul(self.joint(after, q[j], q[j - 1], (i + 2 <= j).then(|| q[j - 2])), -1.)
    }

    /// 区切りの点`a`から`b`へ出る向き。手前と滑らかにつながるなら、手前の向きに合わせる
    fn joint(&self, before: Option<P>, a: P, b: P, c: Option<P>) -> P {
        let Some(c) = c else { return unit(sub(b, a)) };
        let Some(before) = before else { return self.end(a, b, c) };
        let (here, next) = (turn(before, a, b), turn(a, b, c));
        if len(sub(a, before)) * here / 8. > BULGE && here < CORNER && here <= next {
            unit(sub(a, before))
        } else if here < CORNER && here <= 2. * next {
            self.along(before, a, b)
        } else {
            self.end(a, b, c)
        }
    }

    fn fit(&mut self, i: usize, j: usize, from: P, to: P) {
        let part = &self.q[i..=j];
        if j == i + 1 || is_straight(part) {
            self.steps.push(Step::Line(self.q[j]));
            return;
        }
        if let Some([_, a, b, end]) = curve(part, from, to) {
            self.steps.push(Step::Curve([a, b, end]));
            return;
        }
        let k = i + part.len() / 2;
        let way = self.along(self.q[k - 1], self.q[k], self.q[k + 1]);
        self.fit(i, k, from, way);
        self.fit(k, j, way, to);
    }
}

fn is_straight(part: &[P]) -> bool {
    let (a, b) = (part[0], part[part.len() - 1]);
    let way = sub(b, a);
    let long = len(way);
    let mut last = 0.;
    long > 0.
        && part.iter().all(|p| {
            let u = sub(*p, a);
            let (on, off) = (dot(u, way) / long, (u[0] * way[1] - u[1] * way[0]) / long);
            let goes = on >= last;
            last = on;
            goes && off.abs() <= STRAIGHT
        })
}

/// 点の列に合う曲線（Schneiderの方法）。ずれが収まらなければ無し
fn curve(part: &[P], from: P, to: P) -> Option<[P; 4]> {
    let mut t = vec![0.];
    for w in part.windows(2) {
        t.push(t[t.len() - 1] + len(sub(w[1], w[0])));
    }
    let long = t[t.len() - 1];
    t.iter_mut().for_each(|v| *v /= long);
    for _ in 0..ROUNDS {
        let c = solve(part, &t, from, to, long);
        if follows(part, &t, &c) {
            return Some(c);
        }
        if !closer(part, &mut t, &c) {
            break;
        }
    }
    None
}

/// 端の向きを保ったまま、点との差の2乗の和がいちばん小さい曲線
fn solve(part: &[P], t: &[f64], from: P, to: P, long: f64) -> [P; 4] {
    let (first, last) = (part[0], part[part.len() - 1]);
    let (mut aa, mut ab, mut bb, mut ax, mut bx) = (0., 0., 0., 0., 0.);
    for (p, &t) in part.iter().zip(t) {
        let s = 1. - t;
        let (b1, b2) = (3. * s * s * t, 3. * s * t * t);
        let (a, b) = (mul(from, b1), mul(to, -b2));
        let rest = sub(*p, add(mul(first, s * s * s + b1), mul(last, b2 + t * t * t)));
        aa += dot(a, a);
        ab += dot(a, b);
        bb += dot(b, b);
        ax += dot(a, rest);
        bx += dot(b, rest);
    }
    let det = aa * bb - ab * ab;
    let (a, b) = ((ax * bb - bx * ab) / det, (aa * bx - ab * ax) / det);
    let good = |v: f64| v > 1e-6 * long && v <= long;
    let third = len(sub(last, first)) / 3.;
    let (a, b) = if good(a) && good(b) { (a, b) } else { (third, third) };
    [first, add(first, mul(from, a)), sub(last, mul(to, b)), last]
}

/// 各点に対応する曲線の上の位置を、いちばん近い所へ寄せる（ニュートン法を1回）。順番が崩れるならやめる
fn closer(part: &[P], t: &mut [f64], c: &[P; 4]) -> bool {
    let d = [0, 1, 2].map(|i| mul(sub(c[i + 1], c[i]), 3.));
    let dd = [0, 1].map(|i| mul(sub(d[i + 1], d[i]), 2.));
    for i in 1..part.len() - 1 {
        let (v, s) = (t[i], 1. - t[i]);
        let off = sub(point(c, v), part[i]);
        let first = add(add(mul(d[0], s * s), mul(d[1], 2. * s * v)), mul(d[2], v * v));
        let second = add(mul(dd[0], s), mul(dd[1], v));
        let under = dot(first, first) + dot(off, second);
        if under > 1e-12 {
            t[i] = v - dot(off, first) / under;
        }
    }
    t.windows(2).all(|w| w[0] < w[1])
}

/// どの辺からも`ERROR`以内か。辺ごとに曲線を切り出し、曲がり具合の点が全部近ければ、曲線も近い
fn follows(part: &[P], t: &[f64], c: &[P; 4]) -> bool {
    let blend = |a: P, b: P, t: f64| add(mul(a, 1. - t), mul(b, t));
    let blossom = |t: [f64; 3]| {
        let a = [0, 1, 2].map(|i| blend(c[i], c[i + 1], t[0]));
        let b = [0, 1].map(|i| blend(a[i], a[i + 1], t[1]));
        blend(b[0], b[1], t[2])
    };
    part.windows(2).zip(t.windows(2)).all(|(p, t)| {
        let (a, b) = (t[0], t[1]);
        let cut = [[a, a, a], [a, a, b], [a, b, b], [b, b, b]].map(blossom);
        cut.iter().all(|c| away(*c, p[0], p[1]) <= ERROR)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::curve;

    /// 線の数と曲線の数
    fn count(steps: &[Step]) -> (usize, usize) {
        let lines = steps.iter().filter(|s| matches!(s, Step::Line(_))).count();
        (lines, steps.len() - lines)
    }

    /// 元の折れ線から、いちばん離れた所
    fn off(points: &[[f32; 2]], closed: bool) -> f64 {
        let (start, steps) = smooth(points, closed).unwrap();
        let mut q: Vec<P> = points.iter().map(|p| p.map(f64::from)).collect();
        if closed {
            q.push(q[0]);
        }
        let far = |p: P| q.windows(2).map(|w| away(p, w[0], w[1])).fold(f64::MAX, f64::min);
        let (mut now, mut most) = (start, 0f64);
        for s in steps {
            let c = match s {
                Step::Line(p) => [now, now, p, p],
                Step::Curve([a, b, p]) => [now, a, b, p],
            };
            most = (0..=50).map(|i| far(point(&c, f64::from(i) / 50.))).fold(most, f64::max);
            now = c[3];
        }
        if closed {
            assert_eq!(now, start);
        }
        most
    }

    #[test]
    fn keeps_corners_and_straight_sides() {
        let square = [[0., 0.], [10., 0.], [10., 10.], [0., 10.]];
        let (start, steps) = smooth(&square, true).unwrap();
        assert_eq!((start, count(&steps)), ([0., 0.], (4, 0)));
        assert_eq!(count(&smooth(&square, false).unwrap().1), (3, 0));
        // 角を丸めた四角は、4本の直線と、角ごとの曲線
        let d = curve::path("M20 0H80A20 20 0 0 1 100 20V80A20 20 0 0 1 80 100H20A20 20 0 0 1 0 80V20A20 20 0 0 1 20 0Z", None).unwrap();
        let (lines, curves) = count(&smooth(&d.rings[0], true).unwrap().1);
        assert!(lines == 4 && (4..=8).contains(&curves), "{lines} {curves}");
        assert!(off(&d.rings[0], true) <= ERROR);
    }

    #[test]
    fn turns_points_into_few_curves() {
        for (d, most) in [
            ("M100 0A100 100 0 1 1-100 0A100 100 0 1 1 100 0Z", 16),
            ("M1 0A1 1 0 1 1-1 0A1 1 0 1 1 1 0Z", 8),
            ("M50 90C0 60 0 0 50 25C100 0 100 60 50 90Z", 12),
            ("M0 0C40 90 60-90 100 0", 6),
        ] {
            let d = curve::path(d, None).unwrap();
            let (lines, curves) = count(&smooth(&d.rings[0], d.closed).unwrap().1);
            assert!(lines == 0 && curves <= most, "{} -> {lines} {curves}", d.rings[0].len());
            assert!(off(&d.rings[0], d.closed) <= ERROR);
        }
        let flower = curve::fourier(&[(1, 50., 0.), (6, 10., 0.), (-4, 10., 0.)], None).unwrap();
        let (lines, curves) = count(&smooth(&flower.rings[0], true).unwrap().1);
        assert!(lines == 0 && curves <= 48, "{} -> {lines} {curves}", flower.rings[0].len());
        assert!(off(&flower.rings[0], true) <= ERROR);
    }

    #[test]
    fn survives_odd_input() {
        assert_eq!(smooth(&[], true), None);
        assert_eq!(smooth(&[[1., 1.]; 3], true).unwrap().1, []);
        // 行って戻る線、細かいぎざぎざ、同じ所をなぞる輪
        let zigzag: Vec<_> = (0..200).map(|i| [i as f32 * 0.01, (i % 2) as f32 * 0.01]).collect();
        for (points, closed) in [(vec![[0., 0.], [5., 0.], [2., 0.]], false), (vec![[0., 0.], [5., 0.]], true), (zigzag.clone(), false), (zigzag, true)] {
            assert!(off(&points, closed) <= ERROR);
        }
    }
}
