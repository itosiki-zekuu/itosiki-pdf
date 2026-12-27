//! 使われている大きさに対して細かすぎる画像を縮める。

use crate::edit::{user_unit, Built};
use crate::object::{Id, Object};
use crate::parallel;
use crate::text::interpret;
use crate::write::{deflate, Output};
use crate::{Document, Error};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use hayro::hayro_interpret::font::{Glyph, GlyphRun};
use hayro::hayro_interpret::pattern::Pattern;
use hayro::hayro_interpret::{BlendMode, CacheKey, ClipPath, Device, DrawMode, DrawProps, Image};
use hayro::hayro_interpret::{ImageDrawProps, InterpreterSettings, Paint, SoftMask};
use hayro::hayro_syntax::object::stream::{ImageColorSpace, ImageDecodeParams};
use hayro::hayro_syntax::object::{self as read, ObjectIdentifier};
use hayro::hayro_syntax::Pdf;
use hayro::kurbo::{Affine, BezPath};
use hayro::RenderCache;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::Write;

/// 縮めたあとの細かさ（1インチあたりの画素）
const DPI: f64 = 250.;
/// これより細かい画像だけを縮める
const TOO_FINE: f64 = 300.;
/// 縮めても得にならない画像の大きさ（バイト）
const SMALL: usize = 20_000;
/// 展開した画像の大きさの上限（バイト）
const MAX_SIZE: usize = 1 << 30;

/// 8ビットの灰色かRGBの画素。上の行から順に詰めて並ぶ
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub channels: usize,
    pub data: Vec<u8>,
}

/// JPEGの読み書き
pub struct Jpeg {
    pub read: fn(&[u8]) -> Option<Pixels>,
    pub write: fn(&Pixels) -> Option<Vec<u8>>,
}

/// 縮めた画像の数と、減った大きさ（バイト）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shrunk {
    pub images: usize,
    pub saved: usize,
}

/// 画像ごとの、1画素が一番大きく見える所での大きさ（インチ）
pub(crate) type Sizes = HashMap<ObjectIdentifier, f64>;

pub(crate) fn sizes<'a>(
    pdf: &'a Pdf,
    cache: &RenderCache<'a>,
    settings: &InterpreterSettings,
    page: usize,
) -> Result<Sizes, Error> {
    let unit = pdf.pages().get(page).map_or(1., user_unit);
    let mut ruler = Ruler { unit, sizes: Sizes::new(), seen: HashSet::new(), letters: HashSet::new() };
    interpret(pdf, cache, settings, page, &mut ruler)?;
    Ok(ruler.sizes)
}

struct Ruler {
    unit: f64,
    sizes: Sizes,
    /// 調べ終わった模様とマスク
    seen: HashSet<u128>,
    /// 調べ終わったType3の文字と、その大きさ・向き
    letters: HashSet<(u128, [u64; 4])>,
}

impl Ruler {
    fn mask<'a>(&mut self, mask: Option<&SoftMask<'a>>) {
        if let Some(mask) = mask.filter(|mask| self.seen.insert(mask.cache_key())) {
            mask.interpret(self);
        }
    }

    fn paint<'a>(&mut self, paint: &Paint<'a>) {
        let Paint::Pattern(pattern) = paint else { return };
        let Pattern::Tiling(tiling) = &**pattern else { return };
        if self.seen.insert(tiling.cache_key()) {
            tiling.interpret(self, tiling.matrix);
        }
    }
}

impl<'a> Device<'a> for Ruler {
    fn draw_path(&mut self, _: &BezPath, props: DrawProps<'a>, _: &DrawMode) {
        self.mask(props.soft_mask.as_ref());
        self.paint(&props.paint);
    }

