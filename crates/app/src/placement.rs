//! 画面を開く場所と大きさ。前に閉じた時と同じにする。

use gpui::*;
use itosiki_core::places::{self, Frame};

const SIZE: Size<Pixels> = size(px(1440.), px(900.));
pub const SMALLEST: Size<Pixels> = size(px(760.), px(480.));

/// `frame`に近い、`screens`のどれかに収まる場所。その画面の番号を付けて返す。前の画面がもう無ければ`None`
fn fit(frame: &Frame, screens: &[Bounds<Pixels>]) -> Option<(usize, Bounds<Pixels>)> {
    let [x, y, width, height] = frame.bounds.map(px);
    let middle = point(x + width / 2., y + height / 2.);
    let i = screens.iter().position(|s| s.contains(&middle))?;
    let screen = screens[i];
    let size = size(width.max(SMALLEST.width), height.max(SMALLEST.height)).min(&screen.size);
    let within = |at: Pixels, from: Pixels, room: Pixels| at.min(from + room).max(from);
    let origin = point(
        within(x, screen.left(), screen.size.width - size.width),
        within(y, screen.top(), screen.size.height - size.height),
    );
    Some((i, Bounds::new(origin, size)))
}

/// 開く画面と場所
pub fn choose(cx: &App) -> (Option<DisplayId>, WindowBounds) {
    let displays = cx.displays();
    let screens: Vec<_> = displays.iter().map(|d| d.visible_bounds()).collect();
    if let Some(frame) = places::frame()
        && let Some((i, bounds)) = fit(&frame, &screens)
    {
        let bounds = if frame.maximized { WindowBounds::Maximized(bounds) } else { WindowBounds::Windowed(bounds) };
        return (Some(displays[i].id()), bounds);
    }
    let room = cx.primary_display().map_or(SIZE, |d| d.visible_bounds().size);
    (None, WindowBounds::Windowed(Bounds::centered(None, SIZE.min(&room), cx)))
}

/// 閉じる前に呼ぶ。残せなくても、次に標準の場所で開くだけなので知らせない
pub fn keep(window: &Window) {
    let (WindowBounds::Windowed(b) | WindowBounds::Maximized(b) | WindowBounds::Fullscreen(b)) = window.window_bounds();
    let bounds = [b.origin.x, b.origin.y, b.size.width, b.size.height].map(f32::from);
    let _ = places::note_frame(&Frame { bounds, maximized: window.is_maximized() });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn area(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
    }

    fn fitted(bounds: [f32; 4]) -> Option<(usize, Bounds<Pixels>)> {
        let screens = [area(0., 0., 1920., 1040.), area(-1280., 0., 1280., 720.)];
        fit(&Frame { bounds, maximized: false }, &screens)
    }

    #[test]
    fn reopens_where_it_was_but_always_on_a_screen() {
        assert_eq!(fitted([100., 50., 1200., 800.]), Some((0, area(100., 50., 1200., 800.))));
        assert_eq!(fitted([-1200., 10., 900., 600.]), Some((1, area(-1200., 10., 900., 600.))));
        // はみ出した分は戻し、大きすぎれば画面に合わせる
        assert_eq!(fitted([1000., 500., 1200., 800.]), Some((0, area(720., 240., 1200., 800.))));
        assert_eq!(fitted([-1300., -40., 1300., 800.]), Some((1, area(-1280., 0., 1280., 720.))));
        // 外した画面にあった
        assert_eq!(fitted([4000., 0., 1200., 800.]), None);
        assert_eq!(fitted([f32::NAN, 0., 1200., 800.]), None);
    }
}
