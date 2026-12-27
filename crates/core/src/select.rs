//! 画面での文字の選択。押した所に当たる文字の間（キャレット）と、選んだ範囲・コピーする文字を求める。
//!
//! 行ごとに書字の向き`d`と、それに垂直な向き`e`を取り、縦書き・回した文字・斜めの行も同じ式で扱う。

use crate::search::Glyph;
use std::ops::Range;

/// 文字の面積のこの割合が範囲に入っていれば、範囲の中の文字とみなす
const INSIDE: f32 = 0.6;
/// 文字の高さのこの割合より離れていれば、間に空白を入れる
const APART: f32 = 0.3;

/// 行を選ぶとき、行に垂直な向きの距離を重く見る倍率
const ACROSS: f32 = 4.;

#[derive(Clone, Debug)]
struct Row {
    /// 行末に入れた空白を除いた、文字の番号
    range: Range<usize>,
    d: (f32, f32),
    /// `d`と`e`の向きでの範囲
    along: (f32, f32),
    across: (f32, f32),
    /// 文字の中心の`d`の向きの位置。書字の順に増えるようにそろえてある
    at: Vec<f32>,
}

fn dot(p: (f32, f32), d: (f32, f32)) -> f32 {
    p.0 * d.0 + p.1 * d.1
}

fn center(a: &[f32; 4]) -> (f32, f32) {
    ((a[0] + a[2]) / 2., (a[1] + a[3]) / 2.)
}

fn gap(x: f32, (from, to): (f32, f32)) -> f32 {
    (from - x).max(x - to).max(0.)
}

/// 増えていく並びのうち、`values`との差の2乗の和が最も小さいもの
fn rising(values: impl Iterator<Item = f32>) -> Vec<f32> {
    let mut groups: Vec<(f32, usize)> = Vec::new();
    for value in values {
        let mut last = (value, 1);
        while let Some((mean, count)) = groups.pop_if(|g| g.0 > last.0) {
            let all = count + last.1;
            last = ((mean * count as f32 + last.0 * last.1 as f32) / all as f32, all);
        }
        groups.push(last);
    }
    groups.into_iter().flat_map(|(mean, count)| std::iter::repeat_n(mean, count)).collect()
}

impl Row {
    fn new(glyphs: &[Glyph], range: Range<usize>) -> Self {
        let areas = || glyphs[range.clone()].iter().map(|(_, a)| a);
        let (first, last) = (center(&glyphs[range.start].1), center(&glyphs[range.end - 1].1));
        let (x, y) = (last.0 - first.0, last.1 - first.1);
        let long = x.hypot(y);
        // わずかな傾きは、文字の高さの違いによるもの
        let d = if long < 0.01 || y.abs() < x.abs() * 0.02 {
            (if x < 0. { -1. } else { 1. }, 0.)
        } else if x.abs() < y.abs() * 0.02 {
            (0., y.signum())
        } else {
            (x / long, y / long)
        };
        let e = (-d.1, d.0);
        let reach = |d| {
            let ends = areas().flat_map(|a| [(a[0], a[1]), (a[2], a[1]), (a[2], a[3]), (a[0], a[3])]);
            ends.map(|p| dot(p, d)).fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v), hi.max(v)))
        };
        Self { d, along: reach(d), across: reach(e), at: rising(areas().map(|a| dot(center(a), d))), range }
    }

    fn e(&self) -> (f32, f32) {
        (-self.d.1, self.d.0)
    }

    /// `other`と同じ高さに並んでいるか
    fn beside(&self, other: &Self) -> bool {
        let shared = self.across.1.min(other.across.1) - self.across.0.max(other.across.0);
        let least = (self.across.1 - self.across.0).min(other.across.1 - other.across.0);
        dot(self.d, other.d) > 0.99 && shared > least * 0.5
    }
}

