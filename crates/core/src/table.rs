//! 囲んだ範囲の表を、行と列に分ける。
//!
//! 線と文字の並びから区切りを決め、線の無い辺でつながるマスを合わせる。紛らわしいときは、合わせずに分けておく。

use crate::ruler::Lines;
use crate::search::Glyph;

/// 水平・垂直とみなす傾き（0.5度）
const TILT: f32 = 0.00873;
/// 1つの区切りにまとめる線の幅。二重線はまとめ、低い行はつぶさない（pt）
const SAME: f32 = 2.2;
/// 線の端の、届かない分と突き出る分（pt）
const END: f32 = 1.2;
/// 辺のこの割合が線に覆われていれば、線があるとみなす
const COVER: f32 = 0.7;
/// 破線の隙間の上限と、そのそろい方（pt）
const DASH: (f32, f32) = (3., 1.);
/// 文字の無い範囲での、文字の高さの代わり（pt）
const HEIGHT: f32 = 9.;
/// 人が動かすときの、隣の区切りとの間（pt）
const LEAST: f32 = 1.;

/// 区切りの向き
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    /// 縦の線。列を分ける
    Column,
    /// 横の線。行を分ける
    Row,
}

type Span = (f32, f32);

#[derive(Clone, Debug, PartialEq)]
enum Source {
    /// 範囲の端
    Frame,
    /// 引かれた線の、ある所
    Line(Vec<Span>),
    /// 文字の並び
    Text,
    /// 人が足した
    Hand,
}

#[derive(Clone, Debug)]
struct Border {
    at: f32,
    /// 動かす前の位置。線のある所は、ここで比べる
    home: f32,
    source: Source,
}

impl Border {
    fn new(at: f32, source: Source) -> Self {
        Self { at, home: at, source }
    }
}

/// 合わせた分を含む1つのマス
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    pub row: usize,
    pub column: usize,
    pub rows: usize,
    pub columns: usize,
    pub text: String,
}

/// 行と列に分けた表。区切りを直すたびに、マスは元の線と文字から作り直す
#[derive(Clone, Debug)]
pub struct Table {
    columns: Vec<Border>,
    rows: Vec<Border>,
    glyphs: Vec<Glyph>,
    /// 書かれた空白の真ん中
    spaces: Vec<(f32, f32)>,
    height: f32,
}

impl Table {
    /// `area`（左・上・右・下、pt）の中を読む。`glyphs`は書かれているままの文字
    pub fn read(area: [f32; 4], lines: &Lines, glyphs: &[Glyph]) -> Self {
        let inside = |a: &[f32; 4]| {
            let (x, y) = center(a);
            (area[0]..=area[2]).contains(&x) && (area[1]..=area[3]).contains(&y)
        };
        let mut kept: Vec<Glyph> = Vec::new();
        let mut spaces = Vec::new();
        for (c, a) in glyphs.iter().filter(|(_, a)| inside(a)) {
            if c.is_whitespace() {
                spaces.push(center(a));
            } else {
                kept.push((*c, *a));
            }
        }
        let height = median(kept.iter().map(|(_, a)| a[3] - a[1]).collect()).unwrap_or(HEIGHT).max(1.);
        drop_doubles(&mut kept, height);

        let written = text_rows(&kept, height);
        let [down, across] = [Axis::Column, Axis::Row].map(|axis| rules(lines, area, axis));
        let columns = adopt(&down, &across, area[3] - area[1], |_| false);
        let rows = adopt(&across, &down, area[2] - area[0], |rule| underline(rule, &across, &down, &written, height, &kept));
        let middles = |i: usize| kept.iter().map(move |(_, a)| (a[i] + a[i + 2]) / 2.);
        let mut columns = framed(columns, (area[0], area[2]), middles(0));
        let mut rows = framed(rows, (area[1], area[3]), middles(1));

        let open = columns.len() == 2;
        if open {
            let found = text_columns(&written, &kept, height);
            insert(&mut columns, found);
        }
        // 見出しの下などにだけ横線がある表は、線の間も文字の並びで分ける
        if rows.len() == 2 || (open && columns.len() > 2 && rows.len() <= 4) {
            let known: Vec<f32> = rows.iter().map(|b| b.at).collect();
            for band in known.windows(2) {
                let within: Vec<&TextRow> = written.iter().filter(|r| (band[0]..band[1]).contains(&r.middle)).collect();
                if rows.len() == 2 || within.len() >= 3 {
                    insert(&mut rows, text_borders(&within, &kept, &columns, height));
                }
            }
        }
        Self { columns, rows, glyphs: kept, spaces, height }
    }

    fn list(&self, axis: Axis) -> &Vec<Border> {
        match axis {
            Axis::Column => &self.columns,
            Axis::Row => &self.rows,
        }
    }

    fn list_mut(&mut self, axis: Axis) -> &mut Vec<Border> {
        match axis {
            Axis::Column => &mut self.columns,
            Axis::Row => &mut self.rows,
        }
    }

    /// 区切りの位置。両端は表の端
    pub fn borders(&self, axis: Axis) -> Vec<f32> {
        self.list(axis).iter().map(|b| b.at).collect()
    }

    /// 行と列の数
    pub fn size(&self) -> (usize, usize) {
        (self.rows.len() - 1, self.columns.len() - 1)
    }

    /// 文字が1つも無い
    pub fn is_blank(&self) -> bool {
        self.glyphs.is_empty()
    }

