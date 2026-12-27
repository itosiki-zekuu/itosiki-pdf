//! 文字列の検索。
//!
//! 開いたときに全ページの文字を抜き出して覚えておき、打つたびにそこから探す。抜き出した文字は
//! 元のファイルの大きさと更新日時を添えてアプリ専用フォルダに残し、次に開いたときはすぐ使う。
//! 全角と半角・大文字と小文字・空白と改行の違いは無視する。

use crate::Result;
use memchr::memmem::Finder;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use unicode_normalization::UnicodeNormalization;

/// ページの区切り。PDFの文字には出てこない
const PAGE: char = '\u{c}';
/// 一覧に出す前後の文字数
const AROUND: usize = 18;
/// 使わなくなった索引を捨てるまで
const EXPIRE: Duration = Duration::from_secs(180 * 24 * 3600);

/// 1文字と、それを囲む範囲（左・上・右・下、pt）
pub type Glyph = (char, [f32; 4]);

/// 見た目の同じ文字をそろえる
fn unify(c: char) -> char {
    match c {
        '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
        '\u{2022}' | '\u{2027}' => '・',
        '\u{2016}' => '\u{2225}',
        '\0' | PAGE => ' ',
        c if c.is_whitespace() => ' ',
        c => c,
    }
}

/// 比べるときの文字。1文字は必ず1文字になる
fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// 前の文字と合わせて1文字になる濁点など
fn joins(c: char) -> bool {
    matches!(c, 'ﾞ' | 'ﾟ' | '\u{3099}' | '\u{309a}')
}

/// 打った文字を、索引と比べられる形にする
pub fn normalize(text: &str) -> String {
    text.nfkc().map(unify).filter(|c| *c != ' ').map(fold).collect()
}

/// 1文字ずつ（濁点などは前の文字と合わせて）の範囲と、比べるときの形。空白は空になる
pub(crate) fn clusters(text: &str) -> Vec<(Range<usize>, String)> {
    let mut out: Vec<(Range<usize>, String)> = Vec::new();
    for (at, c) in text.char_indices() {
        let end = at + c.len_utf8();
        match out.last_mut().filter(|_| joins(c)) {
            Some((range, _)) => range.end = end,
            None => out.push((at..end, String::new())),
        }
    }
    for (range, key) in &mut out {
        *key = normalize(&text[range.clone()]);
    }
    out
}

/// 1行分の文字を、比べやすい形にして加える。濁点などは前の文字と合わせ、行の終わりには空白を入れる
pub fn push_line(out: &mut Vec<Glyph>, line: impl Iterator<Item = Glyph>) {
    let mut add = |cluster: &mut String, area: [f32; 4]| {
        out.extend(cluster.nfkc().map(|c| (unify(c), area)));
        cluster.clear();
    };
    let mut cluster = String::new();
    let mut area = [0.; 4];
    for (c, own) in line {
        if joins(c) && !cluster.is_empty() {
            area = union(area, own);
        } else {
            add(&mut cluster, area);
            area = own;
        }
        cluster.push(c);
    }
    add(&mut cluster, area);
    add(&mut " ".into(), area);
}

fn union(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

/// 索引に入れる1ページ分の文字
pub(crate) fn page_text(glyphs: &[Glyph]) -> String {
    let mut out = String::new();
    for &(c, _) in glyphs {
        if c != ' ' || !out.ends_with(' ') {
            out.push(c);
        }
    }
    out
}

/// 1つの一致の場所（pt）
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// 一致した文字を囲む範囲。行をまたぐときは行ごとに分ける
    pub areas: Vec<[f32; 4]>,
    /// それぞれの範囲がある行の全体
    pub rows: Vec<[f32; 4]>,
}

pub(crate) fn locate(glyphs: &[Glyph], query: &str) -> Vec<Place> {
    if query.is_empty() {
        return Vec::new();
    }
    let mut text = String::new();
    let mut areas = Vec::new();
    for (c, area) in glyphs.iter().filter(|(c, _)| *c != ' ') {
        text.push(fold(*c));
        areas.push(*area);
    }
    let count = query.chars().count();
    let (mut at, mut chars) = (0, 0);
    let mut hits = Vec::new();
    for (start, _) in text.match_indices(query) {
        chars += text[at..start].chars().count();
        at = start;
        hits.push(area_of(&areas, chars..(chars + count).min(areas.len())));
    }
    hits
}

/// 空白を除いた文字の`range`番目の場所
pub(crate) fn place_of(solid: &[Glyph], range: Range<usize>) -> Place {
    area_of(&solid.iter().map(|(_, area)| *area).collect::<Vec<_>>(), range)
}