    fn push_transparency_group(&mut self, _: f32, mask: Option<SoftMask<'a>>, _: BlendMode, _: bool, _: bool) {
        self.mask(mask.as_ref());
    }

    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        self.mask(props.soft_mask.as_ref());
        self.paint(&props.paint);
        for glyph in run.glyphs() {
            let Glyph::Type3(letter) = &**glyph else { continue };
            let [a, b, c, d, ..] = (props.transform * glyph.transform()).as_coeffs().map(f64::to_bits);
            if self.letters.insert((letter.cache_key(), [a, b, c, d])) {
                letter.interpret(self, props.transform, glyph.transform(), &props.paint);
            }
        }
    }

    fn draw_image(&mut self, image: Image<'a, '_>, props: ImageDrawProps<'a>) {
        self.mask(props.soft_mask.as_ref());
        match image {
            Image::Stencil(stencil) => self.paint(stencil.paint()),
            Image::Raster(raster) => {
                let Some(id) = raster.stream().dict().obj_id() else { return };
                let size = largest_stretch(props.transform) / 72. * self.unit;
                let size = if size > 0. && size.is_finite() { size } else { f64::INFINITY };
                let largest = self.sizes.entry(id).or_default();
                *largest = largest.max(size);
            }
        }
    }

    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

/// 長さ1の線が一番長く写るときの長さ（一次部分の最大特異値）。斜めにゆがめた画像でも縮めすぎない
fn largest_stretch(transform: Affine) -> f64 {
    let [a, b, c, d, ..] = transform.as_coeffs();
    let (x, y, both) = (a * a + b * b, c * c + d * d, a * c + b * d);
    ((x + y + (x - y).hypot(2. * both)) / 2.).sqrt()
}

/// 書き出すPDFの中の、縮め方が分かる画像
#[derive(Clone, Copy)]
struct Picture {
    id: Id,
    width: usize,
    height: usize,
    channels: usize,
    bytes: usize,
    /// 圧縮していない
    is_raw: bool,
    is_jpeg: bool,
    mask: Option<Id>,
}

impl Picture {
    fn new(out: &Output, id: Id, object: &Object) -> Option<Self> {
        let Object::Stream(dict, data) = object else { return None };
        let get = |key| dict.get(key).map(|value| out.resolve(value));
        let int = |key| match get(key) {
            Some(&Object::Int(value)) => usize::try_from(value).ok().filter(|value| *value > 0),
            _ => None,
        };
        let is_plain = get("Subtype").is_some_and(|name| is_name(name, "Image"))
            && int("BitsPerComponent") == Some(8)
            && !matches!(get("ImageMask"), Some(Object::Bool(true)))
            && ["Mask", "F", "Matte"].iter().all(|key| get(key).is_none())
            && get("Decode").is_none_or(is_usual_range);
        let filter = match get("Filter") {
            Some(Object::Array(filters)) => filters.last().map(|filter| out.resolve(filter)),
            filter => filter,
        };
        if !is_plain || filter.is_some_and(|f| ["JPXDecode", "JBIG2Decode", "CCITTFaxDecode"].iter().any(|n| is_name(f, n))) {
            return None;
        }
        let (width, height, channels) = (int("Width")?, int("Height")?, channels(out, get("ColorSpace")?)?);
        width.checked_mul(height)?.checked_mul(channels).filter(|size| *size <= MAX_SIZE)?;
        let mask = match dict.get("SMask") {
            Some(Object::Ref(mask)) => Some(*mask),
            Some(_) => return None,
            None => None,
        };
        Some(Self {
            id,
            width,
            height,
            channels,
            bytes: data.len(),
            is_raw: filter.is_none(),
            is_jpeg: filter.is_some_and(|filter| is_name(filter, "DCTDecode")),
            mask,
        })
    }

    fn size(&self) -> usize {
        self.width * self.height * self.channels
    }
}

fn is_name(object: &Object, name: &str) -> bool {
    matches!(object, Object::Name(found) if found == name.as_bytes())
}

