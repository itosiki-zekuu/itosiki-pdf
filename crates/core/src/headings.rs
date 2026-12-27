//! しおりの無いPDFの、本文から見出しを拾って目次を作る。
//!
//! 本文より大きい行と、「第3章」「1.2」のような番号で始まる少し大きい行を見出しとみなす。
//! 太字かどうかは見ていないので、本文と同じ大きさの見出しは拾えない。

use crate::search;
use std::collections::{BTreeMap, HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;
use itosiki_engine::{Entry, Line, Target};

/// 本文の何倍から見出しとみなすか。番号があれば、少し大きいだけでよい
const LARGE: f32 = 1.2;
const LARGER: f32 = 1.05;
/// 見出しの文字数
const SHORT: usize = 2;
const LONG: usize = 60;
/// これより多くのページの同じ高さに出てくる文字は、ページの上下に付く柱
const REPEATS: usize = 2;
/// 1ページにこれより多く見つかるのは、見出しではなく大きな文字の表など
const CROWD: usize = 12;
/// 大きさで分ける段の数
const LEVELS: usize = 4;

/// ページの中の1行
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    text: String,
    /// 文字の大きさ（pt）
    size: f32,
    left: f32,
    right: f32,
    top: f32,
}

/// 横書きの行を集める。同じ高さで近くに並ぶもの（番号と題など）は1行にする
pub(crate) fn rows(lines: &[Line]) -> Vec<Row> {
    let mut out: Vec<Row> = Vec::new();
    for line in lines {
        let seen: Line = line.iter().filter(|l| l.visible && !l.vertical).copied().collect();
        let Some(first) = seen.first() else { continue };
        // 傾いた行（透かしなど）は見出しにしない
        let slant = |i: usize| (first.quad[1][1] - first.quad[0][1]).abs() > 0.1 || first.quad[i][0] < first.quad[0][0] - 0.1;
        if slant(1) {
            continue;
        }
        let areas: Vec<_> = seen.iter().map(|l| l.area()).collect();
        let edge = |i: usize, pick: fn(f32, f32) -> f32| areas.iter().map(|a| a[i]).reduce(pick).unwrap_or(0.);
        let mut sizes: Vec<f32> = areas.iter().map(|a| a[3] - a[1]).collect();
        sizes.sort_by(f32::total_cmp);
        let row = Row {
            text: seen.iter().map(|l| l.c).collect(),
            size: sizes[sizes.len() / 2],
            left: edge(0, f32::min),
            right: edge(2, f32::max),
            top: edge(1, f32::min),
        };
        match out.last_mut().filter(|last| follows(last, &row)) {
            Some(last) => {
                last.text = format!("{} {}", last.text.trim_end(), row.text.trim_start());
                last.right = row.right;
            }
            None => out.push(row),
        }
    }
    out
}

fn follows(last: &Row, row: &Row) -> bool {
    let gap = if number(&last.text).is_some_and(|n| n.alone) { 5. } else { 1.5 };
    (last.size - row.size).abs() < last.size * 0.15
        && (last.top - row.top).abs() < last.size * 0.3
        && (-0.5..gap).contains(&((row.left - last.right) / last.size))
}

struct Number {
    depth: usize,
    /// 番号だけで、題が無い
    alone: bool,
}

/// 「第3章 配線」「1.2.3 概要」「付録A」の番号
fn number(text: &str) -> Option<Number> {
    let text: String = text.trim().nfkc().collect();
    let made = |depth, rest: &str| Some(Number { depth, alone: rest.trim().is_empty() });
    if let Some(rest) = text.strip_prefix('第') {
        let digit = |c: char| c.is_ascii_digit() || "一二三四五六七八九十百 ".contains(c);
        let rest = rest.trim_start_matches(digit);
        let mark = rest.chars().next()?;
        let depth = [("編部", 0), ("章", 0), ("節", 1), ("項", 2)].iter().find(|(marks, _)| marks.contains(mark))?.1;
        return made(depth, &rest[mark.len_utf8()..]);
    }
    if let Some(rest) = ["付録", "Appendix ", "Chapter ", "APPENDIX ", "CHAPTER "].iter().find_map(|m| text.strip_prefix(m)) {
        return made(0, rest);
    }
    let end = text.find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-').unwrap_or(text.len());
    let (head, rest) = text.split_at(end);
    let parts: Vec<_> = head.trim_end_matches(['.', '-']).split(['.', '-']).collect();
    let plain = parts.iter().all(|p| (1..=2).contains(&p.len()));
    // 「3相」「100V」のような数や、日付は番号ではない
    let apart = rest.is_empty() || rest.starts_with(' ') || parts.len() > 1 && !rest.starts_with(|c: char| c.is_ascii_alphabetic() || "%/~年月".contains(c));
    (plain && apart && (parts.len() > 1 || !rest.is_empty()) && parts.len() <= 5).then(|| made(parts.len() - 1, rest))?
}

