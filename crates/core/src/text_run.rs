//! PDFに元からある文字の、書き換えの単位（ひと続きの文字列）。

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextRun {
    pub text: String,
    /// 1文字目の左下（ベースライン上）。見た目どおりの座標
    pub origin: Point,
    /// 文字の進む向き（長さ1）
    pub dir: Point,
    pub size: f32,
    pub width: f32,
    pub color: [f32; 3],
    pub font: String,
    pub bold: bool,
    pub italic: bool,
    pub serif: bool,
    /// 文字列を囲む四隅（左上・右上・右下・左下）
    pub quad: [Point; 4],
    /// 各文字の中心と、その大きさ（消す場所を決めるため）
    pub(crate) centers: Vec<(Point, f32)>,
}