    /// 左・上・右・下
    pub fn area(&self) -> [f32; 4] {
        let ends = |list: &[Border]| (list[0].at, list[list.len() - 1].at);
        let ((left, right), (top, bottom)) = (ends(&self.columns), ends(&self.rows));
        [left, top, right, bottom]
    }

    /// 区切りを足す。足した所は、線が無くても必ず分ける。隣に近すぎるか、表の外なら何もしない
    pub fn add(&mut self, axis: Axis, at: f32) -> Option<usize> {
        let list = self.list_mut(axis);
        let i = list.partition_point(|b| b.at < at);
        if i == 0 || i == list.len() || at - list[i - 1].at < LEAST || list[i].at - at < LEAST {
            return None;
        }
        list.insert(i, Border::new(at, Source::Hand));
        Some(i)
    }

    /// 区切りを、隣を越えない所まで動かす。両端は動かない
    pub fn shift(&mut self, axis: Axis, i: usize, to: f32) {
        let list = self.list_mut(axis);
        if i == 0 || i + 1 >= list.len() {
            return;
        }
        let (low, high) = (list[i - 1].at + LEAST, list[i + 1].at - LEAST);
        if low <= high {
            list[i].at = to.clamp(low, high);
        }
    }

    /// 区切りを消す。両端は消えない
    pub fn remove(&mut self, axis: Axis, i: usize) -> bool {
        let list = self.list_mut(axis);
        let inner = i > 0 && i + 1 < list.len();
        if inner {
            list.remove(i);
        }
        inner
    }

    /// 左上から順に並べたマス
    pub fn cells(&self) -> Vec<Cell> {
        let (rows, columns) = self.size();
        let whose = self.places();
        let mut cells = self.merged();
        let mut owner = vec![0; rows * columns];
        for (n, cell) in cells.iter().enumerate() {
            for row in cell.row..cell.row + cell.rows {
                owner[row * columns + cell.column..][..cell.columns].fill(n);
            }
        }
        let mut inside: Vec<Vec<usize>> = vec![Vec::new(); cells.len()];
        for (i, (row, column)) in whose.into_iter().enumerate() {
            inside[owner[row * columns + column]].push(i);
        }
        for (cell, inside) in cells.iter_mut().zip(inside) {
            cell.text = self.written(&inside);
        }
        cells
    }

    /// 線の無い辺でつながるマスを合わせた、文字の無いマス
    fn merged(&self) -> Vec<Cell> {
        let (rows, columns) = self.size();
        // `right[r][c]`は、(r, c)とその右のマスの間
        let across = Walls::new(&self.columns, &self.rows, |border, row| self.spans_text(border, row));
        let down = Walls::new(&self.rows, &self.columns, |_, _| false);
        let mut seen = vec![false; rows * columns];
        let mut cells = Vec::new();
        for start in 0..rows * columns {
            if seen[start] {
                continue;
            }
            seen[start] = true;
            let mut group = vec![start];
            let mut next = 0;
            while let Some(&at) = group.get(next) {
                next += 1;
                let (r, c) = (at / columns, at % columns);
                let around = [
                    (c + 1 < columns && !across.wall(c + 1, r)).then(|| at + 1),
                    (c > 0 && !across.wall(c, r)).then(|| at.wrapping_sub(1)),
                    (r + 1 < rows && !down.wall(r + 1, c)).then(|| at + columns),
                    (r > 0 && !down.wall(r, c)).then(|| at.wrapping_sub(columns)),
                ];
                for to in around.into_iter().flatten() {
                    if !std::mem::replace(&mut seen[to], true) {
                        group.push(to);
                    }
                }
            }
            let ends = |values: &mut dyn Iterator<Item = usize>| values.fold((usize::MAX, 0), |(a, b), v| (a.min(v), b.max(v)));
            let (top, bottom) = ends(&mut group.iter().map(|at| at / columns));
            let (left, right) = ends(&mut group.iter().map(|at| at % columns));
            let whole = Cell { row: top, column: left, rows: bottom - top + 1, columns: right - left + 1, text: String::new() };
            if group.len() == whole.rows * whole.columns && closed(&whole, &across, &down) {
                cells.push(whole);
            } else {
                cells.extend(group.iter().map(|at| Cell { row: at / columns, column: at % columns, rows: 1, columns: 1, text: String::new() }));
            }
        }
        cells.sort_by_key(|c| (c.row, c.column));
        cells
    }

    /// 文字の並びから決めた列の区切りを、見出しなどの続いた文字がまたいでいるか
    fn spans_text(&self, border: usize, row: usize) -> bool {
        let border = &self.columns[border];
        if border.source != Source::Text {
            return false;
        }
        let (top, bottom) = (self.rows[row].at, self.rows[row + 1].at);
        let within: Vec<Glyph> = self.glyphs.iter().filter(|(_, a)| (top..bottom).contains(&center(a).1)).copied().collect();
        let mut spans = false;
        for line in text_rows(&within, self.height) {
            for run in line.runs(&within, gap(self.height)) {
                spans |= run.0 + self.height * 0.25 < border.at && border.at < run.1 - self.height * 0.25;
            }
            if line.gaps(&within, gap(self.height)).any(|(from, to)| from < border.at && border.at < to) {
                return false;
            }
        }
        spans
    }

