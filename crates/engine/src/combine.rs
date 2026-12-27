//! ページを集めて1つのPDFにする。元のPDFは変えない。

use crate::marks::Marks;
use crate::object::{Dict, Id, Object};
use crate::rewrite::SPOKEN;
use crate::write::Output;
use crate::{links, load, widths, Error, FindFont};
use hayro::hayro_syntax::object::{self as read, MaybeRef, ObjectIdentifier};
use hayro::hayro_syntax::{Pdf, PdfData};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// 図形や模様を複製するときに写さないもの。中身の圧縮のしかたと、作ったソフトが控えたデータ
pub(crate) const NOT_COPIED: [&str; 12] = [
    "Length", "Filter", "DecodeParms", "F", "FFilter", "FDecodeParms", "DL", "PieceInfo", "Resources", "Metadata", "OPI",
    "Ref",
];
/// 親からも受け継ぐページの項目
const PAGE_KEYS: [&str; 10] =
    ["Contents", "Resources", "MediaBox", "CropBox", "BleedBox", "TrimBox", "ArtBox", "Rotate", "UserUnit", "Group"];
/// 壊れたPDFで親をたどり続けないための上限
const MAX_PARENTS: usize = 64;

/// ページを取り出すPDF
#[derive(Clone)]
pub struct Source(pub(crate) Arc<Pdf>);

impl Source {
    pub fn from_bytes(data: impl Into<PdfData>) -> Result<Self, Error> {
        Ok(Self(Arc::new(load(data)?)))
    }

    pub fn page_count(&self) -> usize {
        self.0.pages().len()
    }
}

/// 集めるページ
#[derive(Clone, Copy, Debug)]
pub struct Pick {
    /// 何番目の`Source`か
    pub source: usize,
    pub page: usize,
    /// 追加で回す角度（右回り、90の倍数）
    pub rotate: i32,
}

/// `picks`の順に並べたPDFを作る。`find_font`は、文字幅の表が無い和文フォントに表を足すのに使う
pub fn combine(sources: &[Source], picks: &[Pick], find_font: Option<&FindFont>) -> Result<Vec<u8>, Error> {
    let mut out = Output::default();
    let mut pages = Vec::with_capacity(picks.len());
    let mut files: Vec<File> = sources.iter().map(|s| File::new(&s.0)).collect();
    // リンクの行き先に使うので、ページの番号を先に全部決める。同じページが2つあれば、行き先は1つ目
    for pick in picks {
        let page = files.get(pick.source).and_then(|f| f.pdf.pages().get(pick.page)).ok_or(Error::NoSuchPage)?;
        let id = out.reserve();
        if let Some(old) = page.raw().obj_id() {
            files[pick.source].shared.entry(old).or_insert(id);
        }
        pages.push(id);
    }
    let mut layers = Layers::default();
    for file in &mut files {
        layers.add(file, &mut out);
        file.first = file.shared.clone();
    }
    let mut form = Form::default();
    for (pick, &id) in picks.iter().zip(&pages) {
        copy_page(&mut files[pick.source], pick, id, &mut form, &mut out);
    }
    let mut marks = Marks::default();
    for file in &mut files {
        marks.add(file, &mut out);
    }
    let mut catalog = Dict::default();
    if let Some(marks) = marks.finish(&mut out) {
        catalog.set("Outlines", marks);
    }
    if let Some(layers) = layers.finish() {
        catalog.set("OCProperties", layers);
    }
    if let Some(form) = form.finish() {
        catalog.set("AcroForm", form);
    }
    widths::fill(&mut out, &pages, &catalog, find_font);
    Ok(out.finish(&pages, catalog))
}

/// 元のPDFでの番号から、書き出すPDFでの番号への対応
pub(crate) type Map = HashMap<ObjectIdentifier, Id>;

/// 元の番号と、新しい番号
pub(crate) type Waiting = Vec<(ObjectIdentifier, Id)>;

