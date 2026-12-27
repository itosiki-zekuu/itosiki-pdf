//! 1ページ編集の組み立て。ツールバー・状態欄・キー操作。

use crate::dialog::{COLORS, Kind};
use crate::editor::{Editor, Item, Look, Tool};
use crate::icons::Icon;
use crate::tab::Ask;
use crate::theme::{self, button, group, icon_button, label, pressed, tip};
use gpui::{prelude::*, *};
use itosiki_core::combine::How;
use itosiki_core::edit::Mode;
use itosiki_core::ruler;

/// 道具・キー・名前・説明
type Tools = &'static [(Tool, &'static str, &'static str, &'static str)];

/// 用途ごとの道具
const TOOLS: [(&str, Tools); 4] = [
    ("消す", &[
        (Tool::Region(Mode::Erase), "e", "範囲内を消す", "すっぽり囲んだ線と文字だけを消す。例：寸法の数字、注記"),
        (Tool::Region(Mode::Touch), "t", "触れた線も消す", "触れた線は、囲みの外まで丸ごと消す。例：長い寸法線"),
        (Tool::Region(Mode::White), "w", "白塗り", "白く隠すだけで、下の文字は残る。例：スキャンの汚れ"),
    ]),
    ("直す", &[(Tool::Edit, "r", "元の文字を直す", "PDFに元からある文字を押して書き換える。例：100 → 120、日付や図番の訂正")]),
    ("書き足す", &[
        (Tool::Text, "a", "文字", "押した所に、新しい文字を置く。例：注記、確認済"),
        (Tool::Box, "b", "枠線", "押すと正方形、ドラッグで好きな大きさの四角。Shiftで縦横をそろえる"),
        (Tool::Round, "c", "円", "押すと真円、ドラッグで好きな大きさの楕円。Shiftで縦横をそろえる"),
        (Tool::Triangle, "v", "三角", "押すと正三角形、ドラッグで1辺を引く。3つの頂点をつかんで形を決める。Shiftで二等辺"),
        (Tool::Arrow, "y", "矢印", "ドラッグした向きに矢印を引く。離した所が矢の先"),
        (Tool::Line, "i", "線", "ドラッグで線を引く。図面の線の端に吸い付く。Shiftで45度ごとの向き"),
    ]),
    ("測る", &[(Tool::Length, "l", "長さ", "図面の線を押すと長さが出る。ドラッグで寸法を書く。実際の長さを入れると縮尺が決まる")]),
];
const WIDTHS: [f32; 5] = [0.5, 1., 1.5, 2., 3.];

pub fn first_tool() -> Tool {
    TOOLS[0].1[0].0
}

fn all_tools() -> impl Iterator<Item = &'static (Tool, &'static str, &'static str, &'static str)> {
    TOOLS.iter().flat_map(|(_, tools)| *tools)
}

pub fn tool_name(tool: Tool) -> &'static str {
    all_tools().find(|t| t.0 == tool).map_or("", |t| t.2)
}

