//! リンクと、文字で書かれた「P.582」のような行き先。
//!
//! 印刷上のページ番号は、表紙や章の区切りの分だけPDFのページ番号とずれる。各ページの端に印刷された番号を
//! 集めて、近くのページどうしで一致するずれを使う。読めなければ、PDFに書かれたページ番号の表を使う。

use crate::search::{self, Glyph, Index};
use std::collections::HashMap;
use std::ops::Range;
pub use itosiki_engine::{Entry, Target};

/// ページ番号の印刷されていそうな、ページの始めと終わりの語の数
const EDGE: usize = 6;
/// ずれを確かめる、前後のページ数と、一致してほしい数
const NEAR: usize = 5;
const ENOUGH: usize = 3;
/// 目次の点線とみなす点の数
const DOTS: usize = 4;
/// 「第8章 …（P.582）」のように、かぎかっこの中全体を押せるようにする長さ
const QUOTED: usize = 60;

#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    /// 見た目どおりのページでの範囲（左・上・右・下、pt）
    pub areas: Vec<[f32; 4]>,
    pub to: Target,
    /// リンクは設定されておらず、文字から見つけた
    pub guessed: bool,
}

/// 文字で書かれた行き先
#[derive(Clone, Debug, PartialEq)]
pub struct Mention {
    pub areas: Vec<[f32; 4]>,
    /// 印刷上のページ番号。「582」「8-12」「A-3」
    pub label: String,
}

/// ページの文字から、「P.582」「582ページ」「概要 ……… 582」を探す
pub fn mentions(glyphs: &[Glyph]) -> Vec<Mention> {
    let text: Vec<char> = glyphs.iter().map(|(c, _)| c.to_ascii_lowercase()).collect();
    let mut out = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let found = dotted(&text, at).map(|(range, label)| (range, label, true));
        let found = found.or_else(|| page_mark(&text, at).or_else(|| counted(&text, at)).map(|(range, label)| (range, label, false)));
        let Some((range, label, whole_row)) = found else {
            at += 1;
            continue;
        };
        at = range.end;
        let range = if whole_row { range } else { quoted(&text, &range).unwrap_or(range) };
        let solid: Vec<Glyph> = glyphs.iter().filter(|(c, _)| *c != ' ').copied().collect();
        let before = |end: usize| text[..end].iter().filter(|c| **c != ' ').count();
        let place = search::place_of(&solid, before(range.start)..before(range.end));
        out.push(Mention { areas: if whole_row { place.rows } else { place.areas }, label });
    }
    out
}

fn skip(text: &[char], mut at: usize) -> usize {
    while text.get(at) == Some(&' ') {
        at += 1;
    }
    at
}

fn digits(text: &[char], at: usize) -> usize {
    text[at.min(text.len())..].iter().take_while(|c| c.is_ascii_digit()).count()
}

/// 「582」「8-12」「A-3」の終わり
fn label(text: &[char], at: usize) -> Option<usize> {
    let letters = text[at.min(text.len())..].iter().take_while(|c| c.is_ascii_lowercase()).count();
    let mut end = at + letters;
    if letters > 0 {
        if letters > 2 || text.get(end) != Some(&'-') {
            return None;
        }
        end += 1;
    }
    let count = digits(text, end);
    if !(1..=5).contains(&count) {
        return None;
    }
    end += count;
    if letters == 0 && text.get(end) == Some(&'-') && (1..=5).contains(&digits(text, end + 1)) {
        end += 1 + digits(text, end + 1);
    }
    let goes_on = text.get(end).is_some_and(|c| c.is_ascii_alphanumeric());
    (!goes_on).then_some(end)
}

fn read(text: &[char], range: Range<usize>) -> String {
    text[range].iter().collect()
}

/// 「P.582」「pp.12-15」「page 582」
fn page_mark(text: &[char], at: usize) -> Option<(Range<usize>, String)> {
    if at > 0 && text[at - 1].is_ascii_alphanumeric() {
        return None;
    }
    let marks: [&[char]; 5] = [&['p', '.'], &['p', 'p', '.'], &['p', 'a', 'g', 'e', ' '], &['p', 'a', 'g', 'e', 's', ' '], &['p', ' ', '.']];
    let mark = marks.iter().find(|m| text[at..].starts_with(m))?;
    let from = skip(text, at + mark.len());
    let end = label(text, from)?;
    Some((at..end, read(text, from..end)))
}

