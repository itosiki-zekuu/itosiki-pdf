//! ページの中身から、選んだ文字と、範囲に入った線・画像を取り除く。
//!
//! 文字を抜いた分は送りに替えるので、残りの文字は動かない。変える命令だけを差し替え、他は元のバイト列のまま残す。
//! 範囲の中身が残るかもしれない書き方に出会ったら、消したことにせず断る。

use crate::blank::Blanker;
use crate::combine::{name, File, Map, NOT_COPIED};
use crate::cuts::{Cuts, Region};
use crate::edit::{add_resources, free_name, Added};
use crate::lines::{bounds, holds, overlaps, pick, Paint, Path, Rule};
use crate::object::{Dict, Id, Object};
use crate::tiles::hidden;
use crate::write::Output;
use crate::Error;
use hayro::hayro_interpret::font::GlyphSource;
use hayro::hayro_syntax::content::ops::TypedInstruction;
use hayro::hayro_syntax::content::{Instruction, TypedIter, UntypedIter};
use hayro::hayro_syntax::object::{self as read, ObjectIdentifier};
use hayro::kurbo::{Affine, BezPath, Cap, Join, Point, Shape, Stroke};
use std::collections::HashSet;
use std::ops::Range;

/// 目印（marked content）に付いている、中の文字の代わりに読ませる言葉
pub(crate) const SPOKEN: [&str; 3] = ["ActualText", "Alt", "E"];
/// 描画（hayro）が図形の中の図形をたどる深さ
const MAX_DEPTH: usize = 50;
/// 画像の座標に直して戻したときに許すずれ（pt）
const DRIFT: f64 = 0.01;

pub(crate) struct Rewriter<'e, 'a> {
    pub file: &'e mut File<'a>,
    pub map: &'e mut Map,
    pub out: &'e mut Output<'a>,
    pub cuts: &'e Cuts,
    /// 使わなくなった図形と画像。他からまだ使われているかもしれない
    pub removed: HashSet<ObjectIdentifier>,
    /// 塗らなくなった模様。これも、他からまだ使われているかもしれない
    pub tiles: HashSet<ObjectIdentifier>,
    /// 複製した図形と模様と、その中で使える元の資源
    pub copies: Vec<(Id, read::Dict<'a>)>,
    /// 一部を白くした画像と、その元
    pub blanked: Vec<(Id, ObjectIdentifier)>,
    /// 取り除く文字のある図形を呼び出す命令
    calls: HashSet<Vec<u32>>,
    /// 取り除く文字があって、まだ書き直していない命令
    left: HashSet<Vec<u32>>,
    regions: Vec<Region>,
    /// 収まるものだけを消すことにした範囲。切り抜きなど、見えないものに使う
    within: Vec<Region>,
}

/// `regions`のうち、触れたら消すことにしたものも、収まるものだけにする
fn only_within(regions: &[Region]) -> Vec<Region> {
    regions.iter().map(|r| Region { touch: false, ..*r }).collect()
}

/// 塗りか線の色にしている、タイル模様
#[derive(Clone)]
struct Tile<'a> {
    pattern: read::Stream<'a>,
    /// 資源にある名前
    name: Vec<u8>,
    /// 模様の行列が基準にする座標
    base: Affine,
    /// 色を選んだ命令の、図形をたどった深さと終わる位置
    set: (usize, usize),
}

/// 線や画像の位置と見え方を決める状態
#[derive(Clone)]
pub(crate) struct State<'a> {
    ctm: Affine,
    /// 今のページや図形の、始めの座標
    base: Affine,
    pen: Stroke,
    fill: Option<Tile<'a>>,
    line: Option<Tile<'a>>,
}

impl State<'_> {
    pub fn new(ctm: Affine) -> Self {
        let pen = Stroke::new(1.).with_caps(Cap::Butt).with_join(Join::Miter).with_miter_limit(10.);
        Self { ctm, base: ctm, pen, fill: None, line: None }
    }
}

