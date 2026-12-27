//! リンク・しおり・印刷上のページ番号を読む。壊れたPDFで終わらなくならないよう、数と深さに上限を設ける

use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_syntax::object::{self as read, MaybeRef, ObjectIdentifier};
use hayro::hayro_syntax::Pdf;
use hayro::kurbo::{Point, Rect};
use std::collections::{HashMap, HashSet};

/// 名前や番号の木をたどる深さ
const MAX_DEPTH: usize = 32;
/// 1回に見る木の節の数
const MAX_NODES: usize = 10_000;
/// しおりの数
const MAX_ENTRIES: usize = 50_000;
/// しおりの字下げの深さ
const MAX_LEVEL: usize = 64;
/// 1ページのリンクの数
const MAX_LINKS: usize = 5_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// `top`は、見た目どおり（回転後）のページの上端からの距離（pt）
    Page { page: usize, top: Option<f32> },
    Uri(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    /// 見た目どおりのページでの範囲（左・上・右・下、pt）
    pub area: [f32; 4],
    pub to: Target,
}

/// しおりの1行
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub title: String,
    pub depth: usize,
    /// 最初から下の段を開いておく
    pub open: bool,
    pub to: Option<Target>,
}

/// ページの、元のPDFでの番号から何ページ目かを引く表
pub(crate) type Numbers = HashMap<ObjectIdentifier, usize>;

pub(crate) fn numbers(pdf: &Pdf) -> Numbers {
    pdf.pages().iter().enumerate().filter_map(|(i, p)| Some((p.raw().obj_id()?, i))).collect()
}

fn catalog(pdf: &Pdf) -> Option<read::Dict<'_>> {
    pdf.xref().get(pdf.xref().root_id())
}

pub(crate) fn links(pdf: &Pdf, numbers: &Numbers, page: usize) -> Vec<Link> {
    let Some(from) = pdf.pages().get(page) else { return Vec::new() };
    let shown = from.initial_transform(true).to_kurbo();
    let mut out = Vec::new();
    let annots = from.raw().get::<read::Array>("Annots");
    for annot in annots.iter().flat_map(|a| a.iter::<read::Dict>()).take(MAX_LINKS) {
        // 2 は非表示、32 は画面では見せない
        let hidden = annot.get::<i32>("F").unwrap_or(0) & (2 | 32) != 0;
        if hidden || crate::combine::name(&annot, "Subtype") != "Link" {
            continue;
        }
        let Some(to) = target(pdf, numbers, &annot, page) else { continue };
        for area in areas(&annot) {
            let r = shown.transform_rect_bbox(area);
            out.push(Link { area: [r.x0, r.y0, r.x1, r.y1].map(|v| v as f32), to: to.clone() });
        }
    }
    out
}

/// 2行にわたるリンクは、行ごとの範囲があればそれを使う
fn areas(annot: &read::Dict) -> Vec<Rect> {
    let list = |key| -> Vec<f64> {
        annot.get::<read::Array>(key).iter().flat_map(|a| a.iter::<f32>()).map(f64::from).take(8 * 64).collect()
    };
    let whole = match list("Rect")[..] {
        [a, b, c, d] => Rect::new(a, b, c, d).abs(),
        _ => return Vec::new(),
    };
    let quads: Vec<Rect> = list("QuadPoints")
        .as_chunks::<8>()
        .0
        .iter()
        .map(|q| Rect::from_points((q[0], q[1]), (q[2], q[3])).union_pt((q[4], q[5])).union_pt((q[6], q[7])))
        .collect();
    let is_inside = |q: &Rect| q.area() > 0. && whole.inflate(2., 2.).contains_rect(*q);
    if !quads.is_empty() && quads.iter().all(is_inside) {
        quads
    } else {
        vec![whole]
    }
}

/// リンクやしおりの行き先
fn target(pdf: &Pdf, numbers: &Numbers, from: &read::Dict, page: usize) -> Option<Target> {
    let Some(action) = from.get::<read::Dict>("A") else {
        return place(pdf, numbers, from.get::<read::Object>("Dest")?);
    };
    let to = |page: usize| (page < pdf.pages().len()).then_some(Target::Page { page, top: None });
    match crate::combine::name(&action, "S").as_str() {
        "GoTo" => place(pdf, numbers, action.get::<read::Object>("D")?),
        "URI" => Some(Target::Uri(text(action.get::<read::String>("URI")?.as_bytes()))),
        "Named" => match crate::combine::name(&action, "N").as_str() {
            "NextPage" => to(page + 1),
            "PrevPage" => to(page.checked_sub(1)?),
            "FirstPage" => to(0),
            "LastPage" => to(pdf.pages().len().checked_sub(1)?),
            _ => None,
        },
        _ => None,
    }
}

