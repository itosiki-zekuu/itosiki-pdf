mod common;

use common::{pdf, stream};
use hayro::hayro_syntax::object::Object;
use hayro::hayro_syntax::Pdf;
use itosiki_engine::{Document, Editor, Error, Region};

/// 200x100ptの1ページ。F1は1文字が半角幅の欧文。`extra`は6番からのオブジェクト
struct Sample<'a> {
    content: &'a str,
    resources: &'a str,
    page: &'a str,
    catalog: &'a str,
    extra: &'a [String],
}

const PLAIN: Sample = Sample { content: "", resources: "", page: "", catalog: "", extra: &[] };

impl Sample<'_> {
    fn build(&self) -> Vec<u8> {
        let Self { content, resources, page, catalog, extra } = self;
        let widths = "500 ".repeat(95);
        let mut objects = vec![
            format!("<</Type/Catalog/Pages 2 0 R{catalog}>>"),
            "<</Type/Pages/Kids[3 0 R]/Count 1>>".into(),
            format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>{resources}>>{page}>>"),
            stream("", content),
            format!("<</Type/Font/Subtype/TrueType/BaseFont/Test/FirstChar 32/LastChar 126/Widths[{widths}]/Encoding/WinAnsiEncoding>>"),
        ];
        objects.extend_from_slice(extra);
        pdf(&objects)
    }
}

fn open(data: &[u8]) -> Document {
    Document::from_bytes(data.to_vec(), None, 1).unwrap()
}

fn try_erase(data: &[u8], area: [f32; 4], touch: bool) -> Result<Vec<u8>, Error> {
    let doc = open(data);
    let source = doc.source();
    let mut editor = Editor::new(&source);
    editor.remove(&[(0, doc.cuts(vec![(0, vec![Region { area, touch }])]).remove(0)?)])?;
    editor.finish()
}

fn erase(data: &[u8], area: [f32; 4], touch: bool) -> Vec<u8> {
    try_erase(data, area, touch).unwrap()
}

fn texts(data: &[u8]) -> Vec<String> {
    open(data).runs(0).unwrap().list.into_iter().map(|r| r.text).collect()
}

/// 保存したファイルにある全部。圧縮したものは解く
fn everything(data: &[u8]) -> String {
    let mut all = String::from_utf8_lossy(data).into_owned();
    streams(data).iter().for_each(|s| all += &String::from_utf8_lossy(s));
    all
}

fn streams(data: &[u8]) -> Vec<Vec<u8>> {
    let pdf = Pdf::new(data.to_vec()).unwrap();
    let streams = pdf.objects().into_iter().filter_map(Object::into_stream);
    streams.map(|s| s.decoded_data().unwrap().into_owned()).collect()
}

/// 2倍で描いた画素（BGRA）
fn draw(data: &[u8]) -> Vec<[u8; 4]> {
    let doc = open(data);
    let image = doc.render(0, 2.).unwrap();
    image.bgra.as_chunks::<4>().0.to_vec()
}

/// 見た目が違う所の、左・上・右・下（pt）
fn changed(before: &[u8], after: &[u8]) -> Option<[f32; 4]> {
    let width = (open(before).page_info(0).unwrap().width * 2.) as usize;
    let (before, after) = (draw(before), draw(after));
    let places = (0..before.len()).filter(|&i| before[i] != after[i]).map(|i| (i % width, i / width));
    places.fold(None, |all, (x, y)| {
        let [x0, y0, x1, y1] = [x, y, x + 1, y + 1].map(|v| v as f32 / 2.);
        Some(all.map_or([x0, y0, x1, y1], |a: [f32; 4]| [a[0].min(x0), a[1].min(y0), a[2].max(x1), a[3].max(y1)]))
    })
}

fn is_within(part: [f32; 4], area: [f32; 4]) -> bool {
    part[0] >= area[0] && part[1] >= area[1] && part[2] <= area[2] && part[3] <= area[3]
}

fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect::<String>() + ">"
}

