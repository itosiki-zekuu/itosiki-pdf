//! 数で決めた自由な形を、点の列にする。書き方は4つで、どれも同じ点の列になるので、枠や円と同じように合成できる。
//! - SVGのパス: 直線・ベジェ曲線・楕円の弧で、好きな輪郭を描く
//! - 通る点: 点を滑らかにつなぐ（求心性Catmull–Romスプライン）
//! - フーリエ級数: 回る円の足し合わせで、花や歯車のような模様を描く
//! - スーパーフォーミュラ（Gielisの公式）: 1つの式の数を変えるだけで、円・丸い四角・星・花になる

use serde::Deserialize;
use std::f64::consts::{FRAC_PI_4, FRAC_PI_6, PI, TAU};

/// 点をつないだ線と、本当の曲線とのずれ（pt）
const ERROR: f64 = 0.005;
/// 1つの形の点の数の上限
const MOST: usize = 65_536;
/// ページの上の位置として書ける数の上限（pt）
const FAR: f64 = 100_000.;
/// フーリエ級数の、いちばん速く回る円の回転数の上限
const FASTEST: i64 = 256;

type P = [f64; 2];
type Cubic = [P; 4];

/// 点の列。`closed`でなければ、端のある線
#[derive(Clone, Debug, PartialEq)]
pub struct Drawn {
    pub rings: Vec<Vec<[f32; 2]>>,
    pub closed: bool,
}

/// 指定した範囲への合わせ方
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Fit {
    /// 縦横の比を保って、真ん中に収める
    #[default]
    Contain,
    /// 縦横それぞれを、いっぱいに伸ばす
    Stretch,
}

/// 置く範囲 [左, 上, 右, 下]。無ければ、書いた数をそのままページの上の位置（pt）とする
pub type Place = Option<([f32; 4], Fit)>;

/// 拡大してからずらす
struct Move {
    by: P,
    from: P,
    to: P,
}

impl Move {
    /// 左上`lo`・右下`hi`の形を、置く範囲に合わせる
    fn new(place: Place, lo: P, hi: P) -> Result<Self, String> {
        let size = sub(hi, lo);
        if !size.iter().all(|v| v.is_finite()) {
            return Err("数が大きすぎます".into());
        }
        if size == [0.; 2] {
            return Err("1つの点に集まっていて、形になりません".into());
        }
        if place.is_none() && [lo, hi].iter().flatten().any(|v| v.abs() > FAR) {
            return Err("ページから離れすぎています".into());
        }
        let Some((area, fit)) = place else { return Ok(Self { by: [1.; 2], from: [0.; 2], to: [0.; 2] }) };
        let [x0, y0, x1, y1] = area.map(f64::from);
        let by = [(x1 - x0) / size[0], (y1 - y0) / size[1]];
        let least = by[0].min(by[1]);
        let by = if fit == Fit::Contain { [least; 2] } else { by.map(|v| if v.is_finite() { v } else { 1. }) };
        Ok(Self { by, from: mid(lo, hi), to: [(x0 + x1) / 2., (y0 + y1) / 2.] })
    }

