//! 埋め込まれていない和文フォントで、文字幅の表（W）が無いPDFを直す。
//!
//! 表が無いと、EdgeやChromeは半角の数字を全角の幅に引き伸ばして描くので、数字が重なって潰れる。
//! 実際の並びが本当の文字幅に合っているときだけ、その幅を書き込む。
//! 書き込むと文字の位置が動くPDF（文字ごとに詰める量を指定して並べたもの）は、元のままにする。

use crate::object::{Dict, Id, Object};
use crate::parallel::threads;
use crate::text::interpret;
use crate::write::Output;
use crate::{Document, Error, FindFont};
use hayro::hayro_interpret::font::{Glyph, GlyphRun};
use hayro::hayro_interpret::hayro_cmap::WritingMode;
use hayro::hayro_interpret::{BlendMode, ClipPath, Device, DrawMode, DrawProps, Image};
use hayro::hayro_interpret::{ImageDrawProps, InterpreterSettings, SoftMask};
use hayro::hayro_syntax::Pdf;
use hayro::kurbo::{BezPath, Point, Vec2};
use hayro::RenderCache;
use std::collections::{BTreeMap, HashMap, HashSet};

/// 動いたとみなさない位置のずれ（pt）
const SAME_PLACE: f64 = 0.05;
/// 行の向きと直角にこれ（pt）よりずれていたら別の行
const SAME_LINE: f64 = 0.5;
/// 本当の幅と既定の幅の差がこれより小さい文字は、どちらの幅で並んでいるかを決めるのに使わない
const CLEAR: f64 = 50.;
/// 次の文字までが既定の幅の何倍より離れていたら、続きの文字ではないとみなす
const FAR: f64 = 2.;

/// フォントの名前 → 書かれている順の文字
pub(crate) type Places = HashMap<Vec<u8>, Vec<Place>>;

pub(crate) struct Place {
    at: Point,
    /// 代わりのフォントで描く横書きの文字なら、その番号（CID）と本当の幅
    glyph: Option<(u32, f64)>,
    /// 次の文字までの間隔。幅と同じ、文字の大きさの1000分の1が単位
    gap: Option<f64>,
}

/// 幅の表が無いフォント
struct Target {
    font: Id,
    name: Vec<u8>,
    default: f64,
}

/// 直したフォントの数を返す
pub(crate) fn fill<'a>(out: &mut Output<'a>, pages: &[Id], catalog: &Dict<'a>, find_font: Option<&FindFont>) -> usize {
    let targets: Vec<_> = out.iter().filter_map(|(id, object)| target(out, id, object)).collect();
    if targets.is_empty() {
        return 0;
    }
    let measure = |out: &Output<'a>| measure(out.clone().finish(pages, catalog.clone()), find_font);
    let Ok(before) = measure(out) else { return 0 };
    let mut fixed = Vec::new();
    for target in targets {
        if let Some(widths) = before.get(&target.name).and_then(|places| true_widths(places, target.default)) {
            set_widths(out, target.font, Some(&widths));
            fixed.push(target);
        }
    }
    // 自分の文字が動いたフォントを戻し、それでもどこかが動いていれば全部戻す
    for only_moved in [true, false] {
        if fixed.is_empty() {
            break;
        }
        let moved = measure(out).map(|after| moved(&before, &after));
        if moved.as_ref().is_ok_and(HashSet::is_empty) {
            break;
        }
        let keeps = |t: &Target| only_moved && moved.as_ref().is_ok_and(|names| !names.contains(&t.name));
        let (keep, undo): (Vec<_>, Vec<_>) = fixed.into_iter().partition(keeps);
        undo.iter().for_each(|t| set_widths(out, t.font, None));
        fixed = keep;
    }
    fixed.len()
}

fn target(out: &Output, font: Id, object: &Object) -> Option<Target> {
    fn get<'s, 'a>(out: &'s Output<'a>, dict: &'s Dict<'a>, key: &str) -> Option<&'s Object<'a>> {
        Some(out.resolve(dict.get(key)?))
    }
    let Object::Dict(dict) = object else { return None };
    if dict.get("Subtype") != Some(&Object::name("Type0")) {
        return None;
    }
    let Object::Array(list) = get(out, dict, "DescendantFonts")? else { return None };
    let Object::Dict(cid_font) = out.resolve(list.first()?) else { return None };
    let Object::Dict(system) = get(out, cid_font, "CIDSystemInfo")? else { return None };
    if get(out, system, "Ordering") != Some(&Object::Text(b"Japan1".to_vec())) {
        return None;
    }
    if let Some(Object::Dict(descriptor)) = get(out, cid_font, "FontDescriptor") {
        if ["FontFile", "FontFile2", "FontFile3"].iter().any(|key| descriptor.get(key).is_some()) {
            return None;
        }
    }
    if matches!(get(out, cid_font, "W"), Some(Object::Array(widths)) if !widths.is_empty()) {
        return None;
    }
    let Object::Name(name) = get(out, dict, "BaseFont")? else { return None };
    let name = if name.get(6) == Some(&b'+') { name[7..].to_vec() } else { name.clone() };
    let default = match get(out, cid_font, "DW") {
        Some(Object::Int(width)) => *width as f64,
        Some(Object::Real(width)) => *width,
        _ => 1000.,
    };
    Some(Target { font, name, default })
}

