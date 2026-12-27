//! 編集内容をPDFに反映する。

use super::document::{split, text_run};
use super::picture;
use crate::canvas::Canvas;
use crate::draw::{self, Fonts};
use crate::edit::{self, Mode, State};
use crate::text_font::Subset;
use crate::Result;
use itosiki_engine::object::{Dict, Id, Object};
use itosiki_engine::{Built, Cuts, Document, Editor, Output, Region};
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap};

/// `doc`に編集内容（`State::applied`したもの）を反映したPDFを作る。`editor`に無いページの分は使わない
pub fn apply<'a>(doc: &Document, mut editor: Editor<'a>, pages: &'a BTreeMap<usize, State>) -> Result<Built<'a>> {
    // 元の中身を読むのと、取り除くのは、全ページ分をまとめて頼む。ページごとに別のスレッドで進む
    let pages: BTreeMap<_, _> = pages.iter().filter(|(no, _)| editor.to_pdf(**no).is_ok()).map(|(&no, edits)| (no, edits)).collect();
    let mut cuts: BTreeMap<usize, Cuts> = BTreeMap::new();
    let mut targets = BTreeMap::new();
    let regions = pages.iter().map(|(&no, edits)| (no, edits.regions.iter().filter_map(region).collect::<Vec<_>>()));
    let regions: Vec<_> = regions.filter(|(_, regions)| !regions.is_empty()).collect();
    let erased: Vec<_> = regions.iter().map(|(no, _)| *no).collect();
    for (no, read) in erased.into_iter().zip(doc.cuts(regions)) {
        cuts.insert(no, read?);
    }
    let edited: Vec<_> = pages.iter().filter(|(_, edits)| !edits.edits.is_empty()).map(|(&no, _)| no).collect();
    for (&no, runs) in edited.iter().zip(doc.runs_of(edited.clone())) {
        let edits = &pages[&no].edits;
        let runs = split(runs?, no, edits);
        let all: Vec<_> = runs.list.iter().map(text_run).collect();
        let picked = draw::find_targets(&all, edits)?;
        cuts.entry(no).or_default().add(runs.cuts(&picked));
        targets.insert(no, picked.into_iter().map(|i| all[i].clone()).collect::<Vec<_>>());
    }
    editor.remove(&cuts.into_iter().collect::<Vec<_>>())?;

    let mut fonts = Fonts::default();
    let mut drawn = Vec::new();
    // 何度も貼った同じ画像は、1つだけ埋め込む
    let mut pictures = HashMap::new();
    for (no, edits) in pages {
        let to_pdf = editor.to_pdf(no)?;
        let targets = targets.remove(&no).unwrap_or_default();
        let unit = doc.page_info(no).map_or(1., |info| info.unit);
        let mut canvas = Canvas::new(to_pdf);
        let used = draw::draw(&mut canvas, edits, &targets, unit, &mut fonts, |picture| {
            let image = match pictures.entry(picture.data.id()) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) => *entry.insert(picture::embed(picture.data.bytes(), &mut editor.out)?),
            };
            let (width, height) = ((picture.x1 - picture.x0).abs(), (picture.y1 - picture.y0).abs());
            editor.place(no, image, if picture.rotate % 180 == 0 { [width, height] } else { [height, width] })?;
            Ok(editor.add_resource(no, "XObject", image)?)
        })?;
        drawn.push((no, canvas.ops, used));
    }

    // 使う文字が全部そろってから、フォントを1つずつ埋め込む
    let embedded = fonts.list.iter().map(|f| Ok(embed_font(f.subset()?, &mut editor.out))).collect::<Result<Vec<_>>>()?;
    for (no, ops, used) in drawn {
        let ops = used.settle(ops, |font| Ok(editor.add_resource(no, "Font", embedded[font])?))?;
        editor.append(no, &ops)?;
    }
    Ok(editor.build()?)
}

/// 中身を消す範囲。白く塗るだけのものと、面積の無いものは含めない
fn region(r: &edit::Region) -> Option<Region> {
    let area = [r.x0.min(r.x1), r.y0.min(r.y1), r.x0.max(r.x1), r.y0.max(r.y1)];
    let is_erased = r.mode != Mode::White && area[0] < area[2] && area[1] < area[3];
    is_erased.then_some(Region { area, touch: r.mode == Mode::Touch })
}

