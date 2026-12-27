//! 元のPDFに書き足したPDFを作る。元のPDFは変えない。
//!
//! 元のファイルの後ろに変更だけを足す保存（増分更新）は使わない。消したはずの中身がファイルに残るため、
//! たどれるものだけを新しいファイルに写す。

use crate::combine::{inherited, name, resolve, File, Layers, Map, Source, Waiting};
use crate::cuts::{Cuts, Region};
use crate::leaks::Used;
use crate::lines::{bounds, holds, overlaps};
use crate::object::{Dict, Id, Object};
use crate::parallel::{self, threads};
use crate::rewrite::Rewriter;
use crate::write::Output;
use crate::{widths, Error, FindFont};
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_syntax::content::UntypedIter;
use hayro::hayro_syntax::object::{self as read, DateTime, ObjectIdentifier};
use hayro::hayro_syntax::page::Page;
use hayro::kurbo::Point;
use std::collections::{HashMap, HashSet};

/// 親から受け継ぐ項目。ページの一覧を作り直すので、ページに直接書く
const INHERITED: [&str; 4] = ["Resources", "MediaBox", "CropBox", "Rotate"];
/// 線を描く注釈。線と同じように、消し方によっては範囲に収まるときだけ消す
const DRAWN: [&str; 6] = ["Square", "Circle", "Line", "Polygon", "PolyLine", "Ink"];

pub struct Editor<'a> {
    file: File<'a>,
    map: Map,
    /// 書き出すページの、元のPDFでの番号と新しい番号
    pages: Vec<(usize, Id)>,
    changes: HashMap<usize, Change<'a>>,
    catalog: Dict<'a>,
    /// しおりや文書の情報なども残す
    is_whole: bool,
    /// 書き直して使わなくなったもの。他のページではまだ使われているかもしれない
    removed: HashSet<ObjectIdentifier>,
    /// 書き直した図形と、その中で使える元の資源
    copies: Vec<(Id, read::Dict<'a>)>,
    /// 塗る所を取り除いた模様
    tiles: HashSet<ObjectIdentifier>,
    /// 一部を白くした画像と、その元
    blanked: HashMap<Id, ObjectIdentifier>,
    /// 足した画像の、1画素の大きさ（インチ）
    placed: HashMap<Id, f64>,
    /// ここに足したものは、`add_resource`でページから使える
    pub out: Output<'a>,
}

/// 資源に足すものの、種類・名前・中身
pub(crate) type Added<'a> = (&'static str, String, Object<'a>);

#[derive(Default)]
struct Change<'a> {
    /// 書き直した元の中身。変えていなければ無し
    content: Option<Vec<u8>>,
    resources: Vec<Added<'a>>,
    ops: Vec<u8>,
    /// 元の中身の、対応のない Q の数と、閉じていない q の数
    unbalanced: (usize, usize),
    /// 取り除く注釈が何番目か
    annots: HashSet<usize>,
}

impl<'a> Editor<'a> {
    /// 文書全体。しおりや文書の情報なども残す
    pub fn new(source: &'a Source) -> Self {
        let mut editor = Self::with_pages(source, 0..source.page_count());
        editor.file.leave = &["Pages", "Catalog"];
        editor.is_whole = true;
        editor.out.info = info(&editor.file);
        editor
    }

    /// `page`だけのPDF。画面に出すためのもので、しおりなどは持たない
    pub fn page(source: &'a Source, page: usize) -> Result<Self, Error> {
        if page >= source.page_count() {
            return Err(Error::NoSuchPage);
        }
        let mut editor = Self::with_pages(source, page..page + 1);
        let mut layers = Layers::default();
        editor.file.shared = std::mem::take(&mut editor.map);
        layers.add(&mut editor.file, &mut editor.out);
        editor.map = std::mem::take(&mut editor.file.shared);
        if let Some(layers) = layers.finish() {
            editor.catalog.set("OCProperties", layers);
        }
        Ok(editor)
    }

    fn with_pages(source: &'a Source, pages: std::ops::Range<usize>) -> Self {
        let (file, mut map, mut out) = (File::new(&source.0), Map::new(), Output::default());
        let pages: Vec<_> = pages.map(|page| (page, out.reserve())).collect();
        for &(page, id) in &pages {
            if let Some(old) = file.pdf.pages()[page].raw().obj_id() {
                map.entry(old).or_insert(id);
            }
        }
        Self {
            file,
            map,
            pages,
            changes: HashMap::new(),
            catalog: Dict::default(),
            is_whole: false,
            removed: HashSet::new(),
            copies: Vec::new(),
            tiles: HashSet::new(),
            blanked: HashMap::new(),
            placed: HashMap::new(),
            out,
        }
    }

