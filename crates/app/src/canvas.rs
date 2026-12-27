//! 図面を出す部分。絵と図形の描画、当たり判定、マウスの操作。

use crate::dialog::Kind;
use crate::editor::{Drag, Editor, Item, NEAR, Tool, round2, triangle};
use crate::reshape;
use crate::tab::Ask;
use crate::theme;
use gpui::{prelude::*, *};
use itosiki_core::canvas::{Rect, ellipse};
use itosiki_core::edit::{Dim, Mode, Region, Shape, Text};
use itosiki_core::ruler::{self, Line};
use itosiki_core::text_run::{self, TextRun};
use itosiki_core::picture;
use std::sync::Arc;

/// 選んだ物の近くに出す案内の高さ
const HINT: f32 = 24.;
const LINE_HEIGHT: f32 = 1.25;
const TEXT_FONT: &str = "BIZ UDGothic";

/// 画面に描く図形。座標はウィンドウの左上から
enum Mark {
    Image { bounds: Bounds<f32>, image: Arc<RenderImage> },
    Rect { bounds: Bounds<f32>, fill: Hsla, line: Hsla, width: f32, dash: f32 },
    Ellipse { bounds: Bounds<f32>, line: Hsla, width: f32 },
    /// 合成した図形。穴があれば、その輪も
    Rings { rings: Vec<Vec<Point<f32>>>, line: Hsla, width: f32 },
    Line { from: Point<f32>, to: Point<f32>, color: Hsla, width: f32 },
    Poly { points: Vec<Point<f32>>, fill: Hsla, line: Hsla, width: f32 },
    Dot { center: Point<f32>, color: Hsla },
    Text { at: Point<f32>, text: SharedString, size: f32, color: Hsla },
}

fn rect(x0: f32, y0: f32, x1: f32, y1: f32) -> Bounds<f32> {
    Bounds { origin: point(x0.min(x1), y0.min(y1)), size: size((x1 - x0).abs(), (y1 - y0).abs()) }
}

fn pixels(b: Bounds<f32>) -> Bounds<Pixels> {
    b.map(px)
}

fn clear() -> Hsla {
    transparent_black()
}

