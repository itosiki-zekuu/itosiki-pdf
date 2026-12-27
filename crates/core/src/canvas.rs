//! ページの中身（コンテンツストリーム）に足す命令を作る。

use crate::smooth::{Step, smooth};
use crate::text_run::Point;
use std::fmt::Write as _;

/// 見た目どおりの座標（左上が原点・回転後）の範囲
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Rect {
    /// 向かい合う2つの角から
    pub fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self { x0: x0.min(x1), y0: y0.min(y1), x1: x0.max(x1), y1: y0.max(y1) }
    }

    fn corners(&self) -> [Point; 4] {
        [(self.x0, self.y0), (self.x1, self.y0), (self.x1, self.y1), (self.x0, self.y1)].map(|(x, y)| Point { x, y })
    }
}

/// 範囲いっぱいの楕円。最初の点と、4本の曲線の［曲がり具合の点2つ・終わりの点］
/// 真円とのずれは半径の約0.03%
pub fn ellipse(r: Rect) -> (Point, [[Point; 3]; 4]) {
    const K: f32 = 0.552_284_8;
    let (cx, cy) = ((r.x0 + r.x1) / 2., (r.y0 + r.y1) / 2.);
    let (a, b) = ((r.x1 - r.x0) / 2., (r.y1 - r.y0) / 2.);
    let at = |(x, y): (f32, f32)| Point { x: cx + a * x, y: cy + b * y };
    let curves = [
        [(1., K), (K, 1.), (0., 1.)],
        [(-K, 1.), (-1., K), (-1., 0.)],
        [(-1., -K), (-K, -1.), (0., -1.)],
        [(K, -1.), (1., -K), (1., 0.)],
    ];
    (at((1., 0.)), curves.map(|c| c.map(at)))
}

/// 見た目どおりの座標で受け取り、PDFの座標で書き出す
pub struct Canvas {
    to_pdf: [f32; 6],
    scale: f32,
    pub ops: String,
}

/// 1行分の文字の書き方
pub struct TextStyle<'a> {
    /// 文字の進む向き（長さ1）
    pub dir: Point,
    pub size: f32,
    /// 文字の横幅の倍率（長体なら1未満）
    pub stretch: f32,
    pub color: [f32; 3],
    pub font: &'a str,
}

impl Canvas {
    /// `to_pdf`は、見た目どおりの座標をPDFの座標に直す行列
    pub fn new(to_pdf: [f32; 6]) -> Self {
        let [a, b, c, d, ..] = to_pdf;
        Self { to_pdf, scale: (a * d - b * c).abs().sqrt(), ops: String::new() }
    }

    fn place(&self, p: Point) -> (f32, f32) {
        let [a, b, c, d, e, f] = self.to_pdf;
        (p.x * a + p.y * c + e, p.x * b + p.y * d + f)
    }

    fn path(&mut self, points: &[Point]) {
        for (i, p) in points.iter().enumerate() {
            let (x, y) = self.place(*p);
            let _ = write!(self.ops, "{x:.4} {y:.4} {} ", if i == 0 { "m" } else { "l" });
        }
    }

    pub fn fill_rect(&mut self, r: Rect, color: [f32; 3]) {
        self.path(&r.corners());
        let _ = writeln!(self.ops, "h {} rg f", triple(color));
    }

    pub fn stroke_rect(&mut self, r: Rect, color: [f32; 3], width: f32) {
        let w = width * self.scale;
        let _ = write!(self.ops, "{w:.4} w {} RG ", triple(color));
        self.path(&r.corners());
        self.ops += "s\n";
    }

    pub fn stroke_ellipse(&mut self, r: Rect, color: [f32; 3], width: f32) {
        let w = width * self.scale;
        let _ = write!(self.ops, "{w:.4} w {} RG ", triple(color));
        let (start, curves) = ellipse(r);
        self.path(&[start]);
        for curve in curves {
            for p in curve {
                let (x, y) = self.place(p);
                let _ = write!(self.ops, "{x:.4} {y:.4} ");
            }
            self.ops += "c ";
        }
        self.ops += "s\n";
    }

