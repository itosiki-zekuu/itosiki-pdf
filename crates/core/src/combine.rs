//! 重なった枠や円を、合体・くり抜き・重なりだけの1つの図形にする。
//! 共通の整数の格子の上で計算するので、辺がぴったり重なっていてもずれない。

use crate::edit::Shape;
use i_overlay::core::{fill_rule::FillRule, overlay::Overlay, overlay_rule::OverlayRule};
use i_overlay::i_float::int::point::IntPoint;
use serde::Deserialize;

/// 格子の細かさ（1ptをいくつに分けるか）
const GRID: f32 = 1024.;
/// 円を折れ線にした時の、本当の円とのずれ（pt）
const ERROR: f32 = 0.01;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum How {
    /// 全部を合わせた形
    Join,
    /// 先頭の図形から、残りを切り取った形
    Cut,
    /// 全部が重なっている所
    Common,
}

type Ring = Vec<IntPoint<i32>>;

/// 色と太さは、先頭の図形のもの。重なりが無いなどで形が変わらないか残らないときは、その理由を返す
pub fn combine(shapes: &[&Shape], how: How) -> Result<Shape, &'static str> {
    let [first, rest @ ..] = shapes else { return Err("図形がありません") };
    if shapes.iter().any(|s| s.plain) {
        return Err("閉じていない線は、合成できません");
    }
    let run = |a: &[Ring], b: &[Ring], rule| -> Vec<Ring> {
        let made = Overlay::<i32>::from_subj_and_clip(a, b).overlay(rule, FillRule::NonZero);
        made.into_iter().flatten().filter(|r| !is_scrap(r)).collect()
    };
    let start = rings(first);
    let made = match how {
        How::Join | How::Cut => {
            let rest: Vec<Ring> = rest.iter().flat_map(|s| rings(s)).collect();
            if how == How::Cut && run(&start, &rest, OverlayRule::Intersect).is_empty() {
                return Err("図形が重なっていません");
            }
            run(&start, &rest, if how == How::Join { OverlayRule::Union } else { OverlayRule::Difference })
        }
        How::Common => rest.iter().fold(start, |all, s| run(&all, &rings(s), OverlayRule::Intersect)),
    };
    let made: Vec<Vec<_>> = made.iter().map(|r| r.iter().map(|p| [p.x, p.y].map(|v| v as f32 / GRID)).collect()).collect();
    first.with_rings(&made).ok_or(match how {
        How::Cut => "全部が切り取られて、何も残りません",
        How::Common => "全部の図形が重なっている所がありません",
        How::Join => "図形が小さすぎます",
    })
}

/// 図形の輪。外側はどれも同じ向きで、穴は逆向き。自分と交わる形は、囲まれた所を全部合わせた形にする
fn rings(s: &Shape) -> Vec<Ring> {
    let grid = |[x, y]: [f32; 2]| IntPoint::new((x * GRID).round() as i32, (y * GRID).round() as i32);
    let on_grid = |r: Vec<[f32; 2]>| r.into_iter().map(grid).collect::<Ring>();
    if !s.rings.is_empty() {
        let own: Vec<_> = s.outline().into_iter().map(on_grid).collect();
        return Overlay::<i32>::from_subj(&own).overlay(OverlayRule::Subject, FillRule::NonZero).into_iter().flatten().collect();
    }
    vec![on_grid(if s.round { circle(s) } else { vec![[s.x0, s.y0], [s.x1, s.y0], [s.x1, s.y1], [s.x0, s.y1]] })]
}

fn circle(s: &Shape) -> Vec<[f32; 2]> {
    let (a, b) = ((s.x1 - s.x0) / 2., (s.y1 - s.y0) / 2.);
    let long = a.max(b).max(ERROR);
    let count = (std::f32::consts::PI / (1. - ERROR / long).acos()).ceil().max(8.) as usize;
    let count = count.next_multiple_of(4);
    let at = |i: usize| (i as f32 / count as f32 * std::f32::consts::TAU).sin_cos();
    (0..count).map(at).map(|(sin, cos)| [s.x0 + a + a * cos, s.y0 + b + b * sin]).collect()
}

