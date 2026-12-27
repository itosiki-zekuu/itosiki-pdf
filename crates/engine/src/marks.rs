//! 集めたページへ行くしおりを、新しいPDFに写す。

use crate::combine::{link_to, File};
use crate::links;
use crate::object::{Dict, Id, Object};
use crate::write::Output;

/// 親は番号で持ち、並びとつながりは最後に付ける
struct Mark<'a> {
    id: Id,
    depth: usize,
    open: bool,
    dict: Dict<'a>,
}

/// しおり全体。何も残らなければ空
#[derive(Default)]
pub(crate) struct Marks<'a>(Vec<Mark<'a>>);

impl<'a> Marks<'a> {
    /// 行き先が無くなったものは外す。ただし、下の段に残るものがある見出しは残す
    pub fn add(&mut self, file: &mut File<'a>, out: &mut Output<'a>) {
        let mut map = file.shared.clone();
        let mut kept: Vec<Mark> = Vec::new();
        for (depth, from) in links::marks(file.pdf).into_iter().rev() {
            let to = link_to(file, &from, &mut map, out);
            if to.is_none() && kept.last().is_none_or(|below| below.depth <= depth) {
                continue;
            }
            let skip = ["Parent", "Prev", "Next", "First", "Last", "Count", "Dest", "A", "SE"];
            let mut dict = file.copy_dict(&from, &skip, &mut map, out);
            if let Some((key, to)) = to {
                dict.set(key, to);
            }
            kept.push(Mark { id: out.reserve(), depth, open: links::is_open(&from), dict });
        }
        file.flush(&mut map, out);
        self.0.extend(kept.into_iter().rev());
    }