    fn source(&self, page: usize) -> Result<&'a Page<'a>, Error> {
        self.file.pdf.pages().get(page).ok_or(Error::NoSuchPage)
    }

    /// 見た目どおりの座標（左上が原点・回転後）を、ページの中身の座標に直す行列
    pub fn to_pdf(&self, page: usize) -> Result<[f32; 6], Error> {
        let matrix = self.source(page)?.initial_transform(true).to_kurbo().inverse();
        Ok(matrix.as_coeffs().map(|v| v as f32))
    }

    /// ページの資源の`kind`（FontかXObject）に、他と重ならない名前で登録する
    pub fn add_resource(&mut self, page: usize, kind: &'static str, id: Id) -> Result<String, Error> {
        let resources = self.resources(page)?;
        let added = &mut self.changes.entry(page).or_default().resources;
        let name = free_name(&resources, kind, added);
        added.push((kind, name.clone(), Object::Ref(id)));
        Ok(name)
    }

    fn resources(&mut self, page: usize) -> Result<read::Dict<'a>, Error> {
        let from = self.source(page)?;
        Ok(resources(&mut self.file, from))
    }

    /// それぞれのページから、指定の文字と、範囲の中身を取り除く。残りの文字は動かない。1ページに1回だけ、何かを足す前に使える。
    /// 範囲を消すと、文書全体から、読み上げ用の言葉（代替テキストなど）と、作ったソフトの控えも除く
    pub fn remove(&mut self, pages: &[(usize, Cuts)]) -> Result<(), Error> {
        for (page, cuts) in pages {
            self.source(*page)?;
            if !cuts.regions.is_empty() {
                self.file.silent = true;
                self.remove_annots(*page, &cuts.regions)?;
            }
        }
        let file = &self.file;
        let write = |file: &mut File<'a>, page: &(usize, Cuts)| Rewritten::new(file, page.0, &page.1);
        let made = parallel::map(pages.iter().collect(), threads(), || file.part(), write);
        for ((page, _), made) in pages.iter().zip(made) {
            let made = made?;
            let ids = self.file.adopt(made.out, made.waiting, &mut self.map, &mut self.out);
            let change = self.changes.entry(*page).or_default();
            debug_assert!(change.resources.is_empty(), "足した後には使えない");
            change.resources = made.resources;
            change.resources.iter_mut().for_each(|(_, _, object)| object.relink(&ids));
            change.content = made.content;
            self.removed.extend(made.removed);
            self.tiles.extend(made.tiles);
            let new_id = |id: Id| match ids[id as usize - 1] {
                Object::Ref(id) => Some(id),
                _ => None,
            };
            self.copies.extend(made.copies.into_iter().filter_map(|(id, resources)| Some((new_id(id)?, resources))));
            self.blanked.extend(made.blanked.into_iter().filter_map(|(id, old)| Some((new_id(id)?, old))));
        }
        Ok(())
    }

    /// 範囲にかかる注釈と、それに付いた返信などを取り除く
    fn remove_annots(&mut self, page: usize, regions: &[Region]) -> Result<(), Error> {
        let from = self.source(page)?;
        let to_view = from.initial_transform(true).to_kurbo();
        let annots = annots(from);
        let is_hit = |annot: &read::Dict| {
            let kind = name(annot, "Subtype");
            // 開いたときに出る窓は、元の注釈に従う
            if kind == "Popup" {
                return false;
            }
            // 場所が分からなければ、残してよいか決められない
            let Some([x0, y0, x1, y1]) = annot.get::<[f64; 4]>("Rect") else { return true };
            let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|p| to_view * Point::from(p));
            regions.iter().any(|region| {
                let is_inside = holds(region.rect(), bounds(&corners));
                is_inside || (region.touch || !DRAWN.contains(&kind.as_str())) && overlaps(&corners, region.rect())
            })
        };
        let mut hits: HashSet<_> = (0..annots.len()).filter(|&i| annots[i].1.as_ref().is_some_and(is_hit)).collect();
        loop {
            let gone = &mut self.file.gone;
            gone.extend(hits.iter().filter_map(|&i| annots[i].0));
            let follows = |annot: &read::Dict| {
                let is_popup = name(annot, "Subtype") == "Popup";
                let to = annot.get_ref(if is_popup { "Parent" } else { "IRT" });
                to.is_some_and(|to| gone.contains(&to.into()))
            };
            let before = hits.len();
            hits.extend((0..annots.len()).filter(|&i| annots[i].1.as_ref().is_some_and(follows)));
            if hits.len() == before {
                break;
            }
        }
        // 入力欄が全部無くなった項目は、入力された値ごと取り除く
        for (_, annot) in hits.iter().map(|&i| &annots[i]) {
            let mut field = annot.as_ref().filter(|a| name(a, "Subtype") == "Widget").and_then(|a| a.get_ref("Parent"));
            while let Some(id) = field.take().map(ObjectIdentifier::from).filter(|id| !self.file.gone.contains(id)) {
                let Some(parent) = self.file.pdf.xref().get::<read::Dict>(id) else { break };
                let kids = parent.get::<read::Array>("Kids");
                let is_gone = |kid: read::MaybeRef<read::Object>| {
                    kid.as_obj_ref().is_some_and(|kid| self.file.gone.contains(&kid.into()))
                };
                if kids.is_some_and(|kids| kids.raw_iter().all(is_gone)) {
                    self.file.gone.insert(id);
                    field = parent.get_ref("Parent");
                }
            }
        }
        self.changes.entry(page).or_default().annots = hits;
        Ok(())
    }

    /// ページの最後に命令を足す。元の中身が変えた状態（座標や色）の影響は受けない
    pub fn append(&mut self, page: usize, ops: &str) -> Result<(), Error> {
        self.source(page)?;
        self.changes.entry(page).or_default().ops.extend(ops.bytes());
        Ok(())
    }

    /// `out`に足した画像を、`page`に`size`（pt）の大きさで置いたことを伝える。`Built::shrink`が使う
    pub fn place(&mut self, page: usize, image: Id, size: [f32; 2]) -> Result<(), Error> {
        let unit = user_unit(self.source(page)?);
        let Object::Stream(dict, _) = self.out.get(image) else { return Ok(()) };
        let pixel = [("Width", size[0]), ("Height", size[1])].map(|(key, size)| match dict.get(key) {
            Some(&Object::Int(count)) => f64::from(size) / count as f64,
            _ => f64::INFINITY,
        });
        let largest = self.placed.entry(image).or_default();
        *largest = largest.max(pixel[0].max(pixel[1]) * unit / 72.);
        Ok(())
    }

    pub fn finish(self) -> Result<Vec<u8>, Error> {
        Ok(self.build()?.finish())
    }

    /// 書き出す中身を全部そろえる
    pub fn build(mut self) -> Result<Built<'a>, Error> {
        if !self.removed.is_empty() {
            let used = self.used();
            self.file.gone.extend(self.removed.difference(&used));
            self.file.emptied.extend(self.tiles.difference(&used));
        }
        if let Some(from) = self.file.catalog().filter(|_| self.is_whole) {
            // Permsは署名による制限。書き換えたPDFでは意味を持たない
            self.catalog = self.file.copy_dict(&from, &["Type", "Pages", "Perms"], &mut self.map, &mut self.out);
            self.file.flush(&mut self.map, &mut self.out);
        }
        let pdf = self.file.pdf;
        let count = |_: &mut (), (&page, change): (&usize, &mut Change)| {
            change.unbalanced = unbalanced(pdf.pages()[page].page_stream().unwrap_or_default());
        };
        parallel::map(self.changes.iter_mut().collect(), threads(), || (), count);
        for (page, id) in std::mem::take(&mut self.pages) {
            let dict = self.copy_page(page)?;
            self.file.flush(&mut self.map, &mut self.out);
            self.out.set(id, Object::Dict(dict));
            self.pages.push((page, id));
        }
        Ok(Built {
            pages: self.pages.iter().map(|&(_, id)| id).collect(),
            out: self.out,
            catalog: self.catalog,
            map: self.map,
            blanked: self.blanked,
            placed: self.placed,
        })
    }

    /// 書き出すPDFで使われている、元のPDFのもの
    fn used(&mut self) -> HashSet<ObjectIdentifier> {
        let mut used = Used::default();
        for (id, resources) in std::mem::take(&mut self.copies) {
            if let Object::Stream(_, data) = self.out.get_mut(id) {
                used.add_content(data, &resources);
            }
        }
        let (file, changes) = (&self.file, &self.changes);
        let new = || (file.part(), Used::default());
        let made = parallel::map(self.pages.clone(), threads(), new, |(file, used), (no, _)| {
            let from = &file.pdf.pages()[no];
            let (resources, change) = (resources(file, from), changes.get(&no));
            match change.and_then(|c| c.content.as_ref()) {
                Some(content) => used.add_content(content, &resources),
                None => {
                    used.ids.extend(contents(from).into_iter().filter_map(|(id, _)| id));
                    used.add_content(from.page_stream().unwrap_or_default(), &resources);
                }
            }
            for (i, (_, annot)) in annots(from).iter().enumerate() {
                if let Some(annot) = annot.as_ref().filter(|_| change.is_none_or(|c| !c.annots.contains(&i))) {
                    used.add_appearance(annot);
                }
            }
            std::mem::take(&mut used.ids)
        });
        used.ids.extend(made.into_iter().flatten());
        used.ids
    }

    fn copy_page(&mut self, no: usize) -> Result<Dict<'a>, Error> {
        let from = self.source(no)?;
        let levels = self.file.levels(from.raw());
        let resources = self.resources(no)?;
        let change = self.changes.remove(&no);
        let (file, map, out) = (&mut self.file, &mut self.map, &mut self.out);

        // 変えるものは、元の値を写さない。写すと、使わなくなった中身がファイルに残る
        let mut skip = vec!["Type", "Parent", "Contents"];
        skip.extend(INHERITED);
        let gone = change.as_ref().map(|c| &c.annots).filter(|gone| !gone.is_empty());
        if change.as_ref().is_some_and(|c| c.content.is_some()) {
            // 縮小した絵や、作ったソフトの控えにも、変える前の中身がある
            skip.extend(["Thumb", "PieceInfo", "Metadata"]);
        }
        skip.extend(gone.map(|_| "Annots"));
        let mut page = file.copy_dict(from.raw(), &skip, map, out);
        if let Some(gone) = gone {
            let annots = from.raw().get::<read::Array>("Annots").into_iter().flat_map(|a| a.raw_iter()).enumerate();
            let left: Vec<_> = annots.filter(|(i, _)| !gone.contains(i)).map(|(_, annot)| file.copy(annot, map, out)).collect();
            page.set("Annots", Object::Array(left));
        }
        page.set("Type", Object::name("Page"));
        for key in INHERITED {
            if let Some(value) = inherited(&levels, key).filter(|_| key != "Resources" || change.is_none()) {
                page.set(key, file.copy(value, map, out));
            }
        }
        if page.get("MediaBox").is_none() {
            let b = from.media_box();
            page.set("MediaBox", Object::numbers([b.x0, b.y0, b.x1, b.y1]));
        }
        let contents = from.raw().get_raw::<read::Object>("Contents");
        let Some(change) = change else {
            if let Some(contents) = contents {
                page.set("Contents", file.copy(contents, map, out));
            }
            return Ok(page);
        };

        page.set("Resources", Object::Dict(add_resources(file, &resources, change.resources, map, out)));

        let streams = match from.raw().get::<read::Array>("Contents") {
            Some(list) => list.raw_iter().collect(),
            None => Vec::from_iter(contents),
        };
        let (missing, open) = change.unbalanced;
        let head = "q\n".repeat(missing + 1).into_bytes();
        let tail = [b"\n", "Q\n".repeat(open + 1).as_bytes(), b"q\n", &change.ops, b"Q\n"].concat();
        let mut contents = vec![Object::Ref(out.add(Object::Stream(Dict::default(), head.into())))];
        match change.content {
            Some(content) => contents.push(Object::Ref(out.add(Object::Stream(Dict::default(), content.into())))),
            None => contents.extend(streams.into_iter().map(|stream| file.copy(stream, map, out))),
        }
        contents.push(Object::Ref(out.add(Object::Stream(Dict::default(), tail.into()))));
        page.set("Contents", Object::Array(contents));
        Ok(page)
    }
}

