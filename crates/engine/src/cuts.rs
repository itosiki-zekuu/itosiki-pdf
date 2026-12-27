//! ページから取り除くものの指定。

use crate::lines::overlaps;
use crate::text::{each_letter, interpret};
use crate::Error;
use hayro::hayro_interpret::font::{Glyph, GlyphRun, GlyphSource};
use hayro::hayro_interpret::{BlendMode, ClipPath, Device, DrawMode, DrawProps, FormInvocation, Image};
use hayro::hayro_interpret::{ImageDrawProps, InterpreterSettings, SoftMask};
use hayro::hayro_syntax::Pdf;
use hayro::kurbo::{BezPath, Rect, Shape};
use hayro::RenderCache;
use std::collections::HashMap;

/// 範囲の縁に少しかかっただけの文字は残す。文字の枠を、中心からこの割合に縮めて比べる
const CORE: f64 = 0.8;

/// 中身を消す範囲
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    /// 左・上・右・下。見た目どおり（回転後）のページの左上からの pt
    pub area: [f32; 4],
    /// 範囲に触れた線も消す。そうでなければ、範囲に収まる線だけを消す
    pub touch: bool,
}

impl Region {
    pub(crate) fn rect(&self) -> Rect {
        let [x0, y0, x1, y1] = self.area.map(f64::from);
        Rect::new(x0, y0, x1, y1)
    }
}

/// 取り除く文字と、中身を消す範囲
#[derive(Clone, Debug, Default)]
pub struct Cuts {
    /// 文字を出す命令ごとの、書かれている順の文字と、取り除くかどうか。命令は、ページから図形（Form XObject）を
    /// 呼び出した命令の番号を順に並べ、最後にその図形の中での番号を付けて表す
    pub(crate) glyphs: HashMap<Vec<u32>, Vec<(GlyphSource, bool)>>,
    pub(crate) regions: Vec<Region>,
}

impl Cuts {
    pub(crate) fn new(
        glyphs: impl Iterator<Item = (GlyphSource, bool)>,
        forms: &[FormInvocation],
        regions: &[Region],
    ) -> Self {
        let mut places: HashMap<_, Vec<_>> = HashMap::new();
        for (glyph, hit) in glyphs {
            places.entry((glyph.form, glyph.instruction)).or_default().push((glyph, hit));
        }
        let mut cuts = Self { glyphs: HashMap::new(), regions: regions.to_vec() };
        for ((mut form, instruction), glyphs) in places {
            let mut path = vec![instruction];
            while let Some(call) = form.and_then(|no| forms.get(no as usize)) {
                path.push(call.instruction);
                form = call.parent;
            }
            path.reverse();
            cuts.glyphs.insert(path, glyphs);
        }
        cuts.tidy();
        cuts
    }

    /// 同じページの別の指定を合わせる
    pub fn add(&mut self, other: Self) {
        for (path, glyphs) in other.glyphs {
            self.glyphs.entry(path).or_default().extend(glyphs);
        }
        self.regions.extend(other.regions);
        self.tidy();
    }

    /// 合字や重ね書きでは、同じ文字が何度も出てくる。どれか1つでも取り除くなら取り除く
    fn tidy(&mut self) {
        for glyphs in self.glyphs.values_mut() {
            glyphs.sort_by_key(|(g, _)| (g.element, g.start));
            glyphs.dedup_by(|(g, hit), (kept, kept_hit)| {
                let same = (g.element, g.start) == (kept.element, kept.start);
                *kept_hit |= same && *hit;
                same
            });
        }
    }
}

pub(crate) fn read<'a>(
    pdf: &'a Pdf,
    cache: &RenderCache<'a>,
    settings: &InterpreterSettings,
    page: usize,
    regions: &[Region],
) -> Result<Cuts, Error> {
    let mut reader = Reader { areas: regions.iter().map(Region::rect).collect(), glyphs: Vec::new() };
    let forms = interpret(pdf, cache, settings, page, &mut reader)?;
    Ok(Cuts::new(reader.glyphs.into_iter(), &forms, regions))
}

struct Reader {
    areas: Vec<Rect>,
    glyphs: Vec<(GlyphSource, bool)>,
}

impl<'a> Device<'a> for Reader {
    /// 見えない文字も消す。文字認識の結果などが残らないようにするため
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        each_letter(run, props.transform, |_, _, quad, glyph| {
            let Some(source) = glyph.source() else { return };
            let center = quad[0].midpoint(quad[2]);
            let core = quad.map(|p| center + (p - center) * CORE);
            let mut hit = self.areas.iter().any(|&area| overlaps(&core, area));
            // 文字の枠から外れた所に字形があるフォント
            if let (false, Glyph::Outline(outline)) = (hit, &**glyph) {
                let shape = (props.transform * glyph.transform() * outline.outline()).bounding_box();
                hit = shape.area() > 0. && self.areas.iter().any(|a| a.contains(shape.center()));
            }
            self.glyphs.push((source, hit));
        });
    }

    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode, _: bool, _: bool) {}
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}
