//! 画像の読み込みと、ページに貼る画像。

use crate::{pdf, document, Result};
use base64::{prelude::BASE64_STANDARD, Engine as _};
use image::codecs::jpeg::JpegDecoder;
use image::metadata::Orientation;
use image::{ColorType, DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use serde::{de::Error as _, Deserialize, Deserializer, Serialize, Serializer};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// 扱える画像の拡張子
const EXTENSIONS: [&str; 8] = ["jpg", "jpeg", "jfif", "png", "bmp", "gif", "webp", "dib"];
/// 画面に見せる絵の、長い方の画素数の上限
const SCREEN_SIZE: u32 = 2400;
/// 画像の1画素を、これより大きくは置かない（96dpi）
const POINTS_PER_PIXEL: f32 = 0.75;
/// A4（pt）
const A4: (f32, f32) = (595.0, 842.0);

/// 画像ファイルの中身。取り消しの履歴で何度も複製されるので共有する
#[derive(Clone, Default)]
pub struct Blob(Arc<Vec<u8>>);

impl PartialEq for Blob {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

impl std::fmt::Debug for Blob {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Blob({}バイト)", self.0.len())
    }
}

impl Serialize for Blob {
    fn serialize<S: Serializer>(&self, to: S) -> std::result::Result<S::Ok, S::Error> {
        to.serialize_str(&BASE64_STANDARD.encode(&*self.0))
    }
}

impl<'de> Deserialize<'de> for Blob {
    fn deserialize<D: Deserializer<'de>>(from: D) -> std::result::Result<Self, D::Error> {
        let text = String::deserialize(from)?;
        Ok(Self(Arc::new(BASE64_STANDARD.decode(text).map_err(D::Error::custom)?)))
    }
}