/// 目次の「概要 ……… 15」や、文字の無い行
fn is_title(text: &str) -> bool {
    let solid: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    let dots = solid.windows(4).any(|w| w.iter().all(|c| ".・·･⋯…".contains(*c)));
    let ends = solid.last().is_some_and(|c| "。、".contains(*c));
    (SHORT..=LONG).contains(&solid.len()) && !dots && !ends && solid.iter().filter(|c| c.is_alphabetic()).count() >= 2
}

/// 0.5pt刻み
fn step(size: f32) -> i32 {
    (size * 2.).round() as i32
}

/// 柱を見分ける形。ページごとに変わる番号は見ない。
/// 番号付きの見出しは「第1章 設定」「第2章 設定」のように番号だけ違うことがあるので、そのまま見る
fn band(row: &Row) -> (String, i32) {
    let keep = number(&row.text).is_some_and(|n| !n.alone);
    (search::normalize(&row.text).chars().filter(|c| keep || !c.is_ascii_digit()).collect(), (row.top / 3.).round() as i32)
}

/// 全ページの行から、見出しを上から順に
pub fn headings(pages: &[Vec<Row>]) -> Vec<Entry> {
    let mut weight: HashMap<i32, usize> = HashMap::new();
    let mut bands: HashMap<_, usize> = HashMap::new();
    for page in pages {
        for row in page {
            *weight.entry(step(row.size)).or_default() += row.text.chars().filter(|c| !c.is_whitespace()).count();
        }
        for band in page.iter().map(band).collect::<HashSet<_>>() {
            *bands.entry(band).or_default() += 1;
        }
    }
    let Some(body) = weight.iter().max_by_key(|(size, n)| (**n, -**size)).map(|(size, _)| *size as f32 / 2.) else {
        return Vec::new();
    };
    struct Found {
        page: usize,
        row: Row,
        number: Option<usize>,
        end: f32,
    }
    let mut found: Vec<Found> = Vec::new();
    for (page, rows) in pages.iter().enumerate() {
        let from = found.len();
        for row in rows {
            let number = number(&row.text).filter(|n| !n.alone);
            let large = row.size >= body * if number.is_some() { LARGER } else { LARGE };
            if !large || !is_title(&row.text) || bands[&band(row)] > REPEATS {
                continue;
            }
            // 折り返した見出しの続き
            if let Some(last) = found[from..].last_mut().filter(|last| {
                number.is_none()
                    && step(last.row.size) == step(row.size)
                    && (0.5..1.8).contains(&((row.top - last.end) / row.size))
                    && last.row.text.chars().count() + row.text.chars().count() <= LONG
            }) {
                last.row.text = format!("{} {}", last.row.text.trim_end(), row.text.trim_start());
                last.end = row.top;
                continue;
            }
            found.push(Found { page, row: row.clone(), number: number.map(|n| n.depth), end: row.top });
        }
        if found.len() - from > CROWD {
            found.truncate(from);
        }
    }
    // 大きい順の段。1つしかない大きさ（表紙の題など）は、次の大きさと同じ段にする
    let mut sizes: BTreeMap<i32, usize> = BTreeMap::new();
    found.iter().for_each(|f| *sizes.entry(step(f.row.size)).or_default() += 1);
    let mut levels: HashMap<i32, usize> = HashMap::new();
    let mut level = 0;
    for (size, count) in sizes.iter().rev() {
        levels.insert(*size, level.min(LEVELS - 1));
        level += usize::from(*count > 1);
    }
    let numbered = found.iter().filter(|f| f.number.is_some()).count() * 2 > found.len();
    // 番号の無い見出しは、その大きさの番号付きの見出しと同じ段にする
    let same = |size: i32| found.iter().filter(|f| step(f.row.size) <= size).filter_map(|f| f.number).min();
    let mut deepest = 0;
    let mut out = Vec::with_capacity(found.len());
    for f in &found {
        let size = step(f.row.size);
        let depth = match f.number {
            Some(depth) if numbered => depth,
            None if numbered => same(size).unwrap_or(deepest),
            _ => levels[&size],
        };
        // 段を飛ばさない
        let depth = depth.min(deepest);
        deepest = depth + 1;
        out.push(Entry {
            title: f.row.text.split_whitespace().collect::<Vec<_>>().join(" "),
            depth,
            open: false,
            to: Some(Target::Page { page: f.page, top: Some(f.row.top) }),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(text: &str, size: f32, top: f32) -> Row {
        Row { text: text.into(), size, left: 50., right: 300., top }
    }

    fn found(pages: &[Vec<Row>]) -> Vec<(String, usize, usize)> {
        let page = |e: &Entry| if let Some(Target::Page { page, .. }) = e.to { page } else { usize::MAX };
        headings(pages).iter().map(|e| (e.title.clone(), e.depth, page(e))).collect()
    }

    #[test]
    fn picks_numbered_headings_and_skips_running_heads() {
        let body = |top| row("ここは本文です。長めの文を並べて、いちばん多い大きさにします。", 10., top);
        let page = |mut rows: Vec<Row>| {
            rows.insert(0, row("第1章 はじめに", 11., 20.));
            rows.extend([body(400.), body(420.), row("12", 14., 800.)]);
            rows
        };
        let pages = [
            page(vec![row("第1章 はじめに", 20., 90.), row("1.1 概要 ........ 3", 12., 150.), row("100V以上では使わない", 10., 200.)]),
            page(vec![row("1.1 とても長い見出しの", 14., 90.), row("続き", 14., 108.), row("1.1.1 細目", 10.6, 150.)]),
            page(vec![row("注意", 20., 90.), row("１．２　配線", 14., 140.)]),
        ];
        let title = |text: &str, depth, page| (text.to_owned(), depth, page);
        assert_eq!(found(&pages), [
            title("第1章 はじめに", 0, 0),
            title("1.1 とても長い見出しの 続き", 1, 1),
            title("1.1.1 細目", 2, 1),
            title("注意", 0, 2),
            title("1.2 配線", 1, 2).clone(),
        ].map(|(t, d, p)| (if t == "1.2 配線" { "１．２ 配線".into() } else { t }, d, p)));
    }

    #[test]
    fn keeps_headings_that_differ_only_in_number() {
        let page = |n| vec![row(&format!("第{n}章 設定"), 18., 40.), row("本文の行がここに続きます。", 10., 100.)];
        let pages: Vec<_> = (1..=6).map(page).collect();
        assert_eq!(headings(&pages).len(), 6);
        // 同じ章の題が毎ページに付くのは柱
        assert!(headings(&vec![page(3); 6]).is_empty());
    }

    #[test]
    fn uses_sizes_when_there_are_no_numbers() {
        let body = || row("ここは本文です。長めの文を並べて、いちばん多い大きさにします。", 10., 400.);
        let pages = [
            vec![row("製品の説明書", 40., 200.)],
            vec![row("安全のために", 20., 50.), row("使う場所", 14., 90.), body()],
            vec![row("使い方", 20., 50.), row("電源を入れる", 14., 90.), body()],
        ];
        let depths: Vec<_> = found(&pages).into_iter().map(|f| (f.1, f.2)).collect();
        assert_eq!(depths, [(0, 0), (0, 1), (1, 1), (0, 2), (1, 2)]);
        assert!(found(&[vec![body()], vec![]]).is_empty() && found(&[]).is_empty());
    }

    #[test]
    fn tells_numbers_from_amounts() {
        let depth = |text| number(text).map(|n| (n.depth, n.alone));
        assert_eq!(["第3章 配線", "第十二節", "1.2.3 概要", "2-1", "付録A 寸法", "4. 保守"].map(depth), [
            Some((0, false)),
            Some((1, true)),
            Some((2, false)),
            Some((1, true)),
            Some((0, false)),
            Some((0, false)),
        ]);
        assert_eq!(["100V以上", "3相", "2026.12", "1.5mm", "概要", "第一に"].map(depth), [None; 6]);
    }
}