fn image(dict: &str, data: &[u8]) -> String {
    stream(&format!("/Type/XObject/Subtype/Image/Filter/ASCIIHexDecode{dict}"), &hex(data))
}

#[test]
fn text_is_gone_from_the_whole_file() {
    let tree = "<</Type/StructTreeRoot/K 7 0 R>>".to_owned();
    let item = "<</S/P/P 6 0 R/Pg 3 0 R/K 0/ActualText(SECRET)/Alt(SECRET)/T(SECRET)>>".to_owned();
    let private = "<</App<</Private(SECRET)>>>>".to_owned();
    let info = stream("/Type/Metadata/Subtype/XML", "<x>SECRET</x>");
    let thumb = stream("/Width 1/Height 1/ColorSpace/DeviceGray/BitsPerComponent 8", "SECRET");
    let data = Sample {
        content: "/P <</MCID 0/ActualText(SECRET)>> BDC BT /F1 10 Tf 10 80 Td (LEFT SECRET RIGHT) Tj ET EMC \
                  BT 3 Tr /F1 10 Tf 35 60 Td (SECRET) Tj 0 Tr 0 -20 Td (KEEP) Tj ET",
        page: "/PieceInfo 8 0 R/Metadata 9 0 R/Thumb 10 0 R",
        catalog: "/StructTreeRoot 6 0 R/Metadata 9 0 R/PieceInfo 8 0 R",
        extra: &[tree, item, private, info, thumb],
        ..PLAIN
    }
    .build();
    let area = [35.2, 10., 64.8, 45.];
    let out = erase(&data, area, false);
    let all = everything(&out);
    assert!(!all.contains("SECRET") && all.contains("(LEFT ") && all.contains("RIGHT") && all.contains("KEEP"), "{all}");
    assert_eq!(texts(&out), ["LEFT", "RIGHT", "KEEP"]);
    let at = |data: &[u8]| open(data).runs(0).unwrap().list.last().unwrap().origin;
    assert_eq!(at(&out), at(&data));
    // もう何も残っていないので、同じ範囲をまた消しても変わらない
    assert_eq!(changed(&out, &erase(&out, area, true)), None);
}

#[test]
fn turned_pages_and_forms() {
    let form = stream(
        "/Type/XObject/Subtype/Form/BBox[0 0 200 100]/Matrix[1 0 0 1 10 0]/Resources<</Font<</F1 5 0 R>>>>",
        "BT /F1 10 Tf 0 80 Td (SECRET) Tj 100 0 Td (KEEP) Tj ET 0 60 20 5 re f 100 60 20 5 re f",
    );
    for (rotate, area) in [
        (0, [5., 10., 45., 45.]),
        (90, [55., 5., 90., 45.]),
        (180, [155., 55., 195., 90.]),
        (270, [10., 155., 45., 195.]),
    ] {
        let page = format!("/Rotate {rotate}");
        let sample = Sample { content: "/X0 Do", resources: "/XObject<</X0 6 0 R>>", page: &page, extra: std::slice::from_ref(&form), ..PLAIN };
        let data = sample.build();
        let out = erase(&data, area, false);
        assert_eq!(texts(&out), ["KEEP"], "{rotate}");
        // 図形はもう他から呼ばれていないので、元のものも残らない
        let all = everything(&out);
        assert!(!all.contains("SECRET") && !all.contains("0 60 20 5 re f 1"), "{rotate} {all}");
        assert!(is_within(changed(&data, &out).unwrap(), area), "{rotate}");
    }
}

#[test]
fn a_form_used_elsewhere_stays_there() {
    let form = stream("/Type/XObject/Subtype/Form/BBox[0 0 200 100]/Resources<</Font<</F1 5 0 R>>>>", "BT /F1 10 Tf 10 20 Td (TWICE) Tj ET");
    let data = Sample {
        content: "/X0 Do q 1 0 0 1 100 0 cm /X0 Do Q",
        resources: "/XObject<</X0 6 0 R>>",
        extra: &[form],
        ..PLAIN
    }
    .build();
    let area = [100., 60., 160., 90.];
    let out = erase(&data, area, false);
    let runs = open(&out).runs(0).unwrap().list;
    assert_eq!((runs.len(), runs[0].origin), (1, [10., 80.]));
    // 両方消せば、どこにも残らない
    assert!(!everything(&erase(&out, [0., 60., 60., 90.], false)).contains("TWICE"));
}