impl<'e, 'a> Rewriter<'e, 'a> {
    pub fn new(file: &'e mut File<'a>, map: &'e mut Map, out: &'e mut Output<'a>, cuts: &'e Cuts) -> Self {
        let hit = cuts.glyphs.iter().filter(|(_, glyphs)| glyphs.iter().any(|(_, hit)| *hit));
        let left: HashSet<_> = hit.map(|(path, _)| path.clone()).collect();
        let calls = left.iter().flat_map(|path| (1..path.len()).map(|n| path[..n].to_vec())).collect();
        let (regions, within) = (cuts.regions.clone(), only_within(&cuts.regions));
        Self { file, map, out, cuts, removed: HashSet::new(), tiles: HashSet::new(), copies: Vec::new(), blanked: Vec::new(), calls, left, regions, within }
    }

    /// ページの中身を書き直す。変える所が無ければ無し。複製した図形などは`added`に足す
    pub fn page(
        &mut self,
        data: &[u8],
        resources: &read::Dict<'a>,
        ctm: Affine,
        added: &mut Vec<Added<'a>>,
    ) -> Result<Option<Vec<u8>>, Error> {
        let content = self.rewrite(&mut Vec::new(), data, resources, State::new(ctm), added)?;
        if self.left.is_empty() { Ok(content) } else { Err(self.fail()) }
    }

    fn erases(&self) -> bool {
        !self.cuts.regions.is_empty()
    }

    fn fail(&self) -> Error {
        if self.erases() { Error::NotErasable } else { Error::NotRemovable }
    }

    /// `path`はここまでに図形を呼び出した命令の番号（`Cuts::glyphs`と同じ）
    fn rewrite(
        &mut self,
        path: &mut Vec<u32>,
        data: &[u8],
        resources: &read::Dict<'a>,
        mut state: State<'a>,
        added: &mut Vec<Added<'a>>,
    ) -> Result<Option<Vec<u8>>, Error> {
        let mut changes: Vec<Replace> = Vec::new();
        // 開いている目印と、その中に変えた所があるか
        let mut marks: Vec<(Option<Replace>, bool)> = Vec::new();
        let mut states = Vec::new();
        let mut shape = Path::default();
        let mut clip = None;
        let mut start = Some(0);
        let mut ops = UntypedIter::new(data);
        let mut typed_ops = TypedIter::new(data);
        let mut no = 0;
        while let Some(op) = ops.next() {
            let end = end_of(&op, data);
            let place = start.zip(end).map(|(start, end)| start..end);
            let before = changes.len();
            path.push(no);
            let mut with = match &**op.operator {
                b"Tj" | b"TJ" | b"'" | b"\"" => self.text(path, &op)?,
                b"Do" if self.erases() || self.calls.contains(&*path) => {
                    if !shape.parts.is_empty() {
                        return Err(self.fail());
                    }
                    self.object(path, &op, resources, &state, added)?
                }
                _ => None,
            };
            if self.erases() {
                let (Some(typed), Some(place)) = (typed_ops.next(), place.clone()) else { return Err(self.fail()) };
                if let TypedInstruction::InlineImage(image) = &typed {
                    with = self.image(image.0, state.ctm, resources, added)?;
                }
                if let TypedInstruction::SetGraphicsState(name) = &typed {
                    self.soft_mask(path, name.0, resources, &state)?;
                }
                match &**op.operator {
                    b"W" => clip = Some(Rule::NonZero),
                    b"W*" => clip = Some(Rule::EvenOdd),
                    b"q" => states.push(state.clone()),
                    b"Q" => state = states.pop().unwrap_or(state),
                    b"cm" if !shape.parts.is_empty() => return Err(self.fail()),
                    b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" => {
                        let (shape, clip) = (std::mem::take(&mut shape), clip.take());
                        changes.extend(self.paint(path, op.operator, Some(place), shape, clip, &state, resources, added)?);
                    }
                    _ if shape.add(&typed, place.clone()) => {}
                    _ => state.apply(&typed, resources, (path.len(), place.end)),
                }
            }
            path.pop();
            let replace = |with: Vec<u8>| place.clone().map(|place| Replace { place, with });
            if let Some(with) = with {
                changes.push(replace(with).ok_or(self.fail())?);
            }
            if changes.len() > before {
                marks.iter_mut().for_each(|(_, changed)| *changed = true);
            }
            match &**op.operator {
                b"BMC" => marks.push((None, false)),
                b"BDC" => match silent_mark(&op, resources) {
                    Some(with) => marks.push((Some(replace(with).ok_or(self.fail())?), false)),
                    None => marks.push((None, false)),
                },
                b"EMC" => {
                    if let Some((Some(mark), true)) = marks.pop() {
                        changes.push(mark);
                    }
                }
                _ => {}
            }
            start = end;
            no += 1;
        }
        if self.erases() {
            // 読めなかった残りは、他のソフトなら読めるかもしれない
            if start.is_none_or(|start| !data[start..].iter().all(|c| c.is_ascii_whitespace() || *c == 0)) {
                return Err(self.fail());
            }
            changes.extend(self.paint(path, b"n", None, shape, None, &state, resources, added)?);
        }
        // 閉じていない目印
        changes.extend(marks.into_iter().filter_map(|(mark, changed)| mark.filter(|_| changed)));
        if changes.is_empty() {
            return Ok(None);
        }