fn embed_font(font: Subset, out: &mut Output) -> Id {
    let number = |v: f32| Object::Real(v.into());
    let name = || Object::name(&font.name);
    let (kind, key, header) = match font.cff {
        true => ("CIDFontType0", "FontFile3", ("Subtype", Object::name("CIDFontType0C"))),
        false => ("CIDFontType2", "FontFile2", ("Length1", Object::Int(font.file.len() as i64))),
    };
    let file = out.add(Object::Stream(Dict::new([header]), font.file.into()));
    let descriptor = out.add(Object::Dict(Dict::new([
        ("Type", Object::name("FontDescriptor")),
        ("FontName", name()),
        ("Flags", Object::Int(4)),
        ("FontBBox", Object::numbers(font.bbox.map(f64::from))),
        ("ItalicAngle", number(font.italic_angle)),
        ("Ascent", number(font.ascent)),
        ("Descent", number(font.descent)),
        ("CapHeight", number(font.cap_height)),
        ("StemV", Object::Int(80)),
        (key, Object::Ref(file)),
    ])));
    let system = Dict::new([
        ("Registry", Object::Text(b"Adobe".to_vec())),
        ("Ordering", Object::Text(b"Identity".to_vec())),
        ("Supplement", Object::Int(0)),
    ]);
    let widths = Object::numbers(font.widths.iter().map(|w| f64::from(*w)));
    let mut descendant = Dict::new([
        ("Type", Object::name("Font")),
        ("Subtype", Object::name(kind)),
        ("BaseFont", name()),
        ("CIDSystemInfo", Object::Dict(system)),
        ("FontDescriptor", Object::Ref(descriptor)),
        ("DW", Object::Int(1000)),
        ("W", Object::Array(vec![Object::Int(0), widths])),
    ]);
    if !font.cff {
        descendant.set("CIDToGIDMap", Object::name("Identity"));
    }
    let descendant = out.add(Object::Dict(descendant));
    let to_unicode = out.add(Object::Stream(Dict::default(), font.to_unicode.into_bytes().into()));
    out.add(Object::Dict(Dict::new([
        ("Type", Object::name("Font")),
        ("Subtype", Object::name("Type0")),
        ("BaseFont", name()),
        ("Encoding", Object::name("Identity-H")),
        ("DescendantFonts", Object::refs([descendant])),
        ("ToUnicode", Object::Ref(to_unicode)),
    ])))
}

#[cfg(test)]
mod tests {
    use super::super::document::{open, Document};
    use super::super::one_page;
    use super::*;
    use crate::text_run::TextRun;
    use std::sync::Arc;

    fn state(json: &str) -> State {
        serde_json::from_str(json).unwrap()
    }

    /// 保存して開き直したPDF
    fn saved(data: &[u8], state: &State) -> Result<Document> {
        let doc = open(data.to_vec())?;
        Document::from_bytes(&Arc::new(apply(&doc, Editor::new(&doc.source()), &state.applied(None))?.finish()))
    }

    /// 見た目の位置（pt）の色（BGR）
    fn color(doc: &mut Document, x: usize, y: usize) -> [u8; 3] {
        let image = doc.view(0).unwrap().render(2.).unwrap();
        let at = (y * 2 * image.width as usize + x * 2) * 4;
        image.bgra[at..at + 3].try_into().unwrap()
    }