/// `Decode`が`0 1`の繰り返し（書かないのと同じ）か
fn is_usual_range(decode: &Object) -> bool {
    let Object::Array(values) = decode else { return false };
    values.iter().enumerate().all(|(i, value)| match value {
        Object::Int(value) => *value == (i % 2) as i64,
        Object::Real(value) => *value == (i % 2) as f64,
        _ => false,
    })
}

fn channels(out: &Output, space: &Object) -> Option<usize> {
    match space {
        space if is_name(space, "DeviceGray") => Some(1),
        space if is_name(space, "DeviceRGB") => Some(3),
        Object::Array(parts) => {
            let [kind, profile] = &parts[..] else { return None };
            let Object::Stream(dict, _) = out.resolve(profile) else { return None };
            match dict.get("N")? {
                Object::Int(1) if is_name(kind, "ICCBased") => Some(1),
                Object::Int(3) if is_name(kind, "ICCBased") => Some(3),
                _ => None,
            }
        }
        _ => None,
    }
}

/// まとめて書き直す画像。同じマスクを使う画像は、マスクと一緒に縮める
struct Job {
    pictures: Vec<Picture>,
    mask: Option<Picture>,
    /// 1画素の大きさ（インチ）。無しなら、画素の数は変えずにJPEGにする
    size: Option<f64>,
}

/// 書き直した画像
struct Remade {
    id: Id,
    width: usize,
    height: usize,
    filter: &'static str,
    data: Vec<u8>,
}

struct Source<'s, 'a> {
    pdf: &'s Pdf,
    out: &'s Output<'a>,
    jpeg: &'s Jpeg,
    /// 新しい番号と、元のPDFの番号
    olds: HashMap<Id, Vec<ObjectIdentifier>>,
    blanked: &'s HashMap<Id, ObjectIdentifier>,
}