#[test]
fn lines_and_fills() {
    let area = [20., 20., 80., 80.];
    let same = |content: &str, touch: bool| {
        let data = Sample { content, ..PLAIN }.build();
        let out = erase(&data, area, touch);
        (changed(&data, &out), everything(&out))
    };
    // 収まる線、またぐ線、外の線
    let lines = "2 w 30 30 m 70 30 l S 10 50 m 150 50 l S 100 30 m 150 30 l S";
    let (gone, all) = same(lines, false);
    assert!(is_within(gone.unwrap(), area) && !all.contains("30 30 m") && all.contains("10 50 m"), "{all}");
    let (gone, all) = same(lines, true);
    assert!(gone.unwrap()[2] == 150. && !all.contains("10 50 m") && all.contains("100 30 m"), "{all}");
    // 1つの命令で書いた中の一部。閉じて終わる命令は、残りだけを閉じる
    let (gone, all) = same("1 w 100 20 m 150 20 l 150 60 l 30 30 m 70 30 l 70 60 l s", false);
    assert!(is_within(gone.unwrap(), area) && !all.contains("30 30 m"), "{all}");
    let (gone, all) = same("1 w 30 30 m 70 30 l 70 60 l 100 20 m 150 20 l 150 60 l b", false);
    assert!(is_within(gone.unwrap(), area) && !all.contains("30 30 m"), "{all}");
    // 塗りの穴。埋めると、範囲の外まで塗った図形の見た目が変わる
    assert_eq!(same("10 10 180 80 re 30 30 40 40 re f*", false).0, None);
    // 描かずに終わる命令や、終わりの無い線
    let (_, all) = same("30 30 m 41 42 l n 100 30 m 43 44 l 45 46 m 47 48 l", false);
    assert!(!all.contains("41 42") && !all.contains("47 48") && all.contains("43 44"), "{all}");
}

#[test]
fn clips_do_not_open_up() {
    let area = [20., 20., 80., 80.];
    for clip in ["30 30 40 40 re W n", "30 30 40 40 re W* n", "30 30 10 10 re 50 50 10 10 re W n", "30 30 40 40 re W f"] {
        let content = format!("q {clip} 1 0 0 rg 0 0 200 100 re f Q 0 0 5 5 re f");
        let data = Sample { content: &content, ..PLAIN }.build();
        let out = erase(&data, area, false);
        assert!(is_within(changed(&data, &out).unwrap(), area) && !everything(&out).contains("30 30"), "{clip}");
    }
    // 偶奇の穴だけを除くと、切り抜きが広がる
    let content = "q 10 10 100 80 re 30 30 40 40 re W* n 1 0 0 rg 0 0 200 100 re f Q";
    let data = Sample { content, ..PLAIN }.build();
    assert_eq!(changed(&data, &erase(&data, area, false)), None);
}

