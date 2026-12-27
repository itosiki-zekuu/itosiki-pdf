//! 作った範囲・枠・矢印の、つまみでの大きさ変更。座標はページの単位

use gpui::{Point, point};

/// これより小さくはしない。裏返るほど動かしても、ここで止まる
const LEAST: f32 = 3.;

/// つまみが受け持つ向き。隅は左上から右回りに0〜3、辺は上から右回りに4〜7
const SIDES: [(f32, f32); 8] = [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.), (0., -1.), (1., 0.), (0., 1.), (-1., 0.)];

/// 左上と右下
pub type Area = [f32; 4];

pub fn area(x0: f32, y0: f32, x1: f32, y1: f32) -> Area {
    [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]
}

pub fn grips([x0, y0, x1, y1]: Area) -> [Point<f32>; 8] {
    let half = |lo: f32, hi: f32, side: f32| (lo + hi) / 2. + (hi - lo) / 2. * side;
    SIDES.map(|(x, y)| point(half(x0, x1, x), half(y0, y1, y)))
}

/// 1つの軸。動かない側・中心と、動く向き・元の長さ・伸ばせる長さ
struct Axis {
    side: f32,
    fixed: f32,
    length: f32,
    most: f32,
}

impl Axis {
    /// 元からページの外に出ている分は、そのまま認める
    fn new(side: f32, lo: f32, hi: f32, page: f32) -> Self {
        let (start, end) = (lo.min(0.), hi.max(page));
        let (fixed, most) = match side {
            1. => (lo, end - lo),
            -1. => (hi, hi - start),
            _ => ((lo + hi) / 2., (lo + hi - 2. * start).min(2. * end - lo - hi)),
        };
        Self { side, fixed, length: (hi - lo).max(0.01), most }
    }

    fn least(&self) -> f32 {
        LEAST.min(self.length)
    }

    fn span(&self, length: f32) -> (f32, f32) {
        match self.side {
            1. => (self.fixed, self.fixed + length),
            -1. => (self.fixed - length, self.fixed),
            _ => (self.fixed - length / 2., self.fixed + length / 2.),
        }
    }
}

/// つかんだ所を`d`だけ動かす。向かいの側は動かない。`keep`なら縦横の比を保つ
pub fn resize(from: Area, grip: usize, d: Point<f32>, page: Point<f32>, keep: bool) -> Area {
    let (sx, sy) = SIDES[grip];
    let (x, y) = (Axis::new(sx, from[0], from[2], page.x), Axis::new(sy, from[1], from[3], page.y));
    let (w, h) = if keep {
        // 対角線の向きに落とした倍率
        let (vx, vy) = (sx * x.length, sy * y.length);
        let wish = 1. + (d.x * vx + d.y * vy) / (vx * vx + vy * vy);
        let least = (x.least() / x.length).max(y.least() / y.length);
        let most = (x.most / x.length).min(y.most / y.length);
        let scale = wish.min(most).max(least);
        (x.length * scale, y.length * scale)
    } else {
        let along = |a: &Axis, by: f32| if a.side == 0. { a.length } else { (a.length + a.side * by).min(a.most).max(a.least()) };
        (along(&x, d.x), along(&y, d.y))
    };
    let ((x0, x1), (y0, y1)) = (x.span(w), y.span(h));
    [x0, y0, x1, y1]
}

/// 描き始めから`to`までを、長い方に合わせた正方形にしたときの向かいの角
pub fn square(from: Point<f32>, to: Point<f32>) -> Point<f32> {
    let d = to - from;
    let side = d.x.abs().max(d.y.abs());
    // f32の signum は0でも1か-1を返す
    from + point(side * d.x.signum(), side * d.y.signum())
}

/// 押しただけで置く、正方形の範囲。用紙の短い辺の1割で、ページからはみ出さない
pub fn placed(at: Point<f32>, page: Point<f32>) -> Area {
    let short = page.x.min(page.y);
    let side = (short * 0.1).clamp(36., 180.).min(short);
    let start = |v: f32, page: f32| (v - side / 2.).min(page - side).max(0.);
    let (x, y) = (start(at.x, page.x), start(at.y, page.y));
    [x, y, x + side, y + side]
}