    fn at(&self, p: P) -> P {
        [0, 1].map(|k| (p[k] - self.from[k]) * self.by[k] + self.to[k])
    }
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

fn mid(a: P, b: P) -> P {
    mul(add(a, b), 0.5)
}

fn len(a: P) -> f64 {
    a[0].hypot(a[1])
}

/// SVGのパスの書き方（`M L H V Q T C S A Z`と、その小文字）から
pub fn path(d: &str, place: Place) -> Result<Drawn, String> {
    let subs = Reader::new(d).read()?;
    let closed = subs.iter().filter(|s| s.closed).count();
    if closed != 0 && closed != subs.len() {
        return Err("閉じた形（Zで終わる）と、閉じていない線は、分けて書いてください".into());
    }
    finish(&subs, place)
}

/// 点を順に通る、滑らかな曲線
pub fn spline(points: &[[f64; 2]], closed: bool, place: Place) -> Result<Drawn, String> {
    let mut points = points.to_vec();
    points.dedup();
    if closed && points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
    let n = points.len();
    if n < if closed { 3 } else { 2 } {
        return Err("点は、閉じた形なら3つ以上、線なら2つ以上、別々の位置に書いてください".into());
    }
    let at = |i: isize| -> P {
        let last = n as isize - 1;
        match i {
            _ if closed => points[i.rem_euclid(n as isize) as usize],
            // 端の先には、折り返した点があるとみなす
            -1 => sub(mul(points[0], 2.), points[1]),
            _ if i > last => sub(mul(points[n - 1], 2.), points[n - 2]),
            _ => points[i as usize],
        }
    };
    // 点`i`での速さ。間の時間は、距離の平方根
    let time = |i: isize| len(sub(at(i + 1), at(i))).sqrt();
    let speed = |i: isize| {
        let (a, b) = (time(i - 1), time(i));
        let (before, after) = (sub(at(i), at(i - 1)), sub(at(i + 1), at(i)));
        add(sub(mul(before, 1. / a), mul(add(before, after), 1. / (a + b))), mul(after, 1. / b))
    };
    let count = if closed { n } else { n - 1 } as isize;
    let curve = |i: isize| {
        let third = time(i) / 3.;
        [at(i), add(at(i), mul(speed(i), third)), sub(at(i + 1), mul(speed(i + 1), third)), at(i + 1)]
    };
    finish(&[Sub { curves: (0..count).map(curve).collect(), closed }], place)
}

/// 回る円の足し合わせ `Σ (a+ib)·e^(ikt)` でできる、閉じた曲線。`terms`は [1周で回る数k, a, b]
pub fn fourier(terms: &[(i64, f64, f64)], place: Place) -> Result<Drawn, String> {
    if let Some((k, ..)) = terms.iter().find(|(k, ..)| !(-FASTEST..=FASTEST).contains(k)) {
        return Err(format!("回転数は -{FASTEST} から {FASTEST} の整数にしてください: {k}"));
    }
    let at = |t: f64| {
        terms.iter().fold([0.; 2], |sum, &(k, a, b)| {
            let (sin, cos) = (k as f64 * t).sin_cos();
            add(sum, [a * cos - b * sin, a * sin + b * cos])
        })
    };
    let sample = |n: usize| (0..n).map(move |i| i as f64 / n as f64 * TAU);
    // 曲がりの強さの上限。点の間のずれは、これで抑えられる
    let bend: f64 = terms.iter().map(|&(k, a, b)| (k * k) as f64 * a.hypot(b)).sum();
    if bend == 0. {
        return Err("回転数が0でない項を、1つ以上書いてください".into());
    }
    let fastest = terms.iter().map(|t| t.0.unsigned_abs() as usize).max().unwrap_or(1);
    let first = (16 * fastest).max(1024);
    let (lo, hi) = bounds(sample(first).map(at));
    let over = [bend * PI * PI / (2. * (first * first) as f64); 2];
    let to = Move::new(place, sub(lo, over), add(hi, over))?;
    let count = (PI * (bend * to.by[0].max(to.by[1]) / (2. * ERROR)).sqrt()).ceil().max((2 * fastest + 1).max(16) as f64);
    limit(count)?;
    Ok(Drawn { rings: vec![sample(count as usize).map(|t| to.at(at(t)).map(|v| v as f32)).collect()], closed: true })
}

/// スーパーフォーミュラ `r(φ) = (|cos(mφ/4)/a|^n2 + |sin(mφ/4)/b|^n3)^(-1/n1)`
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Super {
    /// 1周にある角や花びらの数
    pub m: u32,
    pub n1: f64,
    pub n2: f64,
    pub n3: f64,
    #[serde(default = "one")]
    pub a: f64,
    #[serde(default = "one")]
    pub b: f64,
    /// 右回りに回す角度（度）
    #[serde(default)]
    pub turn: f64,
}

fn one() -> f64 {
    1.
}

/// 式の片方が0になる向き（尖りうる所）から、隣との真ん中までの半径。`d`は`mφ/4`のずれで、0からπ/4
struct Side {
    /// 0になる側の指数と、割る数の対数
    near: (f64, f64),
    far: (f64, f64),
    n1: f64,
    speed: f64,
}

impl Side {
    /// `log(e^a + e^b)`
    fn sum(a: f64, b: f64) -> f64 {
        a.max(b) + (-(a - b).abs()).exp().ln_1p()
    }

    fn near(&self, d: f64) -> f64 {
        self.near.0 * (d.sin().ln() - self.near.1)
    }

    fn far(&self, d: f64) -> f64 {
        self.far.0 * (d.cos().ln() - self.far.1)
    }

    /// 半径の対数。大きな指数でもあふれないように、対数のまま計算する
    fn log(&self, d: f64) -> f64 {
        -Self::sum(self.near(d), self.far(d)) / self.n1
    }