    /// 文字ごとの、入る行と列
    fn places(&self) -> Vec<(usize, usize)> {
        let find = |list: &[Border], v: f32| list[1..list.len() - 1].partition_point(|b| b.at <= v);
        let mut places: Vec<(usize, usize)> = self
            .glyphs
            .iter()
            .map(|(_, a)| center(a))
            .map(|(x, y)| (find(&self.rows, y), find(&self.columns, x)))
            .collect();
        // 文字の並びから決めた区切りに少しだけかかる語は、分けずに片方へ入れる
        for line in text_rows(&self.glyphs, self.height) {
            for word in line.words(&self.glyphs, self.height * 0.2) {
                let first = places[word[0]];
                if word.iter().all(|i| places[*i] == first) {
                    continue;
                }
                let (low, high) = word.iter().fold((usize::MAX, 0), |(a, b), i| (a.min(places[*i].1), b.max(places[*i].1)));
                if self.columns[low + 1..=high].iter().any(|b| b.source != Source::Text) {
                    continue;
                }
                let wide = |i: &usize| self.glyphs[*i].1[2] - self.glyphs[*i].1[0];
                let all: f32 = word.iter().map(wide).sum();
                let most = (low..=high).find(|c| word.iter().filter(|i| places[**i].1 == *c).map(wide).sum::<f32>() >= all * 0.8);
                if let Some(column) = most {
                    word.iter().for_each(|i| places[*i].1 = column);
                }
            }
        }
        places
    }

    /// 1つのマスの文字。中の行は改行で分ける
    fn written(&self, inside: &[usize]) -> String {
        let glyphs: Vec<Glyph> = inside.iter().map(|i| self.glyphs[*i]).collect();
        let lines = text_rows(&glyphs, self.height);
        // 縦書きは、1字ずつの行に見える
        let upright = lines.len() > 1
            && lines.iter().all(|l| l.glyphs.len() == 1 && !glyphs[l.glyphs[0]].0.is_ascii())
            && lines.windows(2).all(|pair| {
                let [a, b] = [&pair[0], &pair[1]].map(|l| center(&glyphs[l.glyphs[0]].1));
                (a.0 - b.0).abs() < self.height * 0.5 && b.1 - a.1 < self.height * 2.5
            });
        let texts: Vec<String> = lines.iter().map(|line| self.sentence(line, &glyphs)).collect();
        texts.join(if upright { "" } else { "\n" })
    }

    fn sentence(&self, line: &TextRow, glyphs: &[Glyph]) -> String {
        let mut text = String::new();
        let mut before: Option<[f32; 4]> = None;
        for &i in &line.glyphs {
            let (c, a) = glyphs[i];
            if let Some(b) = before {
                let (apart, height) = (a[0] - b[2], (a[3] - a[1]).min(b[3] - b[1]));
                let space = || {
                    let between = |(x, y): &(f32, f32)| b[2] < *x && *x < a[0] && (a[1]..=a[3]).contains(y);
                    apart > height * 0.1 && self.spaces.iter().any(between)
                };
                if apart >= height * 0.25 || space() {
                    text.push(' ');
                }
            }
            text.push(c);
            before = Some(a);
        }
        text
    }
}

/// マスの間の辺に、区切りがあるか
struct Walls {
    /// 区切りごとの、交わる向きのマスの順
    walls: Vec<Vec<bool>>,
    /// 引かれた線があるか、表の端
    solid: Vec<Vec<bool>>,
    /// 線が半分も無い区切り。合わせるには、周りが線で閉じていること
    weak: Vec<bool>,
}

impl Walls {
    fn new(borders: &[Border], others: &[Border], spans: impl Fn(usize, usize) -> bool) -> Self {
        // 動かした区切りとの間も、元の位置で比べる
        let rising = others.windows(2).all(|p| p[0].home < p[1].home);
        let at = |b: &Border| if rising { b.home } else { b.at };
        let steps: Vec<Span> = others.windows(2).map(|p| (at(&p[0]), at(&p[1]))).collect();
        let (mut walls, mut solid, mut weak) = (Vec::new(), Vec::new(), Vec::new());
        for (i, border) in borders.iter().enumerate() {
            let lined: Vec<bool> = match &border.source {
                Source::Frame => vec![true; steps.len()],
                Source::Line(spans) => steps.iter().map(|step| covered(spans, *step, END) >= COVER * (step.1 - step.0)).collect(),
                Source::Text | Source::Hand => vec![false; steps.len()],
            };
            walls.push(match border.source {
                Source::Frame | Source::Line(_) => lined.clone(),
                Source::Text => (0..steps.len()).map(|n| !spans(i, n)).collect(),
                Source::Hand => vec![true; steps.len()],
            });
            solid.push(lined);
            weak.push(match (&border.source, steps.first().zip(steps.last())) {
                (Source::Line(spans), Some((first, last))) => covered(spans, (first.0, last.1), 0.) < 0.5 * (last.1 - first.0),
                _ => false,
            });
        }
        Self { walls, solid, weak }
    }

    fn wall(&self, border: usize, step: usize) -> bool {
        self.walls[border][step]
    }
}