/// 矢印の片方の端を`to`へ。もう片方の`fixed`は動かない。`keep`なら45度ごとの向きにそろえる
pub fn swing(fixed: Point<f32>, to: Point<f32>, page: Point<f32>, keep: bool) -> Point<f32> {
    let (lo, hi) = (point(fixed.x.min(0.), fixed.y.min(0.)), point(fixed.x.max(page.x), fixed.y.max(page.y)));
    let inside = |p: Point<f32>| point(p.x.clamp(lo.x, hi.x), p.y.clamp(lo.y, hi.y));
    let to = if keep { to } else { inside(to) };
    let r = to - fixed;
    let length = r.x.hypot(r.y);
    if length < 0.01 {
        return fixed + point(LEAST, 0.);
    }
    let step = std::f32::consts::FRAC_PI_4;
    let u = if keep {
        let (sin, cos) = ((r.y.atan2(r.x) / step).round() * step).sin_cos();
        // 0のつもりの小さなずれで、端までの長さが狂わないようにする
        let clean = |v: f32| if v.abs() < 1e-4 { 0. } else { v };
        point(clean(cos), clean(sin))
    } else {
        point(r.x / length, r.y / length)
    };
    let room = |u: f32, f: f32, lo: f32, hi: f32| match u {
        u if u > 0. => (hi - f) / u,
        u if u < 0. => (lo - f) / u,
        _ => f32::INFINITY,
    };
    let most = room(u.x, fixed.x, lo.x, hi.x).min(room(u.y, fixed.y, lo.y, hi.y));
    let length = (r.x * u.x + r.y * u.y).min(most).max(LEAST);
    fixed + point(u.x * length, u.y * length)
}

/// 三角の頂点。座標はページの単位
pub type Corners = [Point<f32>; 3];

/// ベクトルを、画面で見て右へ90度回す（yは下向き）
fn turned(d: Point<f32>) -> Point<f32> {
    point(-d.y, d.x)
}

/// 正三角形の、1辺に対する高さ
const TALL: f32 = 0.866_025_4;

/// 押しただけで置く、上向きの正三角形。重心が`at`に来る
pub fn regular(at: Point<f32>, page: Point<f32>) -> Corners {
    let [x0, _, x1, _] = placed(at, page);
    let (side, tall) = (x1 - x0, (x1 - x0) * TALL);
    // 重心は、底辺から高さの3分の1の所
    let y = (at.y + tall / 3.).min(page.y).max(tall);
    [point(x0 + side / 2., y - tall), point(x1, y), point(x0, y)]
}

/// `a`から`b`を1辺とする正三角形。右へ引けば上向き。紙に入らないときは反対側に作る
pub fn on_side(a: Point<f32>, b: Point<f32>, page: Point<f32>) -> Corners {
    let (middle, up) = ((a + b) / 2., turned(b - a) * TALL);
    let fits = |p: &Point<f32>| (0. ..=page.x).contains(&p.x) && (0. ..=page.y).contains(&p.y);
    let top = [middle - up, middle + up].into_iter().find(fits).unwrap_or(middle - up);
    [top, b, a]
}

/// 三角の1つの頂点を`to`へ。ほかの2つは動かない。`even`なら二等辺にし、その近さで正三角形に吸い付く
pub fn corner(from: Corners, which: usize, to: Point<f32>, page: Point<f32>, even: Option<f32>) -> Corners {
    let (q, r) = (from[(which + 1) % 3], from[(which + 2) % 3]);
    let to = if let Some(near) = even {
        let (middle, side) = ((q + r) / 2., r - q);
        let long = side.x.hypot(side.y).max(0.01);
        let up = turned(side) / long;
        let tall = (to.x - middle.x) * up.x + (to.y - middle.y) * up.y;
        let regular = (TALL * long).copysign(tall);
        middle + up * if (tall - regular).abs() <= near { regular } else { tall }
    } else {
        // 元からページの外に出ている分は、そのまま認める
        let own = from[which];
        let within = |v: f32, own: f32, page: f32| v.clamp(own.min(0.), own.max(page));
        point(within(to.x, own.x, page.x), within(to.y, own.y, page.y))
    };
    let mut out = from;
    out[which] = to;
    out
}