/// 格子に合わせた時にできる、目に見えないほど細い切れ端か
fn is_scrap(ring: &Ring) -> bool {
    let sides = || ring.iter().zip(ring.iter().cycle().skip(1)).map(|(a, b)| [a.x, a.y, b.x, b.y].map(f64::from));
    let area = sides().map(|[ax, ay, bx, by]| ax * by - bx * ay).sum::<f64>().abs() / 2.;
    let around: f64 = sides().map(|[ax, ay, bx, by]| (bx - ax).hypot(by - ay)).sum();
    area < 4. || area < around
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x: f32, y: f32, side: f32) -> Shape {
        serde_json::from_value(serde_json::json!({ "x0": x, "y0": y, "x1": x + side, "y1": y + side })).unwrap()
    }

    /// 面積、輪の数、穴の数
    fn measure(shape: Result<Shape, &str>) -> (f32, usize, usize) {
        let rings = shape.map(|s| s.outline()).unwrap_or_default();
        let area = |r: &Vec<[f32; 2]>| r.iter().zip(r.iter().cycle().skip(1)).map(|(a, b)| a[0] * b[1] - b[0] * a[1]).sum::<f32>() / 2.;
        (rings.iter().map(area).sum(), rings.len(), rings.iter().filter(|r| area(r) < 0.).count())
    }

    #[test]
    fn follows_the_rules_of_sets() {
        use How::*;
        let a = square(0., 0., 10.);
        for (how, b, expect) in [
            (Join, square(5., 0., 10.), (150., 1, 0)),
            (Join, square(10., 0., 10.), (200., 1, 0)),
            (Join, square(10., 10., 10.), (200., 2, 0)),
            (Join, square(2., 2., 6.), (100., 1, 0)),
            (Common, square(5., 5., 10.), (25., 1, 0)),
            (Common, square(10., 0., 10.), (0., 0, 0)),
            (Cut, square(2., 2., 6.), (64., 2, 1)),
            (Cut, square(10., 0., 10.), (0., 0, 0)),
            (Cut, a.clone(), (0., 0, 0)),
        ] {
            let (area, count, holes) = measure(combine(&[&a, &b], how));
            assert!((area - expect.0).abs() < 0.01 && (count, holes) == (expect.1, expect.2), "{how:?} {b:?}: {area} {count} {holes}");
        }
    }

    #[test]
    fn a_figure_of_eight_keeps_both_sides() {
        use crate::curve::{fourier, path};
        // x=10sin t, y=5sin 2t。左右の輪は逆向きで、合わせた面積は 400/3
        let eight = fourier(&[(1, 0., -5.), (-1, 0., 5.), (2, 2.5, 0.), (-2, -2.5, 0.)], None).unwrap();
        let eight = square(0., 0., 1.).drawn(&eight).unwrap();
        let (area, count, _) = measure(combine(&[&eight, &square(100., 0., 10.)], How::Join));
        assert!((area - (100. + 400. / 3.)).abs() < 0.2 && count == 3, "{area} {count}");
        let open = square(0., 0., 1.).drawn(&path("M0 0L5 5L9 0", None).unwrap()).unwrap();
        assert!(combine(&[&open, &eight], How::Join).is_err());
    }

    #[test]
    fn uses_circles_and_combined_shapes_again() {
        let plate = square(0., 0., 100.);
        let circle = |x, y, side| Shape { round: true, ..square(x, y, side) };
        let ring = combine(&[&plate, &circle(10., 10., 80.)], How::Cut).unwrap();
        let hole = std::f32::consts::PI * 1600.;
        let (area, count, holes) = measure(Ok(ring.clone()));
        assert!((area - (10000. - hole)).abs() < 3. && (count, holes) == (2, 1), "{area}");
        // 穴の中に島を足す。穴は埋まらない
        let island = combine(&[&ring, &square(45., 45., 10.)], How::Join);
        let (area, count, holes) = measure(island);
        assert!((area - (10100. - hole)).abs() < 3. && (count, holes) == (3, 1), "{area}");
        // 3つに共通する所と、2つまとめて切り取った所
        let (b, c) = (square(50., 0., 100.), square(0., 50., 100.));
        assert_eq!(measure(combine(&[&plate, &b, &c], How::Common)), (2500., 1, 0));
        assert_eq!(measure(combine(&[&plate, &b, &c], How::Cut)), (2500., 1, 0));
    }
}
