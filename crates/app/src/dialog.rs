//! 文字などを入力する小窓。

use crate::editor::{Drag, Editor, Item, Tool, parse_size, round2};
use crate::tab::Ask;
use crate::text_input::{InputEvent, TextInput};
use crate::theme;
use gpui::{prelude::*, *};
use itosiki_core::edit::{Text, TextEdit};
use itosiki_core::ruler;

pub const COLORS: [(&str, &str); 3] = [("#000000", "黒"), ("#d92d20", "赤"), ("#1d4ed8", "青")];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    AddText { at: Point<f32> },
    /// 置いた文字を直す
    Text(usize),
    /// 元からある文字を直す
    Run(usize),
    NewGroup,
    RenameGroup(usize),
    /// 選んだ線（紙の上の長さはpt）の、実際の長さ
    Length { points: f64 },
    Scale,
}

pub struct Dialog {
    kind: Kind,
    text: Entity<TextInput>,
    size: Entity<TextInput>,
    /// None は「元の色」
    color: Option<String>,
    bg: bool,
    /// 縮尺を全部のページに使う
    all: bool,
    _subscriptions: [Subscription; 2],
}

impl Editor {
    pub fn open_dialog(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        let look = &self.look;
        let (mut text, mut size, mut color, mut bg) = (String::new(), look.size, Some(look.color.clone()), look.bg);
        let mut hint = String::new();
        match kind {
            Kind::AddText { .. } => hint = "例：寸法は参考値".into(),
            Kind::Text(i) => {
                let t = &self.state.texts[i];
                (text, size, bg) = (t.text.clone(), t.size, t.bg);
                color = Some(t.color.clone().unwrap_or_else(|| "#000000".into()));
            }
            Kind::Run(i) => {
                let run = &self.page_runs()[i];
                let edit = self.edit_of(run).map(|k| &self.state.edits[k]);
                text = edit.map_or(&run.text, |e| &e.text).clone();
                size = edit.and_then(|e| e.size).unwrap_or(round2(run.size));
                color = edit.and_then(|e| e.color.clone());
            }
            Kind::NewGroup => {
                let used = |name: &String| self.state.groups.iter().any(|g| &g.name == name);
                text = (self.state.groups.len() + 1..).map(|n| format!("レイヤー{n}")).find(|name| !used(name)).unwrap_or_default();
            }
            Kind::RenameGroup(i) => text = self.state.groups[i].name.clone(),
            Kind::Length { points } => hint = format!("今は {} mm", self.real_length(points)),
            Kind::Scale => hint = format!("今は {}", ruler::scale_name(self.state.scale(self.page))),
        }
        let multiline = matches!(kind, Kind::AddText { .. } | Kind::Text(_));
        let text = cx.new(|cx| TextInput::new(&text, hint, multiline, cx));
        let size = cx.new(|cx| TextInput::new(&size.to_string(), "", false, cx));
        let subscriptions = [&text, &size].map(|input| {
            cx.subscribe_in(input, window, |this, _, event, window, cx| match event {
                InputEvent::Changed | InputEvent::Previous => {}
                InputEvent::Confirm => this.confirm_dialog(window, cx),
                InputEvent::Cancel => this.close_dialog(window, cx),
            })
        });
        text.focus_handle(cx).focus(window, cx);
        // 押した瞬間に開いたとき、外側の画面にフォーカスを取り返させない
        window.prevent_default();
        (self.hovered, self.space) = (None, false);
        self.dialog = Some(Dialog { kind, text, size, color, bg, all: false, _subscriptions: subscriptions });
        cx.notify();
    }

    /// 小窓を開いていれば、その入力欄
    pub fn typing(&self, cx: &App) -> Option<FocusHandle> {
        self.dialog.as_ref().map(|dialog| dialog.text.focus_handle(cx))
    }

    /// 選んだ線の実際の長さを尋ねる
    pub fn ask_length(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.measured() {
            Some(points) => self.open_dialog(Kind::Length { points }, window, cx),
            None => cx.emit(Ask::Say("長さの分かっている線を選んでください".into())),
        }
    }

    fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn confirm_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.dialog.take() else { return };
        self.close_dialog(window, cx);
        let text = dialog.text.read(cx).text().trim_end().to_owned();
        let size = parse_size(dialog.size.read(cx).text());
        match dialog.kind {
            Kind::AddText { .. } | Kind::Text(_) => {
                let size = size.unwrap_or(self.look.size);
                let item = |x, y, page| Text { page, x, y, text, size, color: dialog.color, bg: dialog.bg };
                match dialog.kind {
                    Kind::Text(i) => {
                        let old = &self.state.texts[i];
                        let item = item(old.x, old.y, old.page);
                        self.put_text(Some(i), item, cx);
                    }
                    Kind::AddText { at } => {
                        let item = item(at.x, at.y, self.page);
                        self.put_text(None, item, cx);
                    }
                    _ => {}
                }
            }
            Kind::Run(i) => self.edit_run(i, text, size, dialog.color, cx),
            Kind::NewGroup if !text.trim().is_empty() => self.add_group(text.trim(), cx),
            Kind::RenameGroup(i) if !text.trim().is_empty() => self.rename_group(i, text.trim(), cx),
            Kind::NewGroup | Kind::RenameGroup(_) => {}
            Kind::Length { .. } | Kind::Scale if text.trim().is_empty() => {}
            Kind::Length { points } => match ruler::parse_length(&text) {
                Some(length) => self.set_length(points, length, dialog.all, cx),
                None => cx.emit(Ask::Say("長さを読めませんでした。1200 や 1.2m のように入れてください".into())),
            },
            Kind::Scale => match ruler::parse_scale(&text) {
                Some(scale) => self.set_scale(scale, dialog.all, cx),
                None => cx.emit(Ask::Say("縮尺を読めませんでした。1:50 や 2:1 のように入れてください".into())),
            },
        }
    }

    /// 元からある文字を書き換える。元と同じ大きさ・色は記録せず、元の書き方を引き継ぐ
    fn edit_run(&mut self, i: usize, text: String, size: Option<f32>, color: Option<String>, cx: &mut Context<Self>) {
        let Some(run) = self.page_runs().get(i) else { return };
        let text = text.lines().map(str::trim).collect::<Vec<_>>().join(" ");
        let size = size.filter(|v| (v - run.size).abs() > 0.01);
        let changed = text != run.text || size.is_some() || color.is_some();
        let edit = TextEdit { page: self.page, x: run.origin.x, y: run.origin.y, old: run.text.clone(), text, size, color };
        let before = self.edit_of(run);
        if before.is_none() && !changed {
            return;
        }
        self.remember();
        if let Some(k) = before {
            self.state.edits.remove(k);
        }
        if changed {
            self.state.edits.push(edit);
        }
        self.changed(cx);
        // 直した結果はプレビューで見せる
        if !self.preview_on {
            self.toggle_preview(cx);
        }
    }

    pub fn dialog_view(&self, dialog: &Dialog, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (title, hint) = match dialog.kind {
            Kind::AddText { .. } | Kind::Text(_) => ("追加する文字", "Enterで改行、Ctrl+Enterで確定"),
            Kind::Run(_) => ("元の文字を直す", "Enterで確定。空にすると文字だけを消します"),
            Kind::NewGroup => ("追加するレイヤーの名前", "Enterで確定"),
            Kind::RenameGroup(_) => ("レイヤーの名前を変更", "Enterで確定"),
            Kind::Length { .. } => ("この線の実際の長さ", "単位が無ければmm。1.2m や 30cm も可"),
            Kind::Scale => ("縮尺", "1:50 や 2:1 の形。1:1 は紙の実寸"),
        };
        let ruler = matches!(dialog.kind, Kind::Length { .. } | Kind::Scale);
        let multiline = matches!(dialog.kind, Kind::AddText { .. } | Kind::Text(_));
        let run = matches!(dialog.kind, Kind::Run(_));
        let step = |id, text, by: f32| {
            theme::button(id, text).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(dialog) = &this.dialog {
                    dialog.size.update(cx, |input, cx| {
                        let size = parse_size(input.text()).unwrap_or(10.);
                        input.set_text(&parse_size(&(size + by).to_string()).unwrap_or(size).to_string(), cx);
                    });
                }
            }))
        };
        let colors = run.then_some((None, "元の色")).into_iter().chain(COLORS.map(|(c, name)| (Some(c), name)));
        let look = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(theme::label("大きさ"))
            .child(step("smaller", "－", -0.5))
            .child(theme::input_box(&dialog.size).w(px(60.)))
            .child(step("larger", "＋", 0.5))
            .child(div().w(px(6.)))
            .children(colors.map(|(color, name)| {
                let on = dialog.color.as_deref() == color;
                theme::pressed(theme::button(name, name), on).on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(dialog) = &mut this.dialog {
                        dialog.color = color.map(Into::into);
                    }
                    cx.notify();
                }))
            }))
            .when(multiline, |d| {
                d.child(theme::button("dialog-bg", "白背景").gap(px(6.)).child(theme::check(dialog.bg)).on_click(cx.listener(
                    |this, _, _, cx| {
                        if let Some(dialog) = &mut this.dialog {
                            dialog.bg = !dialog.bg;
                        }
                        cx.notify();
                    },
                )))
            });
        let buttons = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(theme::label(hint).flex_1())
            .child(theme::button("cancel", "キャンセル").on_click(cx.listener(|this, _, window, cx| this.close_dialog(window, cx))))
            .child(
                theme::primary(theme::button("ok", "OK"))
                    .on_click(cx.listener(|this, _, window, cx| this.confirm_dialog(window, cx))),
            );
        let panel = div()
            .w(px(480.))
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .rounded(px(10.))
            .bg(rgb(theme::PANEL))
            .shadow_lg()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(theme::input_box(&dialog.text).when(multiline, |d| d.h(px(110.)).overflow_hidden()))
            .when(multiline || run, |d| d.child(look))
            .when(ruler, |d| {
                let all = theme::button("dialog-all", "全部のページに使う").gap(px(6.)).child(theme::check(dialog.all));
                d.child(div().flex().child(all.on_click(cx.listener(|this, _, _, cx| {
                    if let Some(dialog) = &mut this.dialog {
                        dialog.all = !dialog.all;
                    }
                    cx.notify();
                }))))
            })
            .child(buttons);
        div()
            .id("dialog")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(black().opacity(0.3))
            .occlude()
            // 外側を押しても入力欄から離れない
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .child(panel)
    }

    /// 選んでいる物や、指している物の説明
    pub fn describe(&self) -> Option<SharedString> {
        // 測っている最中や、置いた物の大きさは、実物の長さで出す
        let mm = |points: f32| self.real_length(points.into());
        let scale = match self.state.scale(self.page) {
            1. => "紙の実寸".into(),
            scale => ruler::scale_name(scale),
        };
        if let (Some(Drag::New { from, to, .. }), Tool::Length) = (&self.drag, self.tool) {
            return Some(format!("長さ {} mm（{scale}）", mm((to.x - from.x).hypot(to.y - from.y))).into());
        }
        let item = self.hovered.or(self.selected)?;
        match item {
            Item::Run(i) => {
                let run = self.page_runs().get(i)?;
                let edit = &self.state.edits[self.edit_of(run)?];
                let new = if edit.text.is_empty() { "（消す）" } else { &edit.text };
                Some(format!("{} → {new}", run.text).into())
            }
            Item::Region(i) => {
                let r = &self.state.regions[i];
                let mode = crate::toolbar::tool_name(Tool::Region(r.mode));
                Some(format!("{} / {mode}", r.group.as_deref().unwrap_or("レイヤーなし")).into())
            }
            Item::Image(_) => {
                Some("画像: ドラッグで移動 / 角をドラッグで大きさを変える / Esc で選択を外す".into())
            }
            Item::Line(_) | Item::Dim(_) | Item::Arrow(_) => {
                let length = self.real_length(self.line_of(item)?.length());
                let more = if self.tool == Tool::Length { " / ダブルクリックで実際の長さを入れると縮尺が決まります" } else { "" };
                Some(format!("長さ {length} mm（{scale}）{more}").into())
            }
            Item::Box(_) if self.picked().len() > 1 => {
                Some(format!("{}個の図形を選んでいます / 上のボタンで1つの形にできます", self.picked().len()).into())
            }
            Item::Box(i) => {
                let b = &self.state.boxes[i];
                let others = self.state.boxes.iter().filter(|b| b.page == self.page).count() > 1;
                let more = if others && self.selected.is_some() { " / Shift+クリックで一緒に選ぶと、合体やくり抜きができます" } else { "" };
                let (width, height) = (mm((b.x1 - b.x0).abs()), mm((b.y1 - b.y0).abs()));
                Some(match b.round {
                    true if width == height => format!("円 直径 {width} mm（{scale}）{more}").into(),
                    _ => format!("横 {width} × 縦 {height} mm（{scale}）{more}").into(),
                })
            }
            Item::Text(_) => None,
        }
    }
}