/// 書き出すだけになったPDF
pub struct Built<'a> {
    pub(crate) out: Output<'a>,
    pages: Vec<Id>,
    catalog: Dict<'a>,
    /// 元のPDFの番号と、新しい番号
    pub(crate) map: Map,
    pub(crate) blanked: HashMap<Id, ObjectIdentifier>,
    pub(crate) placed: HashMap<Id, f64>,
}

impl Built<'_> {
    /// 文字幅の表が無い和文フォントに、表を足す。足したフォントの数を返す
    pub fn fill_widths(&mut self, find_font: Option<&FindFont>) -> usize {
        widths::fill(&mut self.out, &self.pages, &self.catalog, find_font)
    }

    pub fn finish(self) -> Vec<u8> {
        self.out.finish(&self.pages, self.catalog)
    }
}

/// ページの座標の1が、1/72インチの何倍か
pub(crate) fn user_unit(page: &Page) -> f64 {
    page.raw().get::<f64>("UserUnit").filter(|unit| *unit > 0.).unwrap_or(1.)
}

/// 書き直したページ。番号は`out`の中だけのもの
struct Rewritten<'a> {
    content: Option<Vec<u8>>,
    resources: Vec<Added<'a>>,
    out: Output<'a>,
    waiting: Waiting,
    removed: HashSet<ObjectIdentifier>,
    copies: Vec<(Id, read::Dict<'a>)>,
    tiles: HashSet<ObjectIdentifier>,
    blanked: Vec<(Id, ObjectIdentifier)>,
}

