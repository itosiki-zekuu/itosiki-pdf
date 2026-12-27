//! 画像を縮めて保存する試験。

use super::*;
use crate::document::Image;
use crate::engine::{self, Engine};
use image::{DynamicImage, Rgb, RgbImage, Rgba, RgbaImage};
use std::path::PathBuf;

/// 写真らしい、なめらかな濃淡に細かい模様を重ねた画像
fn photo(w: u32, h: u32) -> RgbImage {
    RgbImage::from_fn(w, h, |x, y| {
        let grain = (x.wrapping_mul(7919) ^ y.wrapping_mul(104_729)) % 13;
        Rgb([(x * 200 / w + grain) as u8, (y * 200 / h + grain) as u8, 120])
    })
}

struct Sheet {
    dir: PathBuf,
    state: State,
}

impl Sheet {
    /// 白い2ページ
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("itosiki_pure_shrink_{name}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = [Source::from_bytes(one_page("/MediaBox[0 0 600 600]", "")).unwrap()];
        let pages = [(); 2].map(|()| Pick { source: 0, page: 0, rotate: 0 });
        std::fs::write(dir.join("a.pdf"), itosiki_engine::combine(&source, &pages, None).unwrap()).unwrap();
        Self { dir, state: State::default() }
    }

    fn put(&mut self, page: usize, file: &Path, width: f32) {
        let image = crate::picture::read(file).unwrap();
        let height = width * image.height as f32 / image.width as f32;
        let (rotate, data) = (image.rotate, image.data);
        self.state.images.push(Picture { page, x1: width, y1: height, rotate, data, ..Default::default() });
    }

    /// 保存した結果と、中の画像の（幅・高さ・圧縮方法）
    fn save(&self, engine: &mut Engine, compact: bool) -> (Shrunk, Vec<(u32, u32, String)>, Image) {
        let out = self.dir.join("b.pdf");
        let shrunk = engine.export(&self.dir.join("a.pdf"), &self.state, None, &out, compact).unwrap();
        (shrunk, images(&std::fs::read(&out).unwrap()), engine.render(&out, 0, 72.).unwrap())
    }

    /// 今の編集を済ませたPDFを、元のPDFにする
    fn settle(&mut self, engine: &mut Engine) {
        self.save(engine, false);
        std::fs::rename(self.dir.join("b.pdf"), self.dir.join("a.pdf")).unwrap();
        self.state = State::default();
    }
}

fn images(pdf: &[u8]) -> Vec<(u32, u32, String)> {
    let text = String::from_utf8_lossy(pdf);
    let value = |dict: &str, key: &str| {
        let (_, value) = dict.split_once(key).unwrap();
        value.trim_start_matches([' ', '/']).split(['/', '>', ' ', '\n']).next().unwrap().to_owned()
    };
    let dicts = text.split(" obj").filter_map(|object| object.split("stream").next());
    let dicts = dicts.filter(|dict| dict.contains("/Image") && dict.contains("/Width"));
    let read = |dict| {
        let size = |key| value(dict, key).parse().unwrap();
        (size("/Width"), size("/Height"), value(dict, "/Filter"))
    };
    let mut images: Vec<_> = dicts.map(read).collect();
    images.sort();
    images
}

fn difference(a: &Image, b: &Image) -> f64 {
    assert_eq!(a.bgra.len(), b.bgra.len());
    a.bgra.iter().zip(&b.bgra).map(|(a, b)| f64::from(a.abs_diff(*b))).sum::<f64>() / a.bgra.len() as f64
}

#[test]
fn shrinks_only_what_is_too_fine() {
    engine::run(|e| {
        let mut sheet = Sheet::new("fine");
        let (big, fit) = (sheet.dir.join("big.jpg"), sheet.dir.join("fit.jpg"));
        photo(1600, 1200).save(&big).unwrap();
        photo(800, 600).save(&fit).unwrap();
        sheet.put(0, &big, 144.);
        sheet.put(1, &fit, 200.);
        let (none, plain, before) = sheet.save(e, false);
        assert_eq!((none, plain.len()), (Shrunk::default(), 2));
        let expected = [(500, 375, "DCTDecode".into()), (800, 600, "DCTDecode".into())];
        let check = |(shrunk, images, after): (Shrunk, Vec<_>, Image)| {
            assert_eq!(images, expected);
            assert!(shrunk.images == 1 && shrunk.saved > 100_000, "{shrunk:?}");
            assert!(difference(&before, &after) < 1., "{}", difference(&before, &after));
        };
        check(sheet.save(e, true));

        // 元のPDFにある画像も、編集していなくても縮める
        let added = std::mem::take(&mut sheet.state.images);
        sheet.state.images = added.clone();
        sheet.settle(e);
        check(sheet.save(e, true));

        // 別のページで大きく使っていたら、そちらに合わせる。同じ画像は1つにまとまる
        let mut sheet = Sheet::new("fine_large");
        sheet.state.images = added;
        let mut large = sheet.state.images[0].clone();
        (large.page, large.x1, large.y1) = (1, 360., 270.);
        sheet.state.images.push(large);
        for _ in 0..2 {
            let (_, images, _) = sheet.save(e, true);
            assert_eq!(images, [(800, 600, "DCTDecode".into()), (1250, 938, "DCTDecode".into())]);
            sheet.settle(e);
        }
        for name in ["fine", "fine_large"] {
            std::fs::remove_dir_all(Sheet::new(name).dir).unwrap();
        }
        Ok(())
    })
    .unwrap();
}

