mod common;
#[path = "common/font.rs"]
mod font;

use common::{pdf, stream};
use itosiki_engine::{Document, FindFont, FontData, FontQuery};
use std::sync::{Arc, Mutex};

/// 埋め込みなしの和文で「。」を1つ書いた100x100ptのページ
fn page(name: &str, cmap: &str, find_font: FindFont) -> Document {
    let data = pdf(&[
        "<</Type/Catalog/Pages 2 0 R>>".into(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".into(),
        "<</Type/Page/Parent 2 0 R/MediaBox[0 0 100 100]/Contents 4 0 R/Resources<</Font<</F 5 0 R>>>>>>".into(),
        stream("", "BT /F 50 Tf 50 50 Td <3002> Tj ET"),
        format!(
            "<</Type/Font/Subtype/Type0/BaseFont/{name}/Encoding/{cmap}/DescendantFonts[<</Type/Font/Subtype/CIDFontType2\
             /BaseFont/{name}/CIDSystemInfo<</Registry(Adobe)/Ordering(Japan1)/Supplement 6>>/DW 1000\
             /FontDescriptor<</Type/FontDescriptor/FontName/{name}/Flags 5>>>>]>>"
        ),
    ]);
    Document::from_bytes(data, Some(find_font), 1).unwrap()
}

/// 塗られた範囲 [左, 上, 右, 下]（pt）
fn painted(cmap: &str, gsub: bool) -> [u32; 4] {
    let data: FontData = Arc::new(font::full_stop(gsub));
    let image = page("Test", cmap, Arc::new(move |_| Some((data.clone(), 0)))).render(0, 1.).unwrap();
    let dark = |i: &u32| image.bgra[*i as usize * 4] < 128;
    let at: Vec<_> = (0..image.width * image.height).filter(dark).map(|i| (i % image.width, i / image.width)).collect();
    let (x, y) = (at.iter().map(|p| p.0), at.iter().map(|p| p.1));
    [x.clone().min().unwrap(), y.clone().min().unwrap(), x.max().unwrap() + 1, y.max().unwrap() + 1]
}

#[test]
fn uses_vertical_forms_only_in_vertical_text() {
    for gsub in [true, false] {
        assert_eq!(painted("UniJIS-UTF16-H", gsub), [50, 30, 70, 50], "GSUB {gsub}");
        // 縦書きの原点は字の上端の中央（左から500、上へ880）
        assert_eq!(painted("UniJIS-UTF16-V", gsub), [55, 44, 75, 64], "GSUB {gsub}");
    }
}

#[test]
fn passes_names_that_are_not_utf8() {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let find: FindFont = Arc::new(move |query| {
        if let FontQuery::Fallback(f) = query {
            log.lock().unwrap().push((f.raw_name.clone(), f.is_fixed_pitch));
        }
        None
    });
    // Shift_JISの「ＭＳ 明朝」
    page("#82l#82r#20#96#be#92#a9", "UniJIS-UTF16-H", find.clone()).render(0, 1.).unwrap();
    page("ABCDEF+Test", "UniJIS-UTF16-H", find).render(0, 1.).unwrap();
    let asked = asked.lock().unwrap();
    assert_eq!(asked[0], (Some(b"\x82l\x82r \x96\xbe\x92\xa9".to_vec()), true));
    assert_eq!(asked[1], (None, true));
}