impl<'a> Rewritten<'a> {
    fn new(file: &mut File<'a>, page: usize, cuts: &Cuts) -> Result<Self, Error> {
        let from = &file.pdf.pages()[page];
        let resources = resources(file, from);
        let content = from.page_stream().unwrap_or_default();
        let erases = !cuts.regions.is_empty();
        let all = contents(from);
        if erases && all.iter().any(|(_, stream)| stream.as_ref().is_none_or(|s| s.decoded_data().is_err())) {
            return Err(Error::NotErasable);
        }
        let (mut map, mut out, mut added) = (Map::new(), Output::default(), Vec::new());
        let mut rewriter = Rewriter::new(file, &mut map, &mut out, cuts);
        let rewritten = rewriter.page(content, &resources, from.initial_transform(true).to_kurbo(), &mut added);
        let Rewriter { mut removed, copies, tiles, blanked, .. } = rewriter;
        // 失敗しても取り出す。残すと、次のページのものになる
        let waiting = file.take_waiting();
        // 範囲を消したページは、読めた分だけを書く。読めなかった所に何かが残っているかもしれない
        let content = rewritten?.or_else(|| erases.then(|| content.to_vec()));
        if content.is_some() {
            removed.extend(all.into_iter().filter_map(|(id, _)| id));
        }
        Ok(Self { content, resources: added, out, waiting, removed, copies, tiles, blanked })
    }
}