    /// `u`から`v`までを直線にした時の、ずれの上限。`log`から`top`を引いた大きさで
    fn error(&self, u: f64, v: f64, top: f64) -> f64 {
        // 片方は増えるだけ、もう片方は減るだけなので、両端の値で挟める
        let ends = [Self::sum(self.near(u), self.far(v)), Self::sum(self.near(v), self.far(u))].map(|s| (-s / self.n1 - top).exp());
        let (least, most) = (ends[0].min(ends[1]), ends[0].max(ends[1]));
        let wide = (v - u) / self.speed;
        let (from, to) = ((self.log(u) - top).exp(), (self.log(v) - top).exp());
        let sector = most * wide + (most - from.max(to)).max(from.min(to) - least).max(0.);
        // 2回微分の大きさから。尖った所では無限になるので、上の扇形の幅を使う
        let share = |d: f64| 1. / (1. + (self.far(d) - self.near(d)).exp());
        let (grow, fall) = (share(v), 1. - share(u));
        let (n, f) = (self.near.0 * self.speed / u.tan(), self.far.0 * self.speed * v.tan());
        let first = (grow * n + fall * f) / self.n1.abs();
        let square = self.speed * self.speed;
        let second = (grow * self.near.0 * square / u.sin().powi(2) + fall * self.far.0 * square / v.cos().powi(2) + grow * fall * (n + f).powi(2)) / self.n1.abs();
        let bent = wide * wide / 8. * most * (second + first * first + 1.).hypot(2. * first);
        // どちらかが数にならなければ、もう片方
        bent.min(sector)
    }