impl Built<'_> {
    /// 細かすぎる画像を縮める。`doc`は元のPDF
    pub fn shrink(&mut self, doc: &Document, jpeg: &Jpeg) -> Shrunk {
        let pdf = &*doc.pdf;
        let mut pictures: HashMap<Id, Picture> =
            self.out.iter().filter_map(|(id, object)| Some((id, Picture::new(&self.out, id, object)?))).collect();
        if pictures.is_empty() {
            return Shrunk::default();
        }
        // 画像ごとに、同じマスクを使う全部。縮め方の分からない画像も含む
        let mut users: HashMap<Id, Vec<Id>> = HashMap::new();
        for (id, object) in self.out.iter() {
            if let Object::Stream(dict, _) = object {
                if let Some(Object::Ref(mask)) = dict.get("SMask") {
                    users.entry(*mask).or_default().push(id);
                }
            }
        }
        let masks: HashMap<Id, Picture> = users.keys().filter_map(|id| pictures.remove_entry(id)).collect();
        let mut olds: HashMap<Id, Vec<ObjectIdentifier>> = HashMap::new();
        for (&old, &id) in &self.map {
            if pictures.contains_key(&id) || masks.contains_key(&id) {
                olds.entry(id).or_default().push(old);
            }
        }
        let source = Source { pdf, out: &self.out, jpeg, olds, blanked: &self.blanked };
        let is_from_pdf = |id| source.olds.contains_key(id) || source.blanked.contains_key(id);
        let mut sizes = Sizes::new();
        if pictures.values().any(|p| p.bytes >= SMALL && is_from_pdf(&p.id)) {
            for page in doc.pool.image_sizes(0..pdf.pages().len()) {
                // 読めないページがあれば、そこでの大きさが分からないので、元からある画像は縮めない
                let Ok(page) = page else {
                    sizes.clear();
                    break;
                };
                for (id, size) in page {
                    let largest = sizes.entry(id).or_default();
                    *largest = largest.max(size);
                }
            }
        }
        let size_of = |id: &Id| {
            let olds = source.olds.get(id).into_iter().flatten().chain(source.blanked.get(id));
            olds.filter_map(|old| sizes.get(old)).chain(self.placed.get(id)).copied().reduce(f64::max)
        };

        let mut jobs = Vec::new();
        let mut left = Vec::new();
        let alone = pictures.values().filter(|p| p.mask.is_none()).map(|p| (vec![*p], None));
        let shared = users.iter().map(|(mask, ids)| {
            let used: Vec<_> = ids.iter().filter_map(|id| pictures.get(id).copied()).collect();
            let mask = masks.get(mask).copied().filter(|mask| {
                let fits = |p: &Picture| (p.width, p.height) == (mask.width, mask.height);
                mask.channels == 1 && mask.mask.is_none() && used.len() == ids.len() && used.iter().all(fits)
            });
            (used, Some(mask))
        });
        for (used, mask) in alone.chain(shared) {
            let is_known = mask.is_none_or(|mask| mask.is_some());
            let mask = mask.flatten();
            let size = used.iter().map(|p| size_of(&p.id)).try_fold(0_f64, |most, size| Some(most.max(size?)));
            let size = size.map(|size| mask.and_then(|mask| size_of(&mask.id)).map_or(size, |own| size.max(own)));
            let bytes: usize = used.iter().chain(&mask).map(|p| p.bytes).sum();
            match size.filter(|size| is_known && !used.is_empty() && size * TOO_FINE < 1.) {
                Some(size) if bytes >= SMALL => jobs.push(Job { pictures: used, mask, size: Some(size) }),
                _ => left.extend(used),
            }
        }
        // 一部を白くしたJPEGは画素のまま持っているので、縮めないときもJPEGに戻す
        left.retain(|p| p.bytes >= SMALL && source.old_jpeg(p.id).is_some());
        jobs.extend(left.into_iter().map(|p| Job { pictures: vec![p], mask: None, size: None }));
        jobs.sort_by_key(|job| std::cmp::Reverse(job.pictures.iter().map(Picture::size).sum::<usize>()));

        let threads = parallel::threads();
        let inner = threads / jobs.len().clamp(1, threads);
        let made = parallel::map(jobs, threads, || (), |(), job| source.remake(&job, inner));
        let mut shrunk = Shrunk::default();
        for (images, count, saved) in made.into_iter().flatten() {
            shrunk.images += count;
            shrunk.saved += saved;
            for image in images {
                let Object::Stream(dict, data) = self.out.get_mut(image.id) else { continue };
                dict.remove("DecodeParms");
                dict.set("Filter", Object::Name(image.filter.into()));
                dict.set("Width", Object::Int(image.width as i64));
                dict.set("Height", Object::Int(image.height as i64));
                *data = Cow::Owned(image.data);
            }
        }
        shrunk
    }
}

impl Source<'_, '_> {
    /// 書き直した画像と、縮めた数と、元のPDFや貼った画像より減った大きさ。1割以上小さくならなければ無し
    fn remake(&self, job: &Job, threads: usize) -> Option<(Vec<Remade>, usize, usize)> {
        let mask = match &job.mask {
            Some(mask) => Some((mask, self.pixels(mask)?)),
            None => None,
        };
        let mut before = mask.as_ref().map_or(0, |(mask, data)| written_size(mask, data));
        let mut original = before;
        let mut made = Vec::new();
        for picture in &job.pictures {
            let data = self.pixels(picture)?;
            let size = written_size(picture, &data);
            let old_jpeg = self.old_jpeg(picture.id);
            before += size;
            original += old_jpeg.unwrap_or(size);
            let was_jpeg = picture.is_jpeg || old_jpeg.is_some();
            let Some(size) = job.size else {
                made.push(self.compress(picture, picture.width, picture.height, data.into_owned(), was_jpeg, threads)?);
                continue;
            };
            let shorter = |length: usize| ((length as f64 * size * DPI - 1e-3).ceil() as usize).clamp(1, length);
            let (width, height) = (shorter(picture.width), shorter(picture.height));
            let from = (picture.width, picture.height);
            let alpha = mask.as_ref().map(|(_, data)| &**data);
            let (data, alpha) = if picture.channels == 1 {
                resize::<1, 2>(&data, alpha, from, (width, height), threads)
            } else {
                resize::<3, 4>(&data, alpha, from, (width, height), threads)
            };
            made.push(self.compress(picture, width, height, data, was_jpeg, threads)?);
            if let Some((mask, _)) = mask.as_ref().filter(|_| made.len() == 1) {
                made.push(Remade { id: mask.id, width, height, filter: "FlateDecode", data: deflate(&alpha, threads) });
            }
        }
        let after: usize = made.iter().map(|image| image.data.len()).sum();
        let count = if job.size.is_some() { job.pictures.len() } else { 0 };
        (after * 10 < before * 9).then(|| (made, count, original.saturating_sub(after)))
    }