fn resources<'a>(file: &mut File<'a>, page: &'a Page<'a>) -> read::Dict<'a> {
    let levels = file.levels(page.raw());
    let resources = inherited(&levels, "Resources").and_then(|r| resolve(file, r)?.into_dict());
    resources.unwrap_or_else(read::Dict::empty)
}

/// ページの中身のストリーム。読めないものは無し。並べた配列が別のオブジェクトなら、その番号も返す
fn contents<'a>(page: &'a Page<'a>) -> Vec<(Option<ObjectIdentifier>, Option<read::Stream<'a>>)> {
    let own = page.raw().get_ref("Contents").map(ObjectIdentifier::from);
    match page.raw().get::<read::Object>("Contents") {
        Some(read::Object::Stream(stream)) => vec![(own, Some(stream))],
        Some(read::Object::Array(list)) => {
            let ids = list.raw_iter().map(|v| v.as_obj_ref().map(ObjectIdentifier::from));
            let mut all: Vec<_> = ids.zip(list.iter::<read::Object>().map(read::Object::into_stream)).collect();
            if let (Some(own), Some(first)) = (own, all.first().cloned()) {
                all.push((Some(own), first.1));
            }
            all
        }
        _ => Vec::new(),
    }
}

/// ページの注釈の、番号と中身
fn annots<'a>(page: &'a Page<'a>) -> Vec<(Option<ObjectIdentifier>, Option<read::Dict<'a>>)> {
    let Some(list) = page.raw().get::<read::Array>("Annots") else { return Vec::new() };
    let ids: Vec<_> = list.raw_iter().map(|v| v.as_obj_ref().map(ObjectIdentifier::from)).collect();
    let dicts = (0..ids.len()).map(|i| list.iter::<read::Object>().nth(i).and_then(read::Object::into_dict));
    ids.iter().copied().zip(dicts).collect()
}