        changes.sort_by_key(|c| c.place.start);
        let mut out = Vec::with_capacity(data.len());
        let mut done = 0;
        for change in changes {
            out.extend(&data[done..change.place.start]);
            out.push(b'\n');
            if !change.with.is_empty() {
                out.extend(change.with);
                out.push(b'\n');
            }
            done = change.place.end;
        }
        out.extend(&data[done..]);
        Ok(Some(out))
    }

    fn text(&mut self, path: &[u32], op: &Instruction) -> Result<Option<Vec<u8>>, Error> {
        let glyphs = self.cuts.glyphs.get(path).map_or(&[][..], Vec::as_slice);
        // 場所の分からない文字が1つでもあれば、範囲に入っていないと言い切れない
        if self.erases() && !covers(op, glyphs) {
            return Err(self.fail());
        }
        let hits: Vec<_> = glyphs.iter().filter(|(_, hit)| *hit).map(|(glyph, _)| *glyph).collect();
        if hits.is_empty() {
            return Ok(None);
        }
        self.left.remove(path);
        cut(op, &hits).map(Some).ok_or(self.fail())
    }

    fn object(
        &mut self,
        path: &mut Vec<u32>,
        call: &Instruction,
        resources: &read::Dict<'a>,
        state: &State<'a>,
        added: &mut Vec<Added<'a>>,
    ) -> Result<Option<Vec<u8>>, Error> {
        let Some(read::Object::Name(key)) = call.operands().last() else { return Err(self.fail()) };
        let table = resources.get::<read::Dict>("XObject");
        // 無いものは描かれない
        let Some(from) = table.and_then(|x| x.get::<read::Stream>(&*key)) else { return Ok(None) };
        match name(from.dict(), "Subtype").as_str() {
            "Form" => self.form(path, &from, resources, state, added),
            "Image" if self.erases() => self.image(&from, state.ctm, resources, added),
            _ => Err(self.fail()),
        }
    }

    /// 図形は他からも呼び出されるので、この呼び出しの分を複製して書き直す
    fn form(
        &mut self,
        path: &mut Vec<u32>,
        from: &read::Stream<'a>,
        resources: &read::Dict<'a>,
        state: &State<'a>,
        added: &mut Vec<Added<'a>>,
    ) -> Result<Option<Vec<u8>>, Error> {
        if !from.dict().contains_key("BBox") {
            // 描かれない図形。中身を確かめられないので、呼び出しごと除く
            self.removed.insert(from.obj_id());
            return Ok(self.erases().then(Vec::new));
        }
        let mut added_inside = Vec::new();
        let Some(content) = self.inside(path, from, resources, state.clone(), &mut added_inside)? else {
            return Ok(None);
        };
        let id = self.copy(from, content, resources, added_inside);
        self.removed.insert(from.obj_id());
        Ok(Some(call(id, resources, added)))
    }

    /// 中身を書き直した図形か模様を、元とは別に書き出す
    fn copy(&mut self, from: &read::Stream<'a>, content: Vec<u8>, resources: &read::Dict<'a>, added_inside: Vec<Added<'a>>) -> Id {
        let own = from.dict().get::<read::Dict>("Resources");
        let resources_inside = own.as_ref().unwrap_or(resources);
        let mut dict = self.file.copy_dict(from.dict(), &NOT_COPIED, self.map, self.out);
        if own.is_some() || !added_inside.is_empty() {
            let table = add_resources(self.file, resources_inside, added_inside, self.map, self.out);
            dict.set("Resources", Object::Dict(table));
        }
        let id = self.out.add(Object::Stream(dict, content.into()));
        self.copies.push((id, resources_inside.clone()));
        id
    }

    /// 図形の中身を書き直す
    fn inside(
        &mut self,
        path: &mut Vec<u32>,
        from: &read::Stream<'a>,
        resources: &read::Dict<'a>,
        mut state: State<'a>,
        added: &mut Vec<Added<'a>>,
    ) -> Result<Option<Vec<u8>>, Error> {
        if path.len() >= MAX_DEPTH {
            return Err(self.fail());
        }
        let data = from.decoded_data().map_err(|_| self.fail())?;
        if let Some(matrix) = from.dict().get::<[f64; 6]>("Matrix") {
            state.ctm *= Affine::new(matrix);
        }
        state.base = state.ctm;
        // 自分の資源が無い図形は、呼び出し元のものを使う
        let own = from.dict().get::<read::Dict>("Resources");
        self.rewrite(path, &data, own.as_ref().unwrap_or(resources), state, added)
    }

    /// 透明度を決める図形に、範囲に入るものがあれば断る。書き直すと、範囲の外の見え方まで変わりうる
    fn soft_mask(
        &mut self,
        path: &mut Vec<u32>,
        key: &read::Name,
        resources: &read::Dict<'a>,
        state: &State<'a>,
    ) -> Result<(), Error> {
        let settings = resources.get::<read::Dict>("ExtGState").and_then(|s| s.get::<read::Dict>(&**key));
        let mask = settings.and_then(|s| s.get::<read::Dict>("SMask"));
        let Some(form) = mask.and_then(|m| m.get::<read::Stream>("G")) else { return Ok(()) };
        let state = State::new(state.ctm);
        match self.inside(path, &form, resources, state, &mut Vec::new())? {
            Some(_) => Err(self.fail()),
            None => Ok(()),
        }
    }

    fn image<'b>(
        &mut self,
        image: &read::Stream<'b>,
        ctm: Affine,
        resources: &read::Dict<'b>,
        added: &mut Vec<Added<'a>>,
    ) -> Result<Option<Vec<u8>>, Error>
    where
        'a: 'b,
    {
        if !ctm.is_finite() {
            return Err(self.fail());
        }
        let corners = [(0., 0.), (1., 0.), (1., 1.), (0., 1.)].map(|p| ctm * Point::from(p));
        let areas: Vec<_> = self.regions.iter().map(Region::rect).collect();
        let hits: Vec<_> = areas.iter().filter(|&&area| overlaps(&corners, area)).collect();
        let is_inside = areas.iter().any(|&area| holds(area, bounds(&corners)));
        if hits.is_empty() && !is_inside {
            return Ok(None);
        }
        self.drop_image(image);

        let back = ctm.inverse();
        let hits: Vec<_> = hits.iter().map(|a| [(a.x0, a.y0), (a.x1, a.y0), (a.x1, a.y1), (a.x0, a.y1)].map(Point::from)).collect();
        // つぶれた画像は、どの画素が範囲に入るか計算できない
        let is_flat = !hits.iter().flatten().all(|&p| (ctm * (back * p) - p).hypot() < DRIFT);
        if is_inside || is_flat {
            return Ok(Some(Vec::new()));
        }
        let to_image = Affine::new([1., 0., 0., -1., 0., 1.]) * back;
        let areas: Vec<Vec<Point>> = hits.iter().map(|corners| corners.map(|p| to_image * p).to_vec()).collect();
        let mut blanker = Blanker { file: self.file, map: self.map, out: self.out, resources, areas: &areas };
        let made = blanker.blank(image).ok_or(self.fail())?;
        let id = self.out.add(made);
        self.blanked.extend(image.dict().obj_id().map(|old| (id, old)));
        Ok(Some(call(id, resources, added)))
    }

    /// 線と塗りから、範囲に入った部分を除く。`place`は描く命令の場所で、描かずに終わったものには無い
    #[allow(clippy::too_many_arguments)]
    fn paint(
        &mut self,
        path: &mut Vec<u32>,
        operator: &[u8],
        place: Option<Range<usize>>,
        mut shape: Path,
        clip: Option<Rule>,
        state: &State<'a>,
        resources: &read::Dict<'a>,
        added: &mut Vec<Added<'a>>,
    ) -> Result<Vec<Replace>, Error> {
        let fill = match operator {
            b"f" | b"F" | b"B" | b"b" => Some(Rule::NonZero),
            b"f*" | b"B*" | b"b*" => Some(Rule::EvenOdd),
            _ => None,
        };
        let pen = matches!(operator, b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*").then_some(&state.pen);
        // 描く前に最後の部分を閉じる命令の、閉じないもの
        let open: Option<&[u8]> = match operator {
            b"s" => Some(b"S"),
            b"b" => Some(b"B"),
            b"b*" => Some(b"B*"),
            _ => None,
        };
        if open.is_some() {
            shape.close();
        }
        if shape.parts.is_empty() {
            return Ok(Vec::new());
        }
        let parts: Vec<&BezPath> = shape.parts.iter().map(|p| &p.shape).collect();
        let is_painted = fill.is_some() || pen.is_some();
        let tiles = [
            (state.fill.as_ref().filter(|_| fill.is_some()), None, "scn"),
            (state.line.as_ref().filter(|_| pen.is_some()), pen, "SCN"),
        ];
        let tiles = tiles.into_iter().filter_map(|(tile, pen, operator)| Some((tile?, pen, operator)));
        let tiles: Vec<_> = tiles.map(|(tile, pen, operator)| (tile, pen, operator, is_plain(&tile.pattern))).collect();
        // 写真を模様にして塗ったものは、画像と同じく、範囲に入った画素だけを消す
        let regions = if is_painted && tiles.iter().all(|t| t.3) { &self.regions } else { &self.within };
        let mut hits = pick(&parts, state.ctm, Paint { fill, pen }, regions).ok_or(self.fail())?;
        if let Some(rule) = clip {
            let clipped = pick(&parts, state.ctm, Paint { fill: Some(rule), pen: None }, &self.within).ok_or(self.fail())?;
            if is_painted && clipped != hits {
                return Err(self.fail());
            }
            hits = clipped;
        }
        let is_gone = !hits.contains(&false);
        let mut changes = Vec::new();
        for (tile, pen, operator, is_plain) in tiles {
            if is_gone {
                self.drop_tile(&tile.pattern);
            } else if !is_plain && self.is_near(&parts, state, pen) {
                let start = shape.parts.iter().flat_map(|p| &p.ranges).map(|r| r.start).min().unwrap_or(0);
                // 色を選び直すのは、線を書き始める前。書いている間に選んでいれば、そちらが効いてしまう
                if tile.set.0 != path.len() || tile.set.1 > start {
                    return Err(self.fail());
                }
                let Some(name) = self.tile(path, tile, &parts, state, pen, resources, added)? else { continue };
                let end = place.as_ref().ok_or(self.fail())?.end;
                let mut old = Vec::new();
                Object::Name(tile.name.clone()).write(&mut old);
                old.extend(format!(" {operator}").bytes());
                changes.push(Replace { place: start..start, with: format!("/{name} {operator}").into_bytes() });
                changes.push(Replace { place: end..end, with: old });
            }
        }
        if !hits.contains(&true) {
            return Ok(changes);
        }

        let removed = shape.parts.iter().zip(&hits).filter(|(_, hit)| **hit).flat_map(|(part, _)| &part.ranges);
        let mut removed: Vec<_> = removed.map(|place| Replace { place: place.clone(), with: Vec::new() }).collect();
        if is_gone && clip.is_some() {
            // 切り抜きは、無くすと全体が見えるようになる。何も見えない切り抜きに替える
            removed[0].with = b"0 0 0 0 re".to_vec();
        }
        changes.extend(removed);
        let with = match open {
            _ if is_gone && clip.is_some() => Some(b"n".as_slice()),
            _ if is_gone => Some(b"".as_slice()),
            Some(open) if hits.last() == Some(&true) => Some(open),
            _ => None,
        };
        changes.extend(place.zip(with).map(|(place, with)| Replace { place, with: with.to_vec() }));
        Ok(changes)
    }

    /// 模様の中身のうち、`parts`を塗って範囲に見える所を取り除き、替わりの模様の名前を返す
    #[allow(clippy::too_many_arguments)]
    fn tile(
        &mut self,
        path: &mut Vec<u32>,
        tile: &Tile<'a>,
        parts: &[&BezPath],
        state: &State<'a>,
        pen: Option<&Stroke>,
        resources: &read::Dict<'a>,
        added: &mut Vec<Added<'a>>,
    ) -> Result<Option<String>, Error> {
        let dict = tile.pattern.dict();
        // 色を後から付ける模様は、選ぶ命令にその色も要る
        if dict.get::<read::Number>("PaintType").is_none_or(|n| n.as_i64() != 1) {
            return Err(self.fail());
        }
        let ctm = tile.base * dict.get::<[f64; 6]>("Matrix").map_or(Affine::IDENTITY, Affine::new);
        let to_tile = ctm.inverse() * state.ctm;
        let shape = parts.iter().map(|part| match pen {
            Some(pen) => to_tile.transform_rect_bbox(part.bounding_box().inflate(reach(pen), reach(pen))),
            None => (to_tile * (*part).clone()).bounding_box(),
        });
        let shape = shape.reduce(|a, b| a.union(b)).ok_or(self.fail())?;
        let hidden = hidden(dict, ctm, shape, &self.regions).ok_or(self.fail())?;
        if hidden.regions.is_empty() {
            return Ok(None);
        }

        let within = std::mem::replace(&mut self.within, only_within(&hidden.regions));
        let regions = std::mem::replace(&mut self.regions, hidden.regions);
        let mut added_inside = Vec::new();
        let content = self.inside(path, &tile.pattern, resources, State::new(tile.base), &mut added_inside);
        (self.regions, self.within) = (regions, within);
        let Some(content) = content? else { return Ok(None) };
        if hidden.repeats {
            return Err(self.fail());
        }
        let id = self.copy(&tile.pattern, content, resources, added_inside);
        self.tiles.insert(tile.pattern.obj_id());
        let name = free_name(resources, "Pattern", added);
        added.push(("Pattern", name.clone(), Object::Ref(id)));
        Ok(Some(name))
    }

    /// 塗る所が無くなった模様を、中の画像ごと使わないことにする
    fn drop_tile(&mut self, pattern: &read::Stream<'a>) {
        self.tiles.insert(pattern.obj_id());
        let objects = pattern.dict().get::<read::Dict>("Resources").and_then(|r| r.get::<read::Dict>("XObject"));
        let Some(objects) = objects else { return };
        objects.keys().filter_map(|key| objects.get::<read::Stream>(key)).for_each(|object| self.drop_image(&object));
    }

    fn drop_image(&mut self, image: &read::Stream) {
        self.removed.insert(image.obj_id());
        let masks = ["SMask", "Mask"].into_iter().filter_map(|key| image.dict().get_ref(key));
        self.removed.extend(masks.map(ObjectIdentifier::from));
    }

    /// 線の太さを大きめに見ても、範囲にかからないとは言えない
    fn is_near(&self, parts: &[&BezPath], state: &State, pen: Option<&Stroke>) -> bool {
        let reach = pen.map_or(0., reach);
        self.regions.iter().any(|region| {
            parts.iter().any(|part| {
                let part = state.ctm.transform_rect_bbox(part.bounding_box().inflate(reach, reach));
                let area = region.rect().inflate(DRIFT, DRIFT);
                part.x0 <= area.x1 && part.x1 >= area.x0 && part.y0 <= area.y1 && part.y1 >= area.y0
            })
        })
    }
}