    /// 元がJPEGでなければ、図や文字がにじまないように、JPEGがずっと小さいときだけJPEGにする
    fn compress(
        &self,
        picture: &Picture,
        width: usize,
        height: usize,
        data: Vec<u8>,
        was_jpeg: bool,
        threads: usize,
    ) -> Option<Remade> {
        let (w, h) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
        let pixels = Pixels { width: w, height: h, channels: picture.channels, data };
        let lossy = (self.jpeg.write)(&pixels);
        let remade = |filter, data| Some(Remade { id: picture.id, width, height, filter, data });
        if was_jpeg {
            return remade("DCTDecode", lossy?);
        }
        let exact = deflate(&pixels.data, threads);
        match lossy {
            Some(lossy) if lossy.len() * 2 < exact.len() => remade("DCTDecode", lossy),
            _ => remade("FlateDecode", exact),
        }
    }

    /// 一部を白くする前はJPEGだった画像の、そのJPEGの大きさ
    fn old_jpeg(&self, id: Id) -> Option<usize> {
        let old = self.pdf.xref().get::<read::Stream>(*self.blanked.get(&id)?)?;
        let last = match old.dict().get::<read::Object>("Filter") {
            Some(read::Object::Array(filters)) => filters.iter::<read::Name>().last(),
            Some(read::Object::Name(filter)) => Some(filter),
            _ => None,
        };
        last.is_some_and(|filter| *filter == *b"DCTDecode").then(|| old.raw_data().len())
    }

    fn pixels(&self, picture: &Picture) -> Option<Cow<'_, [u8]>> {
        let Object::Stream(_, data) = self.out.get(picture.id) else { return None };
        let &Picture { width, height, channels, .. } = picture;
        let mut pixels = if picture.is_raw {
            // 一部を白くした画像はここを通る。白くする前の画素は読まない
            Cow::Borrowed(&**data)
        } else if let Some(old) = self.olds.get(&picture.id).and_then(|olds| olds.first()) {
            let params = ImageDecodeParams {
                is_indexed: false,
                bpc: Some(8),
                num_components: Some(channels as u8),
                target_dimension: None,
                width: width as u32,
                height: height as u32,
            };
            let made = self.pdf.xref().get::<read::Stream>(*old)?.decoded_image(&params).ok()?;
            if let Some(found) = made.image_data {
                let count = match found.color_space {
                    Some(ImageColorSpace::Gray) => 1,
                    Some(ImageColorSpace::Rgb) => 3,
                    Some(_) => return None,
                    None => channels,
                };
                let is_same = (found.width as usize, found.height as usize, count) == (width, height, channels);
                if !is_same || found.bits_per_component != 8 || found.alpha.is_some() {
                    return None;
                }
            }
            made.data
        } else if picture.is_jpeg {
            let made = (self.jpeg.read)(data)?;
            if (made.width as usize, made.height as usize, made.channels) != (width, height, channels) {
                return None;
            }
            Cow::Owned(made.data)
        } else {
            return None;
        };
        let size = picture.size();
        if pixels.len() < size {
            return None;
        }
        match &mut pixels {
            Cow::Borrowed(data) => *data = &data[..size],
            Cow::Owned(data) => data.truncate(size),
        }
        Some(pixels)
    }
}

