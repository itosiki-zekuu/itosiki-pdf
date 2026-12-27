mod common;

use common::{pdf, stream};
use itosiki_engine::{Document, Editor, Error, Run};

/// 200x100ptの1ページ。F1は1文字が半角幅の欧文、F2は埋め込みなしの和文。
/// 図形はX0が「in」と書くもの、X1がX0を2回呼ぶもの、X2が自分の資源を持たないもの
fn sample(content: &str) -> Vec<u8> {
    let widths = "500 ".repeat(95);
    let japanese = "<</Type/Font/Subtype/Type0/BaseFont/Kanji/Encoding/UniJIS-UTF16-H/DescendantFonts[<</Type/Font\
                    /Subtype/CIDFontType0/BaseFont/Kanji/CIDSystemInfo<</Registry(Adobe)/Ordering(Japan1)/Supplement 6>>/DW 1000>>]>>";
    let form = "/Type/XObject/Subtype/Form/BBox[0 0 200 100]";
    pdf(&[
        "<</Type/Catalog/Pages 2 0 R>>".into(),
        "<</Type/Pages/Kids[3 0 R]/Count 1>>".into(),
        "<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]/Contents 4 0 R/Resources<</Font<</F1 5 0 R/F2 6 0 R>>\
         /XObject<</X0 7 0 R/X1 8 0 R/X2 9 0 R>>/Properties<</P0<</ActualText(secret)/MCID 3>>>>>>>>"
            .into(),
        stream("", content),
        format!("<</Type/Font/Subtype/TrueType/BaseFont/Test/FirstChar 32/LastChar 126/Widths[{widths}]/Encoding/WinAnsiEncoding>>"),
        japanese.into(),
        stream(&format!("{form}/Resources<</Font<</F1 5 0 R>>>>"), "BT /F1 10 Tf (in) Tj 0 10 Td (up) Tj ET"),
        stream(&format!("{form}/Resources<</XObject<</X0 7 0 R>>>>"), "/X0 Do q 1 0 0 1 50 0 cm /X0 Do Q"),
        stream(form, "BT /F1 10 Tf (own) Tj ET"),
    ])
}

fn open(data: Vec<u8>) -> Document {
    Document::from_bytes(data, None, 1).unwrap()
}

fn runs(content: &str) -> Vec<Run> {
    open(sample(content)).runs(0).unwrap().list
}

fn texts(runs: &[Run]) -> Vec<&str> {
    runs.iter().map(|r| r.text.as_str()).collect()
}

/// `picked`番目の文字列だけを取り除いた後のPDF。残りの文字列が、位置も含めて変わらないことも確かめる
fn remove(content: &str, picked: &[usize]) -> Vec<u8> {
    let doc = open(sample(content));
    let runs = doc.runs(0).unwrap();
    let source = doc.source();
    let mut editor = Editor::new(&source);
    editor.remove(&[(0, runs.cuts(picked))]).unwrap();
    let data = editor.finish().unwrap();

    let left = open(data.clone()).runs(0).unwrap().list;
    let expected: Vec<_> = runs.list.iter().enumerate().filter(|(i, _)| !picked.contains(i)).map(|(_, r)| r).collect();
    assert_eq!(texts(&left), expected.iter().map(|r| r.text.as_str()).collect::<Vec<_>>());
    for (left, expected) in left.iter().zip(expected) {
        assert!((0..2).all(|i| (left.origin[i] - expected.origin[i]).abs() < 0.01), "{left:?} {expected:?}");
        assert!((left.width - expected.width).abs() < 0.01 && left.color == expected.color, "{left:?} {expected:?}");
    }
    data
}

#[test]
fn splits_by_style_and_place() {
    let got = runs(
        "BT /F1 10 Tf 10 80 Td (100) Tj (.5 ) Tj 1 0 0 rg (red) Tj /F1 8 Tf (small) Tj /F2 8 Tf <65E5672C> Tj ET \
         BT /F1 10 Tf 50 Tz 0 1 -1 0 100 10 Tm [(up) -500 (per)] TJ 3 Tr (hidden) Tj ET",
    );
    assert_eq!(texts(&got), ["100.5", "red", "small", "日本", "up per"]);
    let first = &got[0];
    assert_eq!((first.origin, first.dir, first.size, first.width, first.color), ([10., 20.], [1., 0.], 10., 25., [0.; 3]));
    assert_eq!((first.centers.len(), got[1].color, got[2].size), (5, [1., 0., 0.], 8.));
    let up = &got[4];
    assert!((up.origin[0] - 100.).abs() < 0.01 && (up.origin[1] - 90.).abs() < 0.01 && (up.dir[1] + 1.).abs() < 1e-3);
    // 長体でも、大きさは詰める前のまま
    assert!((up.size - 10.).abs() < 0.01 && (up.width - 15.).abs() < 0.01, "{up:?}");
}

#[test]
fn doubled_text_is_one_run() {
    let twice = "BT /F1 10 Tf 1 1 1 rg 1 Tr 10 80 Td (a b) Tj 0 0 1 rg 0 Tr 0.2 0 Td (a b) Tj 60 0 Td (c) Tj ET";
    let got = runs(twice);
    assert_eq!((texts(&got), got[0].color), (vec!["a b", "c"], [0., 0., 1.]));
    remove(twice, &[0]);
}