pub(crate) struct File<'a> {
    pub pdf: &'a Pdf,
    /// 元のPDFのページ全部。選ばなかったものへの参照は消す
    pages: HashSet<ObjectIdentifier>,
    /// ページとレイヤー。同じページを何度入れても共通
    pub shared: Map,
    /// 1つ目のページから写したもの
    first: Map,
    used: HashSet<usize>,
    /// ページの親。全ページの一覧を持っていて大きいので、読んだものを控える
    parents: HashMap<ObjectIdentifier, read::Dict<'a>>,
    /// 写さないものの種類。初めは、ページの一覧に出てこないページや、ページの一覧そのものも持ち込まない
    pub leave: &'static [&'static str],
    /// 番号だけ決めて、まだ写していないもの
    waiting: Waiting,
    /// 取り除いたもの。どこから指されていても写さない
    pub gone: HashSet<ObjectIdentifier>,
    /// 塗る所が無くなった模様。選ぶ命令は残っているので、中身だけを空にして写す
    pub emptied: HashSet<ObjectIdentifier>,
    /// 消した中身が残りうる、読み上げの言葉やソフトの控えを写さない
    pub silent: bool,
}

impl<'a> File<'a> {
    pub fn new(pdf: &'a Pdf) -> Self {
        let pages = pdf.pages().iter().filter_map(|p| p.raw().obj_id()).collect();
        Self { pages, ..Self::empty(pdf) }
    }

    /// 別のスレッドで、ページの一部を先に写すためのもの。番号は後で`adopt`で決め直す
    pub fn part(&self) -> Self {
        Self { gone: self.gone.clone(), silent: self.silent, ..Self::empty(self.pdf) }
    }

    fn empty(pdf: &'a Pdf) -> Self {
        Self {
            pdf,
            pages: HashSet::new(),
            shared: Map::new(),
            first: Map::new(),
            used: HashSet::new(),
            parents: HashMap::new(),
            leave: &["Page", "Pages", "Catalog"],
            waiting: Waiting::new(),
            gone: HashSet::new(),
            emptied: HashSet::new(),
            silent: false,
        }
    }

    /// 番号だけ決めて、まだ写していないものを取り出す
    pub fn take_waiting(&mut self) -> Waiting {
        std::mem::take(&mut self.waiting)
    }

    /// `part`のファイルで写したものを`out`に足し、その中での番号の順に並べた、`out`での参照を返す
    pub fn adopt(&mut self, part: Output<'a>, waiting: Waiting, map: &mut Map, out: &mut Output<'a>) -> Vec<Object<'static>> {
        let known = waiting.into_iter().map(|(old, id)| (id, self.copy_ref(old, map, out))).collect();
        out.absorb(part, known)
    }

    pub fn catalog(&self) -> Option<read::Dict<'a>> {
        self.pdf.xref().get(self.pdf.xref().root_id())
    }

    /// 参照先は番号だけ決めておき、`flush`で写す
    pub fn copy<'b>(&mut self, value: MaybeRef<read::Object<'b>>, map: &mut Map, out: &mut Output) -> Object<'b> {
        let value = match value {
            MaybeRef::Ref(old) => return self.copy_ref(old.into(), map, out),
            MaybeRef::NotRef(value) => value,
        };
        match value {
            read::Object::Null(_) => Object::Null,
            read::Object::Boolean(v) => Object::Bool(v),
            read::Object::Number(n) if n.as_i64() as f64 == n.as_f64() => Object::Int(n.as_i64()),
            read::Object::Number(n) => Object::Real(n.as_f64()),
            read::Object::String(text) => Object::Text(text.as_bytes().to_vec()),
            read::Object::Name(name) => Object::Name(name.to_vec()),
            read::Object::Array(items) => {
                let left: Vec<_> = items.raw_iter().filter(|v| !self.is_gone(v)).collect();
                Object::Array(left.into_iter().map(|v| self.copy(v, map, out)).collect())
            }
            read::Object::Dict(dict) => Object::Dict(self.copy_dict(&dict, &[], map, out)),
            read::Object::Stream(stream) => {
                Object::Stream(self.copy_dict(stream.dict(), &["Length"], map, out), stream.raw_data())
            }
        }
    }

    fn is_gone(&self, value: &MaybeRef<read::Object>) -> bool {
        value.as_obj_ref().is_some_and(|id| self.gone.contains(&id.into()))
    }

    fn copy_ref(&mut self, old: ObjectIdentifier, map: &mut Map, out: &mut Output) -> Object<'static> {
        if let Some(&id) = map.get(&old) {
            return Object::Ref(id);
        }
        if self.pages.contains(&old) || self.gone.contains(&old) {
            return Object::Null;
        }
        let id = out.reserve();
        map.insert(old, id);
        self.waiting.push((old, id));
        Object::Ref(id)
    }

    pub fn copy_dict<'b>(&mut self, dict: &read::Dict<'b>, skip: &[&str], map: &mut Map, out: &mut Output) -> Dict<'b> {
        let mut copy = Dict::default();
        for (key, value) in dict.entries() {
            let is_left = self.is_gone(&value) || self.silent && tells(dict, &key);
            if !is_left && !skip.iter().any(|k| k.as_bytes() == &*key) {
                copy.push(key.to_vec(), self.copy(value, map, out));
            }
        }
        copy
    }

    /// ページと、その親を順に
    pub fn levels(&mut self, page: &read::Dict<'a>) -> Vec<read::Dict<'a>> {
        let mut levels = vec![page.clone()];
        for i in 0..MAX_PARENTS {
            let Some(parent) = levels[i].get_ref("Parent") else { break };
            let parent = match self.parents.entry(parent.into()) {
                Entry::Occupied(entry) => entry.get().clone(),
                Entry::Vacant(entry) => {
                    let Some(parent) = self.pdf.xref().get(parent.into()) else { break };
                    entry.insert(parent).clone()
                }
            };
            levels.push(parent);
        }
        levels
    }

    pub fn flush(&mut self, map: &mut Map, out: &mut Output<'a>) {
        while let Some((old, id)) = self.waiting.pop() {
            if self.gone.contains(&old) {
                continue;
            }
            let Some(object) = self.pdf.xref().get::<read::Object>(old) else { continue };
            if let read::Object::Dict(dict) = &object {
                if self.leave.contains(&name(dict, "Type").as_str()) {
                    continue;
                }
            }
            let copy = match object {
                read::Object::Stream(stream) if self.emptied.contains(&old) => {
                    let mut dict = self.copy_dict(stream.dict(), &NOT_COPIED, map, out);
                    dict.set("Resources", Object::Dict(Dict::default()));
                    Object::Stream(dict, Vec::new().into())
                }
                object => self.copy(MaybeRef::NotRef(object), map, out),
            };
            out.set(id, copy);
        }
    }
}