/// 書き直さなかったときの、書き出す大きさ。圧縮していない画像は、一部を縮めてみて見積もる
fn written_size(picture: &Picture, pixels: &[u8]) -> usize {
    const PIECE: usize = 1 << 16;
    const EVERY: usize = 8;
    if !picture.is_raw {
        return picture.bytes;
    }
    let every = if pixels.len() < PIECE * EVERY { 1 } else { EVERY };
    let (mut read, mut written) = (0, 0);
    for piece in pixels.chunks(PIECE).step_by(every) {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        read += piece.len();
        // メモリへの書き込みは失敗しない
        written += encoder.write_all(piece).and_then(|()| encoder.finish()).map_or(piece.len(), |made| made.len());
    }
    (written as f64 * pixels.len() as f64 / read.max(1) as f64) as usize
}

/// 縮めた後の1画素ごとの、元の画素の範囲と重み（Catmull-Rom）
struct Axis(Vec<(usize, Vec<f32>)>);

impl Axis {
    fn new(from: usize, to: usize) -> Self {
        let ratio = to as f64 / from as f64;
        let last = from as i64 - 1;
        let weigh = |i| {
            let center = (i as f64 + 0.5) / ratio - 0.5;
            let radius = 2. / ratio.min(1.);
            let (start, end) = ((center - radius).ceil() as i64, (center + radius).floor() as i64);
            // 外にはみ出した分は、端の画素が続いているとみなす
            let first = start.clamp(0, last);
            let mut weights = vec![0.; (end.clamp(0, last) - first) as usize + 1];
            for x in start..=end {
                weights[(x.clamp(0, last) - first) as usize] += catmull_rom((x as f64 - center).abs() * ratio.min(1.));
            }
            let sum: f64 = weights.iter().sum();
            (first as usize, weights.into_iter().map(|weight| (weight / sum) as f32).collect())
        };
        Self((0..to).map(weigh).collect())
    }
}

fn catmull_rom(x: f64) -> f64 {
    if x < 1. {
        (1.5 * x - 2.5) * x * x + 1.
    } else if x < 2. {
        ((-0.5 * x + 2.5) * x - 4.) * x + 2.
    } else {
        0.
    }
}

/// 色（`N`成分）と、あればその透明度を縮める。`M`は`N + 1`。
/// 透明な所の色がにじまないように、色は透明度を掛けて平均し、縮めた透明度で割る
fn resize<const N: usize, const M: usize>(
    pixels: &[u8],
    alpha: Option<&[u8]>,
    from: (usize, usize),
    to: (usize, usize),
    threads: usize,
) -> (Vec<u8>, Vec<u8>) {
    let (columns, rows) = (Axis::new(from.0, to.0), Axis::new(from.1, to.1));
    let mut made = vec![0; to.0 * to.1 * N];
    let mut made_alpha = vec![0; if alpha.is_some() { to.0 * to.1 } else { 0 }];
    let mut alphas = made_alpha.chunks_mut(to.0);
    let jobs: Vec<_> = made.chunks_mut(to.0 * N).map(|row| (row, alphas.next())).zip(&rows.0).enumerate().collect();
    let row = |i: usize| &pixels[i * from.0 * N..(i + 1) * from.0 * N];
    parallel::map(jobs, threads, Vec::new, |wide: &mut Vec<f32>, (y, ((made, made_alpha), (first, weights)))| {
        wide.clear();
        let (Some(alpha), Some(made_alpha)) = (alpha, made_alpha) else {
            wide.resize(from.0 * N + 1, 0.);
            for (i, &weight) in (*first..).zip(weights) {
                for (sum, &value) in wide.iter_mut().zip(row(i)) {
                    *sum += weight * f32::from(value);
                }
            }
            for (pixel, column) in made.as_chunks_mut::<N>().0.iter_mut().zip(&columns.0) {
                let sums = across::<N, M>(wide, column);
                *pixel = std::array::from_fn(|i| to_byte(sums[i]));
            }
            return;
        };
        wide.resize(from.0 * M, 0.);
        for (i, &weight) in (*first..).zip(weights) {
            let alpha = &alpha[i * from.0..(i + 1) * from.0];
            for ((sum, value), &alpha) in wide.as_chunks_mut::<M>().0.iter_mut().zip(row(i).as_chunks::<N>().0).zip(alpha) {
                let alpha = weight * f32::from(alpha);
                for (sum, &value) in sum.iter_mut().zip(value) {
                    *sum += alpha * f32::from(value);
                }
                sum[N] += alpha;
            }
        }
        let middle = |i: usize, from: usize, to: usize| (2 * i + 1) * from / (2 * to);
        let nearest = row(middle(y, from.1, to.1)).as_chunks::<N>().0;
        let made = made.as_chunks_mut::<N>().0.iter_mut().zip(made_alpha);
        for (x, ((pixel, made_alpha), column)) in made.zip(&columns.0).enumerate() {
            let sums = across::<M, M>(wide, column);
            *made_alpha = to_byte(sums[N]);
            *pixel = if *made_alpha == 0 {
                nearest[middle(x, from.0, to.0)]
            } else {
                std::array::from_fn(|i| to_byte(sums[i] / sums[N]))
            };
        }
    });
    (made, made_alpha)
}