fn place(pdf: &Pdf, numbers: &Numbers, dest: read::Object) -> Option<Target> {
    let dest = explicit(pdf, dest)?;
    let to = dest.raw_iter().next()?;
    let page = match to.as_obj_ref() {
        Some(id) => *numbers.get(&id.into())?,
        // 決まりには反するが、番号で書くソフトがある
        None => match to {
            MaybeRef::NotRef(read::Object::Number(n)) => usize::try_from(n.as_i64()).ok()?,
            _ => return None,
        },
    };
    let shown = pdf.pages().get(page)?.initial_transform(true).to_kurbo();
    // ページ自身は読まない（読むと、そのページが飛ばされて位置がずれることがある）
    let mut rest = dest.raw_iter().skip(1).map(|v| match v {
        MaybeRef::Ref(id) => pdf.xref().get::<read::Object>(id.into()),
        MaybeRef::NotRef(v) => Some(v),
    });
    let kind = rest.next().flatten().and_then(|k| k.into_name()).map(|k| k.to_vec()).unwrap_or_default();
    // 空欄（null）は「今のまま」なので、位置を決めない
    let at: Vec<Option<f64>> = rest.take(4).map(|v| Some(v?.into_number()?.as_f64())).collect();
    let at = |i: usize| at.get(i).copied().flatten();
    let point = match kind.as_slice() {
        b"XYZ" => at(1).map(|y| Point::new(at(0).unwrap_or(0.), y)),
        b"FitH" | b"FitBH" => at(0).map(|y| Point::new(0., y)),
        b"FitR" => at(3).map(|y| Point::new(at(0).unwrap_or(0.), y)),
        _ => None,
    };
    let top = point.map(|p| (shown * p).y as f32).filter(|y| y.is_finite());
    Some(Target::Page { page, top: top.map(|y| y.max(0.)) })
}

/// 名前で書かれた行き先を、ページと位置の並びに直す
pub(crate) fn explicit<'a>(pdf: &'a Pdf, dest: read::Object<'a>) -> Option<read::Array<'a>> {
    let found = match dest {
        read::Object::Array(dest) => return Some(dest),
        read::Object::Name(name) => catalog(pdf)?.get::<read::Dict>("Dests")?.get::<read::Object>(&*name)?,
        read::Object::String(name) => {
            let tree = catalog(pdf)?.get::<read::Dict>("Names")?.get::<read::Dict>("Dests")?;
            find(&tree, name.as_bytes(), 0, &mut 0)?
        }
        _ => return None,
    };
    match found {
        read::Object::Array(dest) => Some(dest),
        read::Object::Dict(dict) => dict.get("D"),
        _ => None,
    }
}

/// 名前の木から探す。範囲の書かれた枝は、入っているはずのものだけ見る
fn find<'a>(node: &read::Dict<'a>, name: &[u8], depth: usize, seen: &mut usize) -> Option<read::Object<'a>> {
    *seen += 1;
    if depth > MAX_DEPTH || *seen > MAX_NODES {
        return None;
    }
    let limits: Vec<read::String> = node.get::<read::Array>("Limits").iter().flat_map(|l| l.iter()).collect();
    if let [from, to] = &limits[..] {
        if name < from.as_bytes() || name > to.as_bytes() {
            return None;
        }
    }
    if let Some(names) = node.get::<read::Array>("Names") {
        let mut items = names.iter::<read::Object>();
        while let (Some(key), Some(value)) = (items.next(), items.next()) {
            if key.into_string().is_some_and(|k| k.as_bytes() == name) {
                return Some(value);
            }
        }
    }
    node.get::<read::Array>("Kids")?.iter::<read::Dict>().find_map(|kid| find(&kid, name, depth + 1, seen))
}

/// しおりを、上から順に
pub(crate) fn outline(pdf: &Pdf, numbers: &Numbers) -> Vec<Entry> {
    let entry = |(depth, item): (usize, read::Dict)| {
        let title = item.get::<read::String>("Title").map(|t| text(t.as_bytes())).unwrap_or_default();
        Entry {
            title: title.split_whitespace().collect::<Vec<_>>().join(" "),
            depth,
            open: is_open(&item),
            to: target(pdf, numbers, &item, 0),
        }
    };
    marks(pdf).into_iter().map(entry).collect()
}