/// 1ページ分の文字。行の終わりには、直前の文字と同じ範囲の空白が要る。文字の間の番号は、`glyphs`の番号と同じ（その文字の前）
#[derive(Debug, Default)]
pub struct Text {
    glyphs: Vec<Glyph>,
    rows: Vec<Row>,
}

impl Text {
    pub fn new(glyphs: Vec<Glyph>) -> Self {
        let mut rows = Vec::new();
        let mut from = 0;
        for i in 0..glyphs.len() {
            // 行末の空白は、直前の文字と同じ範囲になっている
            let ends = glyphs[i].0 == ' ' && (i == 0 || glyphs[i - 1].1 == glyphs[i].1);
            if ends || i + 1 == glyphs.len() {
                let to = if ends { i } else { i + 1 };
                if to > from {
                    rows.push(Row::new(&glyphs, from..to));
                }
                from = i + 1;
            }
        }
        Self { glyphs, rows }
    }

    /// `(x, y)`に最も近い文字の間
    pub fn caret(&self, x: f32, y: f32) -> usize {
        let p = (x, y);
        let far = |r: &Row| gap(dot(p, r.d), r.along).powi(2) + (gap(dot(p, r.e()), r.across) * ACROSS).powi(2);
        let near = self.rows.iter().map(|r| (far(r), r)).reduce(|a, b| if b.0 < a.0 { b } else { a });
        near.map_or(0, |(_, row)| {
            let q = dot(p, row.d);
            row.range.start + row.at.partition_point(|s| *s < q)
        })
    }

    /// `(x, y)`にある文字
    pub fn over(&self, x: f32, y: f32) -> Option<usize> {
        let on = |a: &[f32; 4]| (a[0]..=a[2]).contains(&x) && (a[1]..=a[3]).contains(&y);
        self.glyphs.iter().position(|(c, a)| *c != ' ' && on(a))
    }

    /// 文字の並びの上か、そのすぐそば。空白の上でも選び始められるようにする
    pub fn near(&self, x: f32, y: f32) -> bool {
        self.rows.iter().any(|r| gap(dot((x, y), r.d), r.along) <= 1. && gap(dot((x, y), r.e()), r.across) <= 1.)
    }

    /// `at`の文字を含む語
    pub fn word(&self, at: usize) -> Range<usize> {
        let Some(row) = self.rows.iter().find(|r| r.range.contains(&at)) else { return at..at };
        let kind = kind(self.glyphs[at].0);
        let same = |i: &usize| kind != Kind::Other && self::kind(self.glyphs[*i].0) == kind;
        let from = (row.range.start..at).rev().take_while(same).last().unwrap_or(at);
        let to = (at + 1..row.range.end).take_while(same).last().unwrap_or(at) + 1;
        if kind != Kind::Code {
            return from..to;
        }
        // 「FX5U-32M」の中の記号は語に含めるが、「(P.582)」や「設定.」の端の記号は含めない
        let solid = |i: &usize| self.glyphs[*i].0.is_alphanumeric();
        match ((from..to).find(solid), (from..to).rev().find(solid)) {
            (Some(from), Some(to)) if (from..=to).contains(&at) => from..to + 1,
            _ => at..at + 1,
        }
    }

    /// `at`の文字を含む行
    pub fn row(&self, at: usize) -> Range<usize> {
        self.rows.iter().find(|r| r.range.contains(&at)).map_or(at..at, |r| r.range.clone())
    }

    /// 選んだ所を塗る範囲
    pub fn areas(&self, range: Range<usize>) -> Vec<[f32; 4]> {
        let mut out = Vec::new();
        for row in &self.rows {
            let (from, to) = (range.start.max(row.range.start), range.end.min(row.range.end));
            let areas = || self.glyphs[from..to.max(from)].iter().map(|(_, a)| *a);
            if row.d.0 == 0. || row.d.1 == 0. {
                out.extend(areas().reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]));
            } else {
                out.extend(areas());
            }
        }
        out
    }

    /// コピーする文字。行が変わる所は改行にする
    pub fn copy(&self, range: Range<usize>) -> String {
        let mut out = String::new();
        let mut last: Option<&Row> = None;
        for row in &self.rows {
            let (from, to) = (range.start.max(row.range.start), range.end.min(row.range.end));
            if from >= to {
                continue;
            }
            if let Some(last) = last {
                out.push_str(if last.beside(row) { " " } else { "\n" });
            }
            out.extend(self.glyphs[from..to].iter().map(|(c, _)| c).filter(|c| !c.is_control()));
            last = Some(row);
        }
        out
    }
}