/// 文字の1行を画面の大きさで組む
pub fn shape(text: SharedString, size: f32, color: Hsla, window: &Window) -> ShapedLine {
    let run = gpui::TextRun {
        len: text.len(),
        font: font(TEXT_FONT),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window.text_system().shape_line(text, px(size), &[run], None)
}

/// 1行の幅。大きめに組んで測り、細かい誤差を避ける
fn line_width(line: &str, size: f32, window: &Window) -> f32 {
    f32::from(shape(line.to_owned().into(), 100., clear(), window).width()) * size / 100.
}

/// 置いた文字の幅（pt）
fn measure(text: &Text, window: &Window) -> f32 {
    text.text.lines().map(|line| line_width(line, text.size, window)).fold(0., f32::max)
}

/// 寸法の数字のまわりの四角（PDFに書く形と同じ計算）
fn label_box(line: &Line, text: &str, size: f32, head: f32, window: &Window) -> Bounds<f32> {
    let (width, height) = (line_width(text, size, window) + size * 0.2, size * 1.2);
    let at = ruler::label_center(line, width, height, head);
    rect(at.x - width / 2., at.y - height / 2., at.x + width / 2., at.y + height / 2.)
}

/// 置いた文字のまわりの四角。白背景もこの大きさで塗る
fn text_box(t: &Text, width: f32) -> Bounds<f32> {
    let lines = t.text.lines().count().max(1) as f32;
    let (x, y) = (t.x - t.size * 0.15, t.y - t.size * 0.1);
    rect(x, y, x + width + t.size * 0.3, y + lines * t.size * LINE_HEIGHT + t.size * 0.15)
}

/// 線分までの距離
fn distance(p: Point<f32>, a: Point<f32>, b: Point<f32>) -> f32 {
    let (d, e) = (b - a, p - a);
    let length = d.x * d.x + d.y * d.y;
    let t = if length > 0. { ((e.x * d.x + e.y * d.y) / length).clamp(0., 1.) } else { 0. };
    (e.x - d.x * t).hypot(e.y - d.y * t)
}

/// 四角の枠線までの距離
fn frame_distance(p: Point<f32>, s: &Shape) -> f32 {
    let (a, b, c, d) = (point(s.x0, s.y0), point(s.x1, s.y0), point(s.x1, s.y1), point(s.x0, s.y1));
    [(a, b), (b, c), (c, d), (d, a)].iter().map(|&(a, b)| distance(p, a, b)).fold(f32::MAX, f32::min)
}

/// 楕円の線までの距離。細かい折れ線とみなして測る
fn ellipse_distance(p: Point<f32>, s: &Shape) -> f32 {
    /// 折れ線と楕円のずれの上限(pt)
    const OFF: f32 = 0.25;
    let (cx, cy) = ((s.x0 + s.x1) / 2., (s.y0 + s.y1) / 2.);
    let (a, b) = ((s.x1 - s.x0).abs() / 2., (s.y1 - s.y0).abs() / 2.);
    let count = 4 * ((std::f32::consts::FRAC_PI_4 * (a.max(b) / (2. * OFF)).sqrt()).ceil() as usize).max(1);
    let at = |i: usize| {
        let (sin, cos) = (i as f32 / count as f32 * std::f32::consts::TAU).sin_cos();
        point(cx + a * cos, cy + b * sin)
    };
    (0..count).map(|i| distance(p, at(i), at(i + 1))).fold(f32::MAX, f32::min)
}

/// 合成した図形の線までの距離
fn rings_distance(p: Point<f32>, s: &Shape) -> f32 {
    let far = |r: &Vec<[f32; 2]>| {
        let ends = r.iter().zip(r.iter().cycle().skip(1));
        ends.map(|(a, b)| distance(p, point(a[0], a[1]), point(b[0], b[1]))).fold(f32::MAX, f32::min)
    };
    s.outline().iter().map(far).fold(f32::MAX, f32::min)
}

/// 凸な四角形の中にあるか
fn inside(p: Point<f32>, q: &[Point<f32>; 4]) -> bool {
    let side = |i: usize| {
        let (a, b) = (q[i], q[(i + 1) % 4]);
        (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x)
    };
    (0..4).all(|i| side(i) >= 0.) || (0..4).all(|i| side(i) <= 0.)
}

fn quad_of(run: &TextRun) -> [Point<f32>; 4] {
    run.quad.map(|p| point(p.x, p.y))
}

/// 矢印の形（PDFに書く形と同じ計算）。離した所が矢の先。返すのは線の終わりと、頭の三角
fn arrow_head(s: &Shape) -> Option<(Point<f32>, [Point<f32>; 3])> {
    let length = (s.x1 - s.x0).hypot(s.y1 - s.y0);
    (length >= 1.).then(|| head_to(point(s.x0, s.y0), point(s.x1, s.y1), (s.width * 3.5).max(6.).min(length * 0.6)))
}

/// `from`から`tip`へ向いた、長さ`head`の矢の先
fn head_to(from: Point<f32>, tip: Point<f32>, head: f32) -> (Point<f32>, [Point<f32>; 3]) {
    let d = tip - from;
    let length = d.x.hypot(d.y);
    let (ux, uy) = (d.x / length, d.y / length);
    let base = point(tip.x - ux * head, tip.y - uy * head);
    let (nx, ny) = (-uy * head * 0.45, ux * head * 0.45);
    (base, [tip, point(base.x + nx, base.y + ny), point(base.x - nx, base.y - ny)])
}

/// 図形の色。指定が無ければ黒
fn ink(color: &Option<String>) -> Hsla {
    theme::color(color.as_deref().unwrap_or("#000000"))
}

impl Editor {
    /// その場所にある画像
    pub fn picture_at(&self, p: Point<f32>) -> Option<usize> {
        self.state.images.iter().rposition(|i| i.page == self.page && rect(i.x0, i.y0, i.x1, i.y1).contains(&p))
    }

    /// 選んでいる物の、その場所にあるつまみ
    fn grip_at(&self, p: Point<f32>) -> Option<usize> {
        let near = |c: &Point<f32>| (c.x - p.x).abs().max((c.y - p.y).abs()) * self.scale() <= 8.;
        // 小さい物でも広げられるよう、右下を優先する
        let grips = self.grips();
        [2, 1, 3, 0, 4, 5, 6, 7].into_iter().find(|&k| grips.get(k).is_some_and(near))
    }

    /// 画像の上にも描けるよう、選んでいない画像は、描く道具では当たりにしない
    fn hit_picture(&self, p: Point<f32>) -> Option<Item> {
        if let Some(on @ Item::Image(i)) = self.selected {
            let image = &self.state.images[i];
            if self.grip_at(p).is_some() || rect(image.x0, image.y0, image.x1, image.y1).contains(&p) {
                return Some(on);
            }
        }
        self.picture_at(p).filter(|_| matches!(self.tool, Tool::Region(_) | Tool::Edit)).map(Item::Image)
    }

    fn hit(&self, p: Point<f32>, window: &Window) -> Option<Item> {
        let (page, s) = (self.page, self.scale());
        if self.tool == Tool::Edit {
            return self.page_runs().iter().rposition(|r| inside(p, &quad_of(r))).map(Item::Run).or_else(|| self.hit_picture(p));
        }
        let near = |width: f32, least: f32| (width * s).max(least) / 2. / s;
        let state = &self.state;
        let arrow = |a: &Shape| {
            a.page == page && distance(p, point(a.x0, a.y0), point(a.x1, a.y1)) <= near(a.width * 2., 10.)
        };
        let region = |r: &Region| r.page == page && rect(r.x0, r.y0, r.x1, r.y1).contains(&p);
        let regions = matches!(self.tool, Tool::Region(_));
        let dim = |d: &Dim| {
            let (line, text) = (d.line.line(), self.real_length(d.line.line().length()));
            let label = || label_box(&line, &text, d.size, ruler::head_length(&line, d.line.width), window);
            arrow(&d.line) || d.line.page == page && label().contains(&p)
        };
        let grip = self.grip_at(p).and(self.selected);
        let first = grip.or_else(|| state.dims.iter().rposition(dim).map(Item::Dim));
        if self.tool == Tool::Length {
            // 測るときは、文字や枠の上でも図面の線を選べるようにする
            let line = || self.page_lines()?.hit(text_run::Point { x: p.x, y: p.y }, NEAR / s).map(Item::Line);
            return first.or_else(|| state.arrows.iter().rposition(arrow).map(Item::Arrow)).or_else(line);
        }
        first
            .or_else(|| state.arrows.iter().rposition(arrow).map(Item::Arrow))
            .or_else(|| {
                let on = |t: &Text| t.page == page && text_box(t, measure(t, window)).contains(&p);
                state.texts.iter().rposition(on).map(Item::Text)
            })
            .or_else(|| {
                let on = |b: &Shape| {
                    let far = match b.round {
                        _ if !b.rings.is_empty() => rings_distance,
                        true => ellipse_distance,
                        false => frame_distance,
                    };
                    b.page == page && far(p, b) <= near(b.width, 8.)
                };
                state.boxes.iter().rposition(on).map(Item::Box)
            })
            .or_else(|| self.hit_picture(p))
            .or_else(|| state.regions.iter().rposition(region).filter(|_| regions).map(Item::Region))
    }

    /// 今の画面に描くもの。下から順に並べる
    fn scene(&self, corner: Point<f32>, window: &Window) -> Vec<Mark> {
        let mut marks = Vec::new();
        if !self.ready() {
            return marks;
        }
        let (page, s, factor) = (self.page, self.scale(), window.scale_factor());
        let o = corner + self.origin();
        let at = |x: f32, y: f32| point(o.x + x * s, o.y + y * s);
        let on_screen = |b: Bounds<f32>| Bounds { origin: at(b.origin.x, b.origin.y), size: b.size.map(|v| v * s) };
        let selected = |item| self.selected == Some(item);
        let hovered = |item| self.hovered == Some(item);
        let accent: Hsla = rgb(theme::ACCENT).into();

        let info = self.pages[page];
        let paper = on_screen(rect(0., 0., info.width, info.height));
        marks.push(Mark::Rect { bounds: paper, fill: white(), line: rgb(theme::LINE).into(), width: 1., dash: 0. });
        if let Some(sheet) = self.sheets.shown(page).0 {
            for layer in sheet.layers() {
                let ratio = s / layer.scale;
                let a = layer.area;
                let bounds = Bounds {
                    origin: point(o.x + a.x as f32 * ratio, o.y + a.y as f32 * ratio),
                    size: size(a.w as f32 * ratio, a.h as f32 * ratio),
                };
                // 等倍なら画素にぴったり合わせる
                let snap = |v: f32| if (ratio * factor - 1.).abs() < 1e-4 { (v * factor).round() / factor } else { v };
                marks.push(Mark::Image { bounds: Bounds { origin: bounds.origin.map(snap), ..bounds }, image: layer.image.clone() });
            }
        }

        for area in self.found.iter().filter(|(p, _)| *p == page).flat_map(|(_, areas)| areas) {
            let bounds = on_screen(rect(area[0], area[1], area[2], area[3]));
            marks.push(Mark::Rect { bounds, fill: Hsla::from(rgb(0xffa800)).opacity(0.35), line: rgb(0xe07b00).into(), width: 1.5, dash: 0. });
        }

        let baked = self.baked();
        for (i, r) in self.state.regions.iter().enumerate().filter(|(_, r)| r.page == page) {
            let group = self.state.groups.iter().find(|g| Some(&g.name) == r.group.as_ref());
            let color = theme::color(group.map_or(theme::PALETTE[0], |g| &g.color));
            let fade = if group.is_none_or(|g| g.on) { 1. } else { 0.3 };
            let on = selected(Item::Region(i));
            let (fill, line, dash) = match (self.preview_on, r.mode) {
                (true, _) => (clear(), color.opacity(0.75), 3.),
                (false, Mode::White) => (white().opacity(0.75), color, 0.),
                (false, Mode::Touch) => (color.opacity(if on { 0.28 } else { 0.12 }), color, 6.),
                (false, Mode::Erase) => (color.opacity(if on { 0.28 } else { 0.12 }), color, 0.),
            };
            marks.push(Mark::Rect {
                bounds: on_screen(rect(r.x0, r.y0, r.x1, r.y1)),
                fill: fill.opacity(fade),
                line: line.opacity(fade),
                width: if on { 3. } else { 1.5 },
                dash,
            });
        }

        // プレビューの絵にもう入っているものは、重ねて描かない
        for (i, p) in self.state.images.iter().enumerate().filter(|(_, p)| p.page == page) {
            let bounds = on_screen(rect(p.x0, p.y0, p.x1, p.y1));
            if !baked.is_some_and(|state| state.images.contains(p)) {
                marks.push(match self.picture(p) {
                    Some(image) => Mark::Image { bounds, image },
                    None => Mark::Rect { bounds, fill: rgb(theme::DESK).into(), line: rgb(theme::LINE).into(), width: 1., dash: 0. },
                });
            }
            if selected(Item::Image(i)) {
                marks.push(Mark::Rect { bounds, fill: clear(), line: accent, width: 1.5, dash: 0. });
            } else if hovered(Item::Image(i)) {
                marks.push(Mark::Rect { bounds, fill: clear(), line: accent, width: 1., dash: 4. });
            }
        }
        let picked = self.picked();
        for (i, b) in self.state.boxes.iter().enumerate().filter(|(_, b)| b.page == page) {
            let bounds = on_screen(rect(b.x0, b.y0, b.x1, b.y1));
            if !baked.is_some_and(|state| state.boxes.contains(b)) {
                marks.push(outline(b, bounds, ink(&b.color), b.width * s));
            }
            // 三角は、頂点のつまみだけで分かる
            if picked.contains(&i) && (picked.len() > 1 || b.triangle().is_none()) {
                let bounds = grow(bounds, 3. + b.width * s / 2.);
                marks.push(Mark::Rect { bounds, fill: clear(), line: accent, width: 1., dash: 4. });
            }
        }
        for (i, t) in self.state.texts.iter().enumerate().filter(|(_, t)| t.page == page) {
            let bounds = on_screen(text_box(t, measure(t, window)));
            if !baked.is_some_and(|state| state.texts.contains(t)) {
                if t.bg {
                    marks.push(Mark::Rect { bounds, fill: white(), line: clear(), width: 0., dash: 0. });
                }
                for (j, line) in t.text.lines().enumerate() {
                    let base = t.y + t.size * 0.88 + j as f32 * t.size * LINE_HEIGHT;
                    marks.push(Mark::Text { at: at(t.x, base), text: line.to_owned().into(), size: t.size * s, color: ink(&t.color) });
                }
            }
            if selected(Item::Text(i)) {
                marks.push(Mark::Rect { bounds, fill: clear(), line: accent, width: 1., dash: 4. });
            }
        }
        let arrow = |a: &Shape, marks: &mut Vec<Mark>| {
            if a.plain {
                marks.push(Mark::Line { from: at(a.x0, a.y0), to: at(a.x1, a.y1), color: ink(&a.color), width: a.width * s });
            } else if let Some((base, head)) = arrow_head(a) {
                let color = ink(&a.color);
                marks.push(Mark::Line { from: at(a.x0, a.y0), to: at(base.x, base.y), color, width: a.width * s });
                marks.push(Mark::Poly { points: head.map(|p| at(p.x, p.y)).into(), fill: color, line: color, width: 0.5 * s });
            }
        };
        for a in self.state.arrows.iter().filter(|a| a.page == page) {
            if !baked.is_some_and(|state| state.arrows.contains(a)) {
                arrow(a, &mut marks);
            }
        }
        let scale = self.state.scale(page);
        for d in self.state.dims.iter().filter(|d| d.line.page == page) {
            if !baked.is_some_and(|state| state.scale(page) == scale && state.dims.contains(d)) {
                self.dim_marks(d, o, window, &mut marks);
            }
        }
        // 元からある線の長さは、寸法と見分けられるよう、色の札で出す
        let lines = [self.selected, self.hovered.filter(|item| Some(*item) != self.selected)];
        for item in lines.into_iter().flatten().filter(|item| matches!(item, Item::Line(_))) {
            let Some(line) = self.line_of(item) else { continue };
            let [from, to] = [line.from, line.to].map(|p| at(p.x, p.y));
            let on = selected(item);
            marks.push(Mark::Line { from, to, color: accent.opacity(if on { 1. } else { 0.6 }), width: if on { 3. } else { 2. } });
            if on {
                marks.extend([from, to].map(|center| Mark::Dot { center, color: accent }));
            }
            let (text, size) = (format!("{} mm", self.real_length(line.length())), 13.);
            let bounds = grow(label_box(&Line::new(from.x, from.y, to.x, to.y), &text, size, 0., window), 2.);
            let place = point(bounds.origin.x + 2. + size * 0.1, bounds.center().y + size * 0.36);
            marks.push(Mark::Rect { bounds, fill: accent, line: clear(), width: 0., dash: 0. });
            marks.push(Mark::Text { at: place, text: text.into(), size, color: white() });
        }
        marks.extend(self.grips().into_iter().map(|p| Mark::Dot { center: at(p.x, p.y), color: accent }));

        if self.tool == Tool::Edit {
            for (i, r) in self.page_runs().iter().enumerate() {
                let done = self.edit_of(r).is_some();
                let color: Hsla = if done { rgb(theme::DONE).into() } else { accent };
                let on = selected(Item::Run(i));
                marks.push(Mark::Poly {
                    points: quad_of(r).map(|p| at(p.x, p.y)).into(),
                    fill: if on || hovered(Item::Run(i)) { color.opacity(0.15) } else { clear() },
                    line: if on || done { color } else { color.opacity(0.45) },
                    width: if on { 2.5 } else { 1. },
                });
            }
        }

        if let Some(Drag::New { from, to, .. }) = self.drag {
            let color = theme::color(match self.tool {
                Tool::Region(_) => self.state.groups.get(self.group).map_or(theme::PALETTE[0], |g| &g.color),
                _ => &self.look.color,
            });
            let new = Shape {
                page,
                x0: from.x,
                y0: from.y,
                x1: to.x,
                y1: to.y,
                color: Some(self.look.color.clone()),
                width: self.look.width,
                round: self.tool == Tool::Round,
                plain: self.tool == Tool::Line,
                rings: Vec::new(),
            };
            let bounds = on_screen(rect(from.x, from.y, to.x, to.y));
            match self.tool {
                Tool::Arrow | Tool::Line => arrow(&new, &mut marks),
                Tool::Length => self.dim_marks(&Dim { line: new, size: self.look.size }, o, window, &mut marks),
                Tool::Triangle => {
                    let sheet = point(self.pages[page].width, self.pages[page].height);
                    if let Some(new) = triangle(&new, reshape::on_side(from, to, sheet)) {
                        marks.push(outline(&new, on_screen(rect(new.x0, new.y0, new.x1, new.y1)), color, new.width * s));
                    }
                }
                Tool::Box | Tool::Round => marks.push(outline(&new, bounds, color, new.width * s)),
                _ => marks.push(Mark::Rect { bounds, fill: color.opacity(0.12), line: color, width: 1.5, dash: 4. }),
            }
        }
        marks
    }

    /// 寸法。PDFに書く形と同じ。`o`はページの左上
    fn dim_marks(&self, d: &Dim, o: Point<f32>, window: &Window, marks: &mut Vec<Mark>) {
        let (line, s) = (d.line.line(), self.scale());
        if line.length() < 1. {
            return;
        }
        let at = |p: Point<f32>| point(o.x + p.x * s, o.y + p.y * s);
        let (color, head) = (ink(&d.line.color), ruler::head_length(&line, d.line.width));
        let ends = [point(d.line.x0, d.line.y0), point(d.line.x1, d.line.y1)];
        let heads = [head_to(ends[1], ends[0], head), head_to(ends[0], ends[1], head)];
        marks.push(Mark::Line { from: at(heads[0].0), to: at(heads[1].0), color, width: d.line.width * s });
        for (_, head) in heads {
            marks.push(Mark::Poly { points: head.map(at).into(), fill: color, line: color, width: 0.5 * s });
        }
        let text = self.real_length(line.length());
        let label = label_box(&line, &text, d.size, head, window);
        let start = point(label.origin.x + d.size * 0.1, label.center().y + d.size * 0.36);
        let bounds = Bounds { origin: at(label.origin), size: label.size.map(|v| v * s) };
        marks.push(Mark::Rect { bounds, fill: white(), line: clear(), width: 0., dash: 0. });
        marks.push(Mark::Text { at: at(start), text: text.into(), size: d.size * s, color });
    }

    fn cursor(&self) -> CursorStyle {
        match (&self.drag, self.hovered) {
            (Some(Drag::Pan { .. }), _) => CursorStyle::ClosedHand,
            _ if self.space => CursorStyle::OpenHand,
            (Some(Drag::New { .. }), _) => CursorStyle::Crosshair,
            _ if self.grip.is_some() && matches!(self.selected, Some(Item::Arrow(_) | Item::Dim(_))) => CursorStyle::Crosshair,
            _ if self.grip.is_some() && matches!(self.selected, Some(Item::Box(i)) if self.state.boxes[i].triangle().is_some()) => CursorStyle::Crosshair,
            _ if matches!(self.grip, Some(4 | 6)) => CursorStyle::ResizeUpDown,
            _ if matches!(self.grip, Some(5 | 7)) => CursorStyle::ResizeLeftRight,
            _ if self.grip.is_some_and(|k| k % 2 == 0) => CursorStyle::ResizeUpLeftDownRight,
            _ if self.grip.is_some() => CursorStyle::ResizeUpRightDownLeft,
            (Some(Drag::Move { .. }), _) => CursorStyle::PointingHand,
            (None, Some(_)) => CursorStyle::PointingHand,
            (None, None) => match self.tool {
                Tool::Text => CursorStyle::IBeam,
                Tool::Edit => CursorStyle::Arrow,
                _ => CursorStyle::Crosshair,
            },
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready() || self.locked || self.drag.is_some() {
            return;
        }
        self.focus.focus(window, cx);
        if self.space || event.button == MouseButton::Middle {
            self.start_pan(event.position);
            return cx.notify();
        }
        let p = self.to_page(self.local(event.position));
        let hit = self.hit(p, window);
        if event.modifiers.shift && let Some(Item::Box(i)) = hit && self.pick_more(i, cx) {
            return;
        }
        // まとめて選んだ物は、どれをつかんでも一緒に動かす
        let together = matches!(hit, Some(Item::Box(i)) if self.picked().len() > 1 && self.picked().contains(&i));
        let again = hit.is_some() && hit == self.selected;
        self.grip = self.grip_at(p).filter(|_| again);
        match hit {
            Some(item @ Item::Run(i)) => {
                self.select(item, cx);
                self.open_dialog(Kind::Run(i), window, cx);
            }
            Some(item @ Item::Text(i)) if event.click_count >= 2 => {
                self.select(item, cx);
                self.open_dialog(Kind::Text(i), window, cx);
            }
            // 縮尺は、この線の実際の長さから決める
            Some(item @ (Item::Line(_) | Item::Dim(_) | Item::Arrow(_)))
                if event.click_count >= 2 && (self.tool == Tool::Length || matches!(item, Item::Dim(_))) =>
            {
                self.select(item, cx);
                self.ask_length(window, cx);
            }
            Some(item @ Item::Line(_)) => {
                self.select(item, cx);
                let from = self.snapped(p, None, false);
                self.drag = Some(Drag::New { from, to: from, place: false });
            }
            Some(item) => {
                if !together {
                    self.select(item, cx);
                }
                // 範囲は広いので、選び直しただけで動かないよう、2度目から動かす
                if again || !matches!(item, Item::Region(_)) {
                    self.drag = Some(Drag::Move { item, from: p, grip: self.grip, before: Box::new(self.state.clone()), moved: false });
                }
            }
            None => {
                // 何かを選んでいたら、押しただけでは選ぶのをやめるだけにする
                let place = self.selected.take().is_none();
                let info = &self.pages[self.page];
                let on_paper = (0. ..=info.width).contains(&p.x) && (0. ..=info.height).contains(&p.y);
                match self.tool {
                    // 紙の外に置いた物は保存に出ない。消す範囲だけは外から囲み始めてよい
                    Tool::Text | Tool::Box | Tool::Round | Tool::Triangle | Tool::Arrow | Tool::Line | Tool::Length if !on_paper => {}
                    Tool::Text => {
                        let at = point(round2(p.x), round2(p.y - self.look.size * 0.5));
                        self.open_dialog(Kind::AddText { at }, window, cx);
                    }
                    Tool::Edit => {}
                    Tool::Length | Tool::Line => {
                        let from = self.snapped(p, None, false);
                        self.drag = Some(Drag::New { from, to: from, place: false });
                    }
                    _ => self.drag = Some(Drag::New { from: p, to: p, place }),
                }
            }
        }
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, over: bool, window: &mut Window, cx: &mut Context<Self>) {
        match &self.drag {
            // 画面の外でボタンが離された
            Some(_) if event.pressed_button.is_none() => self.drop_here(cx),
            Some(Drag::Pan { from, pan }) => {
                let d = (event.position - *from).map(f32::from);
                self.move_to(*pan + d, cx);
            }
            Some(_) => self.drag_to(self.to_page(self.local(event.position)), event.modifiers.shift, cx),
            None if self.ready() => {
                let p = self.to_page(self.local(event.position));
                let hovered = if over && self.dialog.is_none() { self.hit(p, window) } else { None };
                let grip = self.grip_at(p).filter(|_| hovered == self.selected);
                if (hovered, grip) != (self.hovered, self.grip) {
                    (self.hovered, self.grip) = (hovered, grip);
                    cx.notify();
                }
            }
            None => {}
        }
    }

    fn wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        // ドラッグ中に画面やページが動くと、置く場所がずれる
        if !self.ready() || self.drag.is_some() {
            return;
        }
        let mut d = event.delta.pixel_delta(px(20.)).map(f32::from);
        if event.modifiers.control {
            if d.y != 0. {
                let at = self.local(event.position);
                self.zoom_at(self.zoom * 1.2f32.powf((d.y / 60.).clamp(-1., 1.)), Some(at), cx);
            }
            return;
        }
        if event.modifiers.shift && d.x == 0. {
            d = point(d.y, 0.);
        }
        self.scroll(d, cx);
    }

    /// 画像は落とした所に貼る。PDFが混ざっていれば、どれもページとして開く
    fn drop_files(&mut self, files: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        let paths = files.paths().to_vec();
        if !paths.iter().all(|p| picture::is_image(p)) {
            return cx.emit(Ask::Open(paths));
        }
        if self.ready() && !self.locked {
            self.focus.focus(window, cx);
            self.put_pictures(paths, self.to_page(self.local(window.mouse_position())), cx);
        }
    }

    /// 選んだ物の近くに出す操作の案内と、その左上（キャンバスの中の位置）
    fn hint(&self, window: &Window) -> Option<(Point<f32>, &'static str)> {
        if self.drag.is_some() || self.dialog.is_some() || !self.ready() {
            return None;
        }
        let state = &self.state;
        let of = |s: &Shape| (s.page, rect(s.x0, s.y0, s.x1, s.y1));
        let ((page, area), text) = match self.selected? {
            Item::Box(_) if self.picked().len() > 1 => return None,
            Item::Box(i) if state.boxes[i].triangle().is_some() => (of(&state.boxes[i]), "線の上を引くと移動 ・ 頂点を引くと変形"),
            Item::Box(i) => (of(&state.boxes[i]), "線の上を引くと移動 ・ つまみで大きさ（内側から引くと新しい図形）"),
            Item::Text(i) => {
                let t = &state.texts[i];
                ((t.page, text_box(t, measure(t, window))), "引くと移動 ・ ダブルクリックで書き直す")
            }
            Item::Arrow(i) => (of(&state.arrows[i]), "線の上を引くと移動 ・ 端を引くと向きと長さ"),
            Item::Dim(i) => (of(&state.dims[i].line), "引くと移動 ・ ダブルクリックで実際の長さを入れる"),
            Item::Image(i) => {
                let p = &state.images[i];
                ((p.page, rect(p.x0, p.y0, p.x1, p.y1)), "引くと移動 ・ 角のつまみで大きさ")
            }
            Item::Region(_) | Item::Run(_) | Item::Line(_) => return None,
        };
        let (o, s) = (self.origin(), self.scale());
        let (left, top, bottom) = (o.x + area.left() * s, o.y + area.top() * s, o.y + area.bottom() * s);
        // 下に入らないときは上、上にも入らないときは出さない
        let y = [bottom + 14., top - HINT - 14.].into_iter().find(|y| (0. ..=self.view.height - HINT).contains(y))?;
        let x = left.min(self.view.width - line_width(text, 12., window) - 24.).max(4.);
        (page == self.page).then_some((point(x, y), text))
    }

    pub fn canvas(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let entity = cx.entity();
        let before = entity.clone();
        let drawing = canvas(
            move |bounds, window, cx| {
                let factor = window.scale_factor();
                before.update(cx, |this, cx| {
                    this.corner = bounds.origin;
                    this.set_view(bounds.size.map(f32::from), factor, cx);
                });
                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                let marks = before.read(cx).scene(bounds.origin.map(f32::from), window);
                (hitbox, marks)
            },
            move |bounds, (hitbox, marks), window, cx| {
                window.set_cursor_style(entity.read(cx).cursor(), &hitbox);
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    for mark in marks {
                        mark.paint(window, cx);
                    }
                });
                // ドラッグ中はキャンバスの外に出ても受け取る
                let this = entity.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble {
                        let over = hitbox.is_hovered(window);
                        this.update(cx, |this, cx| this.mouse_move(event, over, window, cx));
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        entity.update(cx, |this, cx| this.drop_here(cx));
                    }
                });
            },
        );
        div()
            .id("canvas")
            .relative()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .bg(rgb(theme::DESK))
            .child(drawing.size_full())
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::mouse_down))
            .on_scroll(cx.listener(Self::wheel))
            .on_drop(cx.listener(Self::drop_files))
            .when(self.preview_on, |d| {
                let text = "プレビュー中：このまま編集できます（自動で更新・Pで戻る）";
                d.child(
                    div()
                        .absolute()
                        .top(px(10.))
                        .left(px(10.))
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .bg(rgb(theme::ACCENT))
                        .text_color(white())
                        .child(text),
                )
            })
            .children(self.hint(window).map(|(at, text)| {
                div()
                    .absolute()
                    .left(px(at.x))
                    .top(px(at.y))
                    .h(px(HINT))
                    .flex()
                    .items_center()
                    .px(px(8.))
                    .rounded(px(6.))
                    .bg(rgb(theme::INK))
                    .opacity(0.88)
                    .text_size(px(12.))
                    .text_color(white())
                    .whitespace_nowrap()
                    .child(text)
            }))
            .children(self.problem().map(|text| {
                div().absolute().inset_0().flex().items_center().justify_center().p(px(40.)).child(text)
            }))
    }

    /// 図面を出せないときの説明
    fn problem(&self) -> Option<SharedString> {
        if !self.ready() {
            return Some("読み込んでいます…".into());
        }
        let error = self.sheets.shown(self.page).0?.error.as_ref()?;
        Some(format!("このページを表示できませんでした: {error}").into())
    }

    /// キャンバスの左上からの位置
    fn local(&self, p: Point<Pixels>) -> Point<f32> {
        (p - self.corner).map(f32::from)
    }
}