/// 文書のプロパティ（題名・作成者など）に書かれた文字。同じことを別に書いたXMLがあれば、それも
pub(crate) fn properties(pdf: &Pdf) -> Vec<String> {
    let info = pdf.metadata();
    let texts = [&info.title, &info.author, &info.subject, &info.keywords, &info.creator, &info.producer];
    let xml = catalog(pdf).and_then(|c| c.get::<read::Stream>("Metadata")).and_then(|m| m.decoded_data().ok().map(|d| text(&d)));
    texts.into_iter().flatten().map(|t| text(t)).chain(xml).collect()
}

/// 下の段を、最初から開いておくしおりか
pub(crate) fn is_open(mark: &read::Dict) -> bool {
    mark.get::<i32>("Count").is_some_and(|n| n > 0)
}

/// しおりの中身を、段の深さと一緒に上から順に
pub(crate) fn marks(pdf: &Pdf) -> Vec<(usize, read::Dict<'_>)> {
    let mut out = Vec::new();
    let Some(top) = catalog(pdf).and_then(|c| c.get::<read::Dict>("Outlines")) else { return out };
    let mut seen = HashSet::new();
    // これから見るもの。下の段を先に見る
    let mut waiting: Vec<_> = top.get_raw::<read::Dict>("First").map(|v| (v, 0)).into_iter().collect();
    while let Some((item, depth)) = waiting.pop() {
        if out.len() >= MAX_ENTRIES || item.as_obj_ref().is_some_and(|id| !seen.insert(ObjectIdentifier::from(id))) {
            continue;
        }
        let item = match item {
            MaybeRef::Ref(id) => pdf.xref().get::<read::Dict>(id.into()),
            MaybeRef::NotRef(item) => Some(item),
        };
        let Some(item) = item else { continue };
        waiting.extend(item.get_raw::<read::Dict>("Next").map(|v| (v, depth)));
        if depth < MAX_LEVEL {
            waiting.extend(item.get_raw::<read::Dict>("First").map(|v| (v, depth + 1)));
        }
        out.push((depth, item));
    }
    out
}

/// 印刷上のページ番号を全ページ分。書かれていないPDFでは空
pub(crate) fn labels(pdf: &Pdf) -> Vec<String> {
    let mut ranges = Vec::new();
    if let Some(tree) = catalog(pdf).and_then(|c| c.get::<read::Dict>("PageLabels")) {
        collect(&tree, 0, &mut 0, &mut ranges);
    }
    ranges.sort_by_key(|(from, _)| *from);
    if ranges.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(pdf.pages().len());
    let mut at = 0;
    for page in 0..pdf.pages().len() {
        while ranges.get(at + 1).is_some_and(|(from, _)| *from <= page) {
            at += 1;
        }
        let (from, label) = &ranges[at];
        out.push(if *from <= page { label.of(page - from) } else { String::new() });
    }
    out
}

struct Label {
    prefix: String,
    style: String,
    first: usize,
}

impl Label {
    fn of(&self, nth: usize) -> String {
        let no = self.first.saturating_add(nth);
        let no = match self.style.as_str() {
            "D" => no.to_string(),
            "R" => roman(no),
            "r" => roman(no).to_lowercase(),
            "A" => letters(no),
            "a" => letters(no).to_lowercase(),
            _ => String::new(),
        };
        format!("{}{no}", self.prefix)
    }
}

fn collect(node: &read::Dict, depth: usize, seen: &mut usize, out: &mut Vec<(usize, Label)>) {
    *seen += 1;
    if depth > MAX_DEPTH || *seen > MAX_NODES {
        return;
    }
    if let Some(items) = node.get::<read::Array>("Nums") {
        let mut items = items.iter::<read::Object>();
        while let (Some(from), Some(label)) = (items.next(), items.next()) {
            let from = from.into_number().and_then(|n| usize::try_from(n.as_i64()).ok());
            let (Some(from), Some(label)) = (from, label.into_dict()) else { continue };
            let label = Label {
                prefix: label.get::<read::String>("P").map(|p| text(p.as_bytes())).unwrap_or_default(),
                style: crate::combine::name(&label, "S"),
                first: label.get::<i32>("St").and_then(|n| usize::try_from(n).ok()).unwrap_or(1),
            };
            out.push((from, label));
        }
    }
    for kid in node.get::<read::Array>("Kids").iter().flat_map(|k| k.iter::<read::Dict>()) {
        collect(&kid, depth + 1, seen, out);
    }
}

