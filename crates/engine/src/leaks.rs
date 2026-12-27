//! 書き直したページの元の中身が、使われないまま別の所から指されて残ることのないように、まだ使われているものを調べる。

use crate::combine::name;
use hayro::hayro_syntax::content::UntypedIter;
use hayro::hayro_syntax::object::{self as read, ObjectIdentifier};
use std::collections::HashSet;

/// ページの中身から実際に呼び出されている、図形・画像・模様
#[derive(Default)]
pub(crate) struct Used<'a> {
    pub ids: HashSet<ObjectIdentifier>,
    /// 調べた中身と、その資源のある所。自分の資源が無い図形は、呼び出し元によって中身が変わる
    seen: HashSet<(ObjectIdentifier, Option<ObjectIdentifier>)>,
    waiting: Vec<(read::Stream<'a>, read::Dict<'a>)>,
}

impl<'a> Used<'a> {
    pub fn add_content(&mut self, data: &[u8], resources: &read::Dict<'a>) {
        self.scan(data, resources);
        while let Some((stream, resources)) = self.waiting.pop() {
            if let Ok(data) = stream.decoded_data() {
                self.scan(&data, &resources);
            }
        }
    }

    /// 注釈の見た目。状態ごとに分かれていることもある
    pub fn add_appearance(&mut self, annot: &read::Dict<'a>) {
        let Some(kinds) = annot.get::<read::Dict>("AP") else { return };
        for key in ["N", "R", "D"] {
            match kinds.get::<read::Object>(key) {
                Some(read::Object::Stream(form)) => self.add(form, &read::Dict::empty()),
                Some(read::Object::Dict(states)) => {
                    let forms: Vec<_> = states.keys().filter_map(|key| states.get::<read::Stream>(key)).collect();
                    forms.into_iter().for_each(|form| self.add(form, &read::Dict::empty()));
                }
                _ => {}
            }
        }
        self.add_content(&[], &read::Dict::empty());
    }

    fn add(&mut self, stream: read::Stream<'a>, resources: &read::Dict<'a>) {
        let dict = stream.dict();
        self.ids.insert(stream.obj_id());
        if name(dict, "Subtype") == "Image" {
            self.ids.extend(["SMask", "Mask"].iter().filter_map(|key| dict.get_ref(*key)).map(ObjectIdentifier::from));
            return;
        }
        let resources = dict.get::<read::Dict>("Resources").unwrap_or_else(|| resources.clone());
        if self.seen.insert((stream.obj_id(), resources.obj_id())) {
            self.waiting.push((stream, resources));
        }
    }

    fn scan(&mut self, data: &[u8], resources: &read::Dict<'a>) {
        let table = |kind: &str| resources.get::<read::Dict>(kind).unwrap_or_else(read::Dict::empty);
        let (objects, settings, patterns, fonts) = (table("XObject"), table("ExtGState"), table("Pattern"), table("Font"));
        // 選ばれている塗りと線の模様。選んだだけで塗っていないものは、使ったことにしない
        let mut colors: [Option<read::Stream>; 2] = [None, None];
        let mut states = Vec::new();
        let mut ops = UntypedIter::new(data);
        while let Some(op) = ops.next() {
            let mut paints = |fill: bool, line: bool| {
                let [first, second] = &mut colors;
                let painted = [first.take_if(|_| fill), second.take_if(|_| line)];
                painted.into_iter().flatten().for_each(|s| self.add(s, resources));
            };
            match &**op.operator {
                b"f" | b"F" | b"f*" => paints(true, false),
                b"S" | b"s" => paints(false, true),
                b"B" | b"B*" | b"b" | b"b*" | b"Tj" | b"TJ" | b"'" | b"\"" | b"Do" | b"BI" => paints(true, true),
                b"q" => states.push(colors.clone()),
                b"Q" => colors = states.pop().unwrap_or(colors),
                b"cs" | b"sc" | b"g" | b"rg" | b"k" => colors[0] = None,
                b"CS" | b"SC" | b"G" | b"RG" | b"K" => colors[1] = None,
                _ => {}
            }
            let mut operands = op.operands();
            let key = match &**op.operator {
                b"Tf" => operands.next(),
                b"Do" | b"gs" | b"scn" | b"SCN" => operands.last(),
                _ => continue,
            };
            let Some(read::Object::Name(key)) = key else { continue };
            match &**op.operator {
                b"Do" => objects.get::<read::Stream>(key).into_iter().for_each(|s| self.add(s, resources)),
                b"Tf" => self.add_font(fonts.get(key), resources),
                b"gs" => {
                    let Some(settings) = settings.get::<read::Dict>(key) else { continue };
                    if let Some(form) = settings.get::<read::Dict>("SMask").and_then(|m| m.get::<read::Stream>("G")) {
                        self.add(form, resources);
                    }
                    let font = settings.get::<read::Array>("Font").and_then(|f| f.iter::<read::Object>().next());
                    self.add_font(font.and_then(read::Object::into_dict), resources);
                }
                kind => colors[usize::from(kind == b"SCN")] = patterns.get::<read::Stream>(key),
            }
        }
    }

    /// 字形を図形として持つフォント（Type 3）
    fn add_font(&mut self, font: Option<read::Dict<'a>>, resources: &read::Dict<'a>) {
        let Some(font) = font.filter(|f| name(f, "Subtype") == "Type3") else { return };
        let Some(glyphs) = font.get::<read::Dict>("CharProcs") else { return };
        let resources = font.get::<read::Dict>("Resources").unwrap_or_else(|| resources.clone());
        let glyphs: Vec<_> = glyphs.keys().filter_map(|key| glyphs.get::<read::Stream>(key)).collect();
        glyphs.into_iter().for_each(|glyph| self.add(glyph, &resources));
    }
}