fn grow(b: Bounds<f32>, by: f32) -> Bounds<f32> {
    Bounds { origin: b.origin.map(|v| v - by), size: b.size.map(|v| v + by * 2.) }
}

/// 枠か円か、合成した図形の線
fn outline(shape: &Shape, bounds: Bounds<f32>, line: Hsla, width: f32) -> Mark {
    if !shape.rings.is_empty() {
        let at = |[x, y]: &[f32; 2]| point(bounds.origin.x + x * bounds.size.width, bounds.origin.y + y * bounds.size.height);
        return Mark::Rings { rings: shape.rings.iter().map(|r| r.iter().map(at).collect()).collect(), line, width };
    }
    if shape.round { Mark::Ellipse { bounds, line, width } } else { Mark::Rect { bounds, fill: clear(), line, width, dash: 0. } }
}

impl Mark {
    fn paint(self, window: &mut Window, cx: &mut App) {
        match self {
            Mark::Image { bounds, image } => {
                let bounds = pixels(bounds);
                // 描けなくても、次の描画でやり直される
                let _ = window.paint_image(bounds, bounds, Corners::default(), image, 0, false);
            }
            Mark::Rect { bounds, fill, line, width, dash } if dash > 0. => {
                window.paint_quad(gpui::fill(pixels(bounds), fill));
                let mut path = PathBuilder::stroke(px(width)).dash_array(&[px(dash), px(if dash > 4. { 3. } else { dash })]);
                let (a, b) = (bounds.origin, bounds.bottom_right());
                path.add_polygon(&[a, point(b.x, a.y), b, point(a.x, b.y)].map(|p| p.map(px)), true);
                paint_path(path, line, window);
            }
            // 枠線は四角の内側に付くので、線の中心を合わせるために広げる
            Mark::Rect { bounds, fill, line, width, .. } => window.paint_quad(quad(
                pixels(grow(bounds, width / 2.)),
                px(0.),
                fill,
                px(width),
                line,
                BorderStyle::Solid,
            )),
            Mark::Ellipse { bounds, line, width } => {
                let (a, b) = (bounds.origin, bounds.bottom_right());
                let (start, curves) = ellipse(Rect::new(a.x, a.y, b.x, b.y));
                let at = |p: itosiki_core::text_run::Point| point(px(p.x), px(p.y));
                let mut path = PathBuilder::stroke(px(width));
                path.move_to(at(start));
                for [a, b, to] in curves {
                    path.cubic_bezier_to(at(to), at(a), at(b));
                }
                path.close();
                paint_path(path, line, window);
            }
            Mark::Rings { rings, line, width } => {
                // とがった角の先は、PDFと同じ長さまで伸ばす
                let style = StrokeOptions { line_width: width, miter_limit: 10., ..Default::default() };
                let mut path = PathBuilder::stroke(px(width)).with_style(PathStyle::Stroke(style));
                for ring in rings {
                    path.add_polygon(&ring.into_iter().map(|p| p.map(px)).collect::<Vec<_>>(), true);
                }
                paint_path(path, line, window);
            }
            Mark::Line { from, to, color, width } => {
                let mut path = PathBuilder::stroke(px(width));
                path.move_to(from.map(px));
                path.line_to(to.map(px));
                paint_path(path, color, window);
                dot(from, width / 2., color, window);
            }
            Mark::Poly { points, fill, line, width } => {
                let points: Vec<_> = points.iter().map(|p| p.map(px)).collect();
                if fill.a > 0. {
                    let mut path = PathBuilder::fill();
                    path.add_polygon(&points, true);
                    paint_path(path, fill, window);
                }
                let mut path = PathBuilder::stroke(px(width));
                path.add_polygon(&points, true);
                paint_path(path, line, window);
            }
            Mark::Dot { center, color } => dot(center, 4., color, window),
            Mark::Text { at, text, size, color } => {
                let line = shape(text, size, color, window);
                let origin = point(px(at.x), px(at.y) - line.ascent);
                let height = line.ascent + line.descent;
                let _ = line.paint(origin, height, TextAlign::Left, None, window, cx);
            }
        }
    }
}

