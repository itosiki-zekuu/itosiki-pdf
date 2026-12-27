//! 操作の記録。画面での操作を1つずつ覚えるのではなく、始めと終わりの内容を比べて、手順にする。
//! 迷って戻した操作は残らない。

use crate::steps::{Kind, Step};
use crate::tools::ranges;
use std::path::PathBuf;
use itosiki_core::Result;
use itosiki_core::book::{Card, turned_page};
use itosiki_core::edit::{Mode, Shape, State, TextEdit};
use itosiki_core::engine::Engine;

/// ある時点の内容
#[derive(Clone)]
pub struct Shot {
    /// 今の並びに組み立てたPDF
    pub pdf: PathBuf,
    pub cards: Vec<Card>,
    pub state: State,
    /// 各ページの大きさ
    pub sizes: Vec<(f32, f32)>,
}

#[derive(Debug)]
pub struct Recorded {
    pub steps: Vec<Step>,
    /// 手順にできなかった物や、使うときに気を付けること
    pub notes: Vec<String>,
}

/// 記録中の「すべて置き換え」（前、後）
pub type Swap = (String, String);

/// `before`から`after`にする手順
pub fn steps(e: &mut Engine, before: &Shot, after: &Shot, swaps: &[Swap]) -> Result<Recorded> {
    let mut notes = Vec::new();
    // (今の番号, 始めの番号, 回した角度)
    let mut kept = Vec::new();
    for (now, card) in after.cards.iter().enumerate() {
        let same = before.cards.iter().position(|c| c.id == card.id);
        let from = same.or_else(|| before.cards.iter().position(|c| c.path == card.path && c.page == card.page));
        kept.extend(from.map(|from| (now, from, (card.rotate - before.cards[from].rotate).rem_euclid(360))));
    }
    if kept.len() < after.cards.len() {
        notes.push(format!("あとから入れた{}ページは、手順に入っていません", after.cards.len() - kept.len()));
    }
    let mut steps = arranged(&kept, before.cards.len(), &mut notes);

    let (befores, afters) = (before.state.by_page(), after.state.by_page());
    let mut found = Found::default();
    let mut used = vec![false; swaps.len()];
    let (mut images, mut dims) = (0, 0);
    let nothing = State::default();
    for (page, &(now, from, turn)) in kept.iter().enumerate() {
        let Some(state) = afters.get(&now) else { continue };
        let size = before.sizes.get(from).copied().unwrap_or_default();
        let mut old = turned_page(befores.get(&from).unwrap_or(&nothing), from, size, turn);
        let new = turned_page(state, now, (0., 0.), 0);
        let edits = fresh(&new.edits, &mut old.edits);
        if !edits.is_empty() {
            let runs = e.text_runs(&after.pdf, now, &new.edits)?;
            for edit in edits {
                if swapped(&edit, swaps, &mut used) {
                    continue;
                }
                let near = |r: &&itosiki_core::text_run::TextRun| (r.origin.x - edit.x).abs() < 1. && (r.origin.y - edit.y).abs() < 1.;
                let area = runs.iter().find(near).map(|r| {
                    let (xs, ys) = (r.quad.map(|p| p.x), r.quad.map(|p| p.y));
                    let low = |v: [f32; 4]| v.into_iter().fold(f32::INFINITY, f32::min) - 1.;
                    let high = |v: [f32; 4]| v.into_iter().fold(f32::NEG_INFINITY, f32::max) + 1.;
                    [low(xs), low(ys), high(xs), high(ys)].map(round)
                });
                let kind = if edit.text.trim().is_empty() { Kind::Erase } else { Kind::Replace };
                let size = edit.size.map_or_else(String::new, |s| round(s).to_string());
                let color = edit.color.filter(|_| kind == Kind::Replace);
                found.add(page, Step { kind, find: edit.old, text: edit.text.trim_end().into(), size, color, area, ..Step::default() });
            }
        }
        for r in fresh(&new.regions, &mut old.regions) {
            let kind = if r.mode == Mode::White { Kind::Cover } else { Kind::Blank };
            found.add(page, Step { kind, area: Some([r.x0, r.y0, r.x1, r.y1].map(round)), touch: r.mode == Mode::Touch, ..Step::default() });
        }
        for shape in fresh(&new.boxes, &mut old.boxes) {
            let kind = match () {
                () if !shape.rings.is_empty() => Kind::Path,
                () if shape.round => Kind::Ellipse,
                () => Kind::Box,
            };
            found.add(page, drawn(kind, &shape));
        }
        for shape in fresh(&new.arrows, &mut old.arrows) {
            found.add(page, drawn(if shape.plain { Kind::Line } else { Kind::Arrow }, &shape));
        }
        for t in fresh(&new.texts, &mut old.texts).into_iter().filter(|t| !t.text.trim().is_empty()) {
            let area = Some([t.x, t.y, t.x, t.y].map(round));
            found.add(page, Step { kind: Kind::Put, text: t.text, size: round(t.size).to_string(), color: t.color, white: t.bg, area, ..Step::default() });
        }
        images += fresh(&new.images, &mut old.images).len();
        dims += fresh(&new.dims, &mut old.dims).len();
    }
    for ((find, text), _) in swaps.iter().zip(used).filter(|(_, used)| *used) {
        let kind = if text.is_empty() { Kind::Erase } else { Kind::Replace };
        steps.push(Step { kind, find: find.clone(), text: text.clone(), ..Step::default() });
    }
    // マクロは、書き足した物の上からも消す。画面と同じく、消してから書き足す順にする
    let mut edits = found.0;
    let order = |kind| match kind {
        Kind::Replace | Kind::Erase => 0,
        Kind::Blank => 1,
        Kind::Cover => 2,
        _ => 3,
    };
    edits.sort_by_key(|(step, _)| order(step.kind));
    steps.extend(edits.into_iter().map(|(step, pages)| Step { pages: listed(&pages, kept.len()), ..step }));
    for (count, what) in [(images, "画像"), (dims, "寸法")] {
        if count > 0 {
            notes.push(format!("入れた{what}（{count}個）は、手順に入っていません"));
        }
    }
    Ok(Recorded { steps, notes })
}