/// 3点がほぼ一直線に並ばず、三角になっているか
pub fn is_open([a, b, c]: Corners) -> bool {
    let long = [b - a, c - b, a - c].into_iter().map(|d| d.x.hypot(d.y)).fold(0., f32::max);
    let (u, v) = (b - a, c - a);
    // 一番長い辺から見た高さ
    long > LEAST && (u.x * v.y - u.y * v.x).abs() / long > 0.1
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: Point<f32> = Point { x: 600., y: 800. };
    const FROM: Area = [100., 100., 200., 150.];

    fn near(a: Area, b: Area) {
        assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.01), "{a:?} != {b:?}");
    }

    #[test]
    fn only_the_grabbed_side_moves() {
        near(resize(FROM, 2, point(50., 30.), PAGE, false), [100., 100., 250., 180.]);
        near(resize(FROM, 0, point(-20., 10.), PAGE, false), [80., 110., 200., 150.]);
        near(resize(FROM, 5, point(50., 30.), PAGE, false), [100., 100., 250., 150.]);
        near(resize(FROM, 4, point(50., -30.), PAGE, false), [100., 70., 200., 150.]);
    }

    #[test]
    fn stops_at_the_page_and_never_turns_over() {
        near(resize(FROM, 2, point(9000., 9000.), PAGE, false), [100., 100., 600., 800.]);
        near(resize(FROM, 2, point(-900., -900.), PAGE, false), [100., 100., 103., 103.]);
        // 元から外にはみ出した範囲は、つかんだだけでは縮まない
        near(resize([-20., 10., 50., 60.], 0, point(0., 0.), PAGE, false), [-20., 10., 50., 60.]);
    }

    #[test]
    fn new_shapes_start_square() {
        let from = point(100., 100.);
        assert_eq!(square(from, point(130., 110.)), point(130., 130.));
        assert_eq!(square(from, point(90., 40.)), point(40., 40.));
        assert_eq!(square(from, point(100., 40.)), point(160., 40.));
        near(placed(point(300., 400.), PAGE), [270., 370., 330., 430.]);
        near(placed(point(1., 799.), PAGE), [0., 740., 60., 800.]);
        // 用紙がとても小さいときは、用紙に合わせる
        near(placed(point(5., 5.), point(20., 30.)), [0., 0., 20., 20.]);
    }

    #[test]
    fn keeps_the_ratio() {
        near(resize(FROM, 2, point(100., 50.), PAGE, true), [100., 100., 300., 200.]);
        near(resize(FROM, 2, point(9000., 9000.), PAGE, true), [100., 100., 600., 350.]);
        // 辺なら、直角の向きは中心から両側に伸びる
        near(resize(FROM, 5, point(100., 0.), PAGE, true), [100., 75., 300., 175.]);
        near(resize(FROM, 5, point(9000., 0.), PAGE, true), [100., 0., 600., 250.]);
    }

    fn same(a: Corners, b: [(f32, f32); 3]) {
        assert!(a.iter().zip(b).all(|(a, b)| (a.x - b.0).abs() < 0.01 && (a.y - b.1).abs() < 0.01), "{a:?} != {b:?}");
    }

    #[test]
    fn triangles_start_regular() {
        // 1辺60、高さ51.96
        same(regular(point(300., 400.), PAGE), [(300., 365.36), (330., 417.32), (270., 417.32)]);
        same(regular(point(1., 1.), PAGE), [(30., 0.), (60., 51.96), (0., 51.96)]);
        same(regular(point(599., 799.), PAGE), [(570., 748.04), (600., 800.), (540., 800.)]);
        same(on_side(point(100., 200.), point(200., 200.), PAGE), [(150., 113.40), (200., 200.), (100., 200.)]);
        // 上に入らないので、下向き
        same(on_side(point(100., 20.), point(200., 20.), PAGE), [(150., 106.60), (200., 20.), (100., 20.)]);
    }

    #[test]
    fn only_the_grabbed_corner_moves() {
        let from = [point(150., 100.), point(200., 200.), point(100., 200.)];
        same(corner(from, 0, point(400., 195.), PAGE, None), [(400., 195.), (200., 200.), (100., 200.)]);
        same(corner(from, 1, point(9000., 9000.), PAGE, None), [(150., 100.), (600., 800.), (100., 200.)]);
        // Shiftで二等辺。高さが近ければ正三角形
        same(corner(from, 0, point(170., 50.), PAGE, Some(6.)), [(150., 50.), (200., 200.), (100., 200.)]);
        same(corner(from, 0, point(170., 110.), PAGE, Some(6.)), [(150., 113.40), (200., 200.), (100., 200.)]);
        // 底辺の反対側へも動かせるが、一直線にはならない
        assert!(is_open(corner(from, 0, point(150., 300.), PAGE, None)));
        assert!(!is_open(corner(from, 0, point(150., 200.), PAGE, None)));
    }

    #[test]
    fn arrows_turn_around_the_other_end() {
        let fixed = point(100., 100.);
        assert_eq!(swing(fixed, point(180., 130.), PAGE, false), point(180., 130.));
        assert_eq!(swing(fixed, point(180., 110.), PAGE, true), point(180., 100.));
        let p = swing(fixed, point(-500., -520.), PAGE, true);
        assert!(p.x.abs() < 0.01 && p.y.abs() < 0.01, "{p:?}");
        assert_eq!(swing(fixed, fixed, PAGE, false), point(103., 100.));
    }
}
