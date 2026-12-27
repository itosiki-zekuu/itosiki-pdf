//! タイル模様で塗った所のうち、範囲に見えているものが、模様の1枚の中のどこにあたるかを求める。
//!
//! 模様の中身を変えると、並んだ全部の枚に現れる。範囲を枚のずれの分だけ動かして合わせると、範囲に中身は残らない。

use crate::cuts::Region;
use crate::lines::{bounds, overlaps};
use hayro::hayro_syntax::object as read;
use hayro::kurbo::{Affine, Point, Rect, Vec2};

/// 計算の誤差とみなす、となりの枚の幅（pt）
const NOISE: f64 = 1e-6;
/// となりの枚がこの幅（pt）までしか見えなければ、丸めではみ出しただけで、1枚の絵として使われている
const SLIVER: f64 = 0.5;
/// 見えている枚を調べる上限
const MAX_CELLS: f64 = 1000.;
/// 模様の座標に直して戻したときに許すずれ（pt）
const DRIFT: f64 = 0.01;

/// 模様の中身のうち、取り除く所
pub(crate) struct Hidden {
    /// 1枚目（ずれの無い枚）の位置での範囲
    pub regions: Vec<Region>,
    /// 何枚も見えているので、中身を変えると範囲の外の見た目も変わる
    pub repeats: bool,
}

/// `ctm`は模様の座標からページへの行列、`shape`は塗る形を囲む、模様の座標の長方形。計算できなければ無し
pub(crate) fn hidden(pattern: &read::Dict, ctm: Affine, shape: Rect, regions: &[Region]) -> Option<Hidden> {
    let [x0, y0, x1, y1] = pattern.get::<[f64; 4]>("BBox")?;
    let cell = Rect::from_points((x0, y0), (x1, y1));
    let step = |key: &str| pattern.get::<read::Number>(key).map(|n| n.as_f64()).filter(|s| s.is_finite() && *s != 0.);
    let (x_step, y_step) = (step("XStep")?, step("YStep")?);
    let back = ctm.inverse();
    let corners = |r: Rect| [(r.x0, r.y0), (r.x1, r.y0), (r.x1, r.y1), (r.x0, r.y1)].map(Point::from);
    let returns = |p: Point| (ctm * (back * p) - p).hypot() < DRIFT;
    if !regions.iter().all(|r| corners(r.rect()).into_iter().all(returns)) {
        return None;
    }

    let [a, b, c, d, ..] = ctm.as_coeffs();
    let det = ctm.determinant().abs();
    // 模様の座標での幅と高さを、ページの上で直角に測った長さにする割合
    let (wide, high) = (det / c.hypot(d), det / a.hypot(b));
    let columns = visible(cell.x0..cell.x1, x_step, shape.x0..shape.x1, NOISE / wide)?;
    let rows = visible(cell.y0..cell.y1, y_step, shape.y0..shape.y1, NOISE / high)?;
    if (columns.len() * rows.len()) as f64 > MAX_CELLS {
        return None;
    }
    let widest = |list: &[(f64, f64)]| list.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1));
    let (Some(column), Some(row)) = (widest(&columns), widest(&rows)) else {
        return Some(Hidden { regions: Vec::new(), repeats: false });
    };
    let is_thick = |list: &[(f64, f64)], main: (f64, f64), scale: f64| {
        list.iter().any(|&(shift, width)| shift != main.0 && width * scale > SLIVER)
    };
    let repeats = is_thick(&columns, column, wide) || is_thick(&rows, row, high);

    let seen = bounds(&corners(shape).map(|p| ctm * p));
    let mut out = Vec::new();
    for region in regions {
        for &(x, _) in &columns {
            for &(y, _) in &rows {
                // となりは、見えている分だけでよい。広く取ると、1枚目の範囲の外まで消える
                let is_main = (x, y) == (column.0, row.0);
                let area = if is_main { region.rect() } else { region.rect().intersect(seen) };
                if area.is_zero_area() || !overlaps(&corners(area).map(|p| back * p), cell + Vec2::new(x, y)) {
                    continue;
                }
                let moved = area - (ctm * Point::new(x, y) - ctm * Point::ZERO);
                let low = |v: f64| (v as f32).next_down();
                let high = |v: f64| (v as f32).next_up();
                let area = if (x, y) == (0., 0.) && is_main {
                    region.area
                } else {
                    [low(moved.x0), low(moved.y0), high(moved.x1), high(moved.y1)]
                };
                out.push(Region { area, ..*region });
            }
        }
    }
    Some(Hidden { regions: out, repeats })
}

/// `shape`に見えている枚の、ずれと見えている幅。`noise`より狭いものは除く
fn visible(
    cell: std::ops::Range<f64>,
    step: f64,
    shape: std::ops::Range<f64>,
    noise: f64,
) -> Option<Vec<(f64, f64)>> {
    let ends = [(shape.start - cell.end) / step, (shape.end - cell.start) / step];
    let (first, last) = (ends[0].min(ends[1]).floor(), ends[0].max(ends[1]).ceil());
    let count = Some(last - first).filter(|count| *count <= MAX_CELLS)? as usize;
    let shifts = (0..=count).map(|i| (first + i as f64) * step);
    let widths = shifts.map(|shift| (shift, shape.end.min(cell.end + shift) - shape.start.max(cell.start + shift)));
    Some(widths.filter(|(_, width)| *width > noise).collect())
}

#[cfg(test)]
mod tests {
    use super::visible;

    /// Astra 6.3の答えにあった数値例
    #[test]
    fn overlapping_and_touching_cells() {
        let shifts = |cell, step, shape| -> Vec<f64> {
            let mut shifts: Vec<_> = visible(cell, step, shape, 1e-6).unwrap().into_iter().map(|v| v.0).collect();
            shifts.sort_by(f64::total_cmp);
            shifts
        };
        assert_eq!(shifts(0. ..100., 60., 0. ..100.), [-60., 0., 60.]);
        assert_eq!(shifts(0. ..100., -60., 0. ..100.), [-60., 0., 60.]);
        // 接するだけのとなりは見えない。わずかでもはみ出せば見える
        assert_eq!(shifts(0. ..100., 100., 0. ..100.), [0.]);
        assert_eq!(shifts(0. ..100., 100., 0. ..100.04), [0., 100.]);
    }
}