/// 線の太さで広がりうる幅
fn reach(pen: &Stroke) -> f64 {
    pen.width * pen.miter_limit.max(2.)
}

impl<'a> State<'a> {
    /// 線の太さと形・座標・模様を変える命令。`set`は`Tile::set`になる
    fn apply(&mut self, op: &TypedInstruction, resources: &read::Dict<'a>, set: (usize, usize)) {
        use TypedInstruction as Op;
        let base = self.base;
        let pattern = |name: Option<&read::Name>| {
            let pattern = resources.get::<read::Dict>("Pattern")?.get::<read::Stream>(&**name?)?;
            Some(Tile { pattern, name: name?.to_vec(), base, set })
        };
        match op {
            Op::Transform(m) => {
                self.ctm *= Affine::new([&m.0, &m.1, &m.2, &m.3, &m.4, &m.5].map(|n| n.as_f64()));
            }
            Op::LineWidth(w) => self.pen.width = w.0.as_f64(),
            Op::LineCap(c) => self.set_cap(c.0.as_i64()),
            Op::LineJoin(j) => self.pen.join = join(j.0.as_i64()),
            Op::MiterLimit(m) => self.pen.miter_limit = m.0.as_f64(),
            Op::SetGraphicsState(name) => {
                let table = resources.get::<read::Dict>("ExtGState");
                let Some(settings) = table.and_then(|t| t.get::<read::Dict>(&**name.0)) else { return };
                let number = |key: &str| settings.get::<read::Number>(key);
                if let Some(width) = number("LW") {
                    self.pen.width = width.as_f64();
                }
                if let Some(cap) = number("LC") {
                    self.set_cap(cap.as_i64());
                }
                if let Some(kind) = number("LJ") {
                    self.pen.join = join(kind.as_i64());
                }
                if let Some(limit) = number("ML") {
                    self.pen.miter_limit = limit.as_f64();
                }
            }
            Op::NonStrokeColorNamed(color) => self.fill = pattern(color.1),
            Op::StrokeColorNamed(color) => self.line = pattern(color.1),
            Op::ColorSpaceNonStroke(_)
            | Op::NonStrokeColor(_)
            | Op::NonStrokeColorDeviceGray(_)
            | Op::NonStrokeColorDeviceRgb(_)
            | Op::NonStrokeColorCmyk(_) => self.fill = None,
            Op::ColorSpaceStroke(_)
            | Op::StrokeColor(_)
            | Op::StrokeColorDeviceGray(_)
            | Op::StrokeColorDeviceRgb(_)
            | Op::StrokeColorCmyk(_) => self.line = None,
            _ => {}
        }
    }

