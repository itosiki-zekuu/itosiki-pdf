//! ページに置かれた画像の場所を調べる。画像を選んで、見えているとおりに写すためのもの。

use crate::text::interpret;
use crate::Error;
use hayro::hayro_interpret::font::GlyphRun;
use hayro::hayro_interpret::util::{RectExt, TransformExt};
use hayro::hayro_interpret::{BlendMode, ClipPath, Device, DrawMode, DrawProps, FillRule, Image, ImageDrawProps, InterpreterSettings, SoftMask};
use hayro::hayro_syntax::Pdf;
use hayro::kurbo::{Affine, BezPath, Point, Rect, Shape};
use hayro::RenderCache;
use std::sync::Arc;

/// 1ページで調べる画像の数
const MAX: usize = 5_000;

#[derive(Clone, Debug)]
pub struct Figure {
    /// 見えている範囲（左・上・右・下、pt）
    pub area: [f32; 4],
    /// 元の画素を1つも減らさずに描ける、一番小さい倍率（1ptあたりの画素数）
    pub scale: f32,
    /// ページの位置から画像の画素へ
    back: Affine,
    size: (f64, f64),
    clips: Vec<Arc<ClipPath>>,
}

impl Figure {
    /// ページのこの位置に、画像が見えているか
    pub fn holds(&self, x: f32, y: f32) -> bool {
        let p = Point::new(x.into(), y.into());
        let [left, top, right, bottom] = self.area;
        let on = self.back * p;
        (left..=right).contains(&x)
            && (top..=bottom).contains(&y)
            && (0. ..=self.size.0).contains(&on.x)
            && (0. ..=self.size.1).contains(&on.y)
            && self.clips.iter().all(|c| inside(c, p))
    }

    /// `scale`で描いたときの、画像の範囲（左・上・右・下の画素）。周りの色が混ざらないよう内側に丸める
    pub fn pixels(&self, scale: f32) -> [i32; 4] {
        let [left, top, right, bottom] = self.area.map(|v| f64::from(v) * f64::from(scale));
        // f32の誤差で1画素削らない
        let inner = |from: f64, to: f64| {
            let (a, b) = ((from - 0.01).ceil(), (to + 0.01).floor());
            if a < b { (a as i32, b as i32) } else { (from.floor() as i32, to.ceil() as i32) }
        };
        let ((x0, x1), (y0, y1)) = (inner(left, right), inner(top, bottom));
        [x0, y0, x1, y1]
    }
}

fn inside(clip: &ClipPath, p: Point) -> bool {
    let turns = clip.path.winding(p);
    match clip.fill {
        FillRule::NonZero => turns != 0,
        FillRule::EvenOdd => turns % 2 != 0,
    }
}

/// 描かれる順に並べて返す。隠れたレイヤーの中は含まない
pub(crate) fn figures<'a>(pdf: &'a Pdf, cache: &RenderCache<'a>, settings: &InterpreterSettings, page: usize) -> Result<Vec<Figure>, Error> {
    let shown = pdf.pages().get(page).ok_or(Error::NoSuchPage)?;
    let bounds = shown.initial_transform(true).to_kurbo().transform_rect_bbox(shown.intersected_crop_box().to_kurbo());
    let mut finder = Finder { bounds, clips: Vec::new(), found: Vec::new() };
    interpret(pdf, cache, settings, page, &mut finder)?;
    Ok(finder.found)
}

struct Finder {
    bounds: Rect,
    /// 今効いている切り抜きと、その外接長方形
    clips: Vec<(Arc<ClipPath>, Rect)>,
    found: Vec<Figure>,
}

impl<'a> Device<'a> for Finder {
    fn draw_image(&mut self, image: Image<'a, '_>, props: ImageDrawProps<'a>) {
        let (width, height) = match &image {
            Image::Stencil(stencil) => (stencil.width(), stencil.height()),
            Image::Raster(raster) => (raster.width(), raster.height()),
        };
        let size = (f64::from(width), f64::from(height));
        let place = props.transform.transform_rect_bbox(Rect::new(0., 0., size.0, size.1));
        let seen = self.clips.iter().fold(place.intersect(self.bounds), |seen, (_, clip)| seen.intersect(*clip));
        let least = smallest_stretch(props.transform);
        let shown = seen.is_finite() && seen.width() > 0. && seen.height() > 0. && least > 0. && least.is_finite();
        if !shown || self.found.len() >= MAX {
            return;
        }
        self.found.push(Figure {
            area: [seen.x0, seen.y0, seen.x1, seen.y1].map(|v| v as f32),
            scale: (1. / least) as f32,
            back: props.transform.inverse(),
            size,
            clips: self.clips.iter().map(|(clip, _)| clip.clone()).collect(),
        });
    }