    /// ずれを`error`以内にする分け方と、そこでの半径
    fn split(&self, top: f64, error: f64) -> Result<Vec<P>, String> {
        let mut done = vec![0.];
        let mut rest = vec![FRAC_PI_4];
        while let Some(&v) = rest.last() {
            let u = done[done.len() - 1];
            let half = u + (v - u) / 2.;
            if self.error(u, v, top) <= error || half <= u || half >= v {
                done.push(v);
                rest.pop();
                limit(done.len() as f64)?;
            } else {
                rest.push(half);
            }
        }
        Ok(done.into_iter().map(|d| [d / self.speed, (self.log(d) - top).exp()]).collect())
    }
}

pub fn superformula(s: &Super, place: Place) -> Result<Drawn, String> {
    let within = |v: f64, from: f64, to: f64| (from..=to).contains(&v);
    if !within(f64::from(s.m), 1., 64.) {
        return Err("m は 1 から 64 の整数にしてください".into());
    }
    if !within(s.n1.abs(), 0.1, 100.) || ![s.n2, s.n3].iter().all(|n| within(*n, 0.1, 100.)) {
        return Err("n2・n3 は 0.1 から 100、n1 は 0.1 から 100 か -100 から -0.1 にしてください".into());
    }
    if ![s.a, s.b].iter().all(|v| within(*v, 0.1, 10.)) || !s.turn.is_finite() {
        return Err("a・b は 0.1 から 10、turn は角度にしてください".into());
    }
    let (cos, sin) = ((s.n2, s.a.ln()), (s.n3, s.b.ln()));
    let speed = f64::from(s.m) / 4.;
    let sides = [(sin, cos), (cos, sin)].map(|(near, far)| Side { near, far, n1: s.n1, speed });
    let top = sides.iter().flat_map(|s| (0..=64).map(move |i| s.log(FRAC_PI_4 * f64::from(i) / 64.))).fold(f64::NEG_INFINITY, f64::max);
    // 角の数が奇数で、cosとsinの扱いが違えば、2周して閉じる
    let turns = if s.m % 2 == 1 && cos != sin { 2 } else { 1 };
    let ring = |error: f64| -> Result<Vec<P>, String> {
        let sides = [sides[0].split(top, error)?, sides[1].split(top, error)?];
        let count = (s.m * turns) as usize;
        limit((count * (sides[0].len() + sides[1].len())) as f64)?;
        let mut ring = Vec::new();
        for k in 0..count {
            let at = |k: usize| k as f64 / f64::from(s.m) * TAU + s.turn.to_radians();
            let on = |angle: f64, r: f64| [r * angle.cos(), r * angle.sin()];
            ring.extend(sides[k % 2].iter().map(|&[d, r]| on(at(k) + d, r)));
            // 真ん中の点と、次の尖りの点は、隣が持つ
            let next = &sides[(k + 1) % 2];
            ring.extend(next[1..next.len() - 1].iter().rev().map(|&[d, r]| on(at(k + 1) - d, r)));
        }
        Ok(ring)
    };
    // 範囲を書かなければ、式の値をそのまま使う
    let unit = if place.is_none() { top.exp() } else { 1. };
    let over = [1e-4 * unit; 2];
    let (lo, hi) = bounds(ring(1e-4)?.into_iter().map(|p| mul(p, unit)));
    let to = Move::new(place, sub(lo, over), add(hi, over))?;
    let points = ring(ERROR / (unit * to.by[0].max(to.by[1])))?;
    let mut ring: Vec<_> = points.into_iter().map(|p| to.at(mul(p, unit)).map(|v| v as f32)).collect();
    ring.dedup();
    Ok(Drawn { rings: vec![ring], closed: true })
}

fn limit(count: f64) -> Result<(), String> {
    if count <= MOST as f64 { Ok(()) } else { Err("形が細かすぎるか、大きすぎます".into()) }
}

fn bounds(points: impl Iterator<Item = P>) -> (P, P) {
    points.fold(([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]), |(lo, hi), p| {
        ([lo[0].min(p[0]), lo[1].min(p[1])], [hi[0].max(p[0]), hi[1].max(p[1])])
    })
}

/// ひと続きの線。直線も、まっすぐな3次ベジェ曲線として持つ
struct Sub {
    curves: Vec<Cubic>,
    closed: bool,
}

fn finish(subs: &[Sub], place: Place) -> Result<Drawn, String> {
    let curves = || subs.iter().flat_map(|s| &s.curves);
    if curves().flatten().flatten().any(|v| !v.is_finite()) {
        return Err("数が大きすぎます".into());
    }
    let (lo, hi) = bounds(curves().flat_map(extremes));
    let to = Move::new(place, lo, hi)?;
    let moved = |c: &Cubic| c.map(|p| to.at(p));
    limit(curves().map(|c| steps(&moved(c))).sum())?;
    let ring = |s: &Sub| {
        let mut ring: Vec<_> = s.curves.first().map(|c| to.at(c[0])).into_iter().collect();
        for c in s.curves.iter().map(moved) {
            let n = steps(&c) as usize;
            ring.extend((1..=n).map(|i| if i == n { c[3] } else { point(&c, i as f64 / n as f64) }));
        }
        let mut ring: Vec<_> = ring.into_iter().map(|p| p.map(|v| v as f32)).collect();
        ring.dedup();
        if s.closed && ring.len() > 1 && ring.first() == ring.last() {
            ring.pop();
        }
        ring
    };
    let closed = subs.iter().all(|s| s.closed);
    let rings: Vec<_> = subs.iter().map(ring).filter(|r| r.len() > if closed { 2 } else { 1 }).collect();
    if rings.is_empty() { Err("つぶれていて、形になりません".into()) } else { Ok(Drawn { rings, closed }) }
}

/// ずれが`ERROR`以内になる分け方の数
fn steps(c: &Cubic) -> f64 {
    let bend = |a: P, b: P, c: P| len(add(sub(a, mul(b, 2.)), c));
    let most = bend(c[0], c[1], c[2]).max(bend(c[1], c[2], c[3]));
    (3. * most / (4. * ERROR)).sqrt().ceil().max(1.)
}

pub(crate) fn point(c: &Cubic, t: f64) -> P {
    let s = 1. - t;
    [0, 1].map(|k| s * s * s * c[0][k] + 3. * s * s * t * c[1][k] + 3. * s * t * t * c[2][k] + t * t * t * c[3][k])
}

/// 端と、横か縦の向きが折り返す所
fn extremes(c: &Cubic) -> Vec<P> {
    let mut found = vec![c[0], c[3]];
    for k in [0, 1] {
        let [p0, p1, p2, p3] = c.map(|p| p[k]);
        let (a, b, c1) = (p3 - p0 + 3. * (p1 - p2), 3. * (p0 - 2. * p1 + p2), 3. * (p1 - p0));
        // 3at² + 2bt + c = 0。桁落ちを避け、aが0に近くても使える形で解く
        let root = (b * b - 3. * a * c1).sqrt();
        let q = -(b + root.copysign(b));
        found.extend([q / (3. * a), c1 / q].into_iter().filter(|t| (0. ..1.).contains(t)).map(|t| point(c, t)));
    }
    found
}

/// SVGのパスを読む
struct Reader<'a> {
    text: &'a str,
    at: usize,
    subs: Vec<Sub>,
    curves: Vec<Cubic>,
    start: P,
    now: P,
}