/// 範囲の中の横書きの文字を、上の行から順に。図面の表題欄など、決まった欄を読むとき。
/// `glyphs`は`Text::new`に渡すものと同じ
pub fn text_in(glyphs: &[Glyph], [x0, y0, x1, y1]: [f32; 4]) -> String {
    let inside = |a: &[f32; 4]| {
        let shared = (a[2].min(x1) - a[0].max(x0)).max(0.) * (a[3].min(y1) - a[1].max(y0)).max(0.);
        shared > 0. && shared >= (a[2] - a[0]) * (a[3] - a[1]) * INSIDE
    };
    let mut found: Vec<_> = glyphs.iter().filter(|(c, a)| !c.is_whitespace() && !c.is_control() && inside(a)).collect();
    let spaces: Vec<_> = glyphs.iter().filter(|(c, a)| c.is_whitespace() && inside(a)).collect();
    let height = |a: &[f32; 4]| a[3] - a[1];
    // 大きい文字で行を決めてから、添え字などの小さい文字を入れる。行の高さは、最初の文字のまま変えない
    found.sort_by(|a, b| height(&b.1).total_cmp(&height(&a.1)));
    let mut rows: Vec<((f32, f32), Vec<&Glyph>)> = Vec::new();
    for glyph in found {
        let (_, a) = glyph;
        let shared = |(top, bottom): (f32, f32)| (a[3].min(bottom) - a[1].max(top)) / height(a).min(bottom - top);
        let best = rows.iter_mut().max_by(|a, b| shared(a.0).total_cmp(&shared(b.0))).filter(|r| shared(r.0) >= 0.5);
        match best {
            Some((_, row)) => row.push(glyph),
            None => rows.push(((a[1], a[3]), vec![glyph])),
        }
    }
    rows.sort_by(|a, b| a.0.0.total_cmp(&b.0.0));
    let line = |((top, bottom), mut row): ((f32, f32), Vec<&Glyph>)| {
        row.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
        let mut out = String::new();
        for (i, (c, a)) in row.iter().enumerate() {
            if i > 0 {
                let (before, b) = row[i - 1];
                // 英語の語の間。和文は、字を割り付けるために空白を挟むことがあるので入れない
                let words = || before.is_ascii() && c.is_ascii() && spaces.iter().any(|(_, s)| {
                    let (x, y) = ((s[0] + s[2]) / 2., (s[1] + s[3]) / 2.);
                    b[2] <= x && x <= a[0] && top <= y && y <= bottom
                });
                if a[0] - b[2] > (bottom - top) * APART || words() {
                    out.push(' ');
                }
            }
            out.push(*c);
        }
        out
    };
    rows.into_iter().map(line).collect::<Vec<_>>().join("\n")
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Code,
    Kanji,
    Hiragana,
    Katakana,
    Other,
}