    fn push_clip_path(&mut self, clip: &ClipPath) {
        self.clips.push((Arc::new(clip.clone()), clip.path.bounding_box()));
    }

    fn pop_clip(&mut self) {
        self.clips.pop();
    }

    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn draw_glyph_run(&mut self, _: &GlyphRun<'_, 'a>, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode, _: bool, _: bool) {}
    fn pop_transparency_group(&mut self) {}
}

/// 長さ1の線が一番短く写るときの長さ（一次部分の最小特異値）
fn smallest_stretch(transform: Affine) -> f64 {
    let [a, b, c, d, ..] = transform.as_coeffs();
    let (x, y, both) = (a * a + b * b, c * c + d * d, a * c + b * d);
    let largest = ((x + y + (x - y).hypot(2. * both)) / 2.).sqrt();
    // 差で求めると桁が落ちるので、行列式から割り出す
    (a * d - b * c).abs() / largest
}

#[cfg(test)]
mod tests {
    use crate::object::{Dict, Object};
    use crate::write::Output;
    use crate::Document;

    fn dict<const N: usize>(items: [(&str, Object<'static>); N]) -> Dict<'static> {
        Dict::new(items)
    }

    /// 200×100ptのページに、4×2画素の画像を`content`のとおりに置く
    fn page(content: &str, rotate: i64) -> Document {
        let mut out = Output::default();
        let image = dict([
            ("Type", Object::name("XObject")),
            ("Subtype", Object::name("Image")),
            ("Width", Object::Int(4)),
            ("Height", Object::Int(2)),
            ("ColorSpace", Object::name("DeviceGray")),
            ("BitsPerComponent", Object::Int(8)),
        ]);
        let image = out.add(Object::Stream(image, vec![0; 8].into()));
        let content = out.add(Object::Stream(dict([]), content.as_bytes().to_vec().into()));
        let images = Object::Dict(dict([("I", Object::Ref(image))]));
        let page = out.add(Object::Dict(dict([
            ("Type", Object::name("Page")),
            ("MediaBox", Object::numbers([0., 0., 200., 100.])),
            ("Rotate", Object::Int(rotate)),
            ("Resources", Object::Dict(dict([("XObject", images)]))),
            ("Contents", Object::Ref(content)),
        ])));
        Document::from_bytes(out.finish(&[page], Dict::default()), None, 1).unwrap()
    }

    #[test]
    fn finds_images_where_they_show() {
        let found = page("q 40 0 0 40 20 10 cm /I Do Q", 0).figures(0).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].area, [20., 50., 60., 90.]);
        // 横は1画素10pt、縦は20pt
        assert!((found[0].scale - 0.1).abs() < 1e-6);
        assert!(found[0].holds(30., 60.) && !found[0].holds(10., 60.));
        assert_eq!(found[0].pixels(1.), [20, 50, 60, 90]);
        assert_eq!(found[0].pixels(0.33), [7, 17, 19, 29]);

        // 右に90度回したページ
        let turned = page("q 40 0 0 40 20 10 cm /I Do Q", 90).figures(0).unwrap();
        assert_eq!(turned[0].area, [10., 20., 50., 60.]);
    }

    #[test]
    fn leaves_out_what_is_clipped_away() {
        let found = page("q 0 0 30 100 re W n 40 0 0 40 20 10 cm /I Do Q q 0 0 5 5 re W n 40 0 0 40 20 10 cm /I Do Q", 0).figures(0).unwrap();
        assert_eq!(found.iter().map(|f| f.area).collect::<Vec<_>>(), [[20., 50., 30., 90.]]);
        // 三角に切り抜いた外側は、枠の中でも画像ではない
        let found = page("q 20 10 m 60 10 l 20 50 l h W n 40 0 0 40 20 10 cm /I Do Q", 0).figures(0).unwrap();
        assert!(found[0].holds(25., 80.) && !found[0].holds(55., 55.));
    }
}