/// 資源の`kind`の中で、まだ使われていない名前
pub(crate) fn free_name(resources: &read::Dict, kind: &str, added: &[Added]) -> String {
    let table = resources.get::<read::Dict>(kind).unwrap_or_else(read::Dict::empty);
    let is_free = |name: &String| !table.contains_key(name.as_str()) && added.iter().all(|(_, n, _)| n != name);
    (0..).map(|n| format!("Skt{n}")).find(is_free).expect("番号に限りは無い")
}

/// 資源は他と共有していることがあるので、これを使うページや図形の分として作り直す
pub(crate) fn add_resources<'a>(
    file: &mut File<'a>,
    from: &read::Dict<'a>,
    added: Vec<Added<'a>>,
    map: &mut Map,
    out: &mut Output<'a>,
) -> Dict<'a> {
    let mut tables: Vec<(&str, Dict)> = Vec::new();
    for (kind, name, object) in added {
        let i = tables.iter().position(|(k, _)| *k == kind).unwrap_or_else(|| {
            let table = from.get::<read::Dict>(kind).unwrap_or_else(read::Dict::empty);
            tables.push((kind, file.copy_dict(&table, &[], map, out)));
            tables.len() - 1
        });
        tables[i].1.set(&name, object);
    }
    let kinds: Vec<_> = tables.iter().map(|(kind, _)| *kind).collect();
    let mut resources = file.copy_dict(from, &kinds, map, out);
    for (kind, table) in tables {
        resources.set(kind, Object::Dict(table));
    }
    resources
}

/// 対応のない Q の数と、閉じていない q の数
fn unbalanced(content: &[u8]) -> (usize, usize) {
    let (mut missing, mut open) = (0, 0);
    let mut ops = UntypedIter::new(content);
    while let Some(op) = ops.next() {
        match &**op.operator {
            b"q" => open += 1,
            b"Q" if open > 0 => open -= 1,
            b"Q" => missing += 1,
            _ => {}
        }
    }
    (missing, open)
}

/// 文書の情報（題名・作成者など）
fn info<'a>(file: &File) -> Option<Dict<'a>> {
    let from = file.pdf.metadata();
    let texts = [
        ("Title", &from.title),
        ("Author", &from.author),
        ("Subject", &from.subject),
        ("Keywords", &from.keywords),
        ("Creator", &from.creator),
        ("Producer", &from.producer),
    ];
    let dates = [("CreationDate", &from.creation_date), ("ModDate", &from.modification_date)];
    let mut info = Dict::default();
    for (key, text) in texts {
        if let Some(text) = text {
            info.set(key, Object::Text(text.to_vec()));
        }
    }
    for (key, date) in dates {
        if let Some(date) = date {
            info.set(key, Object::Text(date_text(date).into_bytes()));
        }
    }
    (info != Dict::default()).then_some(info)
}

