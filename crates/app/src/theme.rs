//! 色と、どの画面でも使う部品。

use crate::icons::Icon;
use crate::text_input::TextInput;
use gpui::{black, div, linear_color_stop, linear_gradient, prelude::*, px, rgb, svg, AnyView, App, Div, Entity, Hsla, SharedString, Stateful, Window};

pub const DESK: u32 = 0xeeeef2;
pub const PANEL: u32 = 0xffffff;
pub const LINE: u32 = 0xe3e4ea;
pub const INK: u32 = 0x1d2129;
pub const MUTED: u32 = 0x6b7280;
/// 主役の色。PDFの赤
pub const BRAND: u32 = 0xe2483d;
pub const TINT: u32 = 0xfdeae8;
/// 図面の上で選んでいる物
pub const ACCENT: u32 = 0x2f6fed;
pub const WARN: u32 = 0xb42318;
pub const DONE: u32 = 0xd97706;
/// マクロの文章の説明
pub const NOTE: u32 = 0x2e7d4f;

/// 中央の本文と右の一覧の角の丸み
pub const ROUND: f32 = 12.;

/// レイヤーやファイルを見分ける色
pub const PALETTE: [&str; 8] = ["#e5484d", "#2f6fed", "#2e9e5b", "#d97706", "#8e4ec6", "#0891b2", "#db2777", "#65a30d"];

pub const FONT: &str = if cfg!(windows) { "Yu Gothic UI" } else { "Noto Sans CJK JP" };

/// `#rrggbb` を色にする。読めなければ黒
pub fn color(text: &str) -> Hsla {
    let hex = text.trim_start_matches('#');
    rgb(u32::from_str_radix(hex, 16).ok().filter(|_| hex.len() == 6).unwrap_or(0)).into()
}

/// 画面全体の土台
pub fn root() -> Div {
    div().size_full().flex().bg(linear_gradient(135., linear_color_stop(rgb(0xf8dcd8), 0.), linear_color_stop(rgb(0xdfe0f5), 1.))).text_color(rgb(INK)).font_family(FONT).text_size(px(13.)).line_height(px(20.))
}

pub fn header() -> Div {
    div().flex().flex_wrap().items_center().gap(px(6.)).px(px(10.)).py(px(6.)).bg(rgb(PANEL)).border_b_1().border_color(rgb(LINE))
}

pub fn footer() -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(14.))
        .px(px(12.))
        .py(px(4.))
        .bg(rgb(PANEL))
        .border_t_1()
        .border_color(rgb(LINE))
        .text_size(px(12.))
        .text_color(rgb(MUTED))
}

/// ツールバーの区切り
pub fn group() -> Div {
    div().flex().items_center().gap(px(2.)).pr(px(6.)).border_r_1().border_color(rgb(LINE))
}

pub fn label(text: impl Into<SharedString>) -> Div {
    div().text_size(px(12.)).text_color(rgb(MUTED)).child(text.into())
}

pub fn button(id: impl Into<gpui::ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .flex_none()
        .h(px(30.))
        .px(px(9.))
        .gap(px(5.))
        .rounded(px(8.))
        .border_1()
        .border_color(gpui::transparent_black())
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(|s| s.bg(black().opacity(0.06)))
        .active(|s| s.bg(black().opacity(0.1)))
        .when(!text.is_empty(), |b| b.child(text))
}

/// 絵だけのボタン
pub fn icon_button(id: impl Into<gpui::ElementId>, icon: Icon) -> Stateful<Div> {
    button(id, "").w(px(30.)).px(px(0.)).child(glyph(icon, 17.))
}

/// 周りの文字と同じ色の絵
pub fn glyph(icon: Icon, size: f32) -> impl IntoElement {
    Glyph { icon, size }
}

#[derive(IntoElement)]
struct Glyph {
    icon: Icon,
    size: f32,
}

impl gpui::RenderOnce for Glyph {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        svg().flex_none().size(px(self.size)).path(self.icon.path()).text_color(window.text_style().color)
    }
}

/// ボタンに添えるキーの名前
pub fn key(text: impl Into<SharedString>) -> Div {
    div().text_size(px(10.)).text_color(rgb(MUTED)).child(text.into())
}

/// 選ばれている状態
pub fn pressed(button: Stateful<Div>, on: bool) -> Stateful<Div> {
    button.when(on, |b| b.bg(rgb(TINT)).text_color(rgb(BRAND)).hover(|s| s.bg(rgb(TINT))))
}

/// 今は押せない状態。載せても押しても変わらない
pub fn unusable(button: Stateful<Div>, off: bool) -> Stateful<Div> {
    button.when(off, |b| b.opacity(0.4).cursor_default().hover(|s| s).active(|s| s))
}

pub fn primary(button: Stateful<Div>) -> Stateful<Div> {
    button
        .bg(rgb(BRAND))
        .text_color(rgb(PANEL))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .hover(|s| s.bg(rgb(0xcf3a30)))
}

/// 本文の上に浮かぶ小さな帯
pub fn pill() -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(2.))
        .p(px(4.))
        .rounded(px(14.))
        .bg(rgb(PANEL))
        .border_1()
        .border_color(rgb(LINE))
        .shadow_lg()
        .occlude()
}

pub fn input_box(input: &Entity<TextInput>) -> Div {
    div().h(px(30.)).px(px(8.)).py(px(4.)).rounded(px(8.)).border_1().border_color(rgb(LINE)).bg(rgb(PANEL)).child(input.clone())
}

/// チェックの付く四角
pub fn check(on: bool) -> Div {
    div()
        .size(px(14.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .border_1()
        .border_color(rgb(if on { BRAND } else { MUTED }))
        .bg(rgb(if on { BRAND } else { PANEL }))
        .text_color(rgb(PANEL))
        .text_size(px(11.))
        .line_height(px(12.))
        .when(on, |d| d.child("✓"))
}

struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(5.))
            .bg(rgb(INK))
            .text_color(rgb(PANEL))
            .font_family(FONT)
            .text_size(px(12.))
            .child(self.0.clone())
    }
}

/// 一覧の`at`番目の行の、窓の中での高さ。これから見える所まで送る行は、その端
pub fn row_middle(list: &gpui::UniformListScrollHandle, at: usize, row: f32) -> gpui::Pixels {
    let base = &list.0.borrow().base_handle;
    let (room, half) = (base.bounds(), px(row / 2.));
    let y = room.top() + base.offset().y + px(row) * at as f32 + half;
    y.min(room.bottom() - half).max(room.top() + half)
}

pub fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let text = text.into();
    move |_, cx| cx.new(|_| Tip(text.clone())).into()
}