fn kind(c: char) -> Kind {
    match c {
        'ぁ'..='ゖ' => Kind::Hiragana,
        'ァ'..='ヺ' | 'ー' | 'ｦ'..='ﾟ' => Kind::Katakana,
        '一'..='鿿' | '㐀'..='䶿' | '々' => Kind::Kanji,
        '-' | '_' | '.' | '/' => Kind::Code,
        c if c.is_alphanumeric() => Kind::Code,
        _ => Kind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::push_line;

    fn text(lines: &[(&str, f32, f32, f32, f32)]) -> Text {
        let mut glyphs = Vec::new();
        for &(line, x, y, dx, dy) in lines {
            let glyph = |(c, i): (char, i32)| {
                let (x, y) = (x + dx * i as f32, y + dy * i as f32);
                (c, [x, y, x + 10., y + 10.])
            };
            push_line(&mut glyphs, line.chars().zip(0..).map(glyph));
        }
        Text::new(glyphs)
    }

    #[test]
    fn finds_the_place_between_letters() {
        let page = text(&[("あいう", 0., 0., 10., 0.), ("えお", 0., 20., 10., 0.), ("右の段", 100., 20., 10., 0.)]);
        assert_eq!((page.caret(4., 5.), page.caret(16., 5.), page.caret(90., 5.)), (0, 2, 3));
        // 行の間は近いほう、段の間も近いほう
        assert_eq!((page.caret(-5., 22.), page.caret(40., 25.), page.caret(95., 25.)), (4, 6, 7));
        assert_eq!((page.over(15., 5.), page.over(15., 15.), page.near(25., 5.), page.near(50., 5.)), (Some(1), None, true, false));
    }

    #[test]
    fn follows_vertical_turned_and_slanted_lines() {
        let down = text(&[("縦書き", 50., 0., 0., 10.), ("左の行", 30., 0., 0., 10.)]);
        assert_eq!((down.caret(55., 16.), down.caret(35., 4.), down.caret(35., 99.)), (2, 4, 7));
        assert_eq!(down.copy(1..6), "書き\n左の");
        let left = text(&[("abc", 50., 0., -10., 0.)]);
        assert_eq!((left.caret(56., 5.), left.caret(31., 5.)), (0, 3));
        let slant = text(&[("abcd", 0., 0., 10., 10.)]);
        assert_eq!((slant.caret(16., 16.), slant.areas(1..3).len()), (2, 2));
    }

    #[test]
    fn picks_words_and_copies_with_line_breaks() {
        let page = text(&[("型番はFX5U-32M/ES(P.582)です", 0., 0., 10., 0.), ("続き", 0., 20., 10., 0.), ("表の値", 60., 20., 10., 0.)]);
        let word = |at| page.copy(page.word(at));
        assert_eq!((word(0), word(2), word(5), word(13), word(16)), ("型番".into(), "は".into(), "FX5U-32M/ES".to_string(), "ES".replace("ES", "FX5U-32M/ES"), "P.582".into()));
        assert_eq!(page.copy(0..page.glyphs.len()), "型番はFX5U-32M/ES(P.582)です\n続き 表の値");
        assert_eq!(page.areas(1..page.glyphs.len())[0], [10., 0., 230., 10.]);
        assert_eq!(page.copy(3..3), "");
    }

    #[test]
    fn keeps_the_order_where_letters_step_back() {
        assert_eq!(rising([1., 3., 2., 5.].into_iter()), [1., 2.5, 2.5, 5.]);
    }

    #[test]
    fn reads_a_box_on_a_drawing() {
        // 図番の欄。大きい文字に添え字が付き、右に離れた文字、下に次の行、範囲の外に隣の欄がある
        let glyphs = [
            ('次', [10., 24., 20., 34.]), ('B', [20., 10., 30., 20.]), ('A', [10., 10., 20., 20.]), ('2', [30., 15., 34., 21.]),
            ('C', [50., 10., 60., 20.]), ('外', [66., 10., 76., 20.]), ('縁', [58., 24., 68., 34.]),
        ];
        assert_eq!(text_in(&glyphs, [5., 5., 65., 40.]), "AB2 C\n次 縁");
        assert_eq!(text_in(&glyphs, [0., 50., 9., 60.]), "");
        // 語の間の狭い空白は、英語だけ残す
        let narrow = |a, b| text_in(&[(a, [0., 0., 6., 10.]), (' ', [6., 0., 9., 10.]), (b, [9., 0., 15., 10.])], [0., 0., 20., 10.]);
        assert_eq!((narrow('E', '1'), narrow('図', '番')), ("E 1".into(), "図番".into()));
    }
}