    fn set_cap(&mut self, kind: i64) {
        let cap = match kind {
            1 => Cap::Round,
            2 => Cap::Square,
            _ => Cap::Butt,
        };
        (self.pen.start_cap, self.pen.end_cap) = (cap, cap);
    }
}

fn join(kind: i64) -> Join {
    match kind {
        1 => Join::Round,
        2 => Join::Bevel,
        _ => Join::Miter,
    }
}

/// `id`を資源に足して呼び出す命令
fn call<'a>(id: Id, resources: &read::Dict, added: &mut Vec<Added<'a>>) -> Vec<u8> {
    let name = free_name(resources, "XObject", added);
    let call = format!("/{name} Do").into_bytes();
    added.push(("XObject", name, Object::Ref(id)));
    call
}

/// 模様に、文字や画像が使われていない
fn is_plain(pattern: &read::Stream) -> bool {
    let Ok(data) = pattern.decoded_data() else { return false };
    let mut ops = UntypedIter::new(&data);
    while let Some(op) = ops.next() {
        if matches!(&**op.operator, b"Tj" | b"TJ" | b"'" | b"\"" | b"Do" | b"BI") {
            return false;
        }
    }
    true
}

/// 文字を出す命令の文字列が、端から端まで`glyphs`として読めている
fn covers(op: &Instruction, glyphs: &[(GlyphSource, bool)]) -> bool {
    let mut glyphs = glyphs.iter().map(|(g, _)| g).peekable();
    let mut check = |no: usize, item: &read::Object| {
        let read::Object::String(text) = item else { return true };
        let mut done = 0;
        while let Some(glyph) = glyphs.next_if(|g| g.element as usize == no) {
            if glyph.start as usize != done || glyph.len == 0 {
                return false;
            }
            done += usize::from(glyph.len);
        }
        done >= text.as_bytes().len()
    };
    let is_read = match op.operands().last() {
        Some(read::Object::Array(list)) => list.iter::<read::Object>().enumerate().all(|(no, item)| check(no, &item)),
        Some(text) => check(0, text),
        None => true,
    };
    is_read && glyphs.next().is_none()
}