fn roman(mut no: usize) -> String {
    // 長くなりすぎる番号は、普通の数字で出す
    if no == 0 || no >= 5000 {
        return no.to_string();
    }
    let marks = [
        (1000, "M"), (900, "CM"), (500, "D"), (400, "CD"), (100, "C"), (90, "XC"),
        (50, "L"), (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I"),
    ];
    let mut out = String::new();
    for (value, mark) in marks {
        while no >= value {
            out += mark;
            no -= value;
        }
    }
    out
}

/// A〜Z、AA〜ZZ、AAA〜
fn letters(no: usize) -> String {
    let Some(no) = no.checked_sub(1).filter(|n| *n < 26 * 40) else { return no.to_string() };
    char::from(b'A' + (no % 26) as u8).to_string().repeat(no / 26 + 1)
}

/// PDFの文字列（UTF-16・UTF-8・PDF独自の1バイト文字）を読む
fn text(bytes: &[u8]) -> String {
    let wide = |rest: &[u8], read: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|b| read([b[0], b[1]])).collect();
        String::from_utf16_lossy(&units)
    };
    let text = match bytes {
        [0xFE, 0xFF, rest @ ..] => wide(rest, u16::from_be_bytes),
        [0xFF, 0xFE, rest @ ..] => wide(rest, u16::from_le_bytes),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        // 目印を付けずにUTF-8で書くソフトがある
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => text.to_owned(),
            Err(_) => bytes.iter().map(|&b| single(b)).collect(),
        },
    };
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