fn area_of(areas: &[[f32; 4]], range: Range<usize>) -> Place {
    let mut lines: Vec<([f32; 4], Range<usize>)> = Vec::new();
    for (i, area) in range.clone().zip(&areas[range]) {
        match lines.last_mut().filter(|(l, _)| beside(l, area, 0) || beside(l, area, 1)) {
            Some((line, range)) => (*line, range.end) = (union(*line, *area), i + 1),
            None => lines.push((*area, i..i + 1)),
        }
    }
    let rows = lines.iter().map(|(line, range)| row(areas, *line, range)).collect();
    Place { areas: lines.into_iter().map(|(line, _)| line).collect(), rows }
}

/// `line`（`range`番目の文字）がある行の全体。隣へ続く限り前後に広げる
fn row(areas: &[[f32; 4]], line: [f32; 4], range: &Range<usize>) -> [f32; 4] {
    let grow = |along: usize| {
        let (mut from, mut to) = (range.start, range.end);
        while from > 0 && beside(&areas[from - 1], &areas[from], along) {
            from -= 1;
        }
        while to < areas.len() && beside(&areas[to - 1], &areas[to], along) {
            to += 1;
        }
        areas[from..to].iter().fold(line, |a, b| union(a, *b))
    };
    let across = grow(0);
    // 縦書き。1文字だけの一致は、縦に並んだ表の数字と見分けがつかないので広げない
    if across == line && range.len() > 1 && line[3] - line[1] > line[2] - line[0] { grow(1) } else { across }
}

/// 横書き（`along`が0）なら横に、縦書き（1）なら縦に、すぐ隣へ続いているか
fn beside(a: &[f32; 4], b: &[f32; 4], along: usize) -> bool {
    let overlap = |i: usize| a[i + 2].min(b[i + 2]) - a[i].max(b[i]);
    let size = (b[2] - b[0]).max(b[3] - b[1]).max(1.);
    let across = 1 - along;
    overlap(along) > -size * 2. && overlap(across) > (b[across + 2] - b[across]) * 0.5
}

pub struct Hit {
    pub page: usize,
    /// ページの中で何番目の一致か
    pub nth: usize,
    pub before: String,
    pub found: String,
    pub after: String,
}

/// 一致した所の、文書の中でのおおよその位置
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spot {
    pub page: usize,
    /// ページの中で何番目の一致か
    pub nth: usize,
    /// ページの文字のどの辺りか。先頭が0、終わりが1
    pub at: f32,
}

#[derive(Default)]
pub struct Found {
    /// 一致した所の全部
    pub spots: Vec<Spot>,
    /// 先頭から決まった数だけ
    pub hits: Vec<Hit>,
}

/// 1つのPDFの索引
#[derive(Default)]
pub struct Index {
    /// ページごとの文字
    pages: Vec<String>,
    /// 空白を除いて比べる形にした全ページの文字
    key: String,
    /// `key`での各ページの始まり
    starts: Vec<usize>,
}

impl Index {
    pub fn push(&mut self, page: String) {
        self.starts.push(self.key.len());
        self.key.extend(page.chars().filter(|c| *c != ' ').map(fold));
        self.key.push(PAGE);
        self.pages.push(page);
    }

    /// 編集で変わったページの文字を入れ替える
    pub fn set_pages(&mut self, texts: Vec<(usize, String)>) {
        let mut pages = std::mem::take(&mut self.pages);
        for (page, text) in texts {
            if let Some(old) = pages.get_mut(page) {
                *old = text;
            }
        }
        *self = Self::default();
        pages.into_iter().for_each(|page| self.push(page));
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn page(&self, page: usize) -> Option<&str> {
        self.pages.get(page).map(String::as_str)
    }

    /// `query`は`normalize`したもの
    pub fn search(&self, query: &str, limit: usize) -> Found {
        let mut found = Found::default();
        if query.is_empty() {
            return found;
        }
        let finder = Finder::new(query.as_bytes());
        let (mut page, mut nth) = (0, 0);
        for at in finder.find_iter(self.key.as_bytes()) {
            while self.starts.get(page + 1).is_some_and(|s| *s <= at) {
                page += 1;
                nth = 0;
            }
            let start = self.starts[page];
            let end = self.starts.get(page + 1).map_or(self.key.len(), |s| *s);
            found.spots.push(Spot { page, nth, at: (at - start) as f32 / (end - start) as f32 });
            if found.hits.len() < limit {
                found.hits.push(self.hit(page, nth, at, query));
            }
            nth += 1;
        }
        found
    }

    fn hit(&self, page: usize, nth: usize, at: usize, query: &str) -> Hit {
        let skip = self.key[self.starts[page]..at].chars().count();
        let chars: Vec<char> = self.pages[page].chars().collect();
        let mut solid = chars.iter().enumerate().filter(|(_, c)| **c != ' ').map(|(i, _)| i).skip(skip);
        let start = solid.next().unwrap_or(0);
        let end = query.chars().skip(1).fold(start, |end, _| solid.next().unwrap_or(end)) + 1;
        let text = |range: std::ops::Range<usize>| chars[range].iter().collect::<String>();
        Hit {
            page,
            nth,
            before: text(start.saturating_sub(AROUND)..start),
            found: text(start..end.min(chars.len())),
            after: text(end.min(chars.len())..(end + AROUND * 3).min(chars.len())),
        }
    }

    /// 前に作った索引。元のファイルが変わっていれば None
    pub fn load(pdf: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(place(pdf)?).ok()?;
        let (head, body) = text.split_once('\n')?;
        if head != stamp(pdf)? {
            return None;
        }
        let mut index = Self::default();
        body.split_terminator(PAGE).for_each(|p| index.push(p.into()));
        Some(index)
    }

    pub fn save(&self, pdf: &Path) -> Result<()> {
        let (Some(to), Some(head)) = (place(pdf), stamp(pdf)) else { return Ok(()) };
        let dir = to.parent().ok_or("保存先がありません")?;
        std::fs::create_dir_all(dir)?;
        let mut text = head + "\n";
        for page in &self.pages {
            text += page;
            text.push(PAGE);
        }
        let tmp = to.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &to)?;
        remove_old(dir, EXPIRE);
        Ok(())
    }
}