/// 幅の表を書き込む。`None`なら元の「表なし」に戻す
fn set_widths(out: &mut Output, font: Id, widths: Option<&BTreeMap<u32, i64>>) {
    let mut id = font;
    loop {
        match cid_font(out.get_mut(id)) {
            Ok(dict) => {
                dict.remove("W");
                if let Some(widths) = widths {
                    let pairs = widths.iter().flat_map(|(&cid, &w)| [Object::Int(cid.into()), Object::Array(vec![Object::Int(w)])]);
                    dict.set("W", Object::Array(pairs.collect()));
                }
                return;
            }
            Err(Some(next)) if next != id => id = next,
            Err(_) => return,
        }
    }
}

/// 親のフォント・それを並べた配列・フォント自身のどれかから、フォント自身を得る。別のオブジェクトなら、その番号
fn cid_font<'s, 'a>(object: &'s mut Object<'a>) -> Result<&'s mut Dict<'a>, Option<Id>> {
    match object {
        Object::Ref(id) => Err(Some(*id)),
        Object::Array(list) => cid_font(list.first_mut().ok_or(None)?),
        Object::Dict(dict) => match dict.get("DescendantFonts") {
            Some(_) => cid_font(dict.get_mut("DescendantFonts").ok_or(None)?),
            None => Ok(dict),
        },
        _ => Err(None),
    }
}

/// 書き込む幅（CID → 幅）。既定の幅で並べているPDFは、直すと配置が変わるので触らない
fn true_widths(places: &[Place], default: f64) -> Option<BTreeMap<u32, i64>> {
    let mut widths = BTreeMap::new();
    let (mut good, mut bad) = (0, 0);
    for place in places {
        let Some((cid, width)) = place.glyph.map(|(cid, width)| (cid, width.round())) else { continue };
        if (width - default).abs() >= 1. {
            widths.insert(cid, width as i64);
        }
        let clear = (width - default).abs() >= CLEAR;
        if let Some(gap) = place.gap.filter(|gap| clear && *gap < default.max(width) * FAR) {
            if (gap - width).abs() < (gap - default).abs() {
                good += 1;
            } else {
                bad += 1;
            }
        }
    }
    (good > 0 && bad * 10 <= good + bad).then_some(widths)
}

fn moved(before: &Places, after: &Places) -> HashSet<Vec<u8>> {
    let same = |(a, b): (&Place, &Place)| (a.at.x - b.at.x).abs() <= SAME_PLACE && (a.at.y - b.at.y).abs() <= SAME_PLACE;
    let stays = |name, a: &[Place]| after.get(name).is_some_and(|b| a.len() == b.len() && a.iter().zip(b).all(same));
    before.iter().filter(|(name, places)| !stays(*name, places)).map(|(name, _)| name.clone()).collect()
}

fn measure(data: Vec<u8>, find_font: Option<&FindFont>) -> Result<Places, Error> {
    let doc = Document::from_bytes(data, find_font.cloned(), threads())?;
    let mut all = Places::new();
    for places in doc.pool.places(0..doc.page_count()) {
        for (name, places) in places? {
            all.entry(name).or_default().extend(places);
        }
    }
    Ok(all)
}

pub(crate) fn places<'a>(
    pdf: &'a Pdf,
    cache: &RenderCache<'a>,
    settings: &InterpreterSettings,
    page: usize,
) -> Result<Places, Error> {
    let mut reader = Reader::default();
    interpret(pdf, cache, settings, page, &mut reader)?;
    Ok(reader.0)
}

#[derive(Default)]
struct Reader(Places);

impl<'a> Device<'a> for Reader {
    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        let font = run.font_description();
        let name = font.and_then(|f| f.raw_name.clone().or_else(|| Some(f.post_script_name.clone()?.into_bytes())));
        let places = self.0.entry(name.unwrap_or_default()).or_default();
        for glyph in run.glyphs() {
            let transform = props.transform * glyph.origin();
            let [a, b, ..] = transform.as_coeffs();
            let (at, unit) = (transform * Point::ZERO, Vec2::new(a, b));
            if let Some(last) = places.last_mut().filter(|_| unit.hypot() > 0.) {
                let (moved, dir) = (at - last.at, unit / unit.hypot());
                let gap = dir.dot(moved) / unit.hypot();
                last.gap = (dir.cross(moved).abs() <= SAME_LINE && gap > 0.).then_some(gap);
            }
            let width = match &**glyph {
                Glyph::Outline(glyph) if run.writing_mode() == WritingMode::Horizontal => glyph.fallback_width(),
                _ => None,
            };
            places.push(Place { at, glyph: width.map(|(cid, width)| (cid, width.into())), gap: None });
        }
    }

    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: f32, _: Option<SoftMask<'a>>, _: BlendMode, _: bool, _: bool) {}
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}