fn single(b: u8) -> char {
    const HIGH: [char; 33] = [
        '•', '†', '‡', '…', '—', '–', 'ƒ', '⁄', '‹', '›', '−', '‰', '„', '“', '”', '‘', '’', '‚', '™', 'ﬁ', 'ﬂ',
        'Ł', 'Œ', 'Š', 'Ÿ', 'Ž', 'ı', 'ł', 'œ', 'š', 'ž', ' ', '€',
    ];
    const LOW: [char; 8] = ['˘', 'ˇ', 'ˆ', '˙', '˝', '˛', '˚', '˜'];
    match b {
        0x18..=0x1F => LOW[usize::from(b - 0x18)],
        0x80..=0xA0 => HIGH[usize::from(b - 0x80)],
        _ => char::from(b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::object::{Dict, Object};
    use crate::write::Output;
    use crate::Document;

    fn dict<const N: usize>(items: [(&str, Object<'static>); N]) -> Object<'static> {
        Object::Dict(Dict::new(items))
    }

    fn open(out: Output<'static>, pages: &[crate::object::Id], catalog: Dict<'static>) -> Document {
        Document::from_bytes(out.finish(pages, catalog), None, 1).unwrap()
    }

    #[test]
    fn reads_links_by_place_and_by_name() {
        let mut out = Output::default();
        let pages = [(); 3].map(|()| out.reserve());
        let dest = |page, at| Object::Array(vec![Object::Ref(page), Object::name("XYZ"), Object::Null, Object::Int(at), Object::Null]);
        let rect = || Object::numbers([50., 20., 10., 40.]);
        let link = |key: &str, value| dict([("Subtype", Object::name("Link")), ("Rect", rect()), (key, value)]);
        let go = |to| dict([("S", Object::name("GoTo")), ("D", to)]);
        let uri = dict([("S", Object::name("URI")), ("URI", Object::Text("https://example.com/".into()))]);
        let quads = Object::numbers([10., 40., 50., 40., 10., 32., 50., 32., 10., 28., 30., 28., 10., 20., 30., 20.]);
        let annots = vec![
            link("Dest", dest(pages[1], 150)),
            link("A", go(Object::Text("ch.2".into()))),
            link("Dest", Object::name("old")),
            link("A", go(Object::Text("無い名前".into()))),
            link("A", uri),
            dict([("Subtype", Object::name("Link")), ("Rect", rect()), ("QuadPoints", quads), ("Dest", dest(pages[0], 200))]),
            dict([("Subtype", Object::name("Link")), ("Rect", rect()), ("F", Object::Int(2)), ("Dest", dest(pages[0], 0))]),
        ];
        for (i, &id) in pages.iter().enumerate() {
            let rotate = if i == 2 { 90 } else { 0 };
            let mut page = Dict::new([
                ("Type", Object::name("Page")),
                ("MediaBox", Object::numbers([0., 0., 100., 200.])),
                ("Rotate", Object::Int(rotate)),
            ]);
            if i == 0 {
                page.set("Annots", Object::Array(annots.clone()));
            }
            out.set(id, Object::Dict(page));
        }
        let leaf = |from: &str, to: &str, items| {
            dict([("Limits", Object::Array(vec![Object::Text(from.into()), Object::Text(to.into())])), ("Names", Object::Array(items))])
        };
        let first = out.add(leaf("a", "b", vec![Object::Text("a".into()), dest(pages[0], 0)]));
        let named = dict([("D", Object::Array(vec![Object::Ref(pages[2]), Object::name("XYZ"), Object::Int(30), Object::Int(0)]))]);
        let second = out.add(leaf("ch.1", "ch.9", vec![Object::Text("ch.2".into()), named]));
        // 自分を指す枝があっても終わる
        let tree = out.reserve();
        out.set(tree, dict([("Kids", Object::refs([first, second, tree]))]));
        let catalog = Dict::new([
            ("Names", dict([("Dests", Object::Ref(tree))])),
            ("Dests", dict([("old", dest(pages[1], 200))])),
        ]);
        let doc = open(out, &pages, catalog);

        let whole = [10., 160., 50., 180.];
        let to = |page, top| Target::Page { page, top: Some(top) };
        let want = [
            (whole, to(1, 50.)),
            // 90度回したページでは、左からの30が上からの30になる
            (whole, to(2, 30.)),
            (whole, to(1, 0.)),
            (whole, Target::Uri("https://example.com/".into())),
            ([10., 160., 50., 168.], to(0, 0.)),
            ([10., 172., 30., 180.], to(0, 0.)),
        ];
        let links = doc.links(0);
        assert_eq!(links, want.map(|(area, to)| Link { area, to }));
        assert!(doc.links(1).is_empty() && doc.links(9).is_empty());
    }

    #[test]
    fn reads_the_outline_even_when_it_loops() {
        let mut out = Output::default();
        let page = out.add(dict([("Type", Object::name("Page")), ("MediaBox", Object::numbers([0., 0., 100., 200.]))]));
        let [one, two, inner] = [(); 3].map(|()| out.reserve());
        let fit = || Object::Array(vec![Object::Ref(page), Object::name("Fit")]);
        let wide = |t: &str| Object::Text([vec![0xFE, 0xFF], t.encode_utf16().flat_map(u16::to_be_bytes).collect()].concat());
        out.set(one, dict([("Title", wide("第8章 \n外部入出力")), ("First", Object::Ref(inner)), ("Count", Object::Int(1)), ("Dest", fit()), ("Next", Object::Ref(two))]));
        out.set(inner, dict([("Title", Object::Text(b"8.1 \x8dA\x8e \x80".to_vec())), ("Next", Object::Ref(inner))]));
        out.set(two, dict([("Title", Object::Text("末尾".into())), ("First", Object::Ref(one)), ("Next", Object::Ref(one))]));
        let catalog = Dict::new([("Outlines", dict([("First", Object::Ref(one))]))]);
        let doc = open(out, &[page], catalog);

        let seen: Vec<_> = doc.outline().into_iter().map(|e| (e.title, e.depth, e.open, e.to.is_some())).collect();
        let want = [("第8章 外部入出力", 0, true, true), ("8.1 “A” •", 1, false, false), ("末尾", 0, false, false)];
        assert_eq!(seen, want.map(|(t, d, o, to)| (t.to_owned(), d, o, to)));
    }

    #[test]
    fn numbers_pages_as_printed() {
        let mut out = Output::default();
        let pages = [(); 6].map(|()| out.add(dict([("Type", Object::name("Page")), ("MediaBox", Object::numbers([0., 0., 9., 9.]))])));
        let nums = Object::Array(vec![
            Object::Int(0), dict([("S", Object::name("r"))]),
            Object::Int(2), dict([("S", Object::name("D")), ("St", Object::Int(9))]),
            Object::Int(4), dict([("S", Object::name("A")), ("P", Object::Text("付-".into())), ("St", Object::Int(26))]),
        ]);
        let doc = open(out, &pages, Dict::new([("PageLabels", dict([("Nums", nums)]))]));
        assert_eq!(doc.labels(), ["i", "ii", "9", "10", "付-Z", "付-AA"]);
        assert_eq!((roman(1994), letters(53), roman(0)), ("MCMXCIV".into(), "AAA".into(), "0".into()));
    }
}
