//! 画像のうち、範囲に入った画素を白くする。上から白を重ねるのではなく、元の画素の値を残さない。

use crate::combine::{File, Map};
use crate::object::{Dict, Object};
use crate::write::Output;
use hayro::hayro_syntax::object::stream::{ImageColorSpace, ImageDecodeParams};
use hayro::hayro_syntax::object::{self as read, MaybeRef};
use hayro::kurbo::Point;
use std::ops::Range;

/// 展開した画像の大きさの上限（バイト）
const MAX_SIZE: usize = 1 << 30;
/// 画像の辞書から、画素の並びと関係なくそのまま写すもの
const KEPT: [&str; 6] = ["Interpolate", "Intent", "OC", "StructParent", "Matte", "Name"];

/// 色の成分の数と、白（マスクなら、そこを塗らないこと）を表す値
enum White {
    /// どの成分も同じ値
    Flat(usize, f64),
    Lab,
    /// 色の表の、一番白い番号
    Index(usize),
}

pub(crate) struct Blanker<'e, 'a, 'b> {
    pub file: &'e mut File<'a>,
    pub map: &'e mut Map,
    pub out: &'e mut Output<'a>,
    pub resources: &'e read::Dict<'b>,
    /// 白くする所。画像全体を、左上が原点の1×1として表した凸多角形
    pub areas: &'e [Vec<Point>],
}

#[derive(Clone, Copy, PartialEq)]
enum Role {
    Picture,
    /// 透明度（SMask）
    Alpha,
    /// 塗る所を1ビットで表したもの（ImageMaskとMask）
    Stencil,
}