/// 元の中身の`place`を`with`に替える
struct Replace {
    place: Range<usize>,
    with: Vec<u8>,
}

/// 命令が終わる位置。名前に`#`を使った特殊な書き方だと、元の場所を指さないので分からない
fn end_of(op: &Instruction, data: &[u8]) -> Option<usize> {
    let offset = |part: &[u8]| {
        let at = (part.as_ptr() as usize).checked_sub(data.as_ptr() as usize)?;
        Some(at + part.len()).filter(|&end| end <= data.len())
    };
    match op.operands().last() {
        // 画像のデータの後ろに EI がある
        Some(read::Object::Stream(image)) if &**op.operator == b"BI" => {
            let end = offset(&image.raw_data())?;
            let found = data[end..].windows(2).position(|w| w == b"EI")?;
            Some(end + found + 2)
        }
        _ => offset(op.operator),
    }
}

/// 文字を出す命令から`glyphs`（書かれている順）を抜き、同じだけ送る命令
fn cut(op: &Instruction, glyphs: &[GlyphSource]) -> Option<Vec<u8>> {
    let operands: Vec<_> = op.operands().collect();
    let mut out = Vec::new();
    match &**op.operator {
        b"'" => out.extend(b"T* "),
        b"\"" => {
            let [.., word, char, _] = operands[..] else { return None };
            for (value, operator) in [(word, "Tw"), (char, "Tc")] {
                let read::Object::Number(value) = value else { return None };
                Object::Real(value.as_f64()).write(&mut out);
                out.extend(format!(" {operator} ").bytes());
            }
            out.extend(b"T* ");
        }
        _ => {}
    }
    let mut items = Items::default();
    let mut glyphs = glyphs.iter().peekable();
    let mut add = |no: usize, item: &read::Object| {
        match item {
            read::Object::Number(n) => items.advance(n.as_f64()),
            read::Object::String(text) => {
                let text = text.as_bytes();
                let mut done = 0;
                while let Some(glyph) = glyphs.next_if(|g| g.element as usize == no) {
                    if !glyph.adjustment.is_finite() {
                        return None;
                    }
                    let start = glyph.start as usize;
                    items.show(text.get(done..start)?);
                    // 途中で切れた文字は、文字列の終わりまで
                    done = (start + usize::from(glyph.len)).min(text.len());
                    items.advance((f64::from(glyph.adjustment) * 1000.).round() / 1000.);
                }
                items.show(&text[done..]);
            }
            _ => {}
        }
        Some(())
    };
    match operands.last()? {
        read::Object::Array(list) => list.iter::<read::Object>().enumerate().try_for_each(|(no, item)| add(no, &item))?,
        text => add(0, text)?,
    }
    if glyphs.next().is_some() {
        return None;
    }
    Object::Array(items.0).write(&mut out);
    out.extend(b" TJ");
    Some(out)
}