/// 見つかった編集と、そのページ。同じ物が別のページにもあれば、1つにまとめる
#[derive(Default)]
struct Found(Vec<(Step, Vec<usize>)>);

impl Found {
    fn add(&mut self, page: usize, step: Step) {
        match self.0.iter_mut().find(|(s, pages)| *s == step && !pages.contains(&page)) {
            Some((_, pages)) => pages.push(page),
            None => self.0.push((step, vec![page])),
        }
    }
}

/// ページの並びと向きの手順
fn arranged(kept: &[(usize, usize, i32)], count: usize, notes: &mut Vec<String>) -> Vec<Step> {
    let order: Vec<_> = kept.iter().map(|k| k.1).collect();
    let mut steps = Vec::new();
    if order.is_sorted_by(|a, b| a < b) {
        let gone: Vec<_> = (0..count).filter(|p| !order.contains(p)).collect();
        if !gone.is_empty() && !order.is_empty() {
            steps.push(Step { kind: Kind::Delete, pages: ranges(&gone), ..Step::default() });
        }
    } else {
        let mut pages = ranges(&order);
        // 終わりまで続く並びは、ページ数の違うPDFでも終わりまで
        let tail = order.chunk_by(|a, b| a + 1 == *b).last().unwrap_or_default();
        if tail.len() > 1 && tail.last() == Some(&(count - 1)) {
            pages.truncate(pages.rfind('-').map_or(pages.len(), |at| at + 1));
        } else {
            notes.push(format!("ページの並べ替えは、{count}ページのPDFに合わせた手順です"));
        }
        steps.push(Step { kind: Kind::Keep, pages, ..Step::default() });
    }
    for angle in [90, 180, 270] {
        let turned: Vec<_> = kept.iter().enumerate().filter(|(_, k)| k.2 == angle).map(|(page, _)| page).collect();
        if !turned.is_empty() {
            let angle = if angle == 270 { -90 } else { angle };
            steps.push(Step { kind: Kind::Rotate, pages: listed(&turned, kept.len()), angle, ..Step::default() });
        }
    }
    steps
}

