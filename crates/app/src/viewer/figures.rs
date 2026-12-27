//! 閲覧の画像の選択とコピー、右クリックのメニュー。

use super::links::view_of;
use super::*;
use crate::menu::{Items, Menu};
use itosiki_core::document::Figure;
use itosiki_core::links::Target as To;

/// ページのこれ以上の割合を占める画像は、スキャンした紙や背景とみて、押しただけでは選ばない
const SHEET: f32 = 0.9;

impl Viewer {
    /// `p`にある一番手前の画像。`all`なら、ページいっぱいの画像も含む
    fn figure_at(&self, p: Point<f32>, all: bool) -> Option<(usize, Figure)> {
        let (page, at) = self.on_page(p)?;
        let info = &self.pages[page];
        let small = |f: &&Figure| {
            let [left, top, right, bottom] = f.area;
            (right - left) * (bottom - top) < info.width * info.height * SHEET
        };
        let on: Vec<&Figure> = self.links.read.get(&page)?.figures.iter().filter(|f| f.holds(at.x, at.y)).collect();
        let found = on.iter().copied().rfind(small).or(on.last().copied().filter(|_| all))?;
        Some((page, found.clone()))
    }

    /// 押した所の画像を選ぶ
    pub(super) fn pick_figure(&mut self, p: Point<f32>, cx: &mut Context<Self>) {
        self.figure = self.figure_at(p, false);
        cx.notify();
    }

    /// 見えているとおりの画像を、元の細かさでクリップボードへ
    pub(super) fn copy_figure(&self, (page, figure): (usize, Figure), cx: &mut Context<Self>) {
        let (path, edits) = (self.path.clone(), self.edits.get(&page).cloned());
        cx.spawn(async move |this, cx| {
            let png = cx.background_executor().spawn(async move {
                itosiki_core::engine::run(move |e| view_of(e, &path, edits.as_ref(), page)?.picture(&figure))
            });
            let png = png.await;
            let _ = this.update(cx, |_, cx| {
                let text = match png {
                    Ok(png) => {
                        cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, png)));
                        "画像をコピーしました".into()
                    }
                    Err(e) => format!("画像をコピーできませんでした: {e}").into(),
                };
                cx.emit(Ask::Say(text));
            });
        })
        .detach();
    }

    pub(super) fn paint_figure(&self, page: usize, place: Bounds<f32>, corner: Point<f32>, window: &mut Window) {
        let Some((_, figure)) = self.figure.as_ref().filter(|(p, _)| *p == page) else { return };
        let a = figure.area.map(|v| v * self.scale());
        let area = Bounds { origin: corner + place.origin + point(a[0], a[1]), size: size(a[2] - a[0], a[3] - a[1]) }.map(px);
        let color = Hsla::from(rgb(theme::ACCENT));
        window.paint_quad(fill(area, color.opacity(0.12)));
        window.paint_quad(outline(area.dilate(px(2.)), color, BorderStyle::Solid).border_widths(px(2.)));
    }

    // ------------------------------------------------------------ メニュー

    pub(super) fn open_menu(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        if self.drag.is_some() {
            return;
        }
        let p = self.local(event.position);
        self.hover(None, cx);
        self.peek_at(None, cx);
        // キーでの操作も、押したページが相手になるようにする
        if let Some((page, _)) = self.on_page(p) {
            self.turned(page, cx);
        }
        let me = cx.entity();
        let mut items = Items::default();
        if self.has_pick() {
            items.key("コピー", "Ctrl+C", "ctrl-c");
            items.key("選んだ文字を検索", "Ctrl+F", "ctrl-f");
        }
        items.part();
        if let Some(link) = self.link_at(p) {
            let mut open = |text, keys, modifiers: Modifiers| {
                let me = me.clone();
                items.add(text, keys, move |_, cx| me.update(cx, |this, cx| this.open_link(link, modifiers, cx)));
            };
            let (control, shift) = (Modifiers::control(), Modifiers::shift());
            match self.link(link).map(|l| l.to.clone()) {
                Some(To::Uri(uri)) => {
                    open("リンクを開く", "Ctrl+クリック", control);
                    items.add("リンクのアドレスをコピー", "", |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(uri)));
                }
                Some(To::Page { .. }) => {
                    open("行き先へ移動", "Ctrl+クリック", control);
                    open("行き先を隣に並べる", "Shift+クリック", shift);
                    open("行き先を別のタブで開く", "Ctrl+Shift+クリック", Modifiers { shift: true, ..control });
                }
                None => {}
            }
        }
        items.part();
        self.figure = self.figure_at(p, false).filter(|_| !self.has_pick() && !self.on_text(p));
        if let Some(found) = self.figure_at(p, !self.has_pick()) {
            let me = me.clone();
            let keys = if self.figure.is_some() { "Ctrl+C" } else { "" };
            items.add("画像をコピー", keys, move |_, cx| me.update(cx, |this, cx| this.copy_figure(found, cx)));
        }
        items.part();
        items.key("ページの文字を全部選ぶ", "Ctrl+A", "ctrl-a");
        items.key("シェルフへ入れる", "S", "s");
        items.key("しおりを付ける", "Ctrl+D", "ctrl-d");
        items.part();
        items.key(if self.table.on { "表のコピーを終わる" } else { "表をExcel用にコピー" }, "T", "t");
        items.key(if self.ruler.on { "定規をしまう" } else { "定規で長さを測る" }, "L", "l");
        items.key("右に回す", "Ctrl+R", "ctrl-r");
        items.key("左右に分ける・戻す", "Ctrl+\\", "ctrl-\\");
        items.key("印刷", "Ctrl+P", "ctrl-p");
        let menu = Menu::open(event.position, items, &self.focus, window, cx);
        cx.subscribe(&menu, |this, menu, _: &DismissEvent, cx| {
            // 別の所の右クリックで閉じたときは、もう次のメニューになっている
            this.menu.take_if(|m| *m == menu);
            cx.notify();
        })
        .detach();
        self.menu = Some(menu);
        cx.notify();
    }
}