/// 10x10画素を100x100ptに置いた画像の、左上の2x3画素（20x30pt）を消す。少しでも範囲にかかった画素は全体を消す
#[test]
fn pixels_are_blanked_not_covered() {
    let (area, pixels_in) = ([50., 0., 69., 29.], [50., 0., 70., 30.]);
    let gray = "/Width 10/Height 10/BitsPerComponent 8/ColorSpace/DeviceGray";
    let mask = image(gray, &[0xAB; 100]);
    let palette = "/Width 10/Height 10/BitsPerComponent 4/ColorSpace[/Indexed/DeviceRGB 2<102030FFFFFF405060>]";
    let one = "/Width 10/Height 10/BitsPerComponent 1/ColorSpace/DeviceGray";
    let stencil = "/Width 10/Height 10/ImageMask true";
    let cases: Vec<(&str, String, &[u8], Vec<u8>)> = vec![
        ("濃淡", image(gray, &[0x12; 100]), &[0x12; 100], [[0xff, 0xff, 0x12].as_slice(), &[0x12; 7]].concat()),
        ("番号", image(palette, &[0x22; 50]), &[0x22; 50], vec![0x11, 0x22, 0x22, 0x22, 0x22]),
        ("白黒", image(one, &[0; 20]), &[0; 20], vec![0xc0, 0]),
        ("逆の白黒", image(&format!("{one}/Decode[1 0]"), &[0xff; 20]), &[0xff; 20], vec![0x3f, 0xff]),
        ("塗り型", image(stencil, &[0; 20]), &[0; 20], vec![0xc0, 0]),
        ("RGB", image(&gray.replace("Gray", "RGB"), &[7; 300]), &[7; 300], [[255; 6].as_slice(), &[7; 24]].concat()),
        ("CMYK", image(&gray.replace("Gray", "CMYK"), &[9; 400]), &[9; 400], [[0; 8].as_slice(), &[9; 32]].concat()),
        ("透明度", image(&format!("{gray}/SMask 7 0 R"), &[0x12; 100]), &[0xAB; 100], [[0, 0].as_slice(), &[0xAB; 8]].concat()),
    ];
    for (name, picture, before, row) in cases {
        let data = Sample {
            content: "q 100 0 0 100 50 0 cm /Im Do Q",
            resources: "/XObject<</Im 6 0 R>>",
            extra: &[picture, mask.clone()],
            ..PLAIN
        }
        .build();
        let out = erase(&data, area, false);
        let streams = streams(&out);
        let first_row = |s: &&Vec<u8>| s.len() == before.len() && s.starts_with(&row) && s.ends_with(&before[row.len() * 3..]);
        assert!(!streams.iter().any(|s| s == before), "{name}: 元の画像が残っている");
        assert!(streams.iter().any(|s| first_row(&s) && s[row.len() * 2..].starts_with(&row)), "{name}: {streams:x?}");
        assert!(is_within(changed(&data, &out).unwrap(), pixels_in), "{name}");
        let (pixels, width) = (draw(&out), 400);
        // 縁は、隣の画素と混ぜて描かれる
        assert!((0..50).all(|y| pixels[y * width + 104..y * width + 130].iter().all(|p| *p == [255; 4])), "{name}");

        // 全部が収まれば、画像ごと無くなる
        let out = erase(&data, [49., 0., 151., 100.], false);
        assert!(!everything(&out).contains("/Image"), "{name}");
        assert!(draw(&out).iter().all(|p| *p == [255; 4]), "{name}");
    }
}