/// 中に区切りが残らず、線の少ない区切りをまたぐなら周りも線で閉じている
fn closed(cell: &Cell, across: &Walls, down: &Walls) -> bool {
    let (rows, columns) = (cell.row..cell.row + cell.rows, cell.column..cell.column + cell.columns);
    let clear = |walls: &Walls, borders: std::ops::Range<usize>, steps: &std::ops::Range<usize>| {
        borders.skip(1).all(|b| steps.clone().all(|s| !walls.wall(b, s)))
    };
    let weak = columns.clone().skip(1).any(|b| across.weak[b]) || rows.clone().skip(1).any(|b| down.weak[b]);
    let around = || {
        [columns.start, columns.end].iter().all(|b| rows.clone().all(|r| across.solid[*b][r]))
            && [rows.start, rows.end].iter().all(|b| columns.clone().all(|c| down.solid[*b][c]))
    };
    clear(across, columns.clone(), &rows) && clear(down, rows.clone(), &columns) && (!weak || around())
}

fn center(a: &[f32; 4]) -> (f32, f32) {
    ((a[0] + a[2]) / 2., (a[1] + a[3]) / 2.)
}

fn median(mut values: Vec<f32>) -> Option<f32> {
    values.sort_by(f32::total_cmp);
    values.get(values.len() / 2).copied()
}

/// 列の間とみなす、文字の空き
fn gap(height: f32) -> f32 {
    (height * 0.45).max(2.5)
}

/// 太く見せるために重ねて書いた文字を、1つにする
fn drop_doubles(glyphs: &mut Vec<Glyph>, height: f32) {
    let mut order: Vec<usize> = (0..glyphs.len()).collect();
    order.sort_by(|a, b| center(&glyphs[*a].1).0.total_cmp(&center(&glyphs[*b].1).0));
    let mut twice = vec![false; glyphs.len()];
    for (n, &i) in order.iter().enumerate() {
        let (x, y) = center(&glyphs[i].1);
        for &j in &order[n + 1..] {
            let (to, down) = center(&glyphs[j].1);
            if to - x > height * 0.1 {
                break;
            }
            if glyphs[i].0 == glyphs[j].0 && (down - y).abs() <= height * 0.1 {
                twice[i.max(j)] = true;
            }
        }
    }
    let mut twice = twice.into_iter();
    glyphs.retain(|_| twice.next() != Some(true));
}

/// 位置の順に、初めの物から`width`までを1組にする。隣から隣へは広げない
fn grouped(mut items: Vec<(f32, usize)>, width: f32) -> Vec<Vec<(f32, usize)>> {
    items.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut groups: Vec<Vec<(f32, usize)>> = Vec::new();
    for item in items {
        match groups.last_mut() {
            Some(group) if item.0 - group[0].0 <= width => group.push(item),
            _ => groups.push(vec![item]),
        }
    }
    groups
}

// ------------------------------------------------------------ 線

/// 同じ位置に引かれた線
#[derive(Debug)]
struct Rule {
    at: f32,
    spans: Vec<Span>,
}

impl Rule {
    fn length(&self) -> f32 {
        self.spans.iter().map(|s| s.1 - s.0).sum()
    }

    fn reaches(&self, at: f32) -> bool {
        self.spans.iter().any(|s| s.0 - END <= at && at <= s.1 + END)
    }

    fn crosses(&self, other: &Self) -> bool {
        self.reaches(other.at) && other.reaches(self.at)
    }
}

/// 範囲の中の、`axis`の向きの線
fn rules(lines: &Lines, area: [f32; 4], axis: Axis) -> Vec<Rule> {
    // `u`は線に沿う向き、`v`は位置を表す向き
    let (u, v) = if axis == Axis::Column { (1, 0) } else { (0, 1) };
    let mut spans = Vec::new();
    let mut at = Vec::new();
    for line in lines.list() {
        let (a, b) = ([line.from.x, line.from.y], [line.to.x, line.to.y]);
        let long = (b[u] - a[u]).abs();
        let place = (a[v] + b[v]) / 2.;
        let span = (a[u].min(b[u]).max(area[u]), a[u].max(b[u]).min(area[u + 2]));
        if long > 0. && (b[v] - a[v]).abs() <= long * TILT && (area[v]..=area[v + 2]).contains(&place) && span.0 < span.1 {
            at.push((place, spans.len()));
            spans.push(span);
        }
    }
    let whole = |group: Vec<(f32, usize)>| Rule {
        at: (group[0].0 + group[group.len() - 1].0) / 2.,
        spans: united(group.iter().map(|(_, i)| spans[*i]).collect()),
    };
    grouped(at, SAME).into_iter().map(whole).collect()
}