fn paint_path(path: PathBuilder, color: Hsla, window: &mut Window) {
    // つぶれて形にならない図形は描かない
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn dot(center: Point<f32>, radius: f32, color: Hsla, window: &mut Window) {
    let bounds = grow(Bounds { origin: center, size: size(0., 0.) }, radius);
    window.paint_quad(quad(pixels(bounds), px(radius), color, px(0.), color, BorderStyle::Solid));
}

#[cfg(test)]
mod tests {
    use super::*;
    // gpui::* にも test があるので、標準の物を選ぶ
    use std::prelude::v1::test;

    fn line(x0: f32, y0: f32, x1: f32, y1: f32) -> Shape {
        Shape { page: 0, x0, y0, x1, y1, color: None, width: 1., round: false, plain: false, rings: Vec::new() }
    }

    #[test]
    fn distances() {
        assert_eq!(distance(point(5., 3.), point(0., 0.), point(10., 0.)), 3.);
        assert_eq!(distance(point(13., 4.), point(0., 0.), point(10., 0.)), 5.);
        // 枠の中は、線から離れていれば当たらない
        assert_eq!(frame_distance(point(50., 40.), &line(0., 0., 100., 100.)), 40.);
        // 楕円は角では当たらず、線の上で当たる
        let round = line(0., 0., 200., 100.);
        let near = |x, y, far: f32| assert!((ellipse_distance(point(x, y), &round) - far).abs() < 0.3, "{x} {y}");
        near(200., 50., 0.);
        near(100., 0., 0.);
        near(100., 50., 50.);
        near(100. + 100. * 0.6, 50. + 50. * 0.8, 0.);
        assert!(ellipse_distance(point(0., 0.), &round) > 20.);
    }

    #[test]
    fn inside_works_for_both_directions_and_slanted_text() {
        let q = [point(0., 5.), point(5., 0.), point(10., 5.), point(5., 10.)];
        let mut reversed = q;
        reversed.reverse();
        for q in [q, reversed] {
            assert!(inside(point(5., 5.), &q));
            assert!(!inside(point(1., 1.), &q));
        }
    }

    #[test]
    fn arrow_points_to_where_the_mouse_was_released() {
        let (base, head) = arrow_head(&line(0., 0., 100., 0.)).unwrap();
        assert_eq!((base, head[0]), (point(94., 0.), point(100., 0.)));
        assert!(arrow_head(&line(0., 0., 0.5, 0.)).is_none());
    }
}
