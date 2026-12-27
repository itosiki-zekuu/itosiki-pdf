//! 右クリックで出すメニュー。
//!
//! キーでもできる操作は、選ぶとそのキーを押したことにして、動きをそろえる。

use crate::theme;
use gpui::{prelude::*, *};

type Run = Box<dyn FnOnce(&mut Window, &mut App)>;

struct Item {
    text: SharedString,
    keys: &'static str,
    /// 上に区切りの線を引く
    parted: bool,
    run: Run,
}

/// メニューに並べる物
#[derive(Default)]
pub struct Items {
    items: Vec<Item>,
    part: bool,
}

impl Items {
    /// `keys`は横に添える、同じことをする操作
    pub fn add(&mut self, text: impl Into<SharedString>, keys: &'static str, run: impl FnOnce(&mut Window, &mut App) + 'static) {
        let parted = std::mem::take(&mut self.part) && !self.items.is_empty();
        self.items.push(Item { text: text.into(), keys, parted, run: Box::new(run) });
    }

    /// キー`stroke`（gpuiの書き方）と同じ動き
    pub fn key(&mut self, text: impl Into<SharedString>, keys: &'static str, stroke: &'static str) {
        self.add(text, keys, move |window, cx| {
            if let Ok(stroke) = Keystroke::parse(stroke) {
                window.dispatch_keystroke(stroke, cx);
            }
        });
    }

    /// 次に加える物の上に、区切りの線を引く
    pub fn part(&mut self) {
        self.part = true;
    }
}

pub struct Menu {
    at: Point<Pixels>,
    items: Vec<Item>,
    /// 矢印キーかカーソルで指している物
    on: Option<usize>,
    focus: FocusHandle,
    /// 閉じたら操作を返す所
    back: FocusHandle,
}

impl EventEmitter<DismissEvent> for Menu {}

impl Menu {
    pub fn open(at: Point<Pixels>, items: Items, back: &FocusHandle, window: &mut Window, cx: &mut App) -> Entity<Self> {
        let menu = cx.new(|cx| Self { at, items: items.items, on: None, focus: cx.focus_handle(), back: back.clone() });
        menu.read(cx).focus.clone().focus(window, cx);
        // 押した所の枠に、操作を取り返されないようにする
        window.prevent_default();
        menu
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.back.focus(window, cx);
        cx.emit(DismissEvent);
    }

    fn run(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if i < self.items.len() {
            let run = self.items.swap_remove(i).run;
            self.close(window, cx);
            window.defer(cx, run);
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let count = self.items.len();
        match event.keystroke.key.as_str() {
            "down" => self.on = Some(self.on.map_or(0, |i| (i + 1) % count)),
            "up" => self.on = Some(self.on.map_or(count - 1, |i| (i + count - 1) % count)),
            "enter" | "space" => {
                if let Some(i) = self.on {
                    return self.run(i, window, cx);
                }
            }
            _ => return self.close(window, cx),
        }
        cx.notify();
    }
}

impl Render for Menu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.items.iter().enumerate().map(|(i, item)| {
            let row = div()
                .id(i)
                .h(px(30.))
                .px(px(10.))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(28.))
                .rounded(px(7.))
                .when(self.on == Some(i), |d| d.bg(black().opacity(0.06)))
                .child(item.text.clone())
                .child(theme::key(item.keys))
                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                    if this.on != Some(i) {
                        this.on = Some(i);
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| this.run(i, window, cx)));
            let line = item.parted.then(|| div().h(px(1.)).mx(px(8.)).my(px(5.)).bg(rgb(theme::LINE)));
            div().children(line).child(row)
        });
        let card = div()
            .id("menu")
            .occlude()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close(window, cx)))
            .min_w(px(210.))
            .p(px(5.))
            .rounded(px(11.))
            .bg(rgb(theme::PANEL))
            .border_1()
            .border_color(rgb(theme::LINE))
            .shadow_lg()
            .text_color(rgb(theme::INK))
            .children(rows);
        deferred(anchored().position(self.at).snap_to_window_with_margin(px(8.)).child(card)).with_priority(1)
    }
}