/// しばらく使っていないファイルを捨てる
pub(crate) fn remove_old(dir: &Path, age: Duration) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let modified = entry.metadata().and_then(|m| m.modified());
        if modified.is_ok_and(|m| SystemTime::now().duration_since(m).is_ok_and(|d| d > age)) {
            let path = entry.path();
            let _ = if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
        }
    }
}

/// 索引を作り直すべきかを見分ける印
fn stamp(pdf: &Path) -> Option<String> {
    let meta = std::fs::metadata(pdf).ok()?;
    let time = meta.modified().ok()?.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    Some(format!("2|{}|{}|{}", meta.len(), time.as_nanos(), pdf.display()))
}

fn place(pdf: &Path) -> Option<PathBuf> {
    unique_place(pdf, "index", "txt")
}

/// `pdf`について残すものの置き場所
pub(crate) fn unique_place(pdf: &Path, kind: &str, ext: &str) -> Option<PathBuf> {
    let mut hash = DefaultHasher::new();
    pdf.hash(&mut hash);
    Some(crate::book::app_dir()?.join(kind).join(format!("{:016x}.{ext}", hash.finish())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_width_case_and_spaces() {
        let mut index = Index::default();
        index.push("取扱説明書 型番 FX5U-32M ".into());
        index.push("".into());
        index.push("fx5u の配線。ガイド FX5U-32M/ES".into());
        let find = |q: &str| index.search(&normalize(q), 10);
        let found = find("ｆｘ５ｕ－３２ｍ");
        assert_eq!((found.spots.len(), found.hits[0].page, found.hits[1].page, found.hits[1].nth), (2, 0, 2, 0));
        assert_eq!((found.hits[0].before.as_str(), found.hits[0].found.as_str()), ("取扱説明書 型番 ", "FX5U-32M"));
        assert_eq!(find("説明書型番").hits[0].found, "説明書 型番");
        assert_eq!((find("FX5U").spots.len(), find("FX5U").hits[2].nth), (3, 1));
        // 出すのは1件でも、場所は全部返す
        let found = index.search("fx5u", 1);
        assert_eq!((found.hits.len(), found.spots[0].page, found.spots[1].at), (1, 0, 0.));
        assert_eq!((found.spots[2].nth, found.spots[2].at > 0.5), (1, true));
        assert_eq!((find("ｶﾞｲﾄﾞ").spots.len(), find("").spots.len(), find("32Mfx").spots.len()), (1, 0, 0));
    }

    #[test]
    fn marks_every_line_of_a_match() {
        let glyph = |c, x: f32, y: f32| (c, [x, y, x + 10., y + 10.]);
        let glyphs = [glyph('A', 0., 0.), glyph('配', 10., 0.), glyph(' ', 20., 0.), glyph('線', 0., 20.), glyph('図', 10., 20.)];
        let (top, bottom) = ([0., 0., 20., 10.], [0., 20., 20., 30.]);
        assert_eq!(locate(&glyphs, "配線図"), [Place { areas: vec![[10., 0., 20., 10.], bottom], rows: vec![top, bottom] }]);
        assert_eq!(locate(&glyphs, "a"), [Place { areas: vec![[0., 0., 10., 10.]], rows: vec![top] }]);
        assert!(locate(&glyphs, "図a").is_empty());
    }

    #[test]
    fn finds_the_row_in_vertical_text_but_not_in_a_column_of_digits() {
        let glyphs: Vec<Glyph> = "縦書き文".chars().zip(0..).map(|(c, i)| (c, [0., i as f32 * 10., 10., i as f32 * 10. + 10.])).collect();
        assert_eq!(locate(&glyphs, "書き")[0].rows, [[0., 0., 10., 40.]]);
        assert_eq!(locate(&glyphs, "書")[0].rows, [[0., 10., 10., 20.]]);
    }
}
