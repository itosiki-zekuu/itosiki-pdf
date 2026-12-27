//! 閲覧の表のコピー。囲んだ範囲を行と列に分けて見せ、区切りを直してから、Excelに貼れる形で写す。PDFは変えない。

use super::links::view_of;
use super::*;
use crate::editor::NEAR;
use itosiki_core::sheet;
use itosiki_core::table::{Axis, Cell, Table};

/// これより小さい囲みは、押し間違いとみなす（pt）
const SMALL: f32 = 6.;

/// 囲んだ表。マスは、区切りを直したときだけ作り直す
struct Found {
    page: usize,
    table: Table,
    cells: Vec<Cell>,
}

impl Found {
    fn new(page: usize, table: Table) -> Self {
        Self { page, cells: table.cells(), table }
    }
}

type Border = (Axis, usize);

#[derive(Default)]
pub(super) struct Picker {
    pub on: bool,
    /// 囲んでいる範囲。読み終えるまで出しておく
    frame: Option<(usize, [f32; 4])>,
    found: Option<Found>,
    over: Option<Border>,
    held: Option<Border>,
    /// 次に押した所に足す区切りの向きと、今のカーソルの位置
    adding: Option<Axis>,
    aim: Option<f32>,
    reading: Option<Task<()>>,
}

impl Picker {
    /// 区切りに触れているか、足す所を選んでいるときの向き
    pub fn axis(&self) -> Option<Axis> {
        self.adding.filter(|_| self.aim.is_some()).or(self.over.map(|o| o.0))
    }
}

fn along(axis: Axis, p: Point<f32>) -> f32 {
    if axis == Axis::Column { p.x } else { p.y }
}

impl Viewer {
    pub(super) fn toggle_table(&mut self, cx: &mut Context<Self>) {
        let on = !self.table.on;
        if on && self.ruler.on {
            self.toggle_ruler(cx);
        }
        self.table = Picker { on, ..Picker::default() };
        self.drop_pick(cx);
        self.hover(None, cx);
        self.on_text = false;
        cx.notify();
    }

    /// 足す途中・選んだ区切り・囲みの順に外す。何も無ければ終わる
    pub(super) fn back_table(&mut self, cx: &mut Context<Self>) {
        let t = &mut self.table;
        if t.adding.take().is_none() && t.held.take().is_none() {
            if t.found.is_none() && t.reading.is_none() {
                return self.toggle_table(cx);
            }
            (t.found, t.frame, t.reading, t.over) = (None, None, None, None);
        }
        cx.notify();
    }

    /// 囲んだ表の中なら、ページの中の位置
    fn in_table(&self, p: Point<f32>) -> Option<Point<f32>> {
        let found = self.table.found.as_ref()?;
        let at = (p - self.place(found.page).origin).map(|v| v / self.scale());
        let ([l, t, r, b], near) = (found.table.area(), NEAR / self.scale());
        ((l - near..=r + near).contains(&at.x) && (t - near..=b + near).contains(&at.y)).then_some(at)
    }

    /// 触れている区切り。表の端は動かせないので含めない
    fn border_at(&self, p: Point<f32>) -> Option<Border> {
        let (at, found) = (self.in_table(p)?, self.table.found.as_ref()?);
        let mut best: Option<(f32, Border)> = None;
        for axis in [Axis::Column, Axis::Row] {
            let borders = found.table.borders(axis);
            for (i, border) in borders.iter().enumerate().take(borders.len() - 1).skip(1) {
                let far = (border - along(axis, at)).abs() * self.scale();
                if far <= NEAR && best.is_none_or(|(d, _)| far < d) {
                    best = Some((far, (axis, i)));
                }
            }
        }
        best.map(|(_, border)| border)
    }

    pub(super) fn touch_border(&mut self, p: Option<Point<f32>>, cx: &mut Context<Self>) {
        let aim = self.table.adding.and_then(|axis| Some(along(axis, self.in_table(p?)?)));
        let over = if self.table.adding.is_some() { None } else { p.and_then(|p| self.border_at(p)) };
        if (self.table.aim, self.table.over) != (aim, over) {
            (self.table.aim, self.table.over) = (aim, over);
            cx.notify();
        }
    }

    /// 区切りを足すか、つかむか、囲み始める。ページの外なら無し
    pub(super) fn start_table(&mut self, p: Point<f32>, cx: &mut Context<Self>) -> Option<Drag> {
        if let Some((axis, at)) = self.table.adding.zip(self.in_table(p)) {
            let added = self.table.found.as_mut().and_then(|f| f.table.add(axis, along(axis, at)));
            if added.is_none() {
                cx.emit(Ask::Say("ほかの区切りに近すぎて、足せませんでした".into()));
            }
            (self.table.held, self.table.adding, self.table.aim) = (added.map(|i| (axis, i)), None, None);
            self.recount();
            return Some(Drag::Border);
        }
        self.table.held = self.border_at(p);
        if self.table.held.is_some() {
            return Some(Drag::Border);
        }
        let (page, start) = self.on_page(p)?;
        Some(Drag::Frame { page, start })
    }

