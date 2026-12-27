//! 編集内容を、ページに足す命令にする。どのエンジンでも同じ仕上がりになるように、共通で使う。

use crate::canvas::{Canvas, Rect, TextStyle};
use crate::edit::{Dim, Mode, Shape, State, Text, TextEdit};
use crate::font_index::Face;
use crate::picture::Picture;
use crate::text_font::TextFont;
use crate::text_run::{Point, TextRun};
use crate::{font_index, ruler, Result};
use std::collections::HashMap;

const WHITE: [f32; 3] = [1.0; 3];

/// 1ページ分の編集内容を描く。`targets`は書き換える文字の、元の姿。`embed`は画像を埋め込み、その名前を返す。
/// `unit`は、ページの大きさの1が1/72インチの何倍か
pub fn draw<'a>(
    canvas: &mut Canvas,
    edits: &'a State,
    targets: &[TextRun],
    unit: f32,
    fonts: &mut Fonts,
    mut embed: impl FnMut(&'a Picture) -> Result<String>,
) -> Result<PageFonts> {
    for r in edits.regions.iter().filter(|r| r.mode == Mode::White) {
        canvas.fill_rect(Rect::new(r.x0, r.y0, r.x1, r.y1), WHITE);
    }
    for i in &edits.images {
        canvas.image(Rect::new(i.x0, i.y0, i.x1, i.y1), i.rotate, &embed(i)?);
    }
    let mut used = PageFonts::default();
    for (edit, run) in edits.edits.iter().zip(targets) {
        rewrite(canvas, edit, run, fonts, &mut used)?;
    }
    for b in &edits.boxes {
        let (area, color) = (Rect::new(b.x0, b.y0, b.x1, b.y1), parse_color(b.color.as_deref()));
        if !b.rings.is_empty() {
            canvas.stroke_rings(&b.outline(), !b.plain, color, b.width);
        } else if b.round {
            canvas.stroke_ellipse(area, color, b.width);
        } else {
            canvas.stroke_rect(area, color, b.width);
        }
    }
    for a in &edits.arrows {
        draw_arrow(canvas, a);
    }
    let scale = edits.scales.first().map_or(1., |s| s.by);
    for d in &edits.dims {
        draw_dim(canvas, d, unit, scale, fonts, &mut used)?;
    }
    for t in &edits.texts {
        draw_text(canvas, t, fonts, &mut used)?;
    }
    Ok(used)
}

/// 書き換える文字が、ページの文字の何番目か
pub fn find_targets(runs: &[TextRun], edits: &[TextEdit]) -> Result<Vec<usize>> {
    let find = |e: &TextEdit| {
        let near = |r: &TextRun| (r.origin.x - e.x).hypot(r.origin.y - e.y) < 1.0 && r.text == e.old;
        runs.iter().position(near)
    };
    edits
        .iter()
        .map(|e| find(e).ok_or_else(|| format!("{}ページ目の書き換える文字「{}」が見つかりません", e.page + 1, e.old).into()))
        .collect()
}

/// 書き込みに使うフォント。文書全体で共有する
#[derive(Default)]
pub struct Fonts {
    pub list: Vec<TextFont>,
    /// 書体 → `list`の番号（読めなければ None）
    known: HashMap<Face, Option<usize>>,
    default: Option<usize>,
}

impl Fonts {
    fn default_font(&mut self) -> Result<usize> {
        if let Some(i) = self.default {
            return Ok(i);
        }
        self.list.push(TextFont::default_font()?);
        self.default = Some(self.list.len() - 1);
        Ok(self.list.len() - 1)
    }

    /// 元の文字と同じフォント。無ければ、`text`を全部書ける、見た目の近い代用
    fn like(&mut self, run: &TextRun, text: &str) -> Result<usize> {
        let index = font_index::system();
        let serif = run.serif || is_serif(&run.font);
        // 和文の書体は英数字が等幅の物があるので、英数字だけなら欧文の書体を先に試す
        let latin = (is_latin(text) && !is_japanese(run)).then(|| index.latin(&run.font, serif, run.bold, run.italic)).flatten();
        let faces = [index.find(&run.font, run.bold, run.italic), latin, index.fallback(serif)];
        for face in faces.into_iter().flatten() {
            if let Some(i) = self.load(face).filter(|&i| self.list[i].covers(text)) {
                return Ok(i);
            }
        }
        self.default_font()
    }