/// ページの中身を言葉などで別に持つ項目
fn tells(dict: &read::Dict, key: &[u8]) -> bool {
    match key {
        // どの名前も、資源の名前にも使われる
        b"PieceInfo" => dict.get::<read::Dict>(key).is_some(),
        b"Metadata" => dict.get::<read::Stream>(key).is_some_and(|m| name(m.dict(), "Subtype") == "XML"),
        b"XFA" => true,
        // 文書の構造の見出し
        b"T" => dict.contains_key("S") && dict.contains_key("P") && dict.get::<read::String>(key).is_some(),
        _ => SPOKEN.iter().any(|k| k.as_bytes() == key) && dict.get::<read::String>(key).is_some(),
    }
}

fn copy_page<'a>(file: &mut File<'a>, pick: &Pick, id: Id, form: &mut Form<'a>, out: &mut Output<'a>) {
    let from = &file.pdf.pages()[pick.page];
    let levels = file.levels(from.raw());
    let mut first = std::mem::take(&mut file.first);
    let mut page = Dict::new([("Type", Object::name("Page"))]);
    for key in PAGE_KEYS {
        if let Some(value) = inherited(&levels, key) {
            let value = file.copy(value, &mut first, out);
            page.set(key, value);
        }
    }
    if page.get("MediaBox").is_none() {
        let b = from.media_box();
        page.set("MediaBox", Object::numbers([b.x0, b.y0, b.x1, b.y1]));
    }
    let rotate = inherited(&levels, "Rotate").and_then(|r| number(file, r)).unwrap_or(0);
    page.set("Rotate", Object::Int((rotate + i64::from(pick.rotate)).rem_euclid(360)));
    file.flush(&mut first, out);

    // 同じページを2回入れるときは、注釈やフォームを別のものとして複製する
    if file.used.insert(pick.page) {
        copy_annots(file, pick.page, id, &mut first, form, &mut page, out);
        file.first = first;
    } else {
        file.first = first;
        let mut fresh = file.shared.clone();
        fresh.extend(from.raw().obj_id().map(|old| (old, id)));
        copy_annots(file, pick.page, id, &mut fresh, form, &mut page, out);
    }
    out.set(id, Object::Dict(page));
}