/// 図や画面の写しはにじませない。透けている所も残る
#[test]
fn keeps_drawings_sharp_and_transparent() {
    engine::run(|e| {
        let mut sheet = Sheet::new("sharp");
        let path = sheet.dir.join("a.png");
        let line = |x: u32, y: u32| (x / 20 + y / 20).is_multiple_of(2);
        let image = RgbaImage::from_fn(1600, 1600, |x, y| match (x < 800, line(x, y)) {
            (true, true) => Rgba([0, 0, 0, 255]),
            (true, false) => Rgba([255, 200, 0, 255]),
            _ => Rgba([200, 0, 0, (y / 8) as u8]),
        });
        DynamicImage::from(image).save(&path).unwrap();
        sheet.put(0, &path, 144.);
        let (_, _, before) = sheet.save(e, false);
        for _ in 0..2 {
            let (shrunk, images, after) = sheet.save(e, true);
            assert_eq!(images, [(500, 500, "FlateDecode".into()), (500, 500, "FlateDecode".into())]);
            assert_eq!(shrunk.images, 1);
            assert!(difference(&before, &after) < 1., "{}", difference(&before, &after));
            sheet.settle(e);
        }
        std::fs::remove_dir_all(&sheet.dir).unwrap();
        Ok(())
    })
    .unwrap();
}

/// 一部を消した写真は、消す前の画素を残さず、JPEGに戻す
#[test]
fn erased_photos_stay_small() {
    engine::run(|e| {
        let mut sheet = Sheet::new("erased");
        let path = sheet.dir.join("a.jpg");
        photo(800, 600).save(&path).unwrap();
        for (width, size) in [(200., (800, 600)), (144., (500, 375))] {
            sheet.put(0, &path, width);
            sheet.settle(e);
            let region = Region { x0: 40., y0: 30., x1: 90., y1: 70., mode: Mode::Erase, ..Default::default() };
            sheet.state.regions.push(region);
            let (_, _, before) = sheet.save(e, false);
            let (shrunk, images, after) = sheet.save(e, true);
            assert_eq!(shrunk.images, usize::from(size.0 < 800));
            assert_eq!(images, [(size.0, size.1, "DCTDecode".into())]);
            assert!(difference(&before, &after) < 1., "{}", difference(&before, &after));
            let inside = |x: usize, y: usize| after.bgra[(y * after.width as usize + x) * 4];
            assert!((33..67).all(|y| (43..87).all(|x| inside(x, y) > 250)));
            sheet = Sheet::new("erased");
        }
        std::fs::remove_dir_all(&sheet.dir).unwrap();
        Ok(())
    })
    .unwrap();
}

#[test]
fn copies_a_picture_as_fine_as_the_original() {
    let mut sheet = Sheet::new("copy");
    let (file, original) = (sheet.dir.join("p.png"), photo(400, 300));
    original.save(&file).unwrap();
    sheet.put(0, &file, 100.);
    engine::run(move |e| {
        sheet.settle(e);
        let view = e.view(&sheet.dir.join("a.pdf"), 0)?;
        let found = view.figures()?;
        assert_eq!((found.len(), found[0].area), (1, [0., 0., 100., 75.]));
        let copy = image::load_from_memory(&view.picture(&found[0])?)?.to_rgb8();
        assert_eq!(copy.dimensions(), (400, 300));
        let apart = copy.iter().zip(original.iter()).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(apart.unwrap() <= 2, "{apart:?}");
        assert!(e.view(&sheet.dir.join("a.pdf"), 1)?.figures()?.is_empty());
        Ok(())
    })
    .unwrap();
}