    fn load(&mut self, face: &Face) -> Option<usize> {
        if let Some(known) = self.known.get(face) {
            return *known;
        }
        let font = TextFont::load(face).ok().map(|f| {
            self.list.push(f);
            self.list.len() - 1
        });
        self.known.insert(face.clone(), font);
        font
    }
}

/// 空白や記号を除いた、小文字の名前
fn plain_name(name: &str) -> String {
    name.to_lowercase().replace([' ', '-', '_', ','], "")
}

fn is_serif(name: &str) -> bool {
    let name = plain_name(name).replace("sansserif", "").replace("centurygothic", "");
    ["mincho", "明朝", "ryumin", "serif", "times", "century"].iter().any(|k| name.contains(k))
}

/// 漢字やかなが無い
fn is_latin(text: &str) -> bool {
    text.chars().all(|c| c < '\u{2e80}')
}

/// 元が和文の書体か。英数字だけに直しても、周りの和文と揃える
fn is_japanese(run: &TextRun) -> bool {
    let name = plain_name(&run.font);
    let known = ["msgothic", "mspgothic", "msuigothic", "yugothic", "udgothic", "udpgothic", "gothicbbb", "gothicmb", "ipa", "mincho", "ryumin", "meiryo"];
    !is_latin(&name) || !is_latin(&run.text) || known.iter().any(|k| name.contains(k))
}

/// ページで使ったフォントの番号
#[derive(Default)]
pub struct PageFonts(Vec<usize>);

impl PageFonts {
    /// 資源としての名前が決まるまでの、仮の名前を返す
    fn add(&mut self, font: usize) -> String {
        if !self.0.contains(&font) {
            self.0.push(font);
        }
        format!("@{font}@")
    }

    /// 仮の名前を、`name`がページに登録した名前にする
    pub fn settle(self, mut ops: String, mut name: impl FnMut(usize) -> Result<String>) -> Result<String> {
        for font in self.0 {
            ops = ops.replace(&format!("/@{font}@ "), &format!("/{} ", name(font)?));
        }
        Ok(ops)
    }
}

/// 「#d92d20」の形。読めなければ黒
fn parse_color(color: Option<&str>) -> [f32; 3] {
    let hex = color.unwrap_or_default().trim_start_matches('#');
    let part = |i: usize| hex.get(i..i + 2).and_then(|s| u8::from_str_radix(s, 16).ok()).map(|v| f32::from(v) / 255.0);
    match (part(0), part(2), part(4)) {
        (Some(r), Some(g), Some(b)) => [r, g, b],
        _ => [0.0; 3],
    }
}

fn rewrite(canvas: &mut Canvas, edit: &TextEdit, run: &TextRun, fonts: &mut Fonts, used: &mut PageFonts) -> Result<()> {
    let text = edit.text.trim_end();
    if text.is_empty() {
        return Ok(());
    }
    let id = fonts.like(run, text)?;
    let font = &mut fonts.list[id];
    // 長体などで詰めて書かれていたら、同じ割合で詰める
    let natural = font.width(&run.text) * run.size;
    let ratio = if natural > 0.0 { run.width / natural } else { 1.0 };
    let stretch = if (0.4..0.97).contains(&ratio) || (1.03..1.6).contains(&ratio) { ratio } else { 1.0 };
    let color = edit.color.as_deref().map_or(run.color, |c| parse_color(Some(c)));
    let glyphs = font.encode(text);
    let size = edit.size.unwrap_or(run.size);
    canvas.text(run.origin, &TextStyle { dir: run.dir, size, stretch, color, font: &used.add(id) }, &glyphs);
    Ok(())
}