fn drawn(kind: Kind, s: &Shape) -> Step {
    let mut d = String::new();
    for ring in s.outline() {
        for (i, [x, y]) in ring.iter().enumerate() {
            d += &format!("{}{:.2} {:.2}", if i == 0 { 'M' } else { 'L' }, x, y);
        }
        d += if s.plain { "" } else { "Z" };
    }
    let area = (kind != Kind::Path).then(|| [s.x0, s.y0, s.x1, s.y1].map(round));
    Step { kind, d, area, color: s.color.clone(), width: Some(round(s.width)), ..Step::default() }
}

/// `old`に無い物。`old`からは、同じ物を取り除く
fn fresh<T: Clone + PartialEq>(new: &[T], old: &mut Vec<T>) -> Vec<T> {
    let known = |t: &&T| old.iter().position(|o| o == *t).map(|at| old.swap_remove(at)).is_none();
    new.iter().filter(known).cloned().collect()
}

/// 「すべて置き換え」で直った文字か
fn swapped(edit: &TextEdit, swaps: &[Swap], used: &mut [bool]) -> bool {
    let (mut text, mut by) = (edit.old.clone(), Vec::new());
    for (i, (find, to)) in swaps.iter().enumerate().filter(|(_, (find, _))| !find.is_empty()) {
        if text.contains(find) {
            text = text.replace(find, to);
            by.push(i);
        }
    }
    let same = !by.is_empty() && text == edit.text && edit.size.is_none() && edit.color.is_none();
    if same {
        by.into_iter().for_each(|i| used[i] = true);
    }
    same
}

fn round(v: f32) -> f32 {
    (v * 100.).round() / 100.
}