    /// 区切りを動かすか、囲みを広げる
    pub(super) fn drag_table(&mut self, p: Point<f32>, cx: &mut Context<Self>) {
        let inside = |this: &Self, page: usize| {
            let (at, info) = ((p - this.place(page).origin).map(|v| v / this.scale()), this.pages[page]);
            point(at.x.clamp(0., info.width), at.y.clamp(0., info.height))
        };
        if let Some(Drag::Frame { page, start }) = self.drag {
            let at = inside(self, page);
            let area = [start.x.min(at.x), start.y.min(at.y), start.x.max(at.x), start.y.max(at.y)];
            if self.table.frame.is_none() && (area[2] - area[0]).max(area[3] - area[1]) * self.scale() <= 4. {
                return;
            }
            (self.table.frame, self.table.found, self.table.reading) = (Some((page, area)), None, None);
        } else if let Some((axis, i)) = self.table.held
            && let Some(page) = self.table.found.as_ref().map(|f| f.page)
        {
            let to = along(axis, inside(self, page));
            if let Some(found) = &mut self.table.found {
                found.table.shift(axis, i, to);
            }
            self.recount();
        }
        cx.notify();
    }

    /// 囲み終えた範囲を背景で読む
    pub(super) fn end_table(&mut self, cx: &mut Context<Self>) {
        let Some((page, area)) = self.table.frame else { return };
        if (area[2] - area[0]).min(area[3] - area[1]) < SMALL {
            self.table.frame = None;
            return;
        }
        let (path, edits) = (self.path.clone(), self.edits.get(&page).cloned());
        self.table.reading = Some(cx.spawn(async move |this, cx| {
            let load = async move {
                itosiki_core::engine::run(move |e| {
                    let glyphs = view_of(e, &path, edits.as_ref(), page)?.letters()?;
                    // 線を読めなくても、文字の空きで分けられる
                    let lines = e.lines(&path, page).unwrap_or_default();
                    Ok(Table::read(area, &lines, &glyphs))
                })
            };
            let table = cx.background_executor().spawn(load).await;
            let _ = this.update(cx, |this, cx| {
                (this.table.frame, this.table.reading) = (None, None);
                match table {
                    Ok(table) if table.is_blank() => {
                        cx.emit(Ask::Say("囲んだ中に、読める文字がありません（スキャンした絵の文字は読めません）".into()));
                    }
                    Ok(table) => this.table.found = Some(Found::new(page, table)),
                    Err(e) => cx.emit(Ask::Say(format!("表を読めませんでした: {e}").into())),
                }
                cx.notify();
            });
        }));
    }

    fn recount(&mut self) {
        if let Some(found) = &mut self.table.found {
            found.cells = found.table.cells();
        }
    }

    fn add_border(&mut self, axis: Axis, cx: &mut Context<Self>) {
        let adding = (self.table.adding != Some(axis)).then_some(axis);
        (self.table.adding, self.table.aim, self.table.held) = (adding, None, None);
        cx.notify();
    }

    pub(super) fn remove_border(&mut self, cx: &mut Context<Self>) {
        if let Some(((axis, i), found)) = self.table.held.take().zip(self.table.found.as_mut()) {
            found.table.remove(axis, i);
            self.table.over = None;
            self.recount();
            cx.notify();
        }
    }

    pub(super) fn copy_table(&mut self, cx: &mut Context<Self>) {
        let Some(found) = &self.table.found else {
            return cx.emit(Ask::Say("先に、表をドラッグで囲んでください".into()));
        };
        let size = found.table.size();
        crate::clipboard::write_table(sheet::tabs(&found.cells, size), &sheet::html(&found.cells, size), cx);
        cx.emit(Ask::Say(format!("{}行×{}列をコピーしました。Excelに貼り付けられます", size.0, size.1).into()));
    }

    /// Excelの無いPCでも作れるよう、自分でxlsxを書く
    fn save_table(&mut self, cx: &mut Context<Self>) {
        let Some(found) = &self.table.found else { return };
        let book = match sheet::xlsx("表", &found.cells, found.table.size()) {
            Ok(book) => book,
            Err(e) => return cx.emit(Ask::Say(format!("Excelのファイルを作れませんでした: {e}").into())),
        };
        let stem = self.path.file_stem().unwrap_or_default().to_string_lossy();
        let name = format!("{stem}_表_P{}.xlsx", found.page + 1);
        let documents = std::env::var_os("USERPROFILE").map(|home| PathBuf::from(home).join("Documents")).filter(|d| d.is_dir());
        let dir = documents.or_else(|| Some(self.path.parent()?.to_owned())).unwrap_or_default();
        let picked = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn(async move |this, cx| {
            let mut out = match picked.await {
                Ok(Ok(Some(out))) => out,
                Ok(Ok(None)) => return,
                // 選ぶ画面を出せないとき
                _ => dir.join(name),
            };
            let named = out.extension().is_some_and(|e| e.eq_ignore_ascii_case("xlsx"));
            if !named {
                out.as_mut_os_string().push(".xlsx");
            }
            let write = async move {
                // 付け足した名前は、置き換えてよいか確かめていない
                let mut file = std::fs::OpenOptions::new();
                file.write(true);
                let mut file = if named { file.create(true).truncate(true) } else { file.create_new(true) }.open(&out)?;
                std::io::Write::write_all(&mut file, &book)?;
                std::io::Result::Ok(out)
            };
            let saved = cx.background_executor().spawn(write).await;
            let _ = this.update(cx, |_, cx| {
                cx.emit(Ask::Say(match saved {
                    Ok(out) => format!("保存しました: {}", out.display()).into(),
                    Err(e) => format!("保存できませんでした。Excelで開いているファイルなら、閉じてからやり直してください: {e}").into(),
                }));
            });
        })
        .detach();
    }