impl Blob {
    /// 同じ中身を共有しているかを見分ける値
    pub fn id(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    /// 画像ファイルの中身そのまま
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

/// ページに貼った画像。向きを直した画像を、x0,y0 から x1,y1 いっぱいに置く
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Picture {
    #[serde(default)]
    pub page: usize,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    /// 右に回して見せる角度（90の倍数）
    #[serde(default)]
    pub rotate: i32,
    /// JPEGかPNG
    pub data: Blob,
}

pub fn is_image(path: &Path) -> bool {
    path.extension().is_some_and(|e| EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// 読み込んだ画像
#[derive(Clone, Debug)]
pub struct Loaded {
    pub data: Blob,
    pub rotate: i32,
    /// 向きを直した後の画素数
    pub width: u32,
    pub height: u32,
}

impl Loaded {
    /// `width`×`height`（pt）に収まる大きさ。小さい画像は引き伸ばさない
    pub fn fit(&self, width: f32, height: f32) -> (f32, f32) {
        let (w, h) = (self.width.max(1) as f32, self.height.max(1) as f32);
        let scale = POINTS_PER_PIXEL.min(width / w).min(height / h);
        (w * scale, h * scale)
    }
}

pub fn read(path: &Path) -> Result<Loaded> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    from_bytes(std::fs::read(path)?).map_err(|e| format!("{name} を画像として読めません（{e}）").into())
}

fn from_bytes(data: Vec<u8>) -> Result<Loaded> {
    if image::guess_format(&data)? == ImageFormat::Jpeg {
        let mut jpeg = JpegDecoder::new(Cursor::new(&data))?;
        let (w, h) = jpeg.dimensions();
        let rotate = match jpeg.orientation()? {
            Orientation::NoTransforms => Some(0),
            Orientation::Rotate90 => Some(90),
            Orientation::Rotate180 => Some(180),
            Orientation::Rotate270 => Some(270),
            _ => None,
        };
        // CMYKのJPEGはソフトによって色が反転するので、下で作り直す
        let plain = matches!(jpeg.original_color_type(), image::ExtendedColorType::L8 | image::ExtendedColorType::Rgb8);
        if let (Some(rotate), true) = (rotate, plain) {
            let (width, height) = if rotate % 180 == 0 { (w, h) } else { (h, w) };
            return Ok(Loaded { data: Blob(Arc::new(data)), rotate, width, height });
        }
    }
    let mut decoder = ImageReader::new(Cursor::new(&data)).with_guessed_format()?.into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    let (width, height) = (image.width(), image.height());
    let as_is = image::guess_format(&data)? == ImageFormat::Png
        && orientation == Orientation::NoTransforms
        && matches!(image.color(), ColorType::L8 | ColorType::Rgb8 | ColorType::La8 | ColorType::Rgba8);
    let data = if as_is {
        data
    } else {
        let mut png = Vec::new();
        let image =
            if image.color().has_alpha() { image.into_rgba8().into() } else { DynamicImage::from(image.into_rgb8()) };
        image.write_to(&mut Cursor::new(&mut png), ImageFormat::Png)?;
        png
    };
    Ok(Loaded { data: Blob(Arc::new(data)), rotate: 0, width, height })
}

/// 画面に見せる絵。向きは直してある。透けている所は乗算済みにしない
pub fn screen(data: &Blob, rotate: i32) -> Result<document::Image> {
    let mut image = image::load_from_memory(&data.0)?;
    if image.width().max(image.height()) > SCREEN_SIZE {
        image = image.thumbnail(SCREEN_SIZE, SCREEN_SIZE);
    }
    image.apply_orientation(match rotate.rem_euclid(360) {
        90 => Orientation::Rotate90,
        180 => Orientation::Rotate180,
        270 => Orientation::Rotate270,
        _ => Orientation::NoTransforms,
    });
    let image = image.into_rgba8();
    let (width, height) = image.dimensions();
    let mut bgra = image.into_raw();
    bgra.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
    Ok(document::Image { width, height, bgra })
}

/// 画像を1枚ずつ、A4の1ページのPDFにして`dir`に置く。名前は元の画像に合わせる
pub fn to_pdf(path: &Path, dir: &Path) -> Result<PathBuf> {
    if !crate::engine::on_pdf_thread() {
        return Err("PDFは engine::run の中で作ってください".into());
    }
    let loaded = read(path)?;
    let (short, long) = A4;
    let (width, height) = if loaded.width > loaded.height { (long, short) } else { (short, long) };
    let (w, h) = loaded.fit(width, height);
    let (x, y) = ((width - w) / 2.0, (height - h) / 2.0);

    let picture =
        Picture { page: 0, x0: x, y0: y, x1: x + w, y1: y + h, rotate: loaded.rotate, data: loaded.data };
    let data = pdf::picture_page(width, height, &picture)?;
    std::fs::create_dir_all(dir)?;
    let stem = crate::workfile::stem(path);
    let names = std::iter::once(format!("{stem}.pdf")).chain((2..).map(|n| format!("{stem} {n}.pdf")));
    let out = names.map(|n| dir.join(n)).find(|p| !p.exists()).ok_or("画像を置く場所がありません")?;
    std::fs::write(&out, data)?;
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use image::{codecs::jpeg::JpegEncoder, ImageEncoder, Rgb, RgbImage};

    /// 左上だけ赤い、横長の画像
    pub fn corner(w: u32, h: u32) -> RgbImage {
        RgbImage::from_fn(w, h, |x, y| if x < w / 2 && y < h / 2 { Rgb([255, 0, 0]) } else { Rgb([0, 0, 255]) })
    }

    /// 撮った向き（EXIF）の付いたJPEG
    pub(crate) fn jpeg(image: &RgbImage, orientation: u8) -> Vec<u8> {
        let mut data = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut data, 95);
        let exif =
            [b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".as_slice(), &[orientation, 0, 0, 0, 0, 0, 0, 0]].concat();
        encoder.set_exif_metadata(exif).unwrap();
        encoder.encode_image(image).unwrap();
        data
    }

    pub fn png(image: &DynamicImage) -> Vec<u8> {
        let mut data = Vec::new();
        image.write_to(&mut Cursor::new(&mut data), ImageFormat::Png).unwrap();
        data
    }

    /// 四隅のうち赤い所（左上・右上・右下・左下）
    pub fn red(image: &document::Image, (x0, y0, x1, y1): (f32, f32, f32, f32)) -> Vec<usize> {
        let (dx, dy) = ((x1 - x0) / 4.0, (y1 - y0) / 4.0);
        let at = [(x0 + dx, y0 + dy), (x1 - dx, y0 + dy), (x1 - dx, y1 - dy), (x0 + dx, y1 - dy)];
        let pixel = |(x, y): (f32, f32)| &image.bgra[(y as usize * image.width as usize + x as usize) * 4..][..4];
        (0..4).filter(|&i| pixel(at[i])[2] > 200 && pixel(at[i])[0] < 60).collect()
    }

    /// 写真の向きは、画面でもPDFでも同じになる
    #[test]
    fn follows_the_camera_orientation() {
        crate::engine::run(|engine| {
            let dir = std::env::temp_dir().join(format!("itosiki_turned_{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            for (orientation, corner_at, upright) in
                [(1, 0, true), (6, 1, false), (3, 2, true), (8, 3, false), (2, 1, true), (5, 0, false)]
            {
                let loaded = from_bytes(jpeg(&corner(80, 40), orientation)).unwrap();
                let size = if upright { (80, 40) } else { (40, 80) };
                assert_eq!((loaded.width, loaded.height), size, "向き{orientation}");
                let shown = screen(&loaded.data, loaded.rotate).unwrap();
                assert_eq!((shown.width, shown.height), size);
                assert_eq!(red(&shown, (0., 0., size.0 as f32, size.1 as f32)), [corner_at], "向き{orientation}");

                let (w, h) = (size.0 as f32, size.1 as f32);
                let (x1, y1) = (30. + w, 50. + h);
                let picture = Picture { page: 0, x0: 30., y0: 50., x1, y1, rotate: loaded.rotate, data: loaded.data };
                let path = dir.join("a.pdf");
                std::fs::write(&path, pdf::picture_page(200., 200., &picture).unwrap()).unwrap();
                let page = engine.render(&path, 0, 72.).unwrap();
                assert_eq!(red(&page, (30., 50., x1, y1)), [corner_at], "向き{orientation}");
            }
            std::fs::remove_dir_all(&dir).unwrap();
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn turns_images_into_pages() {
        crate::engine::run(|engine| {
            let dir = std::env::temp_dir().join(format!("itosiki_topdf_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            for (name, format) in
                [("a.bmp", ImageFormat::Bmp), ("b.gif", ImageFormat::Gif), ("c.webp", ImageFormat::WebP)]
            {
                DynamicImage::from(corner(2000, 1000)).save_with_format(dir.join(name), format).unwrap();
                assert!(is_image(&dir.join(name)));
                let pdf = to_pdf(&dir.join(name), &dir.join("work")).unwrap();
                let info = engine.pages(&pdf).unwrap();
                assert_eq!((info.len(), info[0].width as i32, info[0].height as i32), (1, 842, 595), "{name}");
                let page = engine.render(&pdf, 0, 72.0).unwrap();
                assert_eq!(red(&page, (0., 87., 842., 508.)), [0], "{name}");
            }
            // 同じ名前の画像があっても上書きしない
            let again = to_pdf(&dir.join("a.bmp"), &dir.join("work")).unwrap();
            assert_eq!(again.file_name().unwrap().to_string_lossy(), "a 2.pdf");
            // 小さい画像は引き伸ばさない
            assert_eq!(from_bytes(png(&corner(100, 40).into())).unwrap().fit(595., 842.), (75., 30.));
            std::fs::write(dir.join("壊.png"), b"xx").unwrap();
            assert!(to_pdf(&dir.join("壊.png"), &dir).unwrap_err().to_string().contains("壊.png"));
            std::fs::remove_dir_all(&dir).unwrap();
            Ok(())
        })
        .unwrap();
    }
}

/// ページに貼って確かめる試験
#[cfg(test)]
mod pasted_tests {
    use super::tests::*;
    use super::*;
    use crate::edit::State;
    use image::{Rgba, RgbaImage};

    /// 回転の付いたページでも、見た目どおりに貼る
    #[test]
    fn follows_the_page_rotation() {
        crate::engine::run(|engine| {
            let dir = std::env::temp_dir().join(format!("itosiki_rotated_{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            for (orientation, corner_at, w, h) in [(1, 0, 80., 40.), (6, 1, 40., 80.), (3, 2, 80., 40.), (8, 3, 40., 80.)] {
                let loaded = from_bytes(jpeg(&corner(80, 40), orientation)).unwrap();
                for page_rotate in [0, 90, 180, 270] {
                    let path = dir.join(format!("{page_rotate}.pdf"));
                    let page = format!("/MediaBox[0 0 200 200]/Rotate {page_rotate}");
                    std::fs::write(&path, pdf::plain(&page, &[""])).unwrap();
                    let (x1, y1) = (30. + w, 50. + h);
                    let picture =
                        Picture { page: 0, x0: 30., y0: 50., x1, y1, rotate: loaded.rotate, data: loaded.data.clone() };
                    let state = State { images: vec![picture], ..Default::default() };
                    let page = engine.preview(&path, &state, 0, 72.).unwrap();
                    assert_eq!(red(&page, (30., 50., x1, y1)), [corner_at], "向き{orientation} ページ{page_rotate}");
                }
            }
            std::fs::remove_dir_all(&dir).unwrap();
            Ok(())
        })
        .unwrap();
    }

    /// 透けている画像は、下が見える
    #[test]
    fn keeps_transparency_and_survives_saving() {
        crate::engine::run(|engine| {
            let clear = RgbaImage::from_fn(40, 40, |x, _| Rgba([255, 0, 0, if x < 20 { 255 } else { 0 }]));
            let loaded = from_bytes(png(&clear.into())).unwrap();
            let dir = std::env::temp_dir().join(format!("itosiki_picture_{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("a.pdf");
            std::fs::write(&path, pdf::plain("/MediaBox[0 0 100 100]", &[""])).unwrap();
            let picture = Picture { x0: 10., y0: 10., x1: 50., y1: 50., data: loaded.data, ..Default::default() };
            let state = State { images: vec![picture], ..crate::workfile::default_state() };
            crate::workfile::save(&path, &state).unwrap();
            assert_eq!(crate::workfile::load(&path), state);
            let page = engine.preview(&path, &state, 0, 72.0).unwrap();
            let at = |x: usize, y: usize| page.bgra[(y * 100 + x) * 4..][..3].to_vec();
            assert_eq!((at(20, 30), at(40, 30)), (vec![0, 0, 255], vec![255, 255, 255]));
            std::fs::remove_dir_all(&dir).unwrap();
            Ok(())
        })
        .unwrap();
    }
}
