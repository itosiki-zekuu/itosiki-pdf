//! 画像の埋め込み。

use crate::canvas::{Canvas, Rect};
use crate::picture::Picture;
use crate::Result;
use image::codecs::jpeg::{JpegDecoder, JpegEncoder};
use image::{ColorType, ExtendedColorType, ImageDecoder, ImageFormat};
use itosiki_engine::object::{Dict, Id, Object};
use itosiki_engine::{Jpeg, Output, Pixels};
use std::io::Cursor;

/// 縮めた写真の画質
const QUALITY: u8 = 85;

pub const JPEG: Jpeg = Jpeg { read: read_jpeg, write: write_jpeg };

/// 画像を1枚貼っただけの、1ページのPDF
pub fn page(width: f32, height: f32, picture: &Picture) -> Result<Vec<u8>> {
    let mut out = Output::default();
    let image = embed(picture.data.bytes(), &mut out)?;
    let mut canvas = Canvas::new([1., 0., 0., -1., 0., height]);
    canvas.image(Rect::new(picture.x0, picture.y0, picture.x1, picture.y1), picture.rotate, "I");
    let content = out.add(Object::Stream(Dict::default(), canvas.ops.into_bytes().into()));
    let resources = Dict::new([("XObject", Object::Dict(Dict::new([("I", Object::Ref(image))])))]);
    let page = out.add(Object::Dict(Dict::new([
        ("Type", Object::name("Page")),
        ("MediaBox", Object::numbers([0., 0., width.into(), height.into()])),
        ("Resources", Object::Dict(resources)),
        ("Contents", Object::Ref(content)),
    ])));
    Ok(out.finish(&[page], Dict::default()))
}

/// JPEGは元のデータのまま入れる
pub fn embed<'a>(data: &'a [u8], out: &mut Output<'a>) -> Result<Id> {
    if image::guess_format(data)? == ImageFormat::Jpeg {
        let jpeg = JpegDecoder::new(Cursor::new(data))?;
        let mut dict = header(jpeg.dimensions(), jpeg.color_type() == ColorType::L8);
        dict.set("Filter", Object::name("DCTDecode"));
        return Ok(out.add(Object::Stream(dict, data.into())));
    }
    let image = image::load_from_memory(data)?;
    let size = (image.width(), image.height());
    let mask = image.color().has_alpha().then(|| {
        let alpha: Vec<u8> = image.to_rgba8().pixels().map(|p| p[3]).collect();
        out.add(Object::Stream(header(size, true), alpha.into()))
    });
    let gray = !image.color().has_color();
    let pixels = if gray { image.into_luma8().into_raw() } else { image.into_rgb8().into_raw() };
    let mut dict = header(size, gray);
    if let Some(mask) = mask {
        dict.set("SMask", Object::Ref(mask));
    }
    Ok(out.add(Object::Stream(dict, pixels.into())))
}

fn read_jpeg(data: &[u8]) -> Option<Pixels> {
    let jpeg = JpegDecoder::new(Cursor::new(data)).ok()?;
    let channels = match jpeg.color_type() {
        ColorType::L8 => 1,
        ColorType::Rgb8 => 3,
        _ => return None,
    };
    let (width, height) = jpeg.dimensions();
    let mut data = vec![0; usize::try_from(jpeg.total_bytes()).ok()?];
    jpeg.read_image(&mut data).ok()?;
    Some(Pixels { width, height, channels, data })
}

fn write_jpeg(pixels: &Pixels) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let color = if pixels.channels == 1 { ExtendedColorType::L8 } else { ExtendedColorType::Rgb8 };
    JpegEncoder::new_with_quality(&mut out, QUALITY).encode(&pixels.data, pixels.width, pixels.height, color).ok()?;
    Some(out)
}

fn header((width, height): (u32, u32), gray: bool) -> Dict<'static> {
    Dict::new([
        ("Type", Object::name("XObject")),
        ("Subtype", Object::name("Image")),
        ("Width", Object::Int(width.into())),
        ("Height", Object::Int(height.into())),
        ("BitsPerComponent", Object::Int(8)),
        ("ColorSpace", Object::name(if gray { "DeviceGray" } else { "DeviceRGB" })),
    ])
}