fn copy_annots<'a>(
    file: &mut File<'a>,
    page_no: usize,
    page_id: Id,
    map: &mut Map,
    form: &mut Form<'a>,
    page: &mut Dict<'a>,
    out: &mut Output<'a>,
) {
    let from = file.pdf.pages()[page_no].raw();
    let mut annots = Vec::new();
    for value in from.get::<read::Array>("Annots").iter().flat_map(|a| a.raw_iter()) {
        let old = value.as_obj_ref().map(ObjectIdentifier::from);
        let Some(annot) = resolve(file, value).and_then(read::Object::into_dict) else { continue };
        let kind = name(&annot, "Subtype");
        let id = match kind.as_str() {
            "Link" => copy_link(file, &annot, map, out),
            "Widget" => old.and_then(|old| form.add(file, old, &annot, map, out)),
            // 返信は、元のコメントと切り離すと意味が通らない
            "Popup" => None,
            _ if annot.contains_key("IRT") => None,
            _ => {
                let mut copy = file.copy_dict(&annot, &["Popup", "P"], map, out);
                copy.set("P", Object::Ref(page_id));
                Some(out.add(Object::Dict(copy)))
            }
        };
        annots.extend(id);
    }
    file.flush(map, out);
    if !annots.is_empty() {
        page.set("Annots", Object::refs(annots));
    }
}

fn copy_link<'a>(file: &mut File<'a>, link: &read::Dict<'a>, map: &mut Map, out: &mut Output<'a>) -> Option<Id> {
    let (key, value) = link_to(file, link, map, out)?;
    let mut copy = file.copy_dict(link, &["A", "Dest", "PA", "P", "StructParent"], map, out);
    copy.set(key, value);
    Some(out.add(Object::Dict(copy)))
}

/// リンクやしおりの行き先。行き先のページを選んでいないものと、JavaScriptなどを動かすものは無しにする
pub(crate) fn link_to<'a>(
    file: &mut File<'a>,
    link: &read::Dict<'a>,
    map: &mut Map,
    out: &mut Output<'a>,
) -> Option<(&'static str, Object<'a>)> {
    let action = link.get::<read::Dict>("A");
    let kind = action.as_ref().map(|a| name(a, "S"));
    Some(match (&action, kind.as_deref()) {
        (Some(action), Some("GoTo")) => ("Dest", copy_dest(file, action.get("D")?, map, out)?),
        (Some(action), Some("URI" | "GoToR" | "Launch" | "Named")) => {
            ("A", Object::Dict(file.copy_dict(action, &["Next"], map, out)))
        }
        (Some(_), _) => return None,
        (None, _) => ("Dest", copy_dest(file, link.get("Dest")?, map, out)?),
    })
}

/// 名前や番号で書かれた行き先は、ページを直に指すものに直す
fn copy_dest<'a>(
    file: &mut File<'a>,
    dest: read::Object<'a>,
    map: &mut Map,
    out: &mut Output<'a>,
) -> Option<Object<'a>> {
    let dest = links::explicit(file.pdf, dest)?;
    let to = match dest.raw_iter().next()? {
        MaybeRef::Ref(to) => to.into(),
        MaybeRef::NotRef(read::Object::Number(n)) => {
            file.pdf.pages().get(usize::try_from(n.as_i64()).ok()?)?.raw().obj_id()?
        }
        MaybeRef::NotRef(_) => return None,
    };
    let page = *map.get(&to).filter(|_| file.pages.contains(&to))?;
    let at: Vec<_> = dest.raw_iter().skip(1).map(|v| file.copy(v, map, out)).collect();
    Some(Object::Array([Object::Ref(page)].into_iter().chain(at).collect()))
}

/// フォームの項目の一覧
#[derive(Default)]
struct Form<'a> {
    /// 最初に出てきたフォームの設定
    base: Option<Dict<'a>>,
    fields: Vec<Id>,
    names: HashSet<Vec<u8>>,
    /// 計算する順
    order: Vec<Id>,
}