#[test]
fn removes_from_every_way_of_showing() {
    let all = "BT /F1 10 Tf 12 TL 10 80 Td (ab) Tj 1 0 0 rg (cd) Tj (ef) ' 0 g (gh) Tj 1 1 (ij) \" 1 0 0 rg (kl) Tj \
               T* [(m) -50 (n) 20 (o)] TJ 0 g (pq) Tj ET";
    let names = ["ab", "cd", "ef", "gh", "ij", "kl", "mno", "pq"];
    assert_eq!(texts(&runs(all)), names);
    (0..names.len()).for_each(|i| drop(remove(all, &[i])));
    remove(all, &[1, 3, 4, 6]);
    remove(all, &[0, 0, 7]);
    // 1つの命令の一部だけ
    remove("BT /F1 10 Tf 10 80 Td [(ab) -3000 (cd) -3000 (ef)] TJ ET", &[1]);
    remove("BT /F2 10 Tf 80 Tz 3 Tc 10 80 Td [<65E5> -2000 <672C8A9E> -2000 <65E5>] TJ (x) Tj ET", &[1]);
}

#[test]
fn keeps_other_bytes() {
    let image = "q 10 0 0 10 0 0 cm BI /W 2 /H 1 /BPC 8 /CS /G ID \x01 EI Q";
    let before = format!("% (note)\n{image} BT /F1 10 Tf 10 80 Td (a) Tj ET {image} BT /F1 10 Tf 10 60 Td");
    let after = " ET 1 2 m 3 4 l S";
    let content = content(remove(&format!("{before} (b) Tj{after}"), &[1]));
    let (start, end) = (content.find(&before).unwrap() + before.len(), content.find(after).unwrap());
    assert_eq!(content[start..end].trim(), "[-500] TJ");
}

#[test]
fn removes_inside_one_call_of_a_form() {
    let forms = "/X1 Do q 1 0 0 1 0 50 cm /X1 Do /X0 Do Q q 1 0 0 1 100 0 cm /X2 Do Q BT /F1 10 Tf 150 80 Td (page) Tj ET";
    let got = runs(forms);
    assert_eq!(texts(&got), ["in", "up", "in", "up", "in", "up", "in", "up", "own", "page"]);
    // 同じ場所に重ねて呼んだX0は1つにまとまり、両方から消える
    (0..got.len()).for_each(|i| drop(remove(forms, &[i])));
    remove(forms, &[0, 3, 5, 8, 9]);
}

#[test]
fn removed_text_is_not_spoken() {
    let marked = |tag: &str| format!("BT /F1 10 Tf 10 80 Td {tag} (a) Tj EMC /P <</ActualText(other)>> BDC 50 0 Td (b) Tj EMC ET");
    for (tag, id) in [("/Span <</ActualText(secret)>> BDC", false), ("/Span /P0 BDC", true), ("/Span <</MCID 3/Alt(secret)>> BDC", true)] {
        let data = remove(&marked(tag), &[0]);
        let content = content(data);
        assert!(!content.contains("secret") && !content.contains("P0") && content.contains("other"), "{content}");
        assert_eq!(content.contains("/MCID 3"), id, "{content}");
    }
}

/// ページの中身（圧縮を解いたもの）
fn content(data: Vec<u8>) -> String {
    let pdf = hayro::hayro_syntax::Pdf::new(data).unwrap();
    String::from_utf8_lossy(pdf.pages()[0].page_stream().unwrap()).into_owned()
}

#[test]
fn does_not_remove_what_it_cannot_place() {
    // 演算子の名前が特殊な書き方だと、元の中身のどこにあるか分からない
    let doc = open(sample("BT /F1 10 Tf 10 80 Td (a) T#6a ET"));
    let runs = doc.runs(0).unwrap();
    let source = doc.source();
    let mut editor = Editor::new(&source);
    assert_eq!(texts(&runs.list), ["a"]);
    assert!(matches!(editor.remove(&[(0, runs.cuts(&[0]))]), Err(Error::NotRemovable)));
    assert!(matches!(doc.runs(1), Err(Error::NoSuchPage)));
    assert!(matches!(editor.remove(&[(1, runs.cuts(&[]))]), Err(Error::NoSuchPage)));
}

/// 別の読み方で区切った文字列も、その部分だけを取り除ける
#[test]
fn splits_where_asked() {
    let content = "BT /F1 10 Tf 10 80 Td (A-1 abc) Tj (   far) Tj ET";
    let doc = open(sample(content));
    let mut runs = doc.runs(0).unwrap();
    assert_eq!(texts(&runs.list), ["A-1 abc", "far"]);
    // 無い文字や、位置の違うものでは分けない
    runs.split("xyz", [10., 20.]);
    runs.split("abc", [10., 20.]);
    runs.split("", [10., 20.]);
    assert_eq!(texts(&runs.list), ["A-1 abc", "far"]);
    runs.split("b", [35., 20.]);
    assert_eq!(texts(&runs.list), ["A-1 a", "b", "c", "far"]);
    runs.split("A -1", [10., 20.]);
    assert_eq!(texts(&runs.list), ["A -1", "a", "b", "c", "far"]);
    let source = doc.source();
    let mut editor = Editor::new(&source);
    editor.remove(&[(0, runs.cuts(&[0, 2]))]).unwrap();
    let left = open(editor.finish().unwrap()).runs(0).unwrap().list;
    assert_eq!((texts(&left), left[0].origin, left[1].origin), (vec!["a c", "far"], [30., 20.], [60., 20.]));
}