/// Officeは、写真を1枚入りのタイル模様にして、同じ大きさの四角を塗る
#[test]
fn a_picture_painted_as_a_pattern() {
    let picture = image("/Width 10/Height 10/BitsPerComponent 8/ColorSpace/DeviceGray", &[0x12; 100]);
    let tile = |x_step: &str| {
        let dict = format!(
            "/PatternType 1/PaintType 1/TilingType 2/BBox[0 0 10 10]/XStep {x_step}/YStep 10/Matrix[10 0 0 10 50 0]\
             /Resources<</XObject<</Im 6 0 R>>>>"
        );
        stream(&dict, "q 10 0 0 10 0 0 cm /Im Do Q")
    };
    let build = |x_step: &str, content: &str| {
        let extra = [picture.clone(), tile(x_step)];
        // 模様は、図形の座標を動かしても付いて来ない
        let content = format!("q /Pattern cs /P0 scn 2 0 0 2 0 0 cm {content} Q 0 0 5 5 re f");
        Sample { content: &content, resources: "/Pattern<</P0 7 0 R>>/XObject<</Im 6 0 R>>", extra: &extra, ..PLAIN }.build()
    };
    let area = [50., 0., 69., 29.];
    let blanked = [[0xff, 0xff].as_slice(), &[0x12; 8]].concat();
    let is_left = |data: &[u8]| streams(data).contains(&vec![0x12; 100]);

    // 触れたら消す範囲でも、写真は入った画素だけを消す
    for (content, step) in [("25 0 50 50 re f", "10"), ("25 0 50 50 re W n 25 0 50 50 re f*", "-10"), ("25 0 50 50 re f", "30")] {
        for touch in [false, true] {
            let data = build(step, content);
            let out = erase(&data, area, touch);
            assert!(!is_left(&out) && streams(&out).iter().any(|s| s.starts_with(&blanked)), "{content}");
            assert!(is_within(changed(&data, &out).unwrap(), [50., 0., 70.5, 30.5]), "{content} {:?}", changed(&data, &out));
            assert!((0..50).all(|y| draw(&out)[y * 400 + 104..y * 400 + 130].iter().all(|p| *p == [255; 4])), "{content}");
        }
    }
    // 続けて同じ模様で塗る所は、元のまま
    let data = build("10", "25 0 50 20 re f 25 30 50 20 re f");
    let out = erase(&data, area, false);
    assert!(is_left(&out) && is_within(changed(&data, &out).unwrap(), [50., 0., 70.5, 30.5]));
    // 四角ごと無くなれば、写真も無くなる
    let out = erase(&build("10", "25 0 50 50 re f"), [49., 0., 151., 100.], false);
    assert!(!is_left(&out) && draw(&out)[200 * 100] == [255; 4]);

    // 丸めではみ出した、となりの枚の端（0.04pt）だけが範囲に入る
    let data = build("10", "25 0 50.02 50 re f");
    let out = erase(&data, [150.01, 0., 170., 29.], false);
    let first_row = [[0xff].as_slice(), &[0x12; 9]].concat();
    assert!(!is_left(&out) && streams(&out).iter().any(|s| s.starts_with(&first_row)));

    // 何枚も並んで見えていれば、1枚だけを変えられない。範囲に写真が見えていなければ、断らない
    let data = build("10", "0 0 100 50 re f");
    assert!(matches!(try_erase(&data, area, false), Err(Error::NotErasable)));
    let data = build("50", "0 0 100 50 re f");
    assert_eq!(changed(&data, &erase(&data, [10., 0., 40., 40.], false)), None);
    // 線の途中で模様を選んでいる
    let data = build("10", "25 0 50 50 re /P0 scn f");
    assert!(matches!(try_erase(&data, area, false), Err(Error::NotErasable)));
}

#[test]
fn inline_images_and_turned_images() {
    let data = Sample {
        content: "q 100 0 0 100 50 0 cm BI /W 2 /H 2 /BPC 8 /CS /G /F /AHx ID 01020304> EI Q (KEEP) pop",
        ..PLAIN
    }
    .build();
    let area = [110., 10., 140., 40.];
    let out = erase(&data, area, false);
    assert!(streams(&out).contains(&vec![1, 0xff, 3, 4]) && !everything(&out).contains("01020304"));

    // 45度回した画像。範囲にかかった画素は、範囲からはみ出した分も白くなる
    let picture = image("/Width 20/Height 20/BitsPerComponent 8/ColorSpace/DeviceGray", &[0; 400]);
    let content = "q 40 40 -40 40 100 10 cm /Im Do Q";
    let data = Sample { content, resources: "/XObject<</Im 6 0 R>>", extra: &[picture], ..PLAIN }.build();
    let area = [90., 40., 110., 60.];
    let out = erase(&data, area, false);
    let pixels = draw(&out);
    assert!((82..118).all(|y| pixels[y * 400 + 182..y * 400 + 218].iter().all(|p| *p == [255; 4])));
    assert!(is_within(changed(&data, &out).unwrap(), [85., 35., 115., 65.]));
}