/// 重なりとわずかな途切れをつなぎ、そろった隙間が続く破線は1本にする
fn united(mut spans: Vec<Span>) -> Vec<Span> {
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut joined: Vec<Span> = Vec::new();
    for span in spans {
        match joined.last_mut() {
            Some(last) if span.0 - last.1 <= END => last.1 = last.1.max(span.1),
            _ => joined.push(span),
        }
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < joined.len() {
        let (mut end, mut least, mut most) = (i, f32::MAX, 0f32);
        while let Some(next) = joined.get(end + 1) {
            let apart = next.0 - joined[end].1;
            let (low, high) = (least.min(apart), most.max(apart));
            if apart > DASH.0 || high - low > DASH.1 {
                break;
            }
            (end, least, most) = (end + 1, low, high);
        }
        if end - i >= 3 {
            out.push((joined[i].0, joined[end].1));
            i = end + 1;
        } else {
            out.push(joined[i]);
            i += 1;
        }
    }
    out
}

/// `step`のうち、両端を`more`だけ延ばした`spans`に覆われる長さ
fn covered(spans: &[Span], step: Span, more: f32) -> f32 {
    let mut to = step.0;
    let mut sum = 0.;
    for span in spans {
        let (a, b) = ((span.0 - more).max(to), (span.1 + more).min(step.1));
        if b > a {
            sum += b - a;
            to = b;
        }
    }
    sum
}

/// 表の区切りになる線。`whole`は線に沿う向きの範囲の長さ
fn adopt(rules: &[Rule], others: &[Rule], whole: f32, skip: impl Fn(&Rule) -> bool) -> Vec<Border> {
    let long: Vec<&Rule> = rules.iter().filter(|r| r.length() >= whole * 0.35).collect();
    let alike = |rule: &Rule| {
        let shared = |other: &&&Rule| rule.spans.iter().map(|s| covered(&other.spans, *s, 0.)).sum::<f32>() >= 0.7 * rule.length().min(other.length());
        long.iter().filter(shared).count()
    };
    let good = |rule: &&Rule| {
        let length = rule.length();
        let crossed = others.iter().filter(|o| rule.crosses(o)).take(2).count();
        let enough = length >= whole * 0.6
            || (crossed >= 2 && length >= 4.)
            || (crossed >= 1 && length >= whole * 0.25)
            || (length >= whole * 0.35 && alike(rule) >= 3);
        enough && !skip(rule)
    };
    rules.iter().filter(good).map(|r| Border::new(r.at, Source::Line(r.spans.clone()))).collect()
}

/// 文字の下線か
fn underline(rule: &Rule, along: &[Rule], others: &[Rule], written: &[TextRow], height: f32, glyphs: &[Glyph]) -> bool {
    let under = |rule: &Rule| {
        let above = written.iter().filter(|r| r.middle < rule.at).max_by(|a, b| a.middle.total_cmp(&b.middle));
        above.is_some_and(|row| {
            (rule.at - row.bottom).abs() <= height * 0.2
                && covered(&row.runs(glyphs, gap(height)), (rule.spans[0].0, rule.spans[rule.spans.len() - 1].1), 0.) >= 0.8 * rule.length()
        })
    };
    let repeated = || along.iter().any(|o| o.at != rule.at && !under(o) && (o.length() - rule.length()).abs() <= END * 2.);
    !others.iter().any(|o| rule.crosses(o)) && under(rule) && !repeated()
}

/// 両端を付ける。端の線との間に文字が無ければ、その線までを表とする
fn framed(mut borders: Vec<Border>, ends: Span, middles: impl Iterator<Item = f32>) -> Vec<Border> {
    let (low, high) = middles.fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(v), b.max(v)));
    let mut start = ends.0;
    let mut end = ends.1;
    // 文字の無いマスも表のうちなので、外側の1本だけを端にする
    if borders.len() > 1 && borders[0].at <= low {
        start = borders.remove(0).at;
    }
    if borders.last().is_some_and(|b| b.at >= high && b.at > start) {
        end = borders.pop().map_or(end, |b| b.at);
    }
    borders.retain(|b| b.at - start >= LEAST && end - b.at >= LEAST);
    borders.insert(0, Border::new(start, Source::Frame));
    borders.push(Border::new(end, Source::Frame));
    borders
}

/// 今ある区切りに近すぎない所にだけ足す
fn insert(borders: &mut Vec<Border>, found: Vec<f32>) {
    for at in found {
        let i = borders.partition_point(|b| b.at < at);
        if i > 0 && i < borders.len() && at - borders[i - 1].at > SAME && borders[i].at - at > SAME {
            borders.insert(i, Border::new(at, Source::Text));
        }
    }
}

// ------------------------------------------------------------ 文字の並び

/// 同じ高さに並ぶ文字。左から順
struct TextRow {
    glyphs: Vec<usize>,
    top: f32,
    bottom: f32,
    middle: f32,
}

fn text_rows(glyphs: &[Glyph], height: f32) -> Vec<TextRow> {
    let middles = glyphs.iter().enumerate().map(|(i, (_, a))| (center(a).1, i)).collect();
    let row = |group: Vec<(f32, usize)>| {
        let mut list: Vec<usize> = group.iter().map(|g| g.1).collect();
        list.sort_by(|a, b| center(&glyphs[*a].1).0.total_cmp(&center(&glyphs[*b].1).0).then(a.cmp(b)));
        let ends = list.iter().map(|i| &glyphs[*i].1).fold((f32::MAX, f32::MIN), |(t, b), a| (t.min(a[1]), b.max(a[3])));
        let middle = group.iter().map(|g| g.0).sum::<f32>() / group.len() as f32;
        TextRow { glyphs: list, top: ends.0, bottom: ends.1, middle }
    };
    grouped(middles, height * 0.4).into_iter().map(row).collect()
}

impl TextRow {
    /// `apart`以上は離れていない文字の続き
    fn words(&self, glyphs: &[Glyph], apart: f32) -> Vec<Vec<usize>> {
        let mut words: Vec<Vec<usize>> = Vec::new();
        let mut right = f32::MIN;
        for &i in &self.glyphs {
            let a = &glyphs[i].1;
            match words.last_mut() {
                Some(word) if a[0] - right < apart => word.push(i),
                _ => words.push(vec![i]),
            }
            right = right.max(a[2]);
        }
        words
    }