impl<'a> Form<'a> {
    fn add(
        &mut self,
        file: &mut File<'a>,
        old: ObjectIdentifier,
        widget: &read::Dict<'a>,
        map: &mut Map,
        out: &mut Output<'a>,
    ) -> Option<Id> {
        let source = file.catalog()?.get::<read::Dict>("AcroForm")?;
        if self.base.is_none() {
            self.base = Some(file.copy_dict(&source, &["XFA", "Fields", "CO"], map, out));
        }
        // 項目の一番上の親を登録する。同じ項目が複数のページにあれば1つのまま
        let (mut root, mut top) = (old, widget.clone());
        for _ in 0..MAX_PARENTS {
            let (Some(id), Some(parent)) = (top.get_ref("Parent"), top.get::<read::Dict>("Parent")) else { break };
            (root, top) = (id.into(), parent);
        }
        let Object::Ref(root) = file.copy_ref(root, map, out) else { return None };
        let Object::Ref(id) = file.copy_ref(old, map, out) else { return None };
        file.flush(map, out);
        if !self.fields.contains(&root) {
            self.fields.push(root);
            if let Object::Dict(field) = out.get_mut(root) {
                let title = match field.get("T") {
                    Some(Object::Text(title)) => title.clone(),
                    _ => Vec::new(),
                };
                if !self.names.insert(title.clone()) {
                    let title = numbered(title, root);
                    field.set("T", Object::Text(title.clone()));
                    self.names.insert(title);
                }
            }
        }
        if widget.get::<read::Dict>("AA").is_some_and(|aa| aa.contains_key("C")) {
            self.order.push(id);
        }
        Some(id)
    }

    fn finish(self) -> Option<Object<'a>> {
        let mut form = self.base?;
        form.set("Fields", Object::refs(self.fields));
        if !self.order.is_empty() {
            form.set("CO", Object::refs(self.order));
        }
        Some(Object::Dict(form))
    }
}

/// 項目の名前に番号を付ける。名前はUTF-16のこともある
fn numbered(mut title: Vec<u8>, no: Id) -> Vec<u8> {
    let wide = title.starts_with(b"\xFE\xFF");
    for c in format!(" [{no}]").bytes() {
        if wide {
            title.push(0);
        }
        title.push(c);
    }
    title
}

/// レイヤーの一覧。元のPDFで隠れているレイヤーを、隠したままにする
#[derive(Default)]
pub(crate) struct Layers<'a> {
    all: Vec<Object<'a>>,
    off: Vec<Object<'a>>,
    /// 一覧での並び・どれか1つだけ見せる組・印刷などで切り替える設定・固定
    lists: [(&'static str, Vec<Object<'a>>); 4],
}

impl<'a> Layers<'a> {
    pub fn add(&mut self, file: &mut File<'a>, out: &mut Output<'a>) {
        let Some(from) = file.catalog().and_then(|c| c.get::<read::Dict>("OCProperties")) else { return };
        let default = from.get::<read::Dict>("D").unwrap_or_else(read::Dict::empty);
        let list = |dict: &read::Dict<'a>, key| -> Vec<MaybeRef<read::Object<'a>>> {
            dict.get::<read::Array>(key).iter().flat_map(|a| a.raw_iter()).collect()
        };
        let ids = |key| -> HashSet<ObjectIdentifier> {
            list(&default, key).iter().filter_map(|v| v.as_obj_ref()).map(Into::into).collect()
        };
        let (on, off) = (ids("ON"), ids("OFF"));
        let all_off = name(&default, "BaseState") == "OFF";
        let mut map = std::mem::take(&mut file.shared);
        for layer in list(&from, "OCGs") {
            let Some(old) = layer.as_obj_ref().map(ObjectIdentifier::from) else { continue };
            let layer = file.copy_ref(old, &mut map, out);
            if off.contains(&old) || all_off && !on.contains(&old) {
                self.off.push(layer.clone());
            }
            self.all.push(layer);
        }
        for (key, (name, to)) in ["Order", "RBGroups", "AS", "Locked"].into_iter().zip(&mut self.lists) {
            *name = key;
            for value in list(&default, key) {
                to.push(file.copy(value, &mut map, out));
            }
        }
        file.flush(&mut map, out);
        file.shared = map;
    }

    pub fn finish(self) -> Option<Object<'a>> {
        if self.all.is_empty() {
            return None;
        }
        let mut default = Dict::new([("OFF", Object::Array(self.off))]);
        for (key, list) in self.lists {
            if !list.is_empty() {
                default.set(key, Object::Array(list));
            }
        }
        Some(Object::Dict(Dict::new([("OCGs", Object::Array(self.all)), ("D", Object::Dict(default))])))
    }
}

/// ページか、その親に書かれた値
pub(crate) fn inherited<'a>(levels: &[read::Dict<'a>], key: &str) -> Option<MaybeRef<read::Object<'a>>> {
    levels.iter().find(|dict| dict.contains_key(key))?.get_raw(key)
}

