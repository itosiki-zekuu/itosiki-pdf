//! 検索した文字の置き換え。結果は、元の文字の書き換え（`TextEdit`）として残すので、元のPDFは変わらない。

use crate::Result;
use crate::edit::TextEdit;
use crate::search;
use crate::text_run::TextRun;
use std::ops::Range;

/// `query`（`search::normalize`したもの）と一致する、`text`の中の範囲
fn matches(text: &str, query: &str) -> Vec<Range<usize>> {
    let clusters = search::clusters(text);
    let (mut key, mut from) = (String::new(), Vec::new());
    for (i, (_, unified)) in clusters.iter().enumerate() {
        for c in unified.chars() {
            key.push(c);
            from.extend(std::iter::repeat_n(i, c.len_utf8()));
        }
    }
    let whole = |at: usize| at == 0 || at == from.len() || from[at - 1] != from[at];
    let mut found = Vec::new();
    if !query.is_empty() {
        for (at, _) in key.match_indices(query) {
            let end = at + query.len();
            // 「㈱」の「株」だけ、のように1文字の途中で切れるものは置き換えられない
            if whole(at) && whole(end) {
                found.push(clusters[from[at]].0.start..clusters[from[end - 1]].0.end);
            }
        }
    }
    found
}

fn swap(text: &str, ranges: &[Range<usize>], to: &str) -> String {
    let (mut out, mut at) = (String::new(), 0);
    for range in ranges {
        out += &text[at..range.start];
        out += to;
        at = range.end;
    }
    out + &text[at..]
}

/// `area`（左・上・右・下）の真ん中が、この文字列の上にあるか。`stretch`は、直して長くなった割合
fn over(run: &TextRun, area: &[f32; 4], stretch: f32) -> bool {
    let (x, y) = ((area[0] + area[2]) / 2. - run.origin.x, (area[1] + area[3]) / 2. - run.origin.y);
    let along = x * run.dir.x + y * run.dir.y;
    let across = (x * run.dir.y - y * run.dir.x).abs();
    across < run.size && (-run.size * 0.5..run.width * stretch + run.size).contains(&along)
}

/// 1ページ分を置き換える。`only`があれば、その場所の1か所だけ。置き換えた数を返す
pub(crate) fn replace(
    edits: &mut Vec<TextEdit>,
    page: usize,
    runs: &[TextRun],
    query: &str,
    to: &str,
    only: Option<[f32; 4]>,
) -> Result<usize> {
    let mut count = 0;
    for run in runs {
        let same = |e: &TextEdit| {
            e.page == page && e.old == run.text && (e.x - run.origin.x).hypot(e.y - run.origin.y) < 1.
        };
        let known = edits.iter().position(same);
        let text = known.map_or(&run.text, |k| &edits[k].text);
        let mut ranges = matches(text, query);
        if let Some(area) = &only {
            let stretch = (text.chars().count() as f32 / run.text.chars().count().max(1) as f32 * 1.5).max(1.);
            if !over(run, area, if known.is_some() { stretch } else { 1. }) {
                continue;
            }
            // 直した文字は場所が分からないので、先頭のものから。直していなければ、場所の合うもの
            let start = |r: &Range<usize>| run.centers.get(text[..r.start].chars().filter(|c| !c.is_whitespace()).count());
            let here = |r: &Range<usize>| {
                start(r).is_some_and(|(c, _)| (area[0]..=area[2]).contains(&c.x) && (area[1]..=area[3]).contains(&c.y))
            };
            ranges = ranges.into_iter().find(|r| known.is_some() || here(r)).into_iter().collect();
        }
        if ranges.is_empty() {
            continue;
        }
        count += ranges.len();
        let text = swap(text, &ranges, to);
        match known {
            Some(k) if text == run.text && edits[k].size.is_none() && edits[k].color.is_none() => drop(edits.remove(k)),
            Some(k) => edits[k].text = text,
            None if text == run.text => {}
            None => edits.push(TextEdit {
                page,
                x: run.origin.x,
                y: run.origin.y,
                old: run.text.clone(),
                text,
                size: None,
                color: None,
            }),
        }
        if only.is_some() {
            break;
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_like_the_search_does() {
        let swapped = |text: &str, query: &str, to: &str| {
            let query = search::normalize(query);
            swap(text, &matches(text, &query), to)
        };
        // 全角と半角・大文字と小文字・空白の違いは無視し、周りの文字はそのまま残す
        assert_eq!(swapped("型式 ＲＶ－７ＦＲ 1台", "rv-7fr", "RV-8CRL"), "型式 RV-8CRL 1台");
        assert_eq!(swapped("ロ ボット、ﾛﾎﾞｯﾄ", "ロボット", "装置"), "装置、装置");
        assert_eq!(swapped("AAAA", "aa", "b"), "bb");
        assert_eq!(swapped("試験品", "試験", ""), "品");
        // 1文字の途中だけには一致させない
        assert_eq!(swapped("㈱三菱", "株", "×"), "㈱三菱");
        assert_eq!(swapped("㈱三菱", "(株)", "株式会社"), "株式会社三菱");
        assert_eq!(swapped("そのまま", "", "×"), "そのまま");
    }
}