impl<'a> Reader<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, at: 0, subs: Vec::new(), curves: Vec::new(), start: [0.; 2], now: [0.; 2] }
    }

    fn wrong<T>(&self, what: &str) -> Result<T, String> {
        let nth = self.text[..self.at].chars().count() + 1;
        Err(format!("パスの{nth}文字目: {what}"))
    }

    fn skip(&mut self, comma: bool) {
        let rest = &self.text[self.at..];
        let mut left = rest.trim_ascii_start();
        if comma {
            left = left.strip_prefix(',').map_or(left, str::trim_ascii_start);
        }
        self.at += rest.len() - left.len();
    }

    fn next(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn number(&mut self) -> Result<f64, String> {
        self.skip(true);
        let bytes = &self.text.as_bytes()[self.at..];
        let sign = |i: usize| usize::from(matches!(bytes.get(i), Some(b'+' | b'-')));
        let digits = |i: usize| bytes[i.min(bytes.len())..].iter().take_while(|b| b.is_ascii_digit()).count();
        let mut end = sign(0);
        end += digits(end);
        if bytes.get(end) == Some(&b'.') {
            end += 1 + digits(end + 1);
        }
        if matches!(bytes.get(end), Some(b'e' | b'E')) {
            let power = end + 1 + sign(end + 1);
            if digits(power) > 0 {
                end = power + digits(power);
            }
        }
        match self.text[self.at..self.at + end].parse::<f64>() {
            Ok(v) if v.is_finite() => {
                self.at += end;
                Ok(v)
            }
            _ => self.wrong("ここには数が要ります"),
        }
    }

    /// 弧の指定の0か1。続けて「01」とも書ける
    fn flag(&mut self) -> Result<bool, String> {
        self.skip(true);
        match self.next() {
            Some(b @ (b'0' | b'1')) => {
                self.at += 1;
                Ok(b == b'1')
            }
            _ => self.wrong("ここには0か1が要ります"),
        }
    }

    fn point(&mut self, relative: bool) -> Result<P, String> {
        let p = [self.number()?, self.number()?];
        Ok(if relative { add(self.now, p) } else { p })
    }

    fn line(&mut self, to: P) {
        let third = mul(sub(to, self.now), 1. / 3.);
        self.curve(add(self.now, third), sub(to, third), to);
    }

    fn curve(&mut self, a: P, b: P, to: P) {
        self.curves.push([self.now, a, b, to]);
        self.now = to;
    }

    fn end(&mut self, closed: bool) {
        if !self.curves.is_empty() {
            self.subs.push(Sub { curves: std::mem::take(&mut self.curves), closed });
        }
    }

    fn read(mut self) -> Result<Vec<Sub>, String> {
        self.skip(false);
        if !matches!(self.next(), Some(b'M' | b'm')) {
            return self.wrong("パスは M（始まりの位置）から書いてください");
        }
        // T・S が引き継ぐ、直前の曲線の曲がり具合の点
        let (mut quad, mut cubic) = (None, None);
        while let Some(letter) = self.next() {
            let (kind, relative) = (letter.to_ascii_uppercase(), letter.is_ascii_lowercase());
            if !b"MLHVQTCSAZ".contains(&kind) {
                return self.wrong("使えるのは M L H V Q T C S A Z と、その小文字です");
            }
            self.at += 1;
            if kind == b'Z' {
                if self.now != self.start {
                    self.line(self.start);
                }
                self.end(true);
                (quad, cubic) = (None, None);
                self.skip(false);
                continue;
            }
            let mut first = true;
            loop {
                let (before_quad, before_cubic) = (quad.take(), cubic.take());
                let now = self.now;
                let mirror = |p: Option<P>| p.map_or(now, |p| sub(mul(now, 2.), p));
                match kind {
                    b'M' if first => {
                        self.end(false);
                        self.now = self.point(relative)?;
                        self.start = self.now;
                    }
                    b'M' | b'L' => {
                        let to = self.point(relative)?;
                        self.line(to);
                    }
                    b'H' | b'V' => {
                        let k = usize::from(kind == b'V');
                        let mut to = now;
                        to[k] = self.number()? + if relative { now[k] } else { 0. };
                        self.line(to);
                    }
                    b'Q' | b'T' => {
                        let by = if kind == b'Q' { self.point(relative)? } else { mirror(before_quad) };
                        let to = self.point(relative)?;
                        let toward = |p: P| add(mul(p, 1. / 3.), mul(by, 2. / 3.));
                        self.curve(toward(now), toward(to), to);
                        quad = Some(by);
                    }
                    b'C' | b'S' => {
                        let a = if kind == b'C' { self.point(relative)? } else { mirror(before_cubic) };
                        let b = self.point(relative)?;
                        let to = self.point(relative)?;
                        self.curve(a, b, to);
                        cubic = Some(b);
                    }
                    _ => {
                        let radii = [self.number()?.abs(), self.number()?.abs()];
                        let tilt = self.number()?.to_radians();
                        let (large, sweep) = (self.flag()?, self.flag()?);
                        let to = self.point(relative)?;
                        self.arc(radii, tilt, large, sweep, to);
                    }
                }
                first = false;
                // 同じ命令は、文字を省いて数だけ続けられる
                self.skip(false);
                let comma = self.next() == Some(b',');
                if !comma && !matches!(self.next(), Some(b'0'..=b'9' | b'.' | b'+' | b'-')) {
                    break;
                }
            }
        }
        self.end(false);
        if self.subs.is_empty() { Err("パスに線がありません".into()) } else { Ok(self.subs) }
    }

    /// 楕円の弧。30度以下に分けるので、ずれは半径の0.00004%以下
    fn arc(&mut self, [mut rx, mut ry]: P, tilt: f64, large: bool, sweep: bool, to: P) {
        let from = self.now;
        if from == to {
            return;
        }
        if rx == 0. || ry == 0. {
            return self.line(to);
        }
        let (sin, cos) = tilt.sin_cos();
        let turn = |[x, y]: P| [cos * x - sin * y, sin * x + cos * y];
        let half = mul(sub(from, to), 0.5);
        let [x, y] = [cos * half[0] + sin * half[1], cos * half[1] - sin * half[0]];
        // 届かない半径は、ちょうど届くまで広げる
        let reach = (x / rx).powi(2) + (y / ry).powi(2);
        if reach > 1. {
            (rx, ry) = (rx * reach.sqrt(), ry * reach.sqrt());
        }
        let far = ((1. - reach.min(1.)) / reach.min(1.)).sqrt() * if large == sweep { -1. } else { 1. };
        let center = [far * rx * y / ry, -far * ry * x / rx];
        let u = [(x - center[0]) / rx, (y - center[1]) / ry];
        let v = [(-x - center[0]) / rx, (-y - center[1]) / ry];
        let mut angle = (u[0] * v[1] - u[1] * v[0]).atan2(u[0] * v[0] + u[1] * v[1]);
        if !sweep && angle > 0. {
            angle -= TAU;
        } else if sweep && angle < 0. {
            angle += TAU;
        }
        let center = add(turn(center), mid(from, to));
        let start = u[1].atan2(u[0]);
        let count = (angle.abs() / FRAC_PI_6).ceil().max(1.);
        let step = angle / count;
        let pull = 4. / 3. * (step / 4.).tan();
        let on = |t: f64| (add(center, turn([rx * t.cos(), ry * t.sin()])), turn([-rx * t.sin() * pull, ry * t.cos() * pull]));
        for i in 0..count as usize {
            let (_, out) = on(start + step * i as f64);
            let (end, into) = on(start + step * (i + 1) as f64);
            let end = if i + 1 == count as usize { to } else { end };
            self.curve(add(self.now, out), sub(end, into), end);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 符号付きの面積。画面で時計回りが正
    fn area(d: &Drawn) -> f64 {
        let side = |(a, b): (&[f32; 2], &[f32; 2])| f64::from(a[0]) * f64::from(b[1]) - f64::from(b[0]) * f64::from(a[1]);
        d.rings.iter().map(|r| r.iter().zip(r.iter().cycle().skip(1)).map(side).sum::<f64>() / 2.).sum()
    }

    fn near(a: f64, b: f64, by: f64) {
        assert!((a - b).abs() <= by, "{a} {b}");
    }

    fn frame(d: &Drawn) -> [f64; 4] {
        let (lo, hi) = bounds(d.rings.iter().flatten().map(|p| p.map(f64::from)));
        [lo[0], lo[1], hi[0], hi[1]]
    }

    #[test]
    fn reads_svg_paths() {
        for (d, expect) in [
            ("M0 0L10 0 10 10 0 10Z", 100.),
            ("m0,0 10,0 0,10 -10,0z", 100.),
            ("M0 0h10v10H0z", 100.),
            ("M0 0H10V10H0Z M2 2V8H8V2Z", 64.),
            ("M0 0 C0 10 10 10 10 0Z", -60.),
            // 2次の曲線は、3つの点の三角形の2/3
            ("M0 0Q5 10 10 0Z", -100. / 3.),
            ("M0 0Q5 10 10 0T20 0Z", 0.),
            ("M0 0C0 10 10 10 10 0S20-10 20 0Z", 0.),
            // 半径10の円。フラグは続けて書ける
            ("M10 0A10 10 0 1 1-10 0A10 10 0 11 10 0Z", 100. * PI),
            ("M10 0a10 10 0 01-10 10L0 0z", 25. * PI),
            ("M10 0a10 10 0 00-10-10L0 0z", -25. * PI),
            // 足りない半径は広がって、半円になる
            ("M10 0A1 1 0 0 1 -10 0Z", 50. * PI),
            // 傾けても面積は同じ
            ("M10 0A20 10 90 0 1 -10 0Z", 100. * PI),
        ] {
            let d = path(d, None).unwrap_or_else(|e| panic!("{d}: {e}"));
            assert!(d.closed);
            near(area(&d), expect, 0.3);
        }
        assert!(!path("M0 0L5 5L9 0", None).unwrap().closed);
        for (d, at) in [("L1 1", "1文字目"), ("M0 0L1", "7文字目"), ("M0 0X", "5文字目"), ("M0 0A1 1 0 2 0 1 1", "12文字目"), ("M0 0あ", "5文字目"), ("", "1文字目")] {
            let e = path(d, None).unwrap_err();
            assert!(e.contains(at), "{d}: {e}");
        }
        assert!(path("M0 0H1V1Z M0 0L9 9", None).unwrap_err().contains("分けて"));
        assert!(path("M0 0", None).is_err() && path("M0 0H1e300V1e300Z", None).is_err() && path("M1 1L1 1Z", None).is_err());
    }

    #[test]
    fn fits_the_real_outline_into_the_area() {
        // 曲がり具合の点ではなく、曲線そのものの端で合わせる
        let d = "M0 0C0 1 1 1 1 0Z";
        let at = frame(&path(d, Some(([100., 100., 200., 300.], Fit::Contain))).unwrap());
        for (a, b) in at.into_iter().zip([100., 162.5, 200., 237.5]) {
            near(a, b, 0.006);
        }
        let at = frame(&path(d, Some(([100., 100., 200., 300.], Fit::Stretch))).unwrap());
        for (a, b) in at.into_iter().zip([100., 100., 200., 300.]) {
            near(a, b, 0.006);
        }
    }

    #[test]
    fn splines_pass_through_their_points() {
        let points = [[0., 0.], [30., 5.], [35., 40.], [2., 38.]];
        for closed in [true, false] {
            let d = spline(&points, closed, None).unwrap();
            assert_eq!(d.closed, closed);
            for p in points {
                assert!(d.rings[0].iter().any(|q| len(sub(q.map(f64::from), p)) < 1e-4), "{p:?}");
            }
        }
        // 定義どおりの、内分を重ねる計算（Barry–Goldman）と同じ曲線になる
        let lerp = |a: P, b: P, (ta, tb): (f64, f64), t: f64| add(mul(a, (tb - t) / (tb - ta)), mul(b, (t - ta) / (tb - ta)));
        let mut k = [0.; 4];
        for i in 1..4 {
            k[i] = k[i - 1] + len(sub(points[i], points[i - 1])).sqrt();
        }
        let d = spline(&points, true, None).unwrap();
        for i in 1..10 {
            let t = k[1] + (k[2] - k[1]) * f64::from(i) / 10.;
            let a: Vec<_> = (0..3).map(|j| lerp(points[j], points[j + 1], (k[j], k[j + 1]), t)).collect();
            let b: Vec<_> = (0..2).map(|j| lerp(a[j], a[j + 1], (k[j], k[j + 2]), t)).collect();
            let p = lerp(b[0], b[1], (k[1], k[2]), t);
            let ring: Vec<_> = d.rings[0].iter().map(|q| q.map(f64::from)).collect();
            let off = ring.windows(2).map(|w| {
                let (v, u) = (sub(w[1], w[0]), sub(p, w[0]));
                let s = ((u[0] * v[0] + u[1] * v[1]) / (len(v) * len(v))).clamp(0., 1.);
                len(sub(u, mul(v, s)))
            });
            assert!(off.fold(f64::MAX, f64::min) < 0.006);
        }
        assert!(spline(&points[..2], true, None).is_err() && spline(&points[..1], false, None).is_err());
    }

    #[test]
    fn superformula_matches_known_shapes() {
        let new = |m, a, b, n: [f64; 3]| Super { m, n1: n[0], n2: n[1], n3: n[2], a, b, turn: 0. };
        for (s, expect) in [
            (new(4, 1., 1., [2.; 3]), PI),
            (new(4, 3., 2., [2.; 3]), 6. * PI),
            // 指数が1なら、まっすぐな辺の菱形
            (new(4, 3., 2., [1.; 3]), 12.),
            (new(4, 1., 1., [4.; 3]), 3.708_149_354_6),
        ] {
            let d = superformula(&s, None).unwrap();
            near(area(&d), expect, 0.02);
            // 直線の辺からも、本当の曲線からも離れない
            let r = |p: [f32; 2]| {
                let [x, y] = p.map(f64::from);
                let t = f64::from(s.m) * y.atan2(x) / 4.;
                ((t.cos() / s.a).abs().powf(s.n2) + (t.sin() / s.b).abs().powf(s.n3)).powf(-1. / s.n1)
            };
            let ring = &d.rings[0];
            for (p, q) in ring.iter().zip(ring.iter().cycle().skip(1)) {
                let half = [(p[0] + q[0]) / 2., (p[1] + q[1]) / 2.];
                assert!((r(*p) - len(p.map(f64::from))).abs() < 1e-5 && (r(half) - len(half.map(f64::from))).abs() < 0.008);
            }
        }
        let at = Some(([0., 0., 300., 300.], Fit::Contain));
        // 正多角形に近い形は、頂点と辺の真ん中の半径が合う
        let n1 = -(2f64.ln()) / (2. * (PI / 6.).cos().ln());
        near(area(&superformula(&new(6, 1., 1., [n1, 1., 1.]), None).unwrap()), 1.5 * 3f64.sqrt(), 0.05);
        // 大きな指数・尖った所・2周する形でも、数にならない所が出ない
        for s in [new(5, 1., 1., [0.3, 1.7, 1.7]), new(64, 1., 1., [0.1, 0.1, 0.1]), new(3, 2., 0.5, [100., 0.1, 100.]), new(4, 0.1, 10., [0.1, 100., 100.]), new(1, 1., 1., [-0.5, 3., 0.5])] {
            match superformula(&s, at) {
                Ok(d) => {
                    assert!(d.rings[0].iter().flatten().all(|v| (-0.01..=300.01).contains(v)), "{s:?}");
                    println!("{s:?} {}", d.rings[0].len());
                }
                Err(e) => println!("{s:?} {e}"),
            }
        }
        assert!(superformula(&new(5, 1., 1., [0.3, 1.7, 1.7]), at).is_ok());
        assert!(superformula(&new(0, 1., 1., [1.; 3]), at).is_err() && superformula(&new(4, 1., 1., [0., 1., 1.]), at).is_err());
    }

    #[test]
    fn fourier_areas_match_the_formula() {
        // 面積は πΣk|c|²
        for (terms, expect) in [
            (&[(1, 10., 0.)][..], 100. * PI),
            (&[(1, 7.5, 0.), (-1, 2.5, 0.)], 50. * PI),
            (&[(1, 10., 0.), (-4, 2., 0.)], 84. * PI),
            (&[(0, 50., 50.), (1, 0., -10.)], 100. * PI),
        ] {
            near(area(&fourier(terms, None).unwrap()), expect, 0.5);
        }
        let d = fourier(&[(1, 50., 0.), (6, 10., 0.), (-4, 10., 0.)], Some(([100., 100., 220., 220.], Fit::Contain))).unwrap();
        let [x0, y0, x1, y1] = frame(&d);
        assert!(x0 >= 100. && y0 >= 100. && x1 <= 220. && y1 <= 220. && (x1 - x0).max(y1 - y0) > 119.);
        assert!(fourier(&[(0, 1., 1.)], None).is_err() && fourier(&[(300, 1., 1.)], None).is_err());
        assert!(fourier(&[(1, f64::INFINITY, 0.)], None).is_err() && fourier(&[(1, 1e30, 0.)], None).is_err());
    }
}