/// TJ の配列。続いた送りは1つにまとめる
#[derive(Default)]
struct Items(Vec<Object<'static>>);

impl Items {
    fn advance(&mut self, by: f64) {
        match self.0.last_mut() {
            Some(Object::Real(before)) => *before += by,
            _ => self.0.push(Object::Real(by)),
        }
    }

    fn show(&mut self, text: &[u8]) {
        if !text.is_empty() {
            self.0.push(Object::Text(text.to_vec()));
        }
    }
}

/// 中の文字の代わりに読ませる言葉が付いた目印なら、それを除いた命令
fn silent_mark(op: &Instruction, resources: &read::Dict) -> Option<Vec<u8>> {
    let operands: Vec<_> = op.operands().collect();
    let [.., read::Object::Name(tag), properties] = operands[..] else { return None };
    let properties = match properties {
        read::Object::Dict(dict) => dict.clone(),
        read::Object::Name(name) => resources.get::<read::Dict>("Properties")?.get(&**name)?,
        _ => return None,
    };
    if !SPOKEN.iter().any(|key| properties.contains_key(*key)) {
        return None;
    }
    let mut out = Vec::new();
    Object::Name(tag.to_vec()).write(&mut out);
    match properties.get::<read::Number>("MCID") {
        // 文書の構造からこの番号で指されている
        Some(id) => {
            Object::Dict(Dict::new([("MCID", Object::Int(id.as_i64()))])).write(&mut out);
            out.extend(b" BDC");
        }
        None => out.extend(b" BMC"),
    }
    Some(out)
}