    pub fn finish(self, out: &mut Output<'a>) -> Option<Object<'a>> {
        if self.0.is_empty() {
            return None;
        }
        let root = out.reserve();
        // それぞれの下の段。最後は全体
        let all = self.0.len();
        let mut below = vec![Vec::new(); all + 1];
        let mut parents = Vec::with_capacity(all);
        let mut path: Vec<usize> = Vec::new();
        for (i, mark) in self.0.iter().enumerate() {
            path.truncate(mark.depth);
            let parent = path.last().copied().unwrap_or(all);
            below[parent].push(i);
            parents.push(parent);
            path.push(i);
        }
        // 開いたときに見える数。下の段から数える
        let mut shown = vec![0; all + 1];
        for i in (0..all).rev() {
            shown[parents[i]] += 1 + if self.0[i].open { shown[i] } else { 0 };
        }
        let ids: Vec<Id> = self.0.iter().map(|m| m.id).chain([root]).collect();
        let ends = |dict: &mut Dict, i: usize, open: bool| {
            if let (Some(&first), Some(&last)) = (below[i].first(), below[i].last()) {
                dict.set("First", Object::Ref(ids[first]));
                dict.set("Last", Object::Ref(ids[last]));
                dict.set("Count", Object::Int(if open { shown[i] } else { -shown[i] }));
            }
        };
        let mut top = Dict::new([("Type", Object::name("Outlines"))]);
        ends(&mut top, all, true);
        out.set(root, Object::Dict(top));
        let mut marks: Vec<_> = self.0.into_iter().map(|m| (m.open, m.dict)).collect();
        for (i, (open, dict)) in marks.iter_mut().enumerate() {
            dict.set("Parent", Object::Ref(ids[parents[i]]));
            ends(dict, i, *open);
        }
        for pair in below.iter().flat_map(|b| b.windows(2)) {
            marks[pair[0]].1.set("Next", Object::Ref(ids[pair[1]]));
            marks[pair[1]].1.set("Prev", Object::Ref(ids[pair[0]]));
        }
        for (&id, (_, dict)) in ids.iter().zip(marks) {
            out.set(id, Object::Dict(dict));
        }
        Some(Object::Ref(root))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::links::Target;
    use crate::{combine, Document, Pick, Source};

    fn dict<const N: usize>(items: [(&str, Object<'static>); N]) -> Object<'static> {
        Object::Dict(Dict::new(items))
    }

    /// 1章(1p)〔1.1(2p)・1.2(3p)〕 2章(行き先なし)〔2.1(3p)〕 外。名前と番号の行き先を混ぜる
    fn sample() -> Source {
        let mut out = Output::default();
        let pages = [(); 3].map(|()| out.reserve());
        let [one, a, b, two, c, web] = [(); 6].map(|()| out.reserve());
        let to = |i: usize| Object::Array(vec![Object::Ref(pages[i]), Object::name("XYZ"), Object::Null, Object::Int(150), Object::Null]);
        let text = |t: &str| Object::Text(t.into());
        let go = |name: &str| dict([("S", Object::name("GoTo")), ("D", text(name))]);
        out.set(one, dict([("Title", text("1")), ("Dest", to(0)), ("First", Object::Ref(a)), ("Count", Object::Int(2)), ("Next", Object::Ref(two))]));
        out.set(a, dict([("Title", text("1.1")), ("A", go("second")), ("Next", Object::Ref(b))]));
        out.set(b, dict([("Title", text("1.2")), ("Dest", Object::Array(vec![Object::Int(2), Object::name("Fit")]))]));
        out.set(two, dict([("Title", text("2")), ("First", Object::Ref(c)), ("Count", Object::Int(-1)), ("Next", Object::Ref(web))]));
        out.set(c, dict([("Title", text("2.1")), ("Dest", Object::name("third"))]));
        let uri = dict([("S", Object::name("URI")), ("URI", text("https://example.com/"))]);
        out.set(web, dict([("Title", text("web")), ("A", uri)]));
        for (i, &id) in pages.iter().enumerate() {
            let link = |key, value| dict([("Subtype", Object::name("Link")), ("Rect", Object::numbers([10., 10., 20., 20.])), (key, value)]);
            let annots = vec![link("A", go("second")), link("Dest", Object::name("third"))];
            let mut page = Dict::new([("Type", Object::name("Page")), ("MediaBox", Object::numbers([0., 0., 100., 200.]))]);
            if i == 0 {
                page.set("Annots", Object::Array(annots));
            }
            out.set(id, Object::Dict(page));
        }
        let names = dict([("Names", Object::Array(vec![text("second"), dict([("D", to(1))])]))]);
        let catalog = Dict::new([
            ("Outlines", dict([("First", Object::Ref(one))])),
            ("Names", dict([("Dests", names)])),
            ("Dests", dict([("third", to(2))])),
        ]);
        Source::from_bytes(out.finish(&pages, catalog)).unwrap()
    }

    /// 見出し・段・開いているか・行き先のページ
    type Row = (String, usize, bool, Option<usize>);

    fn page(to: &Option<Target>) -> Option<usize> {
        match to {
            Some(Target::Page { page, .. }) => Some(*page),
            _ => None,
        }
    }

    fn read(sources: &[Source], picks: &[(usize, usize)]) -> (Vec<Row>, Vec<Option<usize>>) {
        let picks: Vec<_> = picks.iter().map(|&(source, page)| Pick { source, page, rotate: 0 }).collect();
        let doc = Document::from_bytes(combine(sources, &picks, None).unwrap(), None, 1).unwrap();
        let marks = doc.outline().into_iter().map(|e| (e.title, e.depth, e.open, page(&e.to))).collect();
        let links = (0..doc.page_count()).flat_map(|i| doc.links(i)).map(|l| page(&Some(l.to))).collect();
        (marks, links)
    }

    fn mark(title: &str, depth: usize, open: bool, to: Option<usize>) -> Row {
        (title.to_owned(), depth, open, to)
    }

    #[test]
    fn follows_the_pages_when_they_are_rearranged() {
        let (marks, links) = read(&[sample()], &[(0, 2), (0, 1), (0, 0)]);
        let want = [
            mark("1", 0, true, Some(2)),
            mark("1.1", 1, false, Some(1)),
            mark("1.2", 1, false, Some(0)),
            mark("2", 0, false, None),
            mark("2.1", 1, false, Some(0)),
            mark("web", 0, false, None),
        ];
        assert_eq!((marks, links), (want.to_vec(), vec![Some(1), Some(0)]));
    }

    #[test]
    fn keeps_only_what_leads_to_a_chosen_page() {
        // 2ページ目だけ。1章は行き先を失うが、1.1の見出しとして残る
        let (marks, _) = read(&[sample()], &[(0, 1)]);
        assert_eq!(marks, [mark("1", 0, true, None), mark("1.1", 1, false, Some(0)), mark("web", 0, false, None)]);
        // 2つのPDFは順につながる
        let (marks, links) = read(&[sample(), sample()], &[(0, 0), (1, 0), (1, 1)]);
        let want = [
            mark("1", 0, false, Some(0)),
            mark("web", 0, false, None),
            mark("1", 0, true, Some(1)),
            mark("1.1", 1, false, Some(2)),
            mark("web", 0, false, None),
        ];
        assert_eq!((&marks[..], &links[..]), (&want[..], &[Some(2)][..]));
    }
}
