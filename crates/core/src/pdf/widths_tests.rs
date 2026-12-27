//! 文字幅の表が無い和文フォントの補正

use super::*;
use itosiki_engine::{CidFamily, FindFont, FontData, FontQuery};

/// 内蔵フォントで描かれる、幅の表が無いフォントで書いたPDF
fn sample(content: &str) -> Vec<u8> {
    let font = "<</Type/Font/Subtype/Type0/BaseFont/Test/Encoding/UniJIS-UTF16-H/DescendantFonts[<</Type/Font/Subtype\
                /CIDFontType2/BaseFont/Test/CIDSystemInfo<</Registry(Adobe)/Ordering(Japan1)/Supplement 2>>/DW 1000\
                /FontDescriptor<</Type/FontDescriptor/FontName/Test/Flags 4>>>>]>>";
    let plain = String::from_utf8(plain("/MediaBox[0 0 595 842]", &[content])).unwrap();
    // 番号の位置の表が合わなくなるが、読む側が作り直す
    plain.replace("<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>", font).into_bytes()
}

fn builtin() -> FindFont {
    std::sync::Arc::new(|query| {
        let FontQuery::Fallback(query) = query else { return None };
        assert_eq!(query.character_collection.as_ref()?.family, CidFamily::AdobeJapan1);
        Some((std::sync::Arc::new(builtin_font().ok()?) as FontData, 0))
    })
}

/// 直したフォントの数と、直す前と後の文字の始まり
fn fill(content: &str) -> (usize, [Vec<f32>; 2]) {
    let font = builtin();
    let open = |data| itosiki_engine::Document::from_bytes(data, Some(font.clone()), 1).unwrap();
    let starts = |doc: &itosiki_engine::Document| doc.text(0).unwrap().iter().flatten().map(|l| l.quad[0][0]).collect();
    let doc = open(sample(content));
    let (source, none) = (doc.source(), Default::default());
    let mut built = edit::apply(&doc, Editor::new(&source), &none).unwrap();
    let filled = built.fill_widths(Some(&font));
    (filled, [starts(&doc), starts(&open(built.finish()))])
}

#[test]
fn adds_widths_when_each_character_is_placed() {
    let (filled, [before, after]) = fill("BT /F 10 Tf 1 0 0 1 50 700 Tm <0041> Tj 1 0 0 1 56 700 Tm <0031> Tj ET");
    assert_eq!((filled, &before), (1, &after));
    assert_eq!(before, [50., 56.]);
}

#[test]
fn leaves_text_that_would_move() {
    let (filled, [before, after]) = fill("BT /F 10 Tf 50 700 Td [<0041> 400 <0031>] TJ ET");
    assert_eq!((filled, before.len(), &before), (0, 2, &after));
}
