mod common;

use common::{pdf, stream};
use itosiki_engine::{Document, Error, Line};

/// 200x100ptの1ページ。F1は横書きの欧文、F2とF3は埋め込みなしの和文の横書きと縦書き、F4は1文字が2文字を表す
fn lines(extra: &str, content: &str) -> Vec<Line> {
    let japanese = |cmap: &str| {
        format!(
            "<</Type/Font/Subtype/Type0/BaseFont/Test/Encoding/{cmap}/DescendantFonts[<</Type/Font/Subtype/CIDFontType0\
             /BaseFont/Test/CIDSystemInfo<</Registry(Adobe)/Ordering(Japan1)/Supplement 6>>/DW 1000>>]>>"
        )
    };
    let widths = "500 ".repeat(95);
    let latin = format!("/Type/Font/Subtype/TrueType/BaseFont/Test/FirstChar 32/LastChar 126/Widths[{widths}]");
    let map = "1 begincodespacerange <00> <FF> endcodespacerange 1 beginbfchar <41> <00660069> endbfchar";
    let data = pdf(&[
        "<</Type/Catalog/Pages 2 0 R>>".into(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".into(),
        format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]{extra}/Contents 4 0 R/Resources<</Font<</F1 5 0 R/F2 6 0 R/F3 7 0 R/F4 8 0 R>>>>>>"),
        stream("", content),
        format!("<<{latin}/Encoding/WinAnsiEncoding>>"),
        japanese("UniJIS-UTF16-H"),
        japanese("UniJIS-UTF16-V"),
        format!("<<{latin}/ToUnicode 9 0 R>>"),
        stream("", map),
    ]);
    Document::from_bytes(data, None, 2).unwrap().text(0).unwrap()
}

fn text(lines: &[Line]) -> Vec<String> {
    lines.iter().map(|l| l.iter().map(|l| l.c).collect()).collect()
}

/// 1行目の`i`番目の文字の範囲
fn area(lines: &[Line], i: usize) -> [i32; 4] {
    lines[0][i].area().map(|v| v.round() as i32)
}

#[test]
fn splits_lines_and_fills_spaces() {
    let got = lines("", "BT /F1 10 Tf 10 80 Td (one) Tj 40 0 Td (x) Tj 8 0 Td (two) Tj 0 -12 Td (next) Tj 100 0 Td (far) Tj ET");
    assert_eq!(text(&got), ["one", "x two", "next", "far"]);
    let got = lines("", "BT /F1 10 Tf 10 80 Td [(A) 20 (B) -300 (C)] TJ ET");
    assert_eq!(text(&got), ["AB C"]);
    assert_eq!((area(&got, 0), area(&got, 1)), ([10, 11, 15, 21], [15, 11, 20, 21]));
}

#[test]
fn reads_japanese_both_ways() {
    let got = lines("", "BT /F2 10 Tf 10 80 Td <65E5672C8A9E> Tj ET");
    assert_eq!(text(&got), ["日本語"]);
    assert_eq!((area(&got, 0), area(&got, 2)), ([10, 11, 20, 21], [30, 11, 40, 21]));
    let got = lines("", "BT /F3 10 Tf 50 90 Td <65E5672C8A9E> Tj ET");
    assert_eq!(text(&got), ["日本語"]);
    assert!(got[0].iter().all(|l| l.vertical));
    assert_eq!((area(&got, 0), area(&got, 2)), ([45, 10, 55, 20], [45, 30, 55, 40]));
}

#[test]
fn follows_turned_text_and_pages() {
    // 下から上へ
    let got = lines("", "BT /F1 10 Tf 0 1 -1 0 50 20 Tm (abc) Tj ET");
    assert_eq!(text(&got), ["abc"]);
    assert_eq!((area(&got, 0), area(&got, 2)), ([41, 75, 51, 80], [41, 65, 51, 70]));
    let got = lines("/Rotate 90", "BT /F1 10 Tf 0 1 -1 0 50 20 Tm (abc) Tj ET");
    assert_eq!((area(&got, 0), area(&got, 2)), ([20, 41, 25, 51], [30, 41, 35, 51]));
}

#[test]
fn shares_the_width_of_a_ligature() {
    let got = lines("", "BT /F4 10 Tf 10 80 Td (A) Tj ET");
    assert_eq!(text(&got), ["fi"]);
    assert_eq!((got[0][0].quad[1][0], got[0][1].quad[1][0]), (12.5, 15.));
}

#[test]
fn drops_doubled_letters_and_keeps_hidden_ones() {
    let got = lines("", "BT /F1 10 Tf 10 80 Td (bold) Tj ET BT /F1 10 Tf 10.3 80 Td (bold) Tj ET BT /F1 10 Tf 2 Tr 10 50 Td (ll) Tj ET");
    assert_eq!(text(&got), ["bold", "ll"]);
    let got = lines("", "BT /F1 10 Tf 3 Tr 10 80 Td (ocr) Tj ET");
    assert_eq!(text(&got), ["ocr"]);
    assert!(got[0].iter().all(|l| !l.visible));
}

#[test]
fn reports_a_missing_page() {
    let data = pdf(&["<</Type/Catalog/Pages 2 0 R>>".into(), "<</Type/Pages/Kids[]/Count 0>>".into()]);
    if let Ok(doc) = Document::from_bytes(data, None, 1) {
        assert_eq!(doc.text(0), Err(Error::NoSuchPage));
    }
}
