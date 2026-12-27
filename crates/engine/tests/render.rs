mod common;

use common::{pdf, stream};
use itosiki_engine::{Area, Document, Error, Image};

/// 200x100ptの1ページ
fn page(extra: &str, content: &str) -> Document {
    let image = stream(
        "/Type/XObject/Subtype/Image/Width 300/Height 300/BitsPerComponent 8/ColorSpace/DeviceGray/Filter/ASCIIHexDecode",
        &format!("{}{}>", "00".repeat(300 * 150), "80".repeat(300 * 150)),
    );
    let data = pdf(&[
        "<</Type/Catalog/Pages 2 0 R>>".into(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".into(),
        format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]{extra}/Contents 4 0 R/Resources<</XObject<</I 5 0 R>>>>>>"),
        stream("", content),
        image,
    ]);
    Document::from_bytes(data, None, 3).unwrap()
}

fn pixel(image: &Image, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * image.width + x) * 4) as usize;
    image.bgra[at..at + 4].try_into().unwrap()
}

#[test]
fn draws_in_the_right_place_and_color() {
    let doc = page("", "1 0 0 rg 10 60 30 20 re f");
    let image = doc.render(0, 2.).unwrap();
    assert_eq!((doc.page_count(), image.width, image.height), (1, 400, 200));
    assert_eq!(pixel(&image, 21, 41), [0, 0, 255, 255]);
    assert_eq!(pixel(&image, 78, 78), [0, 0, 255, 255]);
    assert_eq!((pixel(&image, 18, 41), pixel(&image, 21, 82)), ([255; 4], [255; 4]));
}

#[test]
fn turns_the_page() {
    let doc = page("/Rotate 90", "0 g 0 0 20 10 re f");
    let info = doc.page_info(0).unwrap();
    assert_eq!((info.width, info.height, info.rotation), (100., 200., 90));
    // 左下にあったものは、右に90度回すと左上へ来る
    let image = doc.render(0, 1.).unwrap();
    assert_eq!((pixel(&image, 5, 5), pixel(&image, 90, 190)), ([0, 0, 0, 255], [255; 4]));
}

#[test]
fn a_part_matches_the_whole() {
    let doc = page("", "0.3 w 3 3 m 190 95 l S 0 0 1 RG 5 w 10 90 m 180 8 l S q 80 0 0 80 60 10 cm /I Do Q");
    let whole = doc.render(0, 3.).unwrap();
    let area = Area { x: 150, y: 70, width: 300, height: 170 };
    let part = doc.render_area(0, 3., area).unwrap();
    let far = (0..170).flat_map(|y| (0..300).map(move |x| (x, y))).filter(|&(x, y)| {
        let (a, b) = (pixel(&part, x, y), pixel(&whole, x + 150, y + 70));
        a.iter().zip(b).any(|(a, b)| a.abs_diff(b) > 2)
    });
    assert_eq!(far.count(), 0);
    let outside = Area { x: -10, y: 290, width: 50, height: 50 };
    let edge = doc.render_area(0, 3., outside).unwrap();
    assert_eq!((edge.width, edge.height), (40, 10));
    assert_eq!(doc.render_area(0, 3., Area { x: 600, ..outside }), Err(Error::EmptyArea));
}

#[test]
fn thin_lines_get_lighter() {
    let dark = |width: f32| {
        let doc = page("", &format!("{width} w 0 50.5 m 200 50.5 l S"));
        let image = doc.render(0, 1.).unwrap();
        (0..100).map(|y| 255 - i32::from(pixel(&image, 100, y)[0])).sum::<i32>()
    };
    assert!(dark(1.) > 250);
    assert!((dark(0.5) - 128).abs() < 8, "{}", dark(0.5));
    // いくら細くても消えない
    assert!((dark(0.) - 51).abs() < 8, "{}", dark(0.));
}

/// 控えから描いても、倍率を変えても、画像は同じ場所に同じ色で出る
#[test]
fn keeps_images_correct_at_every_scale() {
    let doc = page("", "q 80 0 0 80 60 10 cm /I Do Q");
    for scale in [1., 1., 6., 2., 1.] {
        let image = doc.render(0, scale).unwrap();
        let at = |x: f32, y: f32| pixel(&image, (x * scale) as u32, (y * scale) as u32);
        assert_eq!((at(70., 20.), at(70., 80.)), ([0, 0, 0, 255], [128, 128, 128, 255]), "{scale}");
        assert_eq!((at(50., 20.), at(145., 80.)), ([255; 4], [255; 4]), "{scale}");
    }
}

#[test]
fn reports_what_went_wrong() {
    let open = |data: &[u8]| Document::from_bytes(data.to_vec(), None, 1).map(|_| ());
    assert_eq!(open(b"not a pdf"), Err(Error::NotPdf));
    assert_eq!(open(b""), Err(Error::NotPdf));
    assert_eq!(page("", "").render(1, 1.), Err(Error::NoSuchPage));
}

#[test]
fn fractional_rectangles_match_across_bands() {
    let mut content = String::from("0 g 20 20 40 40 re f\n");
    for i in 0..4000 {
        content += &format!("{} {} 4 2 re f\n", 100 + i * 13 % 580, 100 + i * 17 % 870);
    }
    let data = pdf(&[
        "<</Type/Catalog/Pages 2 0 R>>".into(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".into(),
        "<</Type/Page/Parent 2 0 R/MediaBox[0 0 720 1000]/Contents 4 0 R/Resources<<>>>>".into(),
        stream("", &content),
    ]);
    let doc = Document::from_bytes(data, None, 8).unwrap();
    for (scale, w, h) in [(0.9, 648, 900), (1., 720, 1000)] {
        let one = doc.render_with(0, scale, 1).unwrap();
        assert_eq!((one.width, one.height, one.bgra.len()), (w, h, (w * h * 4) as usize));
        assert_eq!(pixel(&one, 35, h - 35), [0, 0, 0, 255]);
        assert_eq!(pixel(&one, 0, 0), [255; 4]);
        for n in [2, 4, 6, 8] {
            for _ in 0..2 {
                let image = doc.render_with(0, scale, n).unwrap();
                assert_eq!((image.width, image.height, image.bgra.len()), (w, h, one.bgra.len()));
                let diff = image.bgra.iter().zip(&one.bgra[..]).position(|(a, b)| a != b);
                assert_eq!(diff, None, "scale={scale}, threads={n}, first differing byte");
            }
        }
    }
}