/// 「582ページ」「582頁」。「全582ページ」のような数は除く
fn counted(text: &[char], at: usize) -> Option<(Range<usize>, String)> {
    let count = digits(text, at);
    if !(1..=5).contains(&count) {
        return None;
    }
    let before = text[..at].iter().rev().find(|c| **c != ' ');
    let joined = at > 0 && (text[at - 1].is_ascii_alphanumeric() || matches!(text[at - 1], '.' | ',' | '-' | '/' | '~' | '〜'));
    if joined || before.is_some_and(|c| "全計約各毎".contains(*c)) {
        return None;
    }
    let from = skip(text, at + count);
    let end = from + if text[from..].starts_with(&['ペ', 'ー', 'ジ']) { 3 } else if text.get(from) == Some(&'頁') { 1 } else { return None };
    let is_amount = text.get(end).is_some_and(|c| "分数以ずごま超未単".contains(*c));
    (!is_amount).then(|| (at..end, read(text, at..at + count)))
}

/// 目次の「……… 582」。点のすぐ後の番号で行が終わるもの
fn dotted(text: &[char], at: usize) -> Option<(Range<usize>, String)> {
    let is_dot = |c: &char| matches!(c, '.' | '・' | '·' | '･' | '⋯' | '─');
    if !is_dot(&text[at]) || at > 0 && is_dot(&text[at - 1]) {
        return None;
    }
    let (mut end, mut count) = (at, 0);
    while text.get(end).is_some_and(|c| *c == ' ' || is_dot(c)) {
        count += usize::from(text[end] != ' ');
        end += 1;
    }
    if count < DOTS {
        return None;
    }
    let from = if text[end..].starts_with(&['p', '.']) { skip(text, end + 2) } else { end };
    let end = label(text, from)?;
    text.get(end).is_none_or(|c| *c == ' ').then(|| (from..end, read(text, from..end)))
}

/// 「 」の中にあれば、その全体
fn quoted(text: &[char], range: &Range<usize>) -> Option<Range<usize>> {
    let from = (range.start.saturating_sub(QUOTED)..range.start).rev().take_while(|i| !"」』。".contains(text[*i])).find(|i| "「『".contains(text[*i]))?;
    let to = (range.end..(range.end + 4).min(text.len())).find(|i| "」』".contains(text[*i]))?;
    Some(from..to + 1)
}

/// 印刷上のページ番号から、PDFで何ページ目かを引く表
#[derive(Default)]
pub struct Numbers {
    count: usize,
    /// ページごとの、番号の候補とのずれ
    shifts: Vec<Vec<i64>>,
    /// よくあるずれと、その回数。多い順
    common: Vec<(i64, usize)>,
    /// 「8-12」のような番号のあるページ
    chaptered: HashMap<String, Vec<usize>>,
    /// PDFに書かれたページ番号
    written: HashMap<String, usize>,
}

impl Numbers {
    /// `labels`はPDFに書かれた全ページ分の番号。無ければ空
    pub fn new(index: &Index, labels: &[String]) -> Self {
        let mut out = Self { count: index.page_count().max(labels.len()), ..Self::default() };
        for (page, label) in labels.iter().enumerate() {
            out.written.entry(label.to_lowercase()).or_insert(page);
        }
        let mut counts: HashMap<i64, usize> = HashMap::new();
        for page in 0..index.page_count() {
            let words: Vec<&str> = index.page(page).unwrap_or_default().split(' ').filter(|w| !w.is_empty()).collect();
            let last = words.len().saturating_sub(EDGE).max(EDGE.min(words.len()));
            let mut shifts = Vec::new();
            for word in words.iter().take(EDGE).chain(&words[last..]) {
                let word = word.trim_matches(|c: char| !c.is_ascii_alphanumeric()).to_ascii_lowercase();
                let word = word.strip_prefix("p.").unwrap_or(&word);
                if let Some(no) = word.parse::<i64>().ok().filter(|_| word.len() <= 5) {
                    let shift = page as i64 + 1 - no;
                    if !shifts.contains(&shift) {
                        shifts.push(shift);
                        *counts.entry(shift).or_default() += 1;
                    }
                } else if word.contains('-') && label(&word.chars().collect::<Vec<_>>(), 0) == Some(word.chars().count()) {
                    out.chaptered.entry(word.into()).or_default().push(page);
                }
            }
            out.shifts.push(shifts);
        }
        out.common = counts.into_iter().filter(|(_, count)| *count >= ENOUGH).collect();
        out.common.sort_unstable_by_key(|(shift, count)| (std::cmp::Reverse(*count), shift.abs()));
        out
    }