impl<'b> Blanker<'_, '_, 'b> {
    /// 白くした画像。確実にできなければ無し
    pub fn blank(&mut self, image: &read::Stream<'b>) -> Option<Object<'static>> {
        let stencil = flag(image.dict(), "ImageMask", "IM");
        self.convert(image, if stencil { Role::Stencil } else { Role::Picture })
    }

    fn convert(&mut self, image: &read::Stream<'b>, role: Role) -> Option<Object<'static>> {
        let from = image.dict();
        let size = |key, short| from.get::<u32>(key).or_else(|| from.get::<u32>(short));
        let (width, height) = (size("Width", "W")?, size("Height", "H")?);
        let written_bits = if role == Role::Stencil { Some(1) } else { size("BitsPerComponent", "BPC") };
        let space = match role {
            Role::Stencil => None,
            _ => self.color_space(from),
        };
        let mut white = match (role, &space) {
            (Role::Stencil, _) => Some(White::Flat(1, 1.)),
            (_, Some(space)) => Some(self.white(space)?),
            _ => None,
        };
        let count = |white: &White| match white {
            White::Flat(count, _) => *count,
            White::Lab => 3,
            White::Index(_) => 1,
        };
        // 1ビットの画像は、番号の並びとして読むと、元のビットのまま得られる
        let raw = written_bits == Some(1) || matches!(white, Some(White::Index(_)));
        let params = ImageDecodeParams {
            is_indexed: raw,
            bpc: written_bits.and_then(|b| u8::try_from(b).ok()),
            num_components: white.as_ref().and_then(|w| u8::try_from(count(w)).ok()),
            target_dimension: None,
            width,
            height,
        };
        let decoded = image.decoded_image(&params).ok()?;
        let (mut width, mut height, mut bits) = (width, height, written_bits.unwrap_or(8));
        let mut alpha = None;
        let mut found = None;
        if let Some(info) = decoded.image_data {
            (width, height, bits) = (info.width, info.height, info.bits_per_component.into());
            alpha = info.alpha;
            found = info.color_space;
        }
        let found = found.map(|space| match space {
            ImageColorSpace::Gray => ("DeviceGray", 1, 1.),
            ImageColorSpace::Rgb => ("DeviceRGB", 3, 1.),
            ImageColorSpace::Cmyk => ("DeviceCMYK", 4, 0.),
            ImageColorSpace::Unknown(n) => ("", usize::from(n), 1.),
        });
        if let (Some(white), Some((_, n, _))) = (&white, found) {
            if count(white) != n {
                return None;
            }
        }
        // 色空間が書かれていないJPEG 2000は、画像の中に書かれている
        let mut implied = None;
        if white.is_none() {
            let (name, n, value) = found.unwrap_or(("DeviceGray", 1, 1.));
            if name.is_empty() {
                return None;
            }
            implied = Some(name);
            white = Some(White::Flat(n, value));
        }
        let white = white?;
        let count = count(&white);
        if ![1, 2, 4, 8, 16].contains(&bits) || width == 0 || height == 0 {
            return None;
        }

        let decode = from.get::<read::Array>("Decode").or_else(|| from.get::<read::Array>("D"));
        let decode: Option<Vec<f64>> = decode.map(|d| d.iter::<f64>().collect());
        if decode.as_ref().is_some_and(|d| d.len() < count * 2) {
            return None;
        }
        let most = f64::from((1u32 << bits) - 1);
        let samples: Vec<u16> = (0..count)
            .map(|i| {
                let (value, default) = match white {
                    White::Flat(..) if role == Role::Alpha => (0., [0., 1.]),
                    White::Flat(_, value) => (value, [0., 1.]),
                    White::Lab if i == 0 => (100., [0., 100.]),
                    // 色味の無い0は、範囲の書き方によって位置が違う
                    White::Lab => (0., self.lab_range(space.as_ref(), i - 1)),
                    White::Index(index) => (index as f64, [0., most]),
                };
                let [low, high] = decode.as_ref().map_or(default, |d| [d[i * 2], d[i * 2 + 1]]);
                let sample = if high == low { 0. } else { (value - low) / (high - low) * most };
                sample.round().clamp(0., most) as u16
            })
            .collect();

        let row = (width as usize).checked_mul(count * bits as usize)?.div_ceil(8);
        let total = row.checked_mul(height as usize).filter(|&t| t <= MAX_SIZE)?;
        let mut data = decoded.data.into_owned();
        data.resize(total, 0);
        for (y, columns) in self.pixels(width, height) {
            let line = &mut data[y * row..][..row];
            for i in columns.start * count..columns.end * count {
                put(line, i, bits as usize, samples[i % count]);
            }
        }

        let mut to = Dict::new([
            ("Type", Object::name("XObject")),
            ("Subtype", Object::name("Image")),
            ("Width", Object::Int(width.into())),
            ("Height", Object::Int(height.into())),
            ("BitsPerComponent", Object::Int(bits.into())),
        ]);
        if role == Role::Stencil {
            to.set("ImageMask", Object::Bool(true));
        } else if let Some(name) = implied {
            to.set("ColorSpace", Object::name(name));
        } else if let Some(space) = space {
            let space = self.copy(MaybeRef::NotRef(space));
            to.set("ColorSpace", full_name(space));
        }
        if let Some(decode) = decode {
            to.set("Decode", Object::numbers(decode));
        }
        for key in KEPT {
            let value = from.get_raw::<read::Object>(key).or_else(|| from.get_raw("I").filter(|_| key == "Interpolate"));
            if let Some(value) = value {
                to.set(key, self.copy(value));
            }
        }
        if role == Role::Picture {
            self.masks(from, alpha, [width, height], bits == written_bits.unwrap_or(8), &mut to)?;
        }
        Some(Object::Stream(to, data.into()))
    }

    /// 中身に直接書かれた画像は、書き直しが済むと元のデータが無くなる
    fn copy(&mut self, value: MaybeRef<read::Object<'b>>) -> Object<'static> {
        self.file.copy(value, self.map, self.out).into_owned()
    }

    /// 透明度などを、同じ所を透明にして`to`に付ける
    fn masks(
        &mut self,
        from: &read::Dict<'b>,
        alpha: Option<Vec<u8>>,
        [width, height]: [u32; 2],
        same_bits: bool,
        to: &mut Dict<'static>,
    ) -> Option<()> {
        match from.get::<u32>("SMaskInData").unwrap_or(0) {
            0 => {}
            1 => {
                let mut data = alpha?;
                data.resize(width as usize * height as usize, 0);
                for (y, columns) in self.pixels(width, height) {
                    data[y * width as usize..][columns].fill(0);
                }
                let mask = Dict::new([
                    ("Type", Object::name("XObject")),
                    ("Subtype", Object::name("Image")),
                    ("Width", Object::Int(width.into())),
                    ("Height", Object::Int(height.into())),
                    ("BitsPerComponent", Object::Int(8)),
                    ("ColorSpace", Object::name("DeviceGray")),
                ]);
                to.set("SMask", Object::Ref(self.out.add(Object::Stream(mask, data.into()))));
                return Some(());
            }
            _ => return None,
        }
        for (key, role) in [("SMask", Role::Alpha), ("Mask", Role::Stencil)] {
            match from.get::<read::Object>(key) {
                Some(read::Object::Stream(mask)) => {
                    let mask = self.convert(&mask, role)?;
                    to.set(key, Object::Ref(self.out.add(mask)));
                }
                // 透明とみなす色
                Some(read::Object::Array(colors)) if key == "Mask" => {
                    if !same_bits {
                        return None;
                    }
                    let colors = MaybeRef::NotRef(read::Object::Array(colors));
                    to.set(key, self.copy(colors));
                }
                _ => {}
            }
        }
        Some(())
    }

    /// 略した名前や、資源に登録した名前を、元の色空間に直す
    fn color_space(&self, from: &read::Dict<'b>) -> Option<read::Object<'b>> {
        let space = from.get::<read::Object>("ColorSpace").or_else(|| from.get("CS"))?;
        let read::Object::Name(name) = &space else { return Some(space) };
        let own = self.resources.get::<read::Dict>("ColorSpace").and_then(|s| s.get::<read::Object>(&**name));
        Some(own.unwrap_or(space))
    }

    fn white(&self, space: &read::Object<'b>) -> Option<White> {
        let (name, list) = match space {
            read::Object::Name(name) => (name.clone(), None),
            read::Object::Array(list) => (list.iter::<read::Object>().next()?.into_name()?, Some(list)),
            _ => return None,
        };
        let item = |i: usize| list?.iter::<read::Object>().nth(i);
        Some(match &*name {
            b"DeviceGray" | b"G" | b"CalGray" => White::Flat(1, 1.),
            b"DeviceRGB" | b"RGB" | b"CalRGB" => White::Flat(3, 1.),
            b"DeviceCMYK" | b"CMYK" => White::Flat(4, 0.),
            b"ICCBased" => match item(1)?.into_stream()?.dict().get::<u32>("N")? {
                n @ (1 | 3) => White::Flat(n as usize, 1.),
                4 => White::Flat(4, 0.),
                _ => return None,
            },
            b"Separation" => White::Flat(1, 0.),
            b"DeviceN" => White::Flat(item(1)?.into_array()?.raw_iter().count(), 0.),
            b"Lab" => White::Lab,
            b"Indexed" | b"I" => {
                let base = match item(1)? {
                    read::Object::Name(name) => {
                        let own = self.resources.get::<read::Dict>("ColorSpace");
                        own.and_then(|s| s.get::<read::Object>(&*name)).unwrap_or(read::Object::Name(name))
                    }
                    base => base,
                };
                let table = match item(3)? {
                    read::Object::String(table) => table.as_bytes().to_vec(),
                    read::Object::Stream(table) => table.decoded_data().ok()?.into_owned(),
                    _ => return None,
                };
                let last = usize::try_from(item(2)?.into_number()?.as_i64()).ok()?.min(255);
                let base = self.white(&base)?;
                let size = match base {
                    White::Flat(count, _) => count,
                    White::Lab => 3,
                    White::Index(_) => return None,
                };
                let brightness = |color: &[u8]| {
                    let sum = color.iter().map(|&v| i32::from(v)).sum::<i32>();
                    match base {
                        White::Lab => color[0].into(),
                        White::Flat(_, 0.) => -sum,
                        _ => sum,
                    }
                };
                let colors = table.chunks_exact(size.max(1)).take(last + 1).enumerate();
                White::Index(colors.max_by_key(|(_, c)| brightness(c))?.0)
            }
            _ => return None,
        })
    }

    fn lab_range(&self, space: Option<&read::Object<'b>>, axis: usize) -> [f64; 2] {
        let range = space.and_then(|s| match s {
            read::Object::Array(list) => list.iter::<read::Object>().nth(1)?.into_dict()?.get::<read::Array>("Range"),
            _ => None,
        });
        let range: Vec<f64> = range.iter().flat_map(|r| r.iter::<f64>()).collect();
        range.get(axis * 2..axis * 2 + 2).map_or([-100., 100.], |r| [r[0], r[1]])
    }

    /// 白くする画素。範囲に少しでもかかれば含む
    fn pixels(&self, width: u32, height: u32) -> Vec<(usize, Range<usize>)> {
        self.areas.iter().flat_map(|area| pixels(area, width, height)).collect()
    }
}

/// 1×1に対する凸多角形が、`width`×`height`に分けた升目のどれと、面積のある重なりを持つか
fn pixels(area: &[Point], width: u32, height: u32) -> Vec<(usize, Range<usize>)> {
    let points: Vec<Point> =
        area.iter().map(|p| Point::new(p.x * f64::from(width), p.y * f64::from(height))).collect();
    let top = points.iter().map(|p| p.y).fold(f64::INFINITY, f64::min).max(0.);
    let bottom = points.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max).min(height.into());
    let mut out = Vec::new();
    for y in top.floor() as usize..bottom.ceil() as usize {
        // この行の高さの帯で切り取った形の、左右の端
        let (above, below) = (y as f64, y as f64 + 1.);
        let (mut left, mut right) = (f64::INFINITY, f64::NEG_INFINITY);
        for (i, a) in points.iter().enumerate() {
            let b = points[(i + 1) % points.len()];
            let (a, b) = if a.y <= b.y { (*a, b) } else { (b, *a) };
            if b.y < above || a.y > below {
                continue;
            }
            for at in [above.max(a.y), below.min(b.y)] {
                let xs = if a.y == b.y { [a.x, b.x] } else { [a.x + (b.x - a.x) * ((at - a.y) / (b.y - a.y)); 2] };
                for x in xs {
                    (left, right) = (left.min(x), right.max(x));
                }
            }
        }
        let (left, right) = (left.max(0.), right.min(width.into()));
        if left < right {
            out.push((y, left.floor() as usize..right.ceil() as usize));
        }
    }
    out
}

/// `i`番目の値を書く
fn put(line: &mut [u8], i: usize, bits: usize, value: u16) {
    match bits {
        16 => line[i * 2..i * 2 + 2].copy_from_slice(&value.to_be_bytes()),
        8 => line[i] = value as u8,
        _ => {
            let shift = 8 - bits - i * bits % 8;
            let mask = ((1u8 << bits) - 1) << shift;
            let byte = &mut line[i * bits / 8];
            *byte = *byte & !mask | (value as u8) << shift;
        }
    }
}

/// 中身に直接書かれた画像でだけ使える、色空間の略した名前を直す
fn full_name(space: Object) -> Object {
    match space {
        Object::Name(name) => Object::name(match &*name {
            b"G" => "DeviceGray",
            b"RGB" => "DeviceRGB",
            b"CMYK" => "DeviceCMYK",
            b"I" => "Indexed",
            _ => return Object::Name(name),
        }),
        Object::Array(mut items) => {
            for item in items.iter_mut().take(2) {
                *item = full_name(std::mem::replace(item, Object::Null));
            }
            Object::Array(items)
        }
        space => space,
    }
}

fn flag(dict: &read::Dict, key: &str, short: &str) -> bool {
    dict.get::<bool>(key).or_else(|| dict.get(short)).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(points: &[(f64, f64)], width: u32, height: u32) -> Vec<(usize, Range<usize>)> {
        let to_unit = |&(x, y): &(f64, f64)| Point::new(x / f64::from(width), y / f64::from(height));
        pixels(&points.iter().map(to_unit).collect::<Vec<_>>(), width, height)
    }

    #[test]
    fn every_pixel_the_area_covers() {
        assert_eq!(cells(&[(1., 1.), (2., 1.), (2., 2.), (1., 2.)], 4, 4), [(1, 1..2)]);
        // ごくわずかにかかった画素も含む
        assert_eq!(cells(&[(0.999_999_8, 1.2), (1.5, 1.2), (1.5, 1.8), (0.999_999_8, 1.8)], 4, 4), [(1, 0..2)]);
        // 斜めの範囲は、行ごとに幅が違う
        assert_eq!(cells(&[(2., 0.), (4., 2.), (2., 4.), (0., 2.)], 4, 4), [(0, 1..3), (1, 0..4), (2, 0..4), (3, 1..3)]);
        assert_eq!(cells(&[(-5., -5.), (9., -5.), (9., 1.), (-5., 1.)], 4, 4), [(0, 0..4)]);
        assert_eq!(cells(&[(5., 0.), (9., 0.), (9., 4.), (5., 4.)], 4, 4), []);
    }

    #[test]
    fn writes_values_of_every_width() {
        let mut line = [0xff; 4];
        put(&mut line, 1, 1, 0);
        put(&mut line, 5, 2, 1);
        put(&mut line, 4, 4, 0);
        put(&mut line, 3, 8, 7);
        assert_eq!(line, [0b1011_1111, 0b1101_1111, 0x0f, 7]);
        put(&mut line, 1, 16, 0x1234);
        assert_eq!(line[2..], [0x12, 0x34]);
    }
}