/// `STEP`個ずつ並ぶ画素を足し合わせる。まとめて計算できるように、次の画素の分も含む`TAKE`個ずつ読む
fn across<const STEP: usize, const TAKE: usize>(row: &[f32], (first, weights): &(usize, Vec<f32>)) -> [f32; TAKE] {
    let mut sums = [0.; TAKE];
    let pixels = row[first * STEP..].windows(TAKE).step_by(STEP);
    for (pixel, weight) in pixels.filter_map(|pixel| pixel.first_chunk::<TAKE>()).zip(weights) {
        for (sum, value) in sums.iter_mut().zip(pixel) {
            *sum += weight * value;
        }
    }
    sums
}

/// 四捨五入する。範囲の外は0か255になる（`f32::round`は、古いCPUにも合わせると関数の呼び出しになって遅い）
fn to_byte(value: f32) -> u8 {
    (value + 0.5) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_slanted_images() {
        let of = |x: [f64; 2], y: [f64; 2]| largest_stretch(Affine::new([x[0], x[1], y[0], y[1], 5., 7.]));
        assert!((of([0., 2.], [-3., 0.]) - 3.).abs() < 1e-9);
        // 軸ごとの長さはどちらも0.2だが、斜めの方向にはもっと伸びる
        assert!((72. / of([0.2, 0.], [0.16, 0.12]) - 268.33).abs() < 0.01);
    }

    #[test]
    fn keeps_flat_colors() {
        let (made, _) = resize::<3, 4>(&[10, 178, 255].repeat(97 * 41), None, (97, 41), (31, 13), 3);
        assert_eq!(made, [10, 178, 255].repeat(31 * 13));
    }

    #[test]
    fn hides_colors_of_clear_pixels() {
        // 左は赤で不透明、右は緑で透明
        let pixels = [[200, 0, 0].repeat(50), [0, 255, 0].repeat(50)].concat().repeat(20);
        let alpha = [[255; 50], [0; 50]].concat().repeat(20);
        let (made, made_alpha) = resize::<3, 4>(&pixels, Some(&alpha), (100, 20), (30, 6), 2);
        for (pixel, alpha) in made.as_chunks::<3>().0.iter().zip(&made_alpha) {
            assert!(*alpha == 0 || *pixel == [200, 0, 0], "{pixel:?} {alpha}");
        }
        assert_eq!((made_alpha[0], made_alpha[29]), (255, 0));
    }
}