#[test]
fn an_image_used_elsewhere_stays_there() {
    let gray = "/Width 2/Height 2/BitsPerComponent 8/ColorSpace/DeviceGray";
    let data = Sample {
        content: "q 50 0 0 50 0 0 cm /Im Do Q q 50 0 0 50 100 0 cm /Im Do Q",
        resources: "/XObject<</Im 6 0 R>>",
        extra: &[image(gray, &[1, 2, 3, 4])],
        ..PLAIN
    }
    .build();
    let right = [100., 50., 125., 75.];
    let out = erase(&data, right, false);
    let all = streams(&out);
    assert!(all.contains(&vec![1, 2, 3, 4]) && all.contains(&vec![0xff, 2, 3, 4]), "{all:?}");
    let all = streams(&erase(&out, [0., 50., 25., 75.], false));
    assert!(!all.contains(&vec![1, 2, 3, 4]), "{all:?}");
}

/// 別々のスレッドで書き直しても、番号がほかのページと混ざらない
#[test]
fn many_pages_at_once() {
    const PAGES: usize = 20;
    let refs = |start: usize| (0..PAGES).map(|i| format!("{} 0 R ", start + i)).collect::<String>();
    let widths = "500 ".repeat(95);
    let mut objects = vec![
        "<</Type/Catalog/Pages 2 0 R>>".into(),
        format!("<</Type/Pages/Kids[{}]/Count {PAGES}/MediaBox[0 0 200 100]/Resources<</Font<</F1 3 0 R>>/XObject<</X 4 0 R>>>>>>", refs(5)),
        format!("<</Type/Font/Subtype/TrueType/BaseFont/Test/FirstChar 32/LastChar 126/Widths[{widths}]/Encoding/WinAnsiEncoding>>"),
        stream("/Type/XObject/Subtype/Form/BBox[0 0 200 100]/Resources<</Font<</F1 3 0 R>>>>", "BT /F1 10 Tf 10 10 Td (SHARED) Tj ET"),
    ];
    objects.extend((0..PAGES).map(|i| format!("<</Type/Page/Parent 2 0 R/Contents {} 0 R>>", 5 + PAGES + i)));
    objects.extend((0..PAGES).map(|i| stream("", &format!("BT /F1 10 Tf 10 80 Td (KEEP{i}) Tj 0 -30 Td (GONE{i}) Tj ET /X Do"))));
    let data = pdf(&objects);
    let doc = open(&data);
    // 偶数ページは本文の2行目、3の倍数のページは共通の部品の文字を消す
    let areas = |i: usize| {
        let area = |top, bottom| Region { area: [0., top, 200., bottom], touch: false };
        [i.is_multiple_of(2).then(|| area(38., 55.)), i.is_multiple_of(3).then(|| area(78., 95.))].into_iter().flatten().collect::<Vec<_>>()
    };
    let wanted: Vec<_> = (0..PAGES).map(|i| (i, areas(i))).filter(|(_, areas)| !areas.is_empty()).collect();
    let numbers: Vec<_> = wanted.iter().map(|(i, _)| *i).collect();
    let cuts: Vec<_> = numbers.into_iter().zip(doc.cuts(wanted).into_iter().map(Result::unwrap)).collect();
    let source = doc.source();
    let mut editor = Editor::new(&source);
    editor.remove(&cuts).unwrap();
    let out = editor.finish().unwrap();
    let after = open(&out);
    for i in 0..PAGES {
        let mut left = vec![format!("KEEP{i}")];
        left.extend((i % 2 != 0).then(|| format!("GONE{i}")));
        left.extend((i % 3 != 0).then(|| "SHARED".to_owned()));
        let found: Vec<_> = after.runs(i).unwrap().list.into_iter().map(|r| r.text).collect();
        assert_eq!(found, left, "{i}");
        assert_eq!(everything(&out).contains(&format!("(GONE{i})")), i % 2 != 0, "{i}");
    }
}