    /// 続きごとの左端と右端
    fn runs(&self, glyphs: &[Glyph], apart: f32) -> Vec<Span> {
        let ends = |word: Vec<usize>| word.iter().fold((f32::MAX, f32::MIN), |(l, r), i| (l.min(glyphs[*i].1[0]), r.max(glyphs[*i].1[2])));
        self.words(glyphs, apart).into_iter().map(ends).collect()
    }

    /// 続きの間の空き
    fn gaps(&self, glyphs: &[Glyph], apart: f32) -> impl Iterator<Item = Span> + use<> {
        let runs = self.runs(glyphs, apart);
        (1..runs.len()).map(move |i| (runs[i - 1].1, runs[i].0))
    }
}

/// 多くの行で縦にそろって空いている所
fn text_columns(rows: &[TextRow], glyphs: &[Glyph], height: f32) -> Vec<f32> {
    let least = gap(height);
    let blanks: Vec<Vec<Span>> = rows.iter().map(|r| r.gaps(glyphs, least).collect()).collect();
    let runs: Vec<Vec<Span>> = rows.iter().map(|r| r.runs(glyphs, least)).collect();
    let ends: Vec<Span> = runs.iter().filter_map(|r| Some((r.first()?.0, r.last()?.1))).collect();
    let mut marks: Vec<f32> = blanks.iter().flatten().flat_map(|b| [b.0, b.1]).collect();
    marks.sort_by(f32::total_cmp);
    marks.dedup();

    /// 今までで一番そろっている所: 空いている行の数と、左右の端
    type Best = Option<(usize, Span)>;
    let mut found = Vec::new();
    let mut best: Best = None;
    let mut close = |best: &mut Best| found.extend(best.take().map(|(_, (from, to))| (from + to) / 2.));
    for step in marks.windows(2) {
        let x = (step[0] + step[1]) / 2.;
        let open: Vec<Span> = blanks.iter().filter_map(|b| b.iter().find(|b| b.0 < x && x < b.1)).copied().collect();
        let all = ends.iter().filter(|e| e.0 < x && x < e.1).count();
        let enough = (open.len() >= 3 && open.len() as f32 >= all as f32 * 0.65) || (open.len() == 2 && rows.len() == 2);
        let level = |edges: Vec<f32>| {
            let middle = median(edges.clone()).unwrap_or(0.);
            edges.iter().filter(|e| (*e - middle).abs() <= height * 0.25).count() as f32 >= open.len() as f32 * 0.6
        };
        // 中央寄せの列は端がそろわないので、全部の行で空いていればよい
        let lined = (open.len() >= 3 && open.len() == all) || level(open.iter().map(|o| o.0).collect()) || level(open.iter().map(|o| o.1).collect())
            // 右寄せの数の列。空きの次の文字の、右の端がそろう
            || level(runs.iter().filter_map(|r| r.windows(2).find(|r| r[0].1 < x && x < r[1].0)).map(|r| r[1].1).collect());
        if !enough || !lined {
            close(&mut best);
            continue;
        }
        let wide = |s: Span| s.1 - s.0;
        match &mut best {
            Some((count, span)) if *count == open.len() && span.1 == step[0] => span.1 = step[1],
            Some((count, span)) if *count > open.len() || (*count == open.len() && wide(*span) >= step[1] - step[0]) => {}
            _ => best = Some((open.len(), (step[0], step[1]))),
        }
    }
    close(&mut best);
    found
}