fn draw_text(canvas: &mut Canvas, t: &Text, fonts: &mut Fonts, used: &mut PageFonts) -> Result<()> {
    let text = t.text.trim_end();
    if text.is_empty() {
        return Ok(());
    }
    let id = fonts.default_font()?;
    let font = &mut fonts.list[id];
    let (size, line_height) = (t.size, t.size * 1.25);
    if t.bg {
        let width = text.split('\n').map(|l| font.width(l) * size).fold(0.0, f32::max);
        let height = line_height * text.split('\n').count() as f32;
        let area = Rect::new(t.x - size * 0.15, t.y - size * 0.1, t.x + width + size * 0.15, t.y + height + size * 0.05);
        canvas.fill_rect(area, WHITE);
    }
    let name = used.add(id);
    let color = parse_color(t.color.as_deref());
    let style = TextStyle { dir: Point { x: 1.0, y: 0.0 }, size, stretch: 1.0, color, font: &name };
    for (i, line) in text.split('\n').enumerate() {
        let at = Point { x: t.x, y: t.y + size * 0.88 + i as f32 * line_height };
        let glyphs = font.encode(line);
        canvas.text(at, &style, &glyphs);
    }
    Ok(())
}

fn draw_arrow(canvas: &mut Canvas, a: &Shape) {
    let (from, tip) = (Point { x: a.x0, y: a.y0 }, Point { x: a.x1, y: a.y1 });
    let len = (tip.x - from.x).hypot(tip.y - from.y);
    if len < 1.0 {
        return;
    }
    let color = parse_color(a.color.as_deref());
    if a.plain {
        return canvas.line(from, tip, color, a.width);
    }
    let base = draw_head(canvas, from, tip, (a.width * 3.5).max(6.0).min(len * 0.6), color);
    canvas.line(from, base, color, a.width);
}

/// `from`から`tip`へ向いた矢の先を描き、その付け根の位置を返す
fn draw_head(canvas: &mut Canvas, from: Point, tip: Point, head: f32, color: [f32; 3]) -> Point {
    let (dx, dy) = (tip.x - from.x, tip.y - from.y);
    let len = dx.hypot(dy);
    let (ux, uy) = (dx / len, dy / len);
    let base = Point { x: tip.x - ux * head, y: tip.y - uy * head };
    let (nx, ny) = (-uy * head * 0.45, ux * head * 0.45);
    canvas.polygon(&[tip, Point { x: base.x + nx, y: base.y + ny }, Point { x: base.x - nx, y: base.y - ny }], color, 0.5);
    base
}

/// 両端に矢の付いた線と、実物の長さ（mm）
fn draw_dim(canvas: &mut Canvas, d: &Dim, unit: f32, scale: f64, fonts: &mut Fonts, used: &mut PageFonts) -> Result<()> {
    let line = d.line.line();
    if line.length() < 1.0 {
        return Ok(());
    }
    let color = parse_color(d.line.color.as_deref());
    let head = ruler::head_length(&line, d.line.width);
    let start = draw_head(canvas, line.to, line.from, head, color);
    let end = draw_head(canvas, line.from, line.to, head, color);
    canvas.line(start, end, color, d.line.width);

    let id = fonts.default_font()?;
    let font = &mut fonts.list[id];
    let text = ruler::show(ruler::real(line.length(), unit, scale), scale);
    let [width, height] = [font.width(&text) * d.size, d.size].map(|v| v + d.size * 0.2);
    let at = ruler::label_center(&line, width, height, head);
    canvas.fill_rect(Rect::new(at.x - width / 2., at.y - height / 2., at.x + width / 2., at.y + height / 2.), WHITE);
    let start = Point { x: at.x - width / 2. + d.size * 0.1, y: at.y + d.size * 0.36 };
    let style = TextStyle { dir: Point { x: 1.0, y: 0.0 }, size: d.size, stretch: 1.0, color, font: &used.add(id) };
    let glyphs = font.encode(&text);
    canvas.text(start, &style, &glyphs);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_font_kinds_from_names() {
        assert!(is_serif("Times-Roman") && is_serif("MS-Mincho") && is_serif("ABCDEF+DejaVuSerif"));
        assert!(!is_serif("MS Sans Serif") && !is_serif("SansSerif") && !is_serif("Century Gothic") && !is_serif("Helvetica"));
        let run = |font: &str, text: &str| TextRun { text: text.into(), font: font.into(), ..Default::default() };
        assert!(is_japanese(&run("MS-Gothic", "2024")) && is_japanese(&run("F1", "図面1")) && is_japanese(&run("ＭＳ ゴシック", "A")));
        assert!(!is_japanese(&run("Helvetica", "Open")) && !is_japanese(&run("CenturyGothic", "Überblick")));
    }
}