    /// `page`の近くで、そのずれになっているページの数。そのページ自身は重く見る
    fn score(&self, page: usize, shift: i64) -> usize {
        let has = |p: usize| self.shifts.get(p).is_some_and(|s| s.contains(&shift));
        (page.saturating_sub(NEAR)..=page + NEAR).filter(|p| has(*p)).count() + if has(page) { ENOUGH } else { 0 }
    }

    /// 印刷上の番号`label`のページ
    pub fn page_of(&self, label: &str) -> Option<usize> {
        let label = label.to_lowercase();
        if let Some((head, no)) = label.split_once('-') {
            let found = self.chapter_page(&label, head, no).or_else(|| self.written.get(&label).copied());
            // 「582-583」のような範囲なら、始めのページ
            let range = || head.parse::<i64>().ok().filter(|from| no.parse::<i64>().is_ok_and(|to| to > *from));
            return found.or_else(|| self.plain(range()?));
        }
        self.plain(label.parse().ok()?)
    }

    fn chapter_page(&self, label: &str, head: &str, no: &str) -> Option<usize> {
        let pages = self.chaptered.get(label)?;
        let no: usize = no.parse().ok()?;
        let has = |no: Option<usize>, page: Option<usize>| {
            no.zip(page).is_some_and(|(no, page)| self.chaptered.get(&format!("{head}-{no}")).is_some_and(|p| p.contains(&page)))
        };
        // 図の番号などと紛れないよう、隣のページの番号が続いているものを選ぶ
        let follows = |page: usize| has(no.checked_sub(1), page.checked_sub(1)) || has(Some(no + 1), Some(page + 1));
        pages.iter().copied().find(|p| follows(*p))
    }

    fn plain(&self, no: i64) -> Option<usize> {
        let page_at = |shift: i64| usize::try_from(no - 1 + shift).ok().filter(|p| *p < self.count);
        let near = self.common.iter().filter_map(|(shift, _)| {
            let page = page_at(*shift)?;
            Some((self.score(page, *shift), page)).filter(|(score, _)| *score >= ENOUGH)
        });
        // 同じ点なら、よくあるずれのほう
        let best = near.reduce(|a, b| if b.0 > a.0 { b } else { a }).map(|(_, page)| page);
        best.or_else(|| self.written.get(&no.to_string()).copied())
            .or_else(|| page_at(self.common.first().map_or(0, |(shift, _)| *shift)))
    }

    /// `page`に印刷されているはずの番号。PDFの番号と同じか、分からなければ None
    pub fn printed(&self, page: usize) -> Option<String> {
        let best = self.common.iter().map(|(shift, _)| (self.score(page, *shift), *shift)).reduce(|a, b| if b.0 > a.0 { b } else { a });
        let no = best.filter(|(score, _)| *score >= ENOUGH).map(|(_, shift)| page as i64 + 1 - shift).filter(|no| *no > 0);
        let label = match no {
            Some(no) => no.to_string(),
            None => self.written.iter().find(|(label, p)| **p == page && !label.is_empty())?.0.clone(),
        };
        (label != (page + 1).to_string()).then_some(label)
    }
}

/// 設定されたリンクに、文字から見つけたものを足す。今のページへ戻るだけのものは除く
pub fn join(set: Vec<itosiki_engine::Link>, mentions: &[Mention], numbers: &Numbers, page: usize) -> Vec<Link> {
    let mut out: Vec<Link> = set.into_iter().map(|l| Link { areas: vec![l.area], to: l.to, guessed: false }).collect();
    let covers = |links: &[Link], area: &[f32; 4]| {
        let (x, y) = ((area[0] + area[2]) / 2., (area[1] + area[3]) / 2.);
        links.iter().flat_map(|l| &l.areas).any(|a| (a[0]..=a[2]).contains(&x) && (a[1]..=a[3]).contains(&y))
    };
    for mention in mentions {
        let Some(to) = numbers.page_of(&mention.label).filter(|to| *to != page) else { continue };
        if !mention.areas.iter().any(|a| covers(&out, a)) {
            out.push(Link { areas: mention.areas.clone(), to: Target::Page { page: to, top: None }, guessed: true });
        }
    }
    out
}