fn date_text(d: &DateTime) -> String {
    format!(
        "D:{:04}{:02}{:02}{:02}{:02}{:02}{:+03}'{:02}'",
        d.year, d.month, d.day, d.hour, d.minute, d.second, d.utc_offset_hour, d.utc_offset_minute
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{load, Document};

    #[test]
    fn counts_unbalanced_state() {
        assert_eq!(unbalanced(b"q 1 0 0 1 0 0 cm Q"), (0, 0));
        assert_eq!(unbalanced(b"Q q q"), (1, 2));
        assert_eq!(unbalanced(b"(q \\) q) Tj /q gs % q\n/P <</Q /q>> DP q"), (0, 1));
        assert_eq!(unbalanced(b"q BI /W 1 /H 1 ID \x00 q Q Q EI Q"), (0, 0));
        assert_eq!(unbalanced(b"(q"), (0, 0));
    }

    /// 2ページで、資源は親に、中身は2ページで共通。しおり・題名と、どこからも使われていないストリームがある
    fn sample() -> Vec<u8> {
        let mut out = Output::default();
        let font = Dict::new([("Type", Object::name("Font")), ("Subtype", Object::name("Type1")), ("BaseFont", Object::name("Helvetica"))]);
        let fonts = Dict::new([("Skt0", Object::Dict(font))]);
        let resources = out.add(Object::Dict(Dict::new([("Font", Object::Dict(fonts))])));
        let content = out.add(Object::Stream(Dict::default(), b"Q 2 0 0 2 0 0 cm BT /Skt0 12 Tf 20 20 Td (AB) Tj ET q".as_slice().into()));
        out.add(Object::Stream(Dict::default(), b"unused".as_slice().into()));
        let pages = [0, 90].map(|rotate| {
            out.add(Object::Dict(Dict::new([
                ("Type", Object::name("Page")),
                ("MediaBox", Object::numbers([0., 0., 200., 100.])),
                ("Rotate", Object::Int(rotate)),
                ("Resources", Object::Ref(resources)),
                ("Contents", Object::Ref(content)),
            ])))
        });
        let item = Dict::new([("Title", Object::Text(b"mark".into())), ("Dest", Object::Array(vec![Object::Ref(pages[1]), Object::name("Fit")]))]);
        let item = out.add(Object::Dict(item));
        let outlines = Dict::new([("First", Object::Ref(item)), ("Last", Object::Ref(item))]);
        out.info = Some(Dict::new([("Title", Object::Text(b"name".into())), ("ModDate", Object::Text(b"D:20261224010203-08'30'".into()))]));
        out.finish(&pages, Dict::new([("Outlines", Object::Dict(outlines))]))
    }

    fn text(doc: &Document, page: usize) -> Vec<String> {
        doc.text(page).unwrap().iter().map(|line| line.iter().map(|l| l.c).collect()).collect()
    }

    #[test]
    fn adds_to_one_page_and_keeps_the_rest() {
        let source = Source::from_bytes(sample()).unwrap();
        let mut editor = Editor::new(&source);
        let font = Dict::new([("Type", Object::name("Font")), ("Subtype", Object::name("Type1")), ("BaseFont", Object::name("Courier"))]);
        let font = editor.out.add(Object::Dict(font));
        let name = editor.add_resource(1, "Font", font).unwrap();
        assert_eq!(name, "Skt1");
        assert_eq!(editor.to_pdf(0).unwrap(), [1., 0., 0., -1., 0., 100.]);
        editor.append(1, &format!("BT /{name} 10 Tf 5 5 Td (new) Tj ET\n")).unwrap();
        assert!(matches!(editor.append(2, ""), Err(Error::NoSuchPage)));
        let data = editor.finish().unwrap();

        let doc = Document::from_bytes(data.clone(), None, 1).unwrap();
        assert_eq!((text(&doc, 0), text(&doc, 1)), (vec!["AB".to_owned()], vec!["AB".to_owned(), "new".to_owned()]));
        assert_eq!((doc.page_info(1).unwrap().rotation, doc.page_info(1).unwrap().width), (90, 100.));
        // 元の中身の「2倍」が、足した文字に効いていないこと
        let added = doc.text(1).unwrap()[1][0].area();
        assert!((added[3] - added[1]).max(added[2] - added[0]) < 15., "{added:?}");

        let pdf = load(data).unwrap();
        assert_eq!(pdf.metadata().title.as_deref(), Some(b"name".as_slice()));
        assert_eq!(pdf.metadata().modification_date, source.0.metadata().modification_date);
        let catalog = pdf.xref().get::<read::Dict>(pdf.xref().root_id()).unwrap();
        let mark = catalog.get::<read::Dict>("Outlines").unwrap().get::<read::Dict>("First").unwrap();
        let to = mark.get::<read::Array>("Dest").unwrap().raw_iter().next().unwrap().as_obj_ref().unwrap();
        assert_eq!(Some(to.into()), pdf.pages()[1].raw().obj_id());
        let mut texts = pdf.objects().into_iter().filter_map(|o| Some(o.into_stream()?.decoded_data().ok()?.into_owned()));
        assert!(!texts.any(|t| t == b"unused"));
    }

    #[test]
    fn takes_out_one_page() {
        let source = Source::from_bytes(sample()).unwrap();
        let mut editor = Editor::page(&source, 1).unwrap();
        editor.append(1, "0 0 9 9 re f\n").unwrap();
        let doc = Document::from_bytes(editor.finish().unwrap(), None, 1).unwrap();
        assert_eq!((doc.page_count(), doc.page_info(0).unwrap().rotation, text(&doc, 0)), (1, 90, vec!["AB".to_owned()]));
        assert!(Editor::page(&source, 2).is_err());
    }
}