    pub(super) fn paint_table(&self, corner: Point<f32>, window: &mut Window) {
        let shown = self.visible();
        let color = Hsla::from(rgb(theme::ACCENT));
        let s = self.scale();
        let area = |page: usize, [l, t, r, b]: [f32; 4]| {
            Bounds { origin: corner + self.place(page).origin + point(l * s, t * s), size: size((r - l) * s, (b - t) * s) }
        };
        let frame = |b: Bounds<f32>, width: f32| outline(b.dilate(width / 2.).map(px), color, BorderStyle::Solid).border_widths(px(width));
        if let Some((page, a)) = self.table.frame.filter(|(page, _)| shown.contains(page)) {
            window.paint_quad(fill(area(page, a).map(px), color.opacity(0.08)));
            window.paint_quad(frame(area(page, a), 2.));
        }
        let Some(Found { page, table, cells }) = self.table.found.as_ref().filter(|f| shown.contains(&f.page)) else { return };
        let (rows, columns) = (table.borders(Axis::Row), table.borders(Axis::Column));
        window.paint_quad(fill(area(*page, table.area()).map(px), color.opacity(0.08)));
        for c in cells {
            window.paint_quad(frame(area(*page, [columns[c.column], rows[c.row], columns[c.column + c.columns], rows[c.row + c.rows]]), 1.5));
        }
        window.paint_quad(frame(area(*page, table.area()), 3.));
        let mut line = |axis: Axis, at: f32, width: f32, color: u32| {
            let [l, t, r, b] = table.area();
            let line = if axis == Axis::Column { [at, t, at, b] } else { [l, at, r, at] };
            window.paint_quad(fill(area(*page, line).dilate(width / 2.).map(px), rgb(color)));
        };
        let at = |(axis, i): Border| if axis == Axis::Column { columns[i] } else { rows[i] };
        if let Some(over) = self.table.over {
            line(over.0, at(over), 4., theme::ACCENT);
        }
        if let Some(held) = self.table.held {
            line(held.0, at(held), 4., theme::BRAND);
        }
        if let Some((axis, aim)) = self.table.adding.zip(self.table.aim) {
            line(axis, aim, 3., theme::BRAND);
        }
    }

    /// 表をコピーする間だけ出る帯
    pub(super) fn table_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        if !self.table.on {
            return None;
        }
        let bar = theme::pill().gap(px(6.)).px(px(8.));
        let bar = match &self.table.found {
            None => bar.child(theme::label(if self.table.reading.is_some() { "読んでいます…" } else { "表をドラッグで囲む" })),
            Some(found) => {
                let (rows, columns) = found.table.size();
                let add = |id: &'static str, text: &'static str, axis: Axis| {
                    theme::pressed(button(id, text), self.table.adding == Some(axis))
                        .tooltip(tip("押してから、表の中の分けたい所をクリック。違う線はドラッグで動かせる"))
                        .on_click(cx.listener(move |this, _, _, cx| this.add_border(axis, cx)))
                };
                bar.child(theme::label(format!("{rows}行×{columns}列")))
                    .child(add("table-column", "縦線を足す", Axis::Column))
                    .child(add("table-row", "横線を足す", Axis::Row))
                    .children(self.table.held.map(|_| {
                        button("table-remove", "線を消す")
                            .tooltip(tip("選んだ区切りを消して、両側をつなぐ (Delete)"))
                            .on_click(cx.listener(|this, _, _, cx| this.remove_border(cx)))
                    }))
                    .child(
                        button("table-save", "Excelに保存")
                            .tooltip(tip("Excelのファイル（.xlsx）を作る"))
                            .on_click(cx.listener(|this, _, _, cx| this.save_table(cx))),
                    )
                    .child(
                        theme::primary(button("table-copy", "コピー"))
                            .tooltip(tip("Excelに貼り付けられる形でコピー (Ctrl+C)"))
                            .on_click(cx.listener(|this, _, _, cx| this.copy_table(cx))),
                    )
            }
        };
        Some(bar.child(
            theme::icon_button("table-close", crate::icons::Icon::Close)
                .tooltip(tip("表のコピーを終わる (T)"))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_table(cx))),
        ))
    }
}