/// 押した所のリンク。重なっていれば手前（後に書かれたもの）
pub fn at(links: &[Link], x: f32, y: f32) -> Option<usize> {
    links.iter().rposition(|l| l.areas.iter().any(|a| (a[0]..=a[2]).contains(&x) && (a[1]..=a[3]).contains(&y)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(text: &str) -> Vec<String> {
        let glyphs: Vec<Glyph> = text.chars().zip(0..).map(|(c, i)| (c, [i as f32 * 10., 0., i as f32 * 10. + 10., 10.])).collect();
        mentions(&glyphs).into_iter().map(|m| m.label).collect()
    }

    #[test]
    fn finds_page_numbers_in_text_but_not_other_numbers() {
        assert_eq!(labels("詳細は「第8章 外部入出力信号(P.582)」を参照してください。"), ["582"]);
        assert_eq!(labels("P. 12、pp.30-35、See page 7. (P.8-12) p.A-3"), ["12", "30-35", "7", "8-12", "a-3"]);
        assert_eq!(labels("123ページ 45 頁を参照"), ["123", "45"]);
        assert_eq!(labels("概要 ............ 15 配線・・・・・・ 8-2 . . . . . 9 "), ["15", "8-2", "9"]);
        for other in ["全582ページ", "10ページ分", "STEP.5", "FX5U-32M", "1.5ページ", "P582", "3.14 ... 5", "P.12a", "1ページずつ", ".... 5V"] {
            assert_eq!(labels(other), [""; 0], "{other}");
        }
    }

    #[test]
    fn covers_the_quoted_name_or_the_row_of_a_contents_page() {
        let glyphs = |text: &str| -> Vec<Glyph> { text.chars().zip(0..).map(|(c, i)| (c, [i as f32 * 10., 0., i as f32 * 10. + 10., 10.])).collect() };
        assert_eq!(mentions(&glyphs("は「章(P.5)」を"))[0].areas, [[10., 0., 90., 10.]]);
        assert_eq!(mentions(&glyphs("章(P.5)を"))[0].areas, [[20., 0., 50., 10.]]);
        assert_eq!(mentions(&glyphs("概要....5"))[0].areas, [[0., 0., 70., 10.]]);
    }

    fn index(pages: impl Iterator<Item = String>) -> Index {
        let mut index = Index::default();
        pages.for_each(|p| index.push(p));
        index
    }

    #[test]
    fn follows_printed_numbers_that_shift_on_the_way() {
        // 表紙と目次で8ページずれ、100ページ目の前に番号の無い紙が2枚入る。どのページにも「8」や年がある
        let printed = |p: usize| match p {
            8..=107 => Some(p - 7),
            110.. => Some(p - 9),
            _ => None,
        };
        let text = |p: usize| format!("第 8 章 入出力 2024 本文 {} 個の説明が続く この辺り 終わり {} ", p * 3, printed(p).map_or(String::new(), |n| n.to_string()));
        let numbers = Numbers::new(&index((0..300).map(text)), &[]);
        for page in [8, 50, 107, 110, 299] {
            let no = printed(page).unwrap();
            assert_eq!(numbers.page_of(&no.to_string()), Some(page));
            assert_eq!(numbers.printed(page), Some(no.to_string()));
        }
        assert_eq!(numbers.page_of("50-52"), Some(57));
        assert_eq!(numbers.page_of("9999"), None);
    }

    #[test]
    fn uses_chapter_numbers_written_labels_or_the_plain_number() {
        let chapters = index((0..30).map(|p| format!("図 2-3 {}-{} ", p / 10 + 1, p % 10 + 1)));
        let numbers = Numbers::new(&chapters, &[]);
        assert_eq!((numbers.page_of("2-3"), numbers.page_of("3-10")), (Some(12), Some(29)));

        let blank = || index((0..4).map(|_| String::new()));
        let written = ["i", "ii", "1", "2"].map(str::to_owned);
        let numbers = Numbers::new(&blank(), &written);
        assert_eq!((numbers.page_of("1"), numbers.printed(2), numbers.printed(0)), (Some(2), Some("1".into()), Some("i".into())));
        let numbers = Numbers::new(&blank(), &[]);
        assert_eq!((numbers.page_of("3"), numbers.page_of("5"), numbers.printed(2)), (Some(2), None, None));
    }

    #[test]
    fn keeps_set_links_first() {
        let to = |page| Target::Page { page, top: Some(3.) };
        let set = vec![itosiki_engine::Link { area: [0., 0., 50., 10.], to: to(1) }];
        let mention = |x: f32, label: &str| Mention { areas: vec![[x, 0., x + 10., 10.]], label: label.into() };
        let numbers = Numbers::new(&index((0..9).map(|_| String::new())), &[]);
        let links = join(set, &[mention(20., "5"), mention(60., "6"), mention(80., "1")], &numbers, 0);
        assert_eq!(links.iter().map(|l| l.guessed).collect::<Vec<_>>(), [false, true]);
        assert_eq!((at(&links, 5., 5.), at(&links, 65., 5.), at(&links, 85., 5.)), (Some(0), Some(1), None));
    }
}