/// 線の無い所で、折り返しではない次の行との間
fn text_borders(rows: &[&TextRow], glyphs: &[Glyph], columns: &[Border], height: f32) -> Vec<f32> {
    let used = |row: &TextRow| {
        let mut used = vec![false; columns.len() - 1];
        row.glyphs.iter().for_each(|i| used[columns[1..columns.len() - 1].partition_point(|b| b.at <= center(&glyphs[*i].1).0)] = true);
        used
    };
    let mut found = Vec::new();
    // 今の行で、ここまでに文字のあった列
    let mut filled = rows.first().map(|r| used(r)).unwrap_or_default();
    for pair in rows.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let next = used(b);
        let both = filled.iter().zip(&next).filter(|(a, b)| **a && **b).count();
        if b.middle - a.middle >= height * 1.6 || both >= 2 || (filled[0] && next[0]) {
            found.push(if a.bottom <= b.top { (a.bottom + b.top) / 2. } else { (a.middle + b.middle) / 2. });
            filled = next;
        } else {
            filled.iter_mut().zip(next).for_each(|(a, b)| *a |= b);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use itosiki_engine::Stroke;

    fn stroke(x0: f32, y0: f32, x1: f32, y1: f32) -> Stroke {
        Stroke { from: [x0, y0], to: [x1, y1], width: 0.5, color: [0, 0, 0, 255] }
    }

    /// 1字の幅が5、高さが10の文字。`y`は上端
    fn put(out: &mut Vec<Glyph>, x: f32, y: f32, text: &str) {
        for (i, c) in text.chars().enumerate() {
            let x = x + i as f32 * 5.;
            out.push((c, [x, y, x + 5., y + 10.]));
        }
    }

    fn page(words: &[(f32, f32, &str)]) -> Vec<Glyph> {
        let mut out = Vec::new();
        words.iter().for_each(|(x, y, text)| put(&mut out, *x, *y, text));
        out
    }

    fn read(area: [f32; 4], strokes: &[Stroke], words: &[(f32, f32, &str)]) -> Table {
        let table = Table::read(area, &Lines::new(strokes), &page(words));
        check(&table, words);
        table
    }

    /// マスが重ならずに全体を覆い、文字が増えも減りもしない
    fn check(table: &Table, words: &[(f32, f32, &str)]) {
        let (cells, (rows, columns)) = (table.cells(), table.size());
        let mut seen = vec![0; rows * columns];
        for c in &cells {
            (c.row..c.row + c.rows).for_each(|r| (c.column..c.column + c.columns).for_each(|k| seen[r * columns + k] += 1));
        }
        assert!(seen.iter().all(|n| *n == 1), "{seen:?}");
        let sorted = |text: String| {
            let mut all: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
            all.sort();
            all
        };
        assert_eq!(sorted(cells.iter().map(|c| c.text.as_str()).collect()), sorted(words.iter().map(|w| w.2).collect()));
    }

    /// 合わせたマスは「2x1:文字」の形
    fn show(table: &Table) -> Vec<Vec<String>> {
        let mut rows = vec![Vec::new(); table.size().0];
        for c in table.cells() {
            let size = if c.rows * c.columns > 1 { format!("{}x{}:", c.rows, c.columns) } else { String::new() };
            rows[c.row].push(size + &c.text);
        }
        rows
    }

    /// 40×20のマスの格子
    fn grid(rows: usize, columns: usize) -> Vec<Stroke> {
        let (w, h) = (columns as f32 * 40., rows as f32 * 20.);
        let across = (0..=rows).map(|r| stroke(0., r as f32 * 20., w, r as f32 * 20.));
        across.chain((0..=columns).map(|c| stroke(c as f32 * 40., 0., c as f32 * 40., h))).collect()
    }

    #[test]
    fn 罫線の表を分ける() {
        let words = [(5., 5., "No"), (45., 5., "Name"), (5., 25., "001"), (45., 25., "A 1-2")];
        for area in [[0., 0., 80., 40.], [-15., -15., 95., 60.], [2., 2., 78., 38.]] {
            assert_eq!(show(&read(area, &grid(2, 2), &words)), [["No", "Name"], ["001", "A 1-2"]], "{area:?}");
        }
    }

    #[test]
    fn 線は隣から隣へとまとめない() {
        let at = |rules: Vec<Rule>| rules.iter().map(|r| r.at).collect::<Vec<_>>();
        let lines = |ys: &[f32]| Lines::new(&ys.iter().map(|y| stroke(0., *y, 50., *y)).collect::<Vec<_>>());
        assert_eq!(at(rules(&lines(&[0., 1.5, 3.]), [0., 0., 50., 9.], Axis::Row)), [0.75, 3.]);
        assert_eq!(at(rules(&lines(&[0., 2., 6., 8.]), [0., 0., 50., 9.], Axis::Row)), [1., 7.]);
    }

    #[test]
    fn マスごとに書いた短い線と傾いた線() {
        let mut strokes = Vec::new();
        for (r, c) in (0..3).flat_map(|r| (0..3).map(move |c| (r as f32 * 20., c as f32 * 40.))) {
            strokes.extend([stroke(c + 1., r, c + 39., r + 0.1), stroke(c + 1., r + 20., c + 39., r + 20.1)]);
            strokes.extend([stroke(c, r + 1., c, r + 19.), stroke(c + 40., r + 1., c + 40.1, r + 19.)]);
        }
        let table = read([-3., -3., 123., 63.], &strokes, &[(5., 5., "a"), (85., 45., "z")]);
        assert_eq!(show(&table), [["a", "", ""], ["", "", ""], ["", "", "z"]]);
    }

    #[test]
    fn 破線は区切りにして下線は区切りにしない() {
        let mut strokes = vec![stroke(0., 0., 200., 0.), stroke(0., 40., 200., 40.), stroke(0., 0., 0., 40.), stroke(200., 0., 200., 40.)];
        strokes.extend((0..40).map(|i| stroke(i as f32 * 5., 20. + i as f32 * 0.01, i as f32 * 5. + 3., 20. + i as f32 * 0.01)));
        strokes.push(stroke(50., 15.5, 80., 15.5));
        let table = read([0., 0., 200., 40.], &strokes, &[(50., 5., "under"), (50., 25., "next")]);
        assert_eq!(show(&table), [["under"], ["next"]]);
    }

    #[test]
    fn 線の無い辺で合わせる() {
        // 1行目の左の2つと、右端の2行を合わせる
        let strokes = [
            stroke(0., 0., 120., 0.),
            stroke(0., 20., 80., 20.),
            stroke(0., 40., 120., 40.),
            stroke(0., 0., 0., 40.),
            stroke(40., 20., 40., 40.),
            stroke(80., 0., 80., 40.),
            stroke(120., 0., 120., 40.),
        ];
        let table = read([0., 0., 120., 40.], &strokes, &[(20., 5., "wide"), (5., 25., "a"), (45., 25., "b"), (85., 8., "up"), (85., 22., "low")]);
        assert_eq!(show(&table), [vec!["1x2:wide", "2x1:up\nlow"], vec!["a", "b"]]);
    }

    #[test]
    fn 長方形にならない塊は合わせない() {
        // 左上から右と下へ、L字に線が抜けている
        let strokes = [
            stroke(0., 0., 80., 0.),
            stroke(40., 20., 80., 20.),
            stroke(0., 40., 80., 40.),
            stroke(0., 0., 0., 40.),
            stroke(40., 20., 40., 40.),
            stroke(80., 0., 80., 40.),
        ];
        let table = read([0., 0., 80., 40.], &strokes, &[(5., 5., "a"), (45., 5., "b"), (5., 25., "c"), (45., 25., "d")]);
        assert_eq!(show(&table), [["a", "b"], ["c", "d"]]);
    }

    #[test]
    fn 左右の開いた表と切れた枠() {
        let mut strokes = vec![stroke(40., 0., 40., 60.), stroke(80., 0., 80., 60.)];
        strokes.extend((0..4).map(|r| stroke(0., r as f32 * 20., 120., r as f32 * 20.)));
        let words = [(5., 5., "a"), (45., 5., "b"), (85., 5., "c"), (5., 45., "x"), (85., 45., "z")];
        let want = [["a", "b", "c"], ["", "", ""], ["x", "", "z"]];
        assert_eq!(show(&read([0., 0., 120., 60.], &strokes, &words)), want);
        assert_eq!(show(&read([3., 4., 117., 56.], &strokes, &words)), want);
    }

    #[test]
    fn 線の無い表は文字の空きで分ける() {
        let words = [
            (20., 0., "widetitle"),
            (0., 20., "apple pie"), (75., 20., "5"), (100., 20., "ok"),
            (0., 40., "fig"), (65., 40., "120"), (100., 40., "no"),
            (0., 60., "banana"), (60., 60., "1200"), (100., 60., "ok"),
        ];
        // 語の間は、字の高さの4分の1
        let mut glyphs = page(&words);
        glyphs.iter_mut().filter(|g| (20. ..30.).contains(&g.1[1]) && (30. ..45.).contains(&g.1[0])).for_each(|g| (g.1[0], g.1[2]) = (g.1[0] - 2.5, g.1[2] - 2.5));
        let table = Table::read([-5., -5., 115., 75.], &Lines::default(), &glyphs);
        assert_eq!(show(&table), [vec!["1x2:widetitle", ""], vec!["apple pie", "5", "ok"], vec!["fig", "120", "no"], vec!["banana", "1200", "ok"]]);
    }

    #[test]
    fn 見出しにだけ線がある表と折り返し() {
        let strokes = [stroke(0., 0., 120., 0.), stroke(0., 14., 120., 14.), stroke(0., 80., 120., 80.)];
        let words = [
            (0., 2., "No"), (40., 2., "Name"), (100., 2., "Qty"),
            (0., 18., "1"), (40., 18., "long"), (100., 18., "7"),
            (40., 30., "more"),
            (0., 42., "2"), (40., 42., "bolt"), (100., 42., "8"),
            (0., 54., "3"), (40., 54., "nut"), (100., 54., "9"),
        ];
        let table = read([-2., -2., 122., 82.], &strokes, &words);
        assert_eq!(show(&table), [["No", "Name", "Qty"], ["1", "long\nmore", "7"], ["2", "bolt", "8"], ["3", "nut", "9"]]);
    }

    #[test]
    fn 人が区切りを直す() {
        let words = [(5., 5., "ab"), (25., 5., "cd"), (45., 5., "ef")];
        let mut table = read([0., 0., 80., 20.], &grid(1, 2), &words);
        assert_eq!(show(&table), [["ab cd", "ef"]]);
        assert_eq!((table.add(Axis::Column, 20.), table.add(Axis::Column, 20.5), table.add(Axis::Column, 90.)), (Some(1), None, None));
        check(&table, &words);
        assert_eq!(show(&table), [["ab", "cd", "ef"]]);
        table.shift(Axis::Column, 2, -50.);
        assert_eq!(table.borders(Axis::Column), [0., 20., 21., 80.]);
        check(&table, &words);
        assert_eq!(show(&table), [["ab", "", "cd ef"]]);
        assert!(table.remove(Axis::Column, 1) && table.remove(Axis::Column, 1) && !table.remove(Axis::Column, 1));
        check(&table, &words);
        assert_eq!(show(&table), [["ab cd ef"]]);
    }

    #[test]
    fn 動かしても合わせ方は変わらない() {
        let mut strokes = grid(3, 2);
        strokes[5] = stroke(40., 20., 40., 60.);
        let mut table = read([0., 0., 80., 60.], &strokes, &[(5., 5., "title"), (5., 25., "a"), (45., 45., "b")]);
        let want = [vec!["1x2:title"], vec!["a", ""], vec!["", "b"]];
        assert_eq!(show(&table), want);
        table.shift(Axis::Row, 1, 23.);
        table.shift(Axis::Column, 1, 30.);
        assert_eq!(show(&table), want);
    }

    #[test]
    fn 縦書きと重ねた文字と空の範囲() {
        let strokes = grid(4, 1).into_iter().filter(|s| s.from[1] != 20. && s.from[1] != 40.).collect::<Vec<_>>();
        let table = read([0., 0., 40., 80.], &strokes, &[(10., 5., "部"), (10., 17., "品"), (10., 29., "表"), (10., 65., "a")]);
        assert_eq!(show(&table), [["部品表"], ["a"]]);
        let twice = Table::read([0., 0., 40., 20.], &Lines::default(), &page(&[(5., 5., "all"), (5.3, 5., "all")]));
        assert_eq!(show(&twice), [["all"]]);
        let blank = Table::read([0., 0., 40., 20.], &Lines::default(), &[]);
        assert!(blank.is_blank() && blank.size() == (1, 1));
    }
}