    /// `closed`でなければ、端のある線
    pub fn stroke_rings(&mut self, rings: &[Vec<[f32; 2]>], closed: bool, color: [f32; 3], width: f32) {
        let w = width * self.scale;
        let _ = write!(self.ops, "{w:.4} w {} RG ", triple(color));
        let to = |[x, y]: [f64; 2]| Point { x: x as f32, y: y as f32 };
        for (start, mut steps) in rings.iter().filter_map(|r| smooth(r, closed)) {
            // 始まりへ戻る直線は、輪を閉じる命令が引く
            if closed && steps.last() == Some(&Step::Line(start)) {
                steps.pop();
            }
            self.path(&[to(start)]);
            for step in steps {
                let (points, op) = match &step {
                    Step::Line(p) => (std::slice::from_ref(p), "l "),
                    Step::Curve(c) => (&c[..], "c "),
                };
                for p in points {
                    let (x, y) = self.place(to(*p));
                    let _ = write!(self.ops, "{x:.4} {y:.4} ");
                }
                self.ops += op;
            }
            if closed {
                self.ops += "h ";
            }
        }
        self.ops += "S\n";
    }

    pub fn line(&mut self, from: Point, to: Point, color: [f32; 3], width: f32) {
        let w = width * self.scale;
        let _ = write!(self.ops, "1 J {w:.4} w {} RG ", triple(color));
        self.path(&[from, to]);
        self.ops += "S 0 J\n";
    }

    pub fn polygon(&mut self, points: &[Point], color: [f32; 3], width: f32) {
        let w = width * self.scale;
        let _ = write!(self.ops, "{w:.4} w {0} RG {0} rg ", triple(color));
        self.path(points);
        self.ops += "b\n";
    }

    /// `rotate`は画像を右に回す角度（90の倍数）。回した後の形を`r`いっぱいに描く
    pub fn image(&mut self, r: Rect, rotate: i32, name: &str) {
        let [top_left, top_right, bottom_right, bottom_left] = r.corners().map(|p| self.place(p));
        // 画像の左上・右下・左下が来る場所
        let ((ux, uy), (rx, ry), (x, y)) = match rotate.rem_euclid(360) {
            90 => (top_right, bottom_left, top_left),
            180 => (bottom_right, top_left, top_right),
            270 => (bottom_left, top_right, bottom_right),
            _ => (top_left, bottom_right, bottom_left),
        };
        let _ = writeln!(
            self.ops,
            "q {:.4} {:.4} {:.4} {:.4} {x:.4} {y:.4} cm /{name} Do Q",
            rx - x,
            ry - y,
            ux - x,
            uy - y
        );
    }

    /// `glyphs`は埋め込んだフォントでの番号（16進）
    pub fn text(&mut self, at: Point, style: &TextStyle, glyphs: &str) {
        let TextStyle { dir, size, stretch, color, font } = *style;
        let (x, y) = self.place(at);
        // 見た目の「進む向き」と「上向き」を、PDFの座標での向きに直す
        let [a, b, c, d, ..] = self.to_pdf;
        let turn = |dx: f32, dy: f32| (dx * a + dy * c, dx * b + dy * d);
        let (ax, ay) = turn(dir.x * stretch, dir.y * stretch);
        let (ux, uy) = turn(dir.y, -dir.x);
        let _ = writeln!(
            self.ops,
            "BT {ax:.6} {ay:.6} {ux:.6} {uy:.6} {x:.4} {y:.4} Tm /{font} {size:.4} Tf {} rg <{glyphs}> Tj ET",
            triple(color)
        );
    }
}

fn triple(c: [f32; 3]) -> String {
    format!("{:.4} {:.4} {:.4}", c[0], c[1], c[2])
}