pub(crate) fn resolve<'a>(file: &File<'a>, value: MaybeRef<read::Object<'a>>) -> Option<read::Object<'a>> {
    match value {
        MaybeRef::Ref(id) => file.pdf.xref().get(id.into()),
        MaybeRef::NotRef(value) => Some(value),
    }
}

fn number<'a>(file: &File<'a>, value: MaybeRef<read::Object<'a>>) -> Option<i64> {
    resolve(file, value)?.into_number().map(|n| n.as_i64())
}

pub(crate) fn name(dict: &read::Dict, key: &str) -> String {
    dict.get::<read::Name>(key).map_or_else(String::new, |n| String::from_utf8_lossy(&n).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Document;

    /// 3ページのPDF。文字は「名前-ページ番号」、1ページ目にリンク・注釈・フォーム、2枚あるレイヤーの片方は非表示
    fn sample(name: &str) -> Vec<u8> {
        let mut out = Output::default();
        let font = Dict::new([
            ("Type", Object::name("Font")),
            ("Subtype", Object::name("Type1")),
            ("BaseFont", Object::name("Helvetica")),
        ]);
        let font = out.add(Object::Dict(font));
        let layers = ["L1", "L2"].map(|l| {
            out.add(Object::Dict(Dict::new([("Type", Object::name("OCG")), ("Name", Object::Text(l.into()))])))
        });
        let pages = [(); 3].map(|()| out.reserve());
        let rect = || Object::numbers([10., 10., 50., 50.]);
        let link = |key: &str, value| {
            Dict::new([("Subtype", Object::name("Link")), ("Rect", rect()), (key, value)])
        };
        let dest = |page| Object::Array(vec![Object::Ref(page), Object::name("Fit")]);
        let action = |kind, key: &str| Object::Dict(Dict::new([("S", Object::name(kind)), (key, Object::Text("x".into()))]));
        let field = out.reserve();
        let kids = [0, 2].map(|page| {
            out.add(Object::Dict(Dict::new([
                ("Subtype", Object::name("Widget")),
                ("Rect", rect()),
                ("Parent", Object::Ref(field)),
                ("P", Object::Ref(pages[page])),
            ])))
        });
        let title = Dict::new([
            ("FT", Object::name("Tx")),
            ("T", Object::Text(b"\xFE\xFF\0a".into())),
            ("Kids", Object::refs(kids)),
        ]);
        out.set(field, Object::Dict(title));
        let square = Dict::new([
            ("Subtype", Object::name("Square")),
            ("Rect", rect()),
            ("P", Object::Ref(pages[0])),
            ("OC", Object::Ref(layers[1])),
        ]);
        let mut annots = [
            link("A", action("URI", "URI")),
            link("A", action("JavaScript", "JS")),
            link("Dest", dest(pages[0])),
            link("Dest", dest(pages[2])),
            square,
        ]
        .map(|a| Object::Ref(out.add(Object::Dict(a))))
        .to_vec();
        annots.push(Object::Ref(kids[0]));
        for (i, &page) in pages.iter().enumerate() {
            let text = format!("BT /F 12 Tf 20 20 Td ({name}-{}) Tj ET", i + 1);
            let content = out.add(Object::Stream(Dict::default(), text.into_bytes().into()));
            let fonts = Dict::new([("F", Object::Ref(font))]);
            let mut dict = Dict::new([
                ("Type", Object::name("Page")),
                ("MediaBox", Object::numbers([0., 0., 200., 100.])),
                ("Resources", Object::Dict(Dict::new([("Font", Object::Dict(fonts))]))),
                ("Contents", Object::Ref(content)),
            ]);
            match i {
                0 => dict.set("Annots", Object::Array(annots.clone())),
                1 => dict.set("Rotate", Object::Int(90)),
                _ => dict.set("Annots", Object::refs([kids[1]])),
            }
            out.set(page, Object::Dict(dict));
        }
        let default = Dict::new([("OFF", Object::refs([layers[1]])), ("Order", Object::refs(layers))]);
        let catalog = Dict::new([
            ("AcroForm", Object::Dict(Dict::new([("Fields", Object::refs([field]))]))),
            ("OCProperties", Object::Dict(Dict::new([("OCGs", Object::refs(layers)), ("D", Object::Dict(default))]))),
        ]);
        out.finish(&pages, catalog)
    }

    fn pick(source: usize, page: usize, rotate: i32) -> Pick {
        Pick { source, page, rotate }
    }

    #[test]
    fn collects_pages_with_annotations_forms_and_layers() {
        let sources = [sample("A"), sample("B")].map(|d| Source::from_bytes(d).unwrap());
        let picks = [pick(1, 1, 270), pick(0, 0, 90), pick(1, 0, 0), pick(0, 0, 0), pick(0, 2, 0)];
        let data = combine(&sources, &picks, None).unwrap();

        let doc = Document::from_bytes(data.clone(), None, 1).unwrap();
        let seen: Vec<_> = (0..doc.page_count())
            .map(|i| {
                let line = &doc.text(i).unwrap()[0];
                (line.iter().map(|l| l.c).collect::<String>(), doc.page_info(i).unwrap().rotation)
            })
            .collect();
        let want = [("B-2", 0), ("A-1", 90), ("B-1", 0), ("A-1", 0), ("A-3", 0)];
        assert_eq!(seen, want.map(|(t, r)| (t.to_owned(), r)));

        let pdf = load(data).unwrap();
        let ids: Vec<_> = pdf.pages().iter().map(|p| p.raw().obj_id().unwrap()).collect();
        let annots = |i: usize| -> Vec<read::Dict> {
            pdf.pages()[i].raw().get::<read::Array>("Annots").iter().flat_map(|a| a.iter::<read::Dict>()).collect()
        };
        let kinds = |i| annots(i).iter().map(|a| name(a, "Subtype")).collect::<Vec<_>>().join(" ");
        // Bの3ページ目は選んでいないので、そこへのリンクは外れる
        let all = ["", "Link Link Link Square Widget", "Link Link Square Widget", "Link Link Link Square Widget", "Widget"];
        assert_eq!([0, 1, 2, 3, 4].map(kinds), all);
        let dests = |i| -> Vec<ObjectIdentifier> {
            annots(i).iter().filter_map(|a| a.get::<read::Array>("Dest")).map(|d| d.raw_iter().next().unwrap().as_obj_ref().unwrap().into()).collect()
        };
        assert_eq!((dests(1), dests(2), dests(3)), (vec![ids[1], ids[4]], vec![ids[2]], vec![ids[3], ids[4]]));

        let catalog = pdf.xref().get::<read::Dict>(pdf.xref().root_id()).unwrap();
        let fields = catalog.get::<read::Dict>("AcroForm").unwrap().get::<read::Array>("Fields").unwrap();
        let names: HashSet<_> =
            fields.iter::<read::Dict>().map(|f| f.get::<read::String>("T").unwrap().as_bytes().to_vec()).collect();
        // Aの1ページ目と3ページ目は同じ項目。Bと、2つ目のAの1ページ目は別の項目
        assert_eq!((fields.raw_iter().count(), names.len()), (3, 3));
        assert!(names.iter().all(|n| n.starts_with(b"\xFE\xFF\0a") && n.len() % 2 == 0));

        let layers = catalog.get::<read::Dict>("OCProperties").unwrap();
        let count = |dict: &read::Dict, key: &str| dict.get::<read::Array>(key).unwrap().raw_iter().count();
        let default = layers.get::<read::Dict>("D").unwrap();
        assert_eq!((count(&layers, "OCGs"), count(&default, "OFF"), count(&default, "Order")), (4, 2, 4));

        // 選んでいないページの文字が残っていないこと
        let pages = pdf.objects().into_iter().filter_map(|o| o.into_dict()).filter(|d| name(d, "Type") == "Page");
        assert_eq!(pages.count(), 5);
        let texts = pdf.objects().into_iter().filter_map(|o| o.into_stream()?.decoded_data().ok());
        assert!(!texts.into_iter().any(|t| t.windows(3).any(|w| w == b"B-3")));
    }

    #[test]
    fn combined_files_can_be_combined_again() {
        let once = combine(&[Source::from_bytes(sample("A")).unwrap()], &[pick(0, 1, 0), pick(0, 0, 0)], None).unwrap();
        let source = [Source::from_bytes(once).unwrap()];
        let doc = Document::from_bytes(combine(&source, &[pick(0, 1, 90), pick(0, 0, 90)], None).unwrap(), None, 1).unwrap();
        assert_eq!([0, 1].map(|i| doc.page_info(i).unwrap().rotation), [90, 180]);
        assert!(matches!(combine(&source, &[pick(0, 2, 0)], None), Err(Error::NoSuchPage)));
        assert!(matches!(combine(&source, &[pick(1, 0, 0)], None), Err(Error::NoSuchPage)));
    }
}