#[test]
fn notes_and_fields_in_the_area() {
    let look = stream("/Type/XObject/Subtype/Form/BBox[0 0 50 20]", "(SECRET)");
    let annots = [
        "<</Type/Annot/Subtype/FreeText/Rect[10 70 60 90]/Contents(SECRET)/AP<</N 6 0 R>>>>",
        "<</Type/Annot/Subtype/Popup/Rect[150 0 190 20]/Parent 7 0 R/Contents(SECRET)>>",
        "<</Type/Annot/Subtype/Text/Rect[150 0 190 20]/IRT 7 0 R/Contents(SECRET)>>",
        "<</Type/Annot/Subtype/Widget/Rect[10 70 60 90]/Parent 11 0 R/MK<</CA(SECRET)>>>>",
        "<</FT/Tx/T(name)/V(SECRET)/Kids[10 0 R]>>",
        "<</Type/Annot/Subtype/Link/Rect[150 70 190 90]/Contents(KEEP)>>",
        "<</Type/Annot/Subtype/Square/Rect[0 60 100 100]/Contents(FRAME)>>",
    ];
    let mut extra = vec![look];
    extra.extend(annots.map(String::from));
    let data = Sample {
        page: "/Annots[7 0 R 8 0 R 9 0 R 10 0 R 12 0 R 13 0 R]",
        catalog: "/AcroForm<</Fields[11 0 R]>>",
        extra: &extra,
        ..PLAIN
    }
    .build();
    let all = everything(&erase(&data, [20., 15., 40., 25.], false));
    assert!(!all.contains("SECRET") && all.contains("KEEP") && all.contains("FRAME"), "{all}");
    let all = everything(&erase(&data, [20., 15., 40., 25.], true));
    assert!(!all.contains("FRAME") && all.contains("KEEP"), "{all}");
}

/// 残っているかもしれないものを、消えたことにしない
#[test]
fn refuses_what_it_cannot_be_sure_of() {
    let area = [0., 0., 100., 100.];
    let form = |data: &str| stream("/Type/XObject/Subtype/Form/BBox[0 0 200 100]/Group<</S/Transparency/CS/DeviceGray>>/Resources<</Font<</F1 5 0 R>>>>", data);
    let tile = stream(
        "/PatternType 1/PaintType 1/TilingType 1/BBox[0 0 50 50]/XStep 50/YStep 50/Resources<</Font<</F1 5 0 R>>>>",
        "BT /F1 10 Tf 5 5 Td (SECRET) Tj ET",
    );
    let bad_image = image("/Width 4/Height 4/BitsPerComponent 8/ColorSpace[/Nothing]", &[1; 16]);
    let extra = [form("BT /F1 10 Tf 5 5 Td (SECRET) Tj ET"), tile, bad_image, form("150 0 10 10 re f")];
    let resources = "/ExtGState<</G0<</SMask<</S/Luminosity/G 6 0 R>>>>/G1<</SMask<</S/Luminosity/G 9 0 R>>>>>>\
                     /Pattern<</P0 7 0 R>>/XObject<</Im 8 0 R>>";
    let result = |content: &str| try_erase(&Sample { content, resources, extra: &extra, ..PLAIN }.build(), area, false);
    for content in [
        "/G0 gs 0 0 50 50 re f",
        "/Pattern cs /P0 scn 0 -5 50 50 re f",
        "q 200 0 0 100 0 0 cm /Im Do Q",
        "BT /F1 10 Tf 10 80 Td (a) T#6a ET",
    ] {
        assert!(matches!(result(content), Err(Error::NotErasable)), "{content}: {:?}", result(content).map(|d| everything(&d)));
    }
    // 塗る形ごと無くなれば、模様の中身も無くなる
    let out = result("/Pattern cs /P0 scn 0 0 50 50 re f").unwrap();
    assert_eq!(everything(&out).matches("SECRET").count(), everything(&out).matches("/Luminosity").count());
    // フォントが無くても、代わりのフォントで場所が分かる
    assert!(!everything(&result("BT /None 10 Tf 10 80 Td (HIDDEN) Tj ET").unwrap()).contains("HIDDEN"));
    // 範囲にかからなければ、同じ書き方があっても断らない
    for content in ["/G1 gs 0 0 50 50 re f", "/Pattern cs /P0 scn 150 0 40 50 re f", "q 50 0 0 50 120 0 cm /Im Do Q"] {
        assert!(result(content).is_ok(), "{content}");
    }
}