    #[test]
    fn additions_come_out_where_they_are_placed() {
        let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGP4z8AAAAMBAQDJ/pLvAAAAAElFTkSuQmCC";
        let add = state(&format!(
            r##"{{"texts":[{{"x":50,"y":50,"text":"注記A\n二行目","size":12,"color":"#d92d20","bg":true}}],
            "boxes":[{{"x0":10,"y0":10,"x1":90,"y1":90,"color":"#0000ff","width":2}},
                {{"x0":300,"y0":100,"x1":380,"y1":140,"color":"#ff00ff","width":2,"round":true}},
                {{"x0":300,"y0":200,"x1":380,"y1":240,"color":"#ff00ff","width":2,"rings":[[[0,0],[1,0],[0,1]],[[0.1,0.1],[0.1,0.3],[0.3,0.1]]]}}],
            "arrows":[{{"x0":200,"y0":300,"x1":300,"y1":300,"color":"#00ff00","width":2}},
                {{"x0":200,"y0":330,"x1":300,"y1":330,"color":"#00ff00","width":2,"plain":true}}],
            "groups":[{{"name":"A","color":"","on":true}}],
            "regions":[{{"x0":120,"y0":10,"x1":160,"y1":50,"mode":"white","group":"A"}}],
            "images":[{{"x0":200,"y0":10,"x1":240,"y1":50,"data":"{png}"}}]}}"##
        ));
        let boxes = ["/MediaBox[0 0 400 400]", "/MediaBox[0 0 500 500]/CropBox[20 30 420 430]"];
        // 元の中身が変えた座標や色、余分なQの影響を受けない
        let contents = ["", "q 3 0 0 3 0 0 cm 1 0 0 rg", "Q Q 0.5 0 0 0.5 9 9 cm", "0.5 g 0 0 500 500 re f"];
        for page in [0, 90, 180, 270].into_iter().flat_map(|r| boxes.map(|b| format!("/Rotate {r}{b}"))) {
            for content in contents {
                let data = one_page(&page, content);
                let mut doc = saved(&data, &add).unwrap();
                let view = doc.view(0).unwrap();
                let at = |text: &str| view.find(&crate::search::normalize(text)).unwrap()[0].areas[0];
                let ([x, top, _, bottom], [x2, top2, ..]) = (at("注記A"), at("二行目"));
                assert!((x - 50.).abs() < 1.5 && (x2 - 50.).abs() < 1.5, "{page} {content}: {x} {x2}");
                assert!(top < 55. && bottom > 60. && (top2 - top - 15.).abs() < 0.1, "{page} {content}: {top} {bottom} {top2}");
                assert_eq!(color(&mut doc, 10, 40), [255, 0, 0], "枠線 {page} {content}");
                for (x, y) in [(300, 120), (380, 120), (340, 100), (340, 140)] {
                    assert_eq!(color(&mut doc, x, y), [255, 0, 255], "楕円 {page} {content}");
                }
                assert_ne!(color(&mut doc, 300, 100), [255, 0, 255], "楕円の角 {page} {content}");
                for (x, y) in [(340, 200), (300, 220), (340, 220), (308, 208)] {
                    assert_eq!(color(&mut doc, x, y), [255, 0, 255], "合成した図形 {page} {content}");
                }
                assert_ne!(color(&mut doc, 380, 220), [255, 0, 255], "合成した図形の外 {page} {content}");
                assert_eq!(color(&mut doc, 220, 300), [0, 255, 0], "矢印 {page} {content}");
                assert_eq!(color(&mut doc, 298, 330), [0, 255, 0], "線 {page} {content}");
                assert_eq!([298, 301].map(|y| color(&mut doc, 294, y)), [[0, 255, 0]; 2], "矢の先 {page} {content}");
                assert_ne!(color(&mut doc, 294, 332), [0, 255, 0], "線に矢の先は無い {page} {content}");
                assert_eq!(color(&mut doc, 140, 30), [255; 3], "白塗り {page} {content}");
                assert_eq!(color(&mut doc, 220, 30), [0, 0, 255], "画像 {page} {content}");
                // 画面に出すものも、保存したものと同じ
                let mut shown = Document::from_bytes(&Arc::new(data)).unwrap();
                let shown = shown.preview(&[], &add, 0).unwrap().render(2.).unwrap();
                assert!(shown.bgra == doc.view(0).unwrap().render(2.).unwrap().bgra, "{page} {content}");
            }
        }
    }

    /// 寸法の数字は、保存する時の縮尺で書かれる
    #[test]
    fn dimensions_show_the_real_length() {
        let texts = |page: &str, json: &str| {
            let doc = saved(&one_page(page, ""), &state(json)).unwrap();
            doc.page_text(0).unwrap()
        };
        // 100mmの線
        let dim = r##""dims":[{"x0":50,"y0":100,"x1":333.4646,"y1":100,"color":"#d92d20","width":1,"size":10}]"##;
        for turned in ["", "/Rotate 90"] {
            let page = format!("/MediaBox[0 0 400 400]{turned}");
            assert_eq!(texts(&page, &format!("{{{dim}}}")).trim(), "100");
            assert_eq!(texts(&page, &format!(r#"{{{dim},"scales":[{{"page":0,"by":50}}]}}"#)).trim(), "5000");
        }
        assert_eq!(texts("/MediaBox[0 0 400 400]/UserUnit 2", &format!("{{{dim}}}")).trim(), "200");
        // 数字の後ろは白く抜け、線はその両側に残る
        let data = one_page("/MediaBox[0 0 400 400]", "0.5 g 0 0 400 400 re f");
        let mut doc = saved(&data, &state(&format!("{{{dim}}}"))).unwrap();
        assert_eq!(color(&mut doc, 100, 100), [0x20, 0x2d, 0xd9]);
        assert_eq!(color(&mut doc, 184, 95), [255; 3]);
        assert_eq!(state(r#"{"scales":[{"page":0,"by":50}]}"#).applied(None).len(), 0);
    }

    /// 線・枠・文字のあるページ。文字の下にも線が通っている
    const DRAWING: &str = "0.5 w 50 700 m 250 700 l S 100 100 50 40 re S \
        BT /F 12 Tf 60 697 Td (100.5) Tj 100 0 Td (R 25) Tj ET \
        BT 0 0 1 rg /F 10 Tf 0 1 -1 0 300 400 Tm (H=300) Tj ET";

    fn runs(data: &[u8]) -> Vec<TextRun> {
        Document::from_bytes(&Arc::new(data.to_vec())).unwrap().text_runs(0, &[]).unwrap()
    }

    fn edit(run: &TextRun, text: &str) -> State {
        let (x, y, old) = (run.origin.x, run.origin.y, &run.text);
        state(&serde_json::json!({"edits": [{"x": x, "y": y, "old": old, "text": text}]}).to_string())
    }

    fn close(a: &TextRun, b: &TextRun) -> bool {
        let near = |a: f32, b: f32, by: f32| (a - b).abs() < by;
        near(a.origin.x, b.origin.x, 0.05)
            && near(a.origin.y, b.origin.y, 0.05)
            && near(a.dir.x, b.dir.x, 0.01)
            && near(a.dir.y, b.dir.y, 0.01)
            && near(a.size, b.size, 0.05)
            && a.color == b.color
    }

    #[test]
    fn existing_text_is_rewritten_in_place() {
        let boxes = ["/MediaBox[0 0 400 800]", "/MediaBox[0 0 400 800]/CropBox[20 30 380 790]"];
        for page in [0, 90, 180, 270].into_iter().flat_map(|r| boxes.map(|b| format!("/Rotate {r}{b}"))) {
            let data = one_page(&page, DRAWING);
            let before = runs(&data);
            assert_eq!(before.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(), ["100.5", "R 25", "H=300"], "{page}");
            for (i, new) in ["98.75", "R 30", "高さ=310"].into_iter().enumerate() {
                let edited = edit(&before[i], new);
                let mut doc = saved(&data, &edited).unwrap();
                let mut after = doc.text_runs(0, &[]).unwrap();
                // 書き換えた文字は最後に書かれる
                let changed = after.pop().unwrap();
                assert!(changed.text == new && close(&changed, &before[i]), "{page} {changed:?} {:?}", before[i]);
                let mut left = before.clone();
                left.remove(i);
                assert!(after.len() == 2 && after.iter().zip(&left).all(|(a, b)| a.text == b.text && close(a, b)), "{after:?}");
                let mut shown = Document::from_bytes(&Arc::new(data.clone())).unwrap();
                let shown = shown.preview(&[], &edited, 0).unwrap().render(1.).unwrap();
                assert!(shown.bgra == doc.view(0).unwrap().render(1.).unwrap().bgra, "{page} {new}");
            }
        }
    }

    /// 長体の文字は、大きさも詰め具合も保って書き換える
    #[test]
    fn condensed_text_stays_condensed() {
        let data = one_page("/MediaBox[0 0 400 800]", "BT /F 12 Tf 60 Tz 60 700 Td (12345678) Tj ET");
        let before = &runs(&data)[0];
        assert!((before.size - 12.).abs() < 0.05, "{before:?}");
        let after = &saved(&data, &edit(before, "87654321")).unwrap().text_runs(0, &[]).unwrap()[0];
        assert!(close(after, before) && (after.width - before.width).abs() < 0.5, "{after:?} {before:?}");
    }

    #[test]
    fn rewritten_text_can_be_rewritten_again() {
        let data = one_page("/MediaBox[0 0 400 800]", DRAWING);
        let texts = |data: &[u8]| runs(data).into_iter().map(|r| r.text).collect::<Vec<_>>();
        let change = |data: &[u8], old: &str, new: &str| {
            let run = runs(data).into_iter().find(|r| r.text == old).unwrap();
            let doc = open(data.to_vec()).unwrap();
            apply(&doc, Editor::new(&doc.source()), &edit(&run, new).applied(None)).unwrap().finish()
        };
        let once = change(&data, "100.5", "寸法 88");
        assert_eq!(texts(&once), ["R 25", "H=300", "寸法 88"]);
        assert_eq!(texts(&change(&once, "寸法 88", "77")), ["R 25", "H=300", "77"]);
        // 空にすると、消すだけ
        assert_eq!(texts(&change(&once, "寸法 88", "")), ["R 25", "H=300"]);
        let missing = state(r#"{"edits":[{"x":60,"y":103,"old":"999","text":"1"}]}"#);
        assert!(saved(&data, &missing).err().unwrap().to_string().contains("999"));
    }

    /// 文字列の一部だけを直した編集内容（前の版で作ったものなど）も使える
    #[test]
    fn edits_of_a_part_are_kept() {
        let data = one_page("/MediaBox[0 0 400 800]", "BT /F 10 Tf 60 700 Td (WIDTH 100 mm) Tj ET");
        let whole = &runs(&data)[0];
        let edited = state(&serde_json::json!({"edits": [{"x": 60, "y": whole.origin.y, "old": "WIDTH", "text": "W"}]}).to_string());
        let mut doc = Document::from_bytes(&Arc::new(data.clone())).unwrap();
        let shown: Vec<_> = doc.text_runs(0, &edited.edits).unwrap().into_iter().map(|r| r.text).collect();
        assert_eq!(shown, ["WIDTH", "100 mm"]);
        let after: Vec<_> = saved(&data, &edited).unwrap().text_runs(0, &[]).unwrap().into_iter().map(|r| r.text).collect();
        assert_eq!(after, ["100 mm", "W"]);
    }

    #[test]
    fn erase_follows_groups_and_modes() {
        for page in ["/MediaBox[0 0 400 800]", "/MediaBox[0 0 400 800]/Rotate 180"] {
            let data = one_page(page, DRAWING);
            let turned = page.contains("Rotate");
            let region = |mode: &str, on: bool| {
                let [x0, y0, x1, y1] = if turned { [280, 690, 360, 715] } else { [40, 85, 120, 110] };
                state(&format!(
                    r##"{{"groups":[{{"name":"A","color":"#fff","on":{on}}}],
                    "regions":[{{"page":0,"x0":{x0},"y0":{y0},"x1":{x1},"y1":{y1},"mode":"{mode}","group":"A"}}]}}"##
                ))
            };
            // 文字、範囲の中の線、範囲の外の線
            let left = |mut doc: Document| {
                let text = doc.text_runs(0, &[]).unwrap().iter().any(|r| r.text == "100.5");
                let [inside, outside] = [55, 200].map(|x| {
                    let mut at = |x, y| (y - 1..=y).any(|y| color(&mut doc, x, y) != [255; 3]);
                    if turned { at(400 - x, 700) } else { at(x, 100) }
                });
                (text, inside, outside)
            };
            let after = |state: &State| left(saved(&data, state).unwrap());
            assert_eq!(after(&region("erase", false)), (true, true, true));
            assert_eq!(after(&region("erase", true)), (false, true, true));
            assert_eq!(after(&region("touch", true)), (false, false, false));
            assert_eq!(after(&region("white", true)), (true, false, true));
            // 閲覧画面は、ページごとに分けたものを渡す
            assert_eq!(after(&region("touch", true).by_page()[&0]), (false, false, false));
            let doc = open(data.clone()).unwrap();
            let shown = region("erase", false).applied(Some(&["A".into()]));
            let out = apply(&doc, Editor::new(&doc.source()), &shown).unwrap().finish();
            assert_eq!(left(Document::from_bytes(&Arc::new(out)).unwrap()), (false, true, true));
        }
    }

    /// 同じページの文字の修正と範囲は、どちらも元の文字に対して働く
    #[test]
    fn rewriting_and_erasing_together() {
        let data = one_page("/MediaBox[0 0 400 800]", DRAWING);
        let mut both = edit(&runs(&data)[1], "R 30");
        both.regions = state(r#"{"regions":[{"x0":120,"y0":110,"x1":40,"y1":85}]}"#).regions;
        let texts: Vec<_> = saved(&data, &both).unwrap().text_runs(0, &[]).unwrap().into_iter().map(|r| r.text).collect();
        assert_eq!(texts, ["H=300", "R 30"]);
    }
}