impl Editor {
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // 大きさを入力している間は、文字として扱う
        if self.focus.is_focused(window) {
            self.press(event, window, cx);
        }
    }

    pub fn press(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (key, m) = (event.keystroke.key.as_str(), event.keystroke.modifiers);
        if self.dialog.is_some() || !self.ready() || self.locked {
            return;
        }
        match key {
            "y" if m.control => self.redo(cx),
            "z" if m.control && m.shift => self.redo(cx),
            "z" if m.control => self.undo(cx),
            _ if m.control || m.alt || m.platform => return,
            "space" => {
                self.space = true;
                cx.notify();
            }
            "delete" | "backspace" => self.delete_selected(cx),
            "enter" if self.tool == Tool::Length => self.ask_length(window, cx),
            "pageup" => self.turn(-1, cx),
            "pagedown" => self.turn(1, cx),
            "escape" => {
                self.selected = None;
                cx.notify();
            }
            _ if event.is_held => {}
            "p" => self.toggle_preview(cx),
            key => {
                if let Some(tool) = all_tools().find(|t| t.1 == key) {
                    self.set_tool(tool.0, cx);
                } else if let Some(n) = key.parse::<usize>().ok().filter(|n| (1..=self.state.groups.len()).contains(n)) {
                    self.group = n - 1;
                    cx.notify();
                } else {
                    return;
                }
            }
        }
        cx.stop_propagation();
    }

    fn key_up(&mut self, event: &KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "space" {
            self.space = false;
            cx.notify();
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tools = TOOLS.map(|(title, tools)| {
            group().child(label(title).pr(px(2.))).children(tools.iter().map(|&(tool, key, name, help)| {
                pressed(button(name, name).child(theme::key(key.to_uppercase())), self.tool == tool)
                    .tooltip(tip(help))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_tool(tool, cx)))
            }))
        });

        let set = |change: fn(&mut Look, usize), i: usize| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, _, cx| {
                let mut look = this.look.clone();
                change(&mut look, i);
                this.set_look(look, cx);
            })
        };
        // 今の道具や選んだ物で使う設定だけを出す
        let (words, lines) = match (self.selected, self.tool) {
            (Some(Item::Text(_)), _) => (true, false),
            (Some(Item::Box(_) | Item::Arrow(_)), _) => (false, true),
            (Some(Item::Dim(_)), _) | (_, Tool::Length) => (true, true),
            (_, Tool::Text) => (true, false),
            (_, Tool::Region(_) | Tool::Edit) => (false, false),
            _ => (false, true),
        };
        let look = group()
            .when(words, |d| {
                d.child(label("文字")).child(theme::input_box(&self.size_input).id("size").w(px(48.)).tooltip(tip("文字の大きさ(pt)")))
            })
            .children(COLORS.iter().enumerate().map(|(i, (color, name))| {
                pressed(button(*name, ""), self.look.color == *color)
                    .px(px(6.))
                    .child(div().size(px(14.)).rounded(px(3.)).border_1().border_color(white()).bg(theme::color(color)))
                    .tooltip(tip(format!("文字・枠・線の色: {name}")))
                    .on_click(set(|look, i| look.color = COLORS[i].0.into(), i))
            }))
            .when(words && !lines, |d| {
                d.child(
                    button("text-bg", "白背景")
                        .gap(px(5.))
                        .child(theme::check(self.look.bg))
                        .tooltip(tip("文字の後ろを白く塗る（線の上に書くとき用）"))
                        .on_click(set(|look, _| look.bg = !look.bg, 0)),
                )
            })
            .when(lines, |d| {
                d.child(label("太さ")).children(WIDTHS.iter().enumerate().map(|(i, width)| {
                    pressed(button(("width", i), width.to_string()), self.look.width == *width)
                        .px(px(6.))
                        .tooltip(tip(format!("枠線・円・三角・線の太さ {width}pt")))
                        .on_click(set(|look, i| look.width = WIDTHS[i], i))
                }))
            });

        let ruler = group()
            .child(label("縮尺"))
            .child(
                button("scale", ruler::scale_name(self.state.scale(self.page)))
                    .tooltip(tip("紙の上の長さ：実物の長さ。1:1 は紙の実寸。押すと数字で変えられる"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.ready() && !this.locked {
                            this.open_dialog(Kind::Scale, window, cx);
                        }
                    })),
            )
            .child(
                button("length", "線の長さを入れる")
                    .map(|b| theme::unusable(b, self.measured().is_none()))
                    .tooltip(tip("選んだ線の実際の長さを入れて、縮尺を決める (Enter)"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.ready() && !this.locked {
                            this.ask_length(window, cx);
                        }
                    })),
            )
            .children(self.suggest.map(|(by, all)| {
                theme::primary(button("suggest", format!("{} にする", ruler::scale_name(by))))
                    .tooltip(tip("入れた長さに近い、よく使う縮尺に合わせる"))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_scale(by, all, cx)))
            }));

        let groups = group()
            .flex_wrap()
            .child(
                label("消す範囲のレイヤー")
                    .id("layers")
                    .tooltip(tip("消す範囲を色で分けておく仕分け。チェックを外した色の範囲は消さずに残せる。枠線や文字には関係しない")),
            )
            .children(self.state.groups.iter().enumerate().map(|(i, g)| {
                button(("group", i), "")
                    .gap(px(5.))
                    .when(self.group == i, |b| b.border_2().border_color(theme::color(&g.color)))
                    .child(
                        div()
                            .id(("group-on", i))
                            .child(theme::check(g.on))
                            .tooltip(tip("チェックを外すと、このレイヤーの範囲は消さずに残す"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.state.groups[i].on = !this.state.groups[i].on;
                                this.changed(cx);
                            })),
                    )
                    .child(div().size(px(10.)).rounded(px(5.)).bg(theme::color(&g.color)))
                    .child(g.name.clone())
                    .tooltip(tip("クリックで選ぶ（1〜9キー）。ダブルクリックで名前を変更"))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        this.group = i;
                        if event.click_count() >= 2 {
                            this.open_dialog(Kind::RenameGroup(i), window, cx);
                        }
                        cx.notify();
                    }))
            }))
            .child(
                button("group-add", "＋")
                    .tooltip(tip("レイヤーを追加"))
                    .on_click(cx.listener(|this, _, window, cx| this.open_dialog(Kind::NewGroup, window, cx))),
            );

        let merge = |id, name, how, help: &'static str| {
            button(id, name).tooltip(tip(help)).on_click(cx.listener(move |this, _, _, cx| this.combine(how, cx)))
        };
        let combine = group()
            .child(label("図形の合成"))
            .child(merge("join", "合体", How::Join, "選んだ図形を合わせて、1つの形にする"))
            .child(merge("cut", "くり抜き", How::Cut, "最初に選んだ図形から、後から選んだ図形の形を切り取る"))
            .child(merge("common", "重なりだけ", How::Common, "選んだ図形が全部重なっている所だけを残す"));
        let part = match (self.selected, self.tool) {
            _ if self.picked().len() > 1 => Some(combine),
            (_, Tool::Length) => Some(ruler),
            (None | Some(Item::Region(_)), Tool::Region(_)) => Some(groups),
            _ => None,
        };

        let zoom = |id, text, to: fn(f32) -> f32| {
            button(id, text).on_click(cx.listener(move |this, _, _, cx| this.zoom_at(to(this.zoom), None, cx)))
        };
        let view = group()
            .child(zoom("zoom-out", "－", |z| z / 1.25))
            .child(div().w(px(44.)).text_center().child(format!("{:.0}%", self.zoom * 100.)))
            .child(zoom("zoom-in", "＋", |z| z * 1.25))
            .child(zoom("zoom-fit", "全体", |_| 1.))
            .child(
                pressed(button("preview", "プレビュー").child(theme::key("P")), self.preview_on)
                    .tooltip(tip("仕上がりを確認 (P)"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.ready() {
                            this.toggle_preview(cx);
                        }
                    })),
            );

        let edit = group()
            .child(self.turn_button("turn-left", Icon::TurnLeft, -90, "このページを左に回す", cx))
            .child(self.turn_button("turn-right", Icon::TurnRight, 90, "このページを右に回す", cx))
            .child(
                icon_button("undo", Icon::Undo)
                    .map(|b| theme::unusable(b, !self.history.can_undo()))
                    .tooltip(tip("元に戻す (Ctrl+Z)"))
                    .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
            )
            .child(
                icon_button("redo", Icon::Redo)
                    .map(|b| theme::unusable(b, !self.history.can_redo()))
                    .tooltip(tip("やり直す (Ctrl+Y)"))
                    .on_click(cx.listener(|this, _, _, cx| this.redo(cx))),
            )
            .child(
                icon_button("twin", Icon::Twin)
                    .map(|b| theme::unusable(b, self.selected.is_none()))
                    .tooltip(tip("選んだ枠・文字・画像を増やす (Ctrl+D)"))
                    .on_click(cx.listener(|this, _, _, cx| this.duplicate(cx))),
            )
            .child(
                icon_button("delete", Icon::Trash)
                    .text_color(rgb(theme::WARN))
                    .map(|b| theme::unusable(b, self.selected.is_none()))
                    .tooltip(tip("選んだ枠・文字・画像を削除 (Delete)"))
                    .on_click(cx.listener(|this, _, _, cx| this.delete_selected(cx))),
            );

        // 2段目は道具に合わせて変わるが、いつも出しておき、選んだときに図面の位置がずれないようにする
        let help = all_tools().find(|t| t.0 == self.tool).map_or("", |t| t.3);
        let second = theme::header()
            .min_h(px(44.))
            .when(words || lines, |d| d.child(look))
            .children(part)
            .child(div().flex_1().min_w(px(240.)).truncate().child(help));
        let [erase, fix, draw, measure] = tools;
        let row = |left: [Div; 2], right: Div| theme::header().border_b_0().pb_0().children(left).child(div().flex_1()).child(right.border_0().pr_0());
        div()
            .flex_none()
            .child(row([erase, fix], view).rounded_t(px(theme::ROUND)))
            .child(row([draw, measure], edit))
            .child(second)
    }

    fn turn_button(&self, id: &'static str, icon: Icon, by: i32, help: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        icon_button(id, icon).tooltip(tip(help)).on_click(cx.listener(move |_, _, _, cx| cx.emit(Ask::Rotate(by))))
    }

    fn status(&self) -> SharedString {
        if let Some(text) = self.describe().or_else(|| self.message.clone()) {
            return text;
        }
        if self.tool == Tool::Edit && self.ready() {
            return match self.runs.get(&self.page) {
                None => "文字を調べています…".into(),
                Some(Err(e)) => format!("文字を調べられませんでした: {e}").into(),
                Some(Ok(runs)) if runs.is_empty() => {
                    "このページには直せる文字がありません（スキャンや図形の文字は直せません）".into()
                }
                Some(Ok(runs)) => {
                    let done = self.state.edits.iter().filter(|e| e.page == self.page).count();
                    format!("直せる文字 {} か所 / 直した文字 {done}", runs.len()).into()
                }
            };
        }
        if self.tool == Tool::Length && self.ready() {
            return match self.lines.get(&self.page) {
                None => "線を調べています…".into(),
                Some(Err(e)) => format!("線を調べられませんでした: {e}").into(),
                Some(Ok(lines)) if lines.list().is_empty() => "このページには選べる線がありません。ドラッグで測れます".into(),
                Some(Ok(lines)) => format!("選べる線 {} 本 / 線を押すと長さ、ドラッグで寸法を追加", lines.list().len()).into(),
            };
        }
        if self.preview_on {
            let ready = self.baked().is_some();
            return if ready { "プレビュー表示中（編集すると自動で更新）" } else { "プレビュー更新中…" }.into();
        }
        let (s, page) = (&self.state, self.page);
        format!(
            "このページ: 消す枠 {} / 文字 {} / 図形 {} / 線・矢印 {} / 寸法 {} / 画像 {}",
            s.regions.iter().filter(|r| r.page == page).count(),
            s.texts.iter().filter(|t| t.page == page).count(),
            s.boxes.iter().filter(|b| b.page == page).count(),
            s.arrows.iter().filter(|a| a.page == page).count(),
            s.dims.iter().filter(|d| d.line.page == page).count(),
            s.images.iter().filter(|i| i.page == page).count(),
        )
        .into()
    }

    fn footer(&self) -> impl IntoElement + use<> {
        let help = [
            "選んで Delete",
            "Ctrl+ホイールで拡大",
            "Space+ドラッグで移動",
            "画像は落とした所に貼る",
        ];
        // 今の状態を先に見せて、残りの幅に入る分だけ操作を案内する（入らない分は次の行へ送って隠す）
        let help = help.map(|text| div().flex_none().h_full().child(text));
        theme::footer()
            .rounded_b(px(theme::ROUND))
            .child(div().flex_none().max_w_full().truncate().text_color(rgb(theme::INK)).child(self.status()))
            .child(div().flex_1().min_w_0().h(px(20.)).flex().flex_wrap().justify_end().gap_x(px(14.)).overflow_hidden().children(help))
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_key_up(cx.listener(Self::key_up))
            .child(self.toolbar(cx))
            .child(self.canvas(window, cx))
            .child(self.footer())
            .children(self.dialog.as_ref().map(|dialog| self.dialog_view(dialog, cx)))
    }
}