/// 全部のページなら空。1ページしか無いときは、そのページだけとみなす
fn listed(pages: &[usize], count: usize) -> String {
    if pages.len() == count && count > 1 { String::new() } else { ranges(pages) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macros::Runner;
    use crate::steps::Recipe;
    use crate::tools::tests::sample;
    use std::path::Path;
    use itosiki_core::book::Book;
    use itosiki_core::edit::{Region, Text};
    use itosiki_core::engine::run;

    fn shot(e: &mut Engine, pdf: &Path, cards: Vec<Card>, state: State) -> Shot {
        let sizes = e.pages(pdf).unwrap().iter().map(|p| (p.width, p.height)).collect();
        Shot { pdf: pdf.into(), cards, state, sizes }
    }

    fn cards(pdf: &Path) -> Vec<Card> {
        (0..2).map(|page| Card { id: page as u64, path: pdf.into(), page, rotate: 0 }).collect()
    }

    /// 文字の書き換えと、消した範囲と、書き足した文字
    fn edited(e: &mut Engine, pdf: &Path) -> State {
        let run = e.text_runs(pdf, 0, &[]).unwrap().into_iter().find(|r| r.text.contains("777")).unwrap();
        let edit = |page| TextEdit { page, x: run.origin.x, y: run.origin.y, old: run.text.clone(), text: "公開".into(), size: None, color: None };
        let text = |page| Text { page, x: 20., y: 20., text: "確認済".into(), size: 9., color: None, bg: false };
        State {
            edits: vec![edit(0)],
            texts: vec![text(0), text(1)],
            regions: vec![Region { page: 1, x0: 40., y0: 40., x1: 200., y1: 62., ..Region::default() }],
            ..State::default()
        }
    }

    #[test]
    fn records_edits_and_plays_them_back() {
        let (_dir, pdf) = sample("record");
        let source = pdf.clone();
        let found = run(move |e| {
            let before = shot(e, &pdf, cards(&pdf), State::default());
            let after = Shot { state: edited(e, &pdf), ..before.clone() };
            steps(e, &before, &after, &[])
        });
        let found = found.unwrap();
        assert!(found.notes.is_empty());
        let kinds: Vec<_> = found.steps.iter().map(|s| (s.kind, s.pages.as_str())).collect();
        assert_eq!(kinds, [(Kind::Replace, "1"), (Kind::Blank, "2"), (Kind::Put, "")]);
        let script = Recipe { steps: found.steps, ..Recipe::default() }.script().unwrap();
        let done = Runner::new(&script).unwrap().run(&[source]).unwrap();
        assert_eq!((done.error, done.warnings), (None, vec![]));
        let made = done.saved[0].1.clone();
        let texts = run(move |e| Ok([0, 1].map(|p| e.text_runs(&made, p, &[]).unwrap().into_iter().map(|r| r.text).collect::<String>())));
        let [first, second] = texts.unwrap();
        assert!(first.contains("公開") && !first.contains("777") && first.contains("確認済") && first.contains("ABC-100"), "{first}");
        assert!(second.contains("確認済") && !second.contains("ABC-100") && second.contains("ABC-200"), "{second}");
    }

    #[test]
    fn records_only_what_changed_after_moving_pages() {
        let (dir, pdf) = sample("record-pages");
        let work = dir.0.join("work");
        let found = run(move |e| {
            let old = edited(e, &pdf);
            let before = shot(e, &pdf, cards(&pdf), old.clone());
            let mut moved = cards(&pdf);
            moved.swap(0, 1);
            moved[1].rotate = 90;
            moved.push(Card { id: 9, path: "ほか.pdf".into(), page: 0, rotate: 0 });
            let mut book = Book::new(work, pdf.clone(), cards(&pdf));
            let now = book.arrange(e, &pdf, &old, moved[..2].to_vec())?;
            let mut state = itosiki_core::workfile::load(&now);
            let shape = Shape { page: 1, x0: 5., y0: 6., x1: 30., y1: 9., color: None, width: 1., round: false, plain: true, rings: Vec::new() };
            state.arrows.push(shape);
            let mut after = shot(e, &now, moved, state);
            let all = steps(e, &before, &after, &[])?;
            // 外しただけのとき
            after.cards = cards(&pdf)[1..].to_vec();
            (after.pdf, after.state) = (pdf.clone(), State::default());
            Ok((all, steps(e, &before, &after, &[])?))
        });
        let (all, less) = found.unwrap();
        let told: Vec<_> = all.steps.iter().map(Step::told).collect();
        assert_eq!(told, ["2,1ページだけを、この順に残す", "2ページを右に90度回す", "2ページに線を引く"]);
        assert_eq!(all.notes.len(), 2);
        assert_eq!(less.steps.iter().map(Step::told).collect::<Vec<_>>(), ["1ページを外す"]);
    }

    #[test]
    fn gathers_replacements_made_at_once() {
        let edit = |text: &str| TextEdit { page: 0, x: 0., y: 0., old: "品番 ABC-100".into(), text: text.into(), size: None, color: None };
        let swaps = [("ABC".to_owned(), "X".to_owned()), ("無い".to_owned(), String::new())];
        let mut used = [false; 2];
        assert!(swapped(&edit("品番 X-100"), &swaps, &mut used));
        assert!(!swapped(&edit("品番 Y-100"), &swaps, &mut used));
        assert_eq!(used, [true, false]);
    }

    #[test]
    fn keeps_going_to_the_end_when_pages_move() {
        let mut notes = Vec::new();
        let made = arranged(&[(0, 1, 0), (1, 0, 0), (2, 2, 270), (3, 3, 270)], 4, &mut notes);
        assert_eq!(made.iter().map(|s| (s.pages.as_str(), s.angle)).collect::<Vec<_>>(), [("2,1,3-", 0), ("3-4", -90)]);
        assert!(notes.is_empty());
    }
}
