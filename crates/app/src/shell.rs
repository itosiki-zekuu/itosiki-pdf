//! 窓。左に開いているPDFとシェルフと検索、中央に今のPDF、右にそのページの一覧を出す。

use crate::APP;
use crate::editor::{ask, file_name, show_error};
use crate::grid::{Dragged, cards_of};
use crate::icons::{self, Icon};
use crate::macros::{self, Macros};
use crate::outline::Outline;
use crate::tab::{self, Mode, Note, Place, Tab};
use crate::text_input::{InputEvent, TextInput};
use crate::theme::{self, button, icon_button, label, tip};
use crate::update::{self, Stage as Update};
use crate::viewer::Aim;
use gpui::{prelude::*, *};
use itosiki_cli::record::{self, Shot};
use itosiki_core::book::{Part, Shelf};
use itosiki_core::merge::parse_pages;
use itosiki_core::places::{self, Mark};
use itosiki_core::search::{self, Hit};
use itosiki_core::{engine, workfile};
use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

const SIDE: f32 = 268.;
const BAR: f32 = 44.;
/// 右の一覧の幅と、変えられる範囲。窓がこれより狭いときは出さない
const PANEL: f32 = 240.;
const PANEL_WIDTH: std::ops::RangeInclusive<f32> = 168.0..=720.;
const ROOMY: f32 = 1000.;
/// 左の「開いているPDF」の高さ。4つ半で、続きがあると分かる
const FILES: f32 = 162.;
/// 検索結果の1行の高さと、1つのPDFから出す数
const ROW: f32 = 44.;
const HITS: usize = 2000;
/// 一致の前に見せる文字数
const BEFORE: usize = 6;
const NOTICE: Duration = Duration::from_secs(5);
/// 押すボタンのある知らせを出しておく長さ
const NOTICE_LONG: Duration = Duration::from_secs(20);

/// 検索結果の1行
enum Row {
    /// PDFの名前と、一致した数
    Head { name: SharedString, total: usize },
    Page { tab: EntityId, page: usize },
    /// `card`は、並べ替えても変わらないページの印
    Hit { tab: EntityId, card: u64, hit: Hit },
}

impl Row {
    /// 結果を作り直しても同じ行だと分かる印（一致なら`card`、ページならその番号）。見出しには無い
    fn key(&self) -> Option<(EntityId, u64, Option<usize>)> {
        match self {
            Self::Head { .. } => None,
            Self::Page { tab, page } => Some((*tab, *page as u64, None)),
            Self::Hit { tab, card, hit } => Some((*tab, *card, Some(hit.nth))),
        }
    }
}

struct Notice {
    text: SharedString,
    /// 保存したPDF
    file: Option<PathBuf>,
    /// 置き換えを元に戻せるPDF
    undo: Option<Entity<Tab>>,
    /// 書き足した物を後から直せるように、シェルフに残せるPDF
    keep: Option<Entity<Tab>>,
    /// ページを入れたシェルフ
    shelf: Option<PathBuf>,
    _timer: Task<()>,
}

/// F1で出すキーの一覧。左右の列に分ける
type Keys = &'static [(&'static str, &'static [(&'static str, &'static str)])];
const HELP: [Keys; 2] = [
    &[
        ("画面", &[
            ("F2", "編集"),
            ("F3", "閲覧（PDFは変わらない）"),
            ("Ctrl+3", "編集で、ページ一覧を広げる・戻す"),
            ("Ctrl+Tab", "次のタブへ（Shiftで前へ）"),
            ("F6", "本文・目次・ページ一覧を移る（Escで本文へ）"),
            ("Ctrl+Shift+B", "左のメニューを出す・隠す"),
            ("Ctrl+Alt+B", "右のページ一覧を出す・隠す"),
        ]),
        ("ファイル", &[
            ("Ctrl+O", "開く（新しいタブになる）"),
            ("Ctrl+T", "新しいタブ（最近開いたPDF）"),
            ("Ctrl+S", "上書き保存"),
            ("F12・Ctrl+Shift+S", "名前を付けて保存"),
            ("Ctrl+P", "印刷"),
            ("Ctrl+W", "タブを閉じる"),
        ]),
        ("探す", &[
            ("Ctrl+F", "検索（選んだ文字も探せる）"),
            ("Ctrl+I", "目次（↑↓で選ぶ・→で開く・Enterで移動）"),
            ("↑・↓", "検索の結果を選ぶ（Enterで移動）"),
            ("Ctrl+H", "置換（編集に移る）"),
            ("Ctrl+J", "ページ番号で移動"),
            ("Ctrl+D", "しおりを付ける（閲覧）"),
        ]),
    ],
    &[
        ("閲覧", &[
            ("右クリック", "その場でできる操作"),
            ("Ctrl+クリック", "リンクの行き先へ"),
            ("Shift+クリック", "行き先を隣に並べて開く"),
            ("Ctrl+Shift+クリック", "行き先を別のタブで開く"),
            ("Ctrl+\\", "左右に分ける・1つに戻す"),
            ("Alt+←・Alt+→", "前に見ていた所へ戻る・進む"),
            ("Ctrl+A", "ページの文字を全部選ぶ"),
            ("Ctrl+C", "選んだ文字や画像をコピー"),
            ("Ctrl+R", "ページを右に回す（Shiftで左へ）"),
            ("T", "表を囲んで、Excelに貼れる形でコピー"),
            ("L", "定規。線に当てて長さを見る（Dで寸法を書く）"),
            ("Ctrl+ホイール", "拡大・縮小"),
            ("Ctrl+0", "幅に合わせる"),
            ("S・Ctrl+B", "今のページをシェルフへ"),
            ("Ctrl+N", "新しいシェルフ"),
        ]),
        ("編集", &[
            ("E・T・W", "範囲内・触れた線・白塗りで消す"),
            ("R・A", "元の文字を直す・文字を足す"),
            ("B・C・V", "枠線・円・三角"),
            ("Y・I", "矢印・線"),
            ("L", "長さを測る・寸法・縮尺"),
            ("Shift+ドラッグ", "正方形・真円で描く・縦横の比を保つ"),
            ("P", "仕上がりを見る"),
            ("Ctrl+D", "選んだ物を増やす"),
            ("Delete", "選んだ物を消す・ページを外す"),
            ("Ctrl+Z・Ctrl+Y", "元に戻す・やり直す"),
        ]),
    ],
];

enum Ask {
    Rename(Shelf),
    Mark(Entity<Outline>, Mark),
    /// 範囲を指定して入れる
    Pages { tab: Entity<Tab>, to: Place },
}

/// 記録しているタブと、その段階。数は、始めたときまでの「すべて置き換え」の数
struct Recording {
    tab: Entity<Tab>,
    stage: Stage,
}

enum Stage {
    Starting,
    On(Box<Shot>, usize),
    Ending(Box<Shot>, usize),
    /// 開いたときからの編集を手順にする
    Edits,
}

struct Dialog {
    ask: Ask,
    input: Entity<TextInput>,
    error: Option<SharedString>,
    _subscription: Subscription,
}

struct Opened {
    tab: Entity<Tab>,
    _subscriptions: [Subscription; 2],
}

/// 右の一覧の幅を変えるドラッグ
struct Resize;

impl Render for Resize {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

pub struct Shell {
    tabs: Vec<Opened>,
    current: usize,
    /// 新しいタブ（開始画面）を出しているか
    fresh: bool,
    /// 最近開いたPDF
    recent: Vec<PathBuf>,
    sidebar: bool,
    /// 左に、目次ではなく検索の結果を出しているか
    finding: bool,
    panel: bool,
    panel_width: f32,
    shelves: Vec<Shelf>,
    /// シェルフのPDFごとのページ数
    counts: HashMap<PathBuf, usize>,
    /// ページを入れる先。この窓で作った・開いたシェルフ
    target: Option<PathBuf>,
    /// 順番を待っているページと、今入れているシェルフ
    queue: VecDeque<(Part, Place)>,
    adding: Option<PathBuf>,
    busy: bool,
    input: Entity<TextInput>,
    /// 置き換える文字と、その欄を出しているか
    swap: Entity<TextInput>,
    swapping: bool,
    /// キーの一覧を出しているか
    helping: bool,
    /// マクロの画面。閉じても作りかけを残す
    macros: Option<(Entity<Macros>, Subscription)>,
    macroing: bool,
    recording: Option<Recording>,
    /// 1か所置き換えた後、検索し直したら見せる所
    goal: Option<(EntityId, usize, usize)>,
    rows: Vec<Row>,
    picked: Option<usize>,
    /// 矢印キーで選んだだけで、まだ移っていない
    pointed: bool,
    /// カーソルを当てている結果
    over: Option<usize>,
    search_task: Option<Task<()>>,
    list: UniformListScrollHandle,
    notice: Option<Notice>,
    dialog: Option<Dialog>,
    /// 窓を閉じる途中
    quitting: bool,
    /// 新しい版。インストール版だけ
    update: Update,
    focus: FocusHandle,
    /// 検索の結果の一覧
    results: FocusHandle,
    _inputs: [Subscription; 2],
}

fn bytes(n: usize) -> String {
    let kb = n as f64 / 1024.;
    if kb < 1024. { format!("{:.0}KB", kb.max(1.)) } else { format!("{:.1}MB", kb / 1024.) }
}

impl Shell {
    pub fn new(paths: Vec<PathBuf>, merge: bool, tabs: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| TextInput::new("", "検索・ページ番号", false, cx));
        let search = cx.subscribe_in(&input, window, |this: &mut Self, _, event, window, cx| match event {
            InputEvent::Changed => {
                this.finding = true;
                this.search(window, cx);
            }
            InputEvent::Confirm if this.pointed => this.enter_hit(window, cx),
            InputEvent::Confirm => this.step(1, window, cx),
            InputEvent::Previous => this.step(-1, window, cx),
            InputEvent::Cancel => this.clear_search(window, cx),
        });
        let swap = cx.new(|cx| TextInput::new("", "置き換える文字", false, cx));
        let replace = cx.subscribe_in(&swap, window, |this: &mut Self, _, event, window, cx| match event {
            InputEvent::Changed | InputEvent::Previous => {}
            InputEvent::Confirm => this.replace_one(window, cx),
            InputEvent::Cancel => this.close_replace(window, cx),
        });
        let mut this = Self {
            tabs: Vec::new(),
            current: 0,
            fresh: false,
            recent: places::recent(),
            sidebar: true,
            finding: false,
            panel: true,
            panel_width: PANEL,
            shelves: Shelf::list(),
            counts: HashMap::new(),
            target: None,
            queue: VecDeque::new(),
            adding: None,
            busy: false,
            input,
            swap,
            swapping: false,
            helping: false,
            macros: None,
            macroing: false,
            recording: None,
            goal: None,
            rows: Vec::new(),
            picked: None,
            pointed: false,
            over: None,
            search_task: None,
            list: UniformListScrollHandle::new(),
            notice: None,
            dialog: None,
            quitting: false,
            update: Update::None,
            focus: cx.focus_handle(),
            results: cx.focus_handle(),
            _inputs: [search, replace],
        };
        let entity = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            entity.update(cx, |this, cx| this.quit(window, cx)).unwrap_or(true)
        });
        this.count_shelves(cx);
        this.focus.focus(window, cx);
        match paths.len() {
            0 => {}
            n if tabs || (n == 1 && !merge) => this.open(paths, window, cx),
            _ => this.open_joined(paths, window, cx),
        }
        this
    }

    // ------------------------------------------------------------ 開く・閉じる

    fn tab(&self) -> Option<&Entity<Tab>> {
        self.tabs.get(self.current).filter(|_| !self.fresh).map(|t| &t.tab)
    }

    /// 開始画面を、新しいタブとして出す
    fn show_fresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.fresh = !self.tabs.is_empty();
        self.recent = places::recent();
        self.refocus(window, cx);
    }

    fn push(&mut self, tab: Entity<Tab>, window: &mut Window, cx: &mut Context<Self>) {
        let subscriptions = [
            cx.observe(&tab, |_, _, cx| cx.notify()),
            cx.subscribe_in(&tab, window, |this, tab, note, window, cx| this.noted(tab, note, window, cx)),
        ];
        self.tabs.push(Opened { tab, _subscriptions: subscriptions });
        self.show(self.tabs.len() - 1, window, cx);
        self.search(window, cx);
    }

    fn show(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        (self.current, self.fresh) = (i, false);
        self.refocus(window, cx);
    }

    /// 出している画面にフォーカスを戻す
    fn refocus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.tab() {
            Some(tab) => tab.clone().update(cx, |tab, cx| tab.focus_body(window, cx)),
            None => self.focus.focus(window, cx),
        }
        let name = self.tab().map(|t| t.read(cx).name.clone());
        window.set_window_title(&name.map_or(APP.into(), |name| format!("{APP} - {name}")));
        cx.notify();
    }

    /// それぞれを別のタブで開く。開いてあればそれを見せる
    fn open(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        for path in self.openable(paths, cx) {
            let same = |t: &Opened| {
                let tab = t.tab.read(cx);
                tab.shelf.is_none() && workfile::same_path(&tab.origin, &path)
            };
            if let Some(i) = self.tabs.iter().position(same) {
                self.show(i, window, cx);
            } else {
                let tab = cx.new(|cx| Tab::open(vec![path], Mode::View, window, cx));
                self.push(tab, window, cx);
            }
        }
    }

    /// 1つなら閲覧で、いくつかならつなげて一覧で開く
    fn open_joined(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if paths.len() == 1 {
            return self.open(paths, window, cx);
        }
        let paths = self.openable(paths, cx);
        if !paths.is_empty() {
            let tab = cx.new(|cx| Tab::open(paths, Mode::Arrange, window, cx));
            self.push(tab, window, cx);
        }
    }

    fn openable(&mut self, mut paths: Vec<PathBuf>, cx: &mut Context<Self>) -> Vec<PathBuf> {
        let all = paths.len();
        paths.retain(|p| crate::can_open(p));
        if paths.len() < all {
            self.say("PDFと画像以外は開けません", None, cx);
        }
        paths
    }

    fn pick_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let options = PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("開く".into()) };
        let picked = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                let _ = this.update_in(cx, |this, window, cx| this.open(paths, window, cx));
            }
        })
        .detach();
    }

    fn close(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(opened) = self.tabs.get(i) {
            opened.tab.clone().update(cx, |tab, cx| tab.close(window, cx));
        }
    }

    fn closed(&mut self, tab: &Entity<Tab>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.tabs.iter().position(|t| t.tab == *tab) else { return };
        self.tabs.remove(i);
        if self.recording.take_if(|r| r.tab == *tab).is_some() && !self.quitting {
            self.say("PDFを閉じたので、記録をやめました", None, cx);
        }
        // 同じPDFを別のタブでも開いていれば、作業内容は残す
        let twin = |t: &Opened| workfile::same_path(&t.tab.read(cx).origin, &tab.read(cx).origin);
        if !self.tabs.iter().any(twin) {
            tab.read(cx).forget();
        }
        // シェルフに入れている途中のページが使っているかもしれない。残した物は次に起動したときに消える
        let idle = !self.busy && self.queue.is_empty() && !self.tabs.iter().any(|t| t.tab.read(cx).busy(cx));
        if idle {
            tab.read(cx).discard();
        }
        let next = if i < self.current { self.current - 1 } else { self.current };
        self.current = next.min(self.tabs.len().saturating_sub(1));
        self.fresh &= !self.tabs.is_empty();
        self.recent = places::recent();
        self.refocus(window, cx);
        self.search(window, cx);
        if self.quitting {
            self.quit_next(window, cx);
        }
    }

    /// 閉じてよければ true。確認が要るタブは1つずつ閉じる
    fn quit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        crate::placement::keep(window);
        if self.macros.as_ref().is_some_and(|(m, _)| m.read(cx).dirty(cx)) {
            let detail = "保存していないマクロは無くなります。";
            let answer = ask(PromptLevel::Warning, "作りかけのマクロがあります", detail, &["戻る", "保存しないで終える"], window, cx);
            cx.spawn_in(window, async move |this, cx| {
                let go = answer.await == 1;
                let _ = this.update_in(cx, |this, window, cx| {
                    if !go {
                        update::after_close(None);
                        return this.open_macros(window, cx);
                    }
                    (this.macros, this.macroing) = (None, false);
                    if this.quit(window, cx) {
                        window.remove_window();
                    }
                });
            })
            .detach();
            return false;
        }
        if self.tabs.is_empty() && !self.busy {
            return true;
        }
        if !self.quitting {
            self.quitting = true;
            // 窓を閉じる知らせの途中で窓を片付けると、1回では閉じない。知らせが済んでから行う
            cx.spawn_in(window, async move |this, cx| {
                let _ = this.update_in(cx, |this, window, cx| this.quit_next(window, cx));
            })
            .detach();
        }
        false
    }

    fn quit_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tabs.is_empty() {
            let last = self.tabs.len() - 1;
            self.show(last, window, cx);
            self.close(last, window, cx);
        } else if !self.busy {
            window.remove_window();
        }
    }

    // ------------------------------------------------------------ 更新

    /// 新しい版があるか、裏で確かめる。`asked`は、ボタンを押したとき
    pub fn look_for_update(&mut self, asked: bool, cx: &mut Context<Self>) {
        let Some(source) = update::source().filter(|_| asked || update::automatic()) else { return };
        cx.spawn(async move |this, cx| {
            if !asked {
                cx.background_executor().timer(update::DELAY).await;
            }
            let found = cx.background_executor().spawn(async move { update::check(&source) }).await;
            let _ = this.update(cx, |this, cx| match found {
                Ok(Some(release)) => {
                    if matches!(this.update, Update::None | Update::Found(_)) {
                        this.update = Update::Found(release);
                    }
                    if asked {
                        this.say("新しい版があります。右上の「更新あり」から入れられます", None, cx);
                    }
                    cx.notify();
                }
                Ok(None) if asked => this.say(format!("今の版（{}）が最新です", update::current()), None, cx),
                Err(e) if asked => this.say(e.to_string(), None, cx),
                // 頼まれていないときは、つながらなくても何も言わない
                Ok(None) | Err(_) => {}
            });
        })
        .detach();
    }

    fn start_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let release = match &self.update {
            Update::Found(release) => release.clone(),
            Update::Ready(_, setup) => return self.restart(setup.clone(), window, cx),
            Update::None | Update::Getting(_) => return,
        };
        let Some(source) = update::source() else { return };
        let notes: String = release.notes.iter().map(|note| format!("・{note}\n")).collect();
        let detail = format!(
            "今の版は {} です。\n\n{notes}\nダウンロードが済むと、いったん閉じて、開いているPDFを開き直します。\n保存していない編集があれば、閉じる前に確かめます。",
            update::current()
        );
        let title = format!("{APP} {} に更新しますか？", release.version);
        let answer = ask(PromptLevel::Info, &title, &detail, &["あとで", "更新する"], window, cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != 1 {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                this.update = Update::Getting(release.clone());
                cx.notify();
            });
            let wanted = release.clone();
            let got = cx.background_executor().spawn(async move { update::fetch(&source, &wanted) }).await;
            let _ = this.update_in(cx, |this, window, cx| match got {
                Ok(setup) => {
                    this.update = Update::Ready(release, setup.clone());
                    this.restart(setup, window, cx);
                    cx.notify();
                }
                Err(e) => {
                    this.update = Update::Found(release);
                    this.say(format!("更新できませんでした。{e}"), None, cx);
                }
            });
        })
        .detach();
    }

    /// 閉じて、入れ替えてもらう。閉じるのをやめたら、入れ替えもやめる
    fn restart(&mut self, setup: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let file = |t: &Opened| {
            let tab = t.tab.read(cx);
            (!tab.merged && tab.shelf.is_none()).then(|| tab.origin.clone())
        };
        let pdfs = self.tabs.iter().filter_map(file).collect();
        update::after_close(Some((setup, pdfs)));
        if self.quit(window, cx) {
            window.remove_window();
        }
    }

    /// 新しい版があるときだけ、右上に出す
    fn update_button(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (release, text, busy) = match &self.update {
            Update::None => return None,
            Update::Found(release) | Update::Ready(release, _) => (release, "更新あり", false),
            Update::Getting(release) => (release, "ダウンロード中…", true),
        };
        let button = button("update", text)
            .occlude()
            .text_color(rgb(theme::BRAND))
            .bg(rgb(theme::TINT))
            .tooltip(tip(format!("新しい版 {} があります", release.version)))
            .when(!busy, |b| b.on_click(cx.listener(|this, _, window, cx| this.start_update(window, cx))));
        Some(button)
    }

    /// F1の画面の下。版の番号と、更新の確かめ方
    fn about(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let version = label(format!("{APP} {}", update::current())).flex_1();
        let row = div().flex().items_center().gap(px(6.)).pt(px(8.)).border_t_1().border_color(rgb(theme::LINE)).child(version);
        if update::source().is_none() {
            return row;
        }
        let on = update::automatic();
        row.child(
            button("auto-update", "")
                .child(theme::check(on))
                .child("起動したとき、新しい版を確かめる")
                .tooltip(tip("新しい版の番号を調べるだけで、押すまで入れません。PDFの中身や名前は送りません"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Err(e) = update::set_automatic(!on) {
                        this.say(format!("設定を残せませんでした: {e}"), None, cx);
                    }
                    cx.notify();
                })),
        )
        .child(button("look-for-update", "今すぐ確かめる").on_click(cx.listener(|this, _, window, cx| {
            this.close_help(window, cx);
            this.look_for_update(true, cx);
        })))
    }

    // ------------------------------------------------------------ タブからの知らせ

    fn noted(&mut self, tab: &Entity<Tab>, note: &Note, window: &mut Window, cx: &mut Context<Self>) {
        match note {
            Note::Say(text) => self.say(text.clone(), None, cx),
            Note::Shot(shot, swaps) => self.shot(tab, shot, swaps, window, cx),
            Note::Saved { out: path, shrunk, drawn } => {
                let mut text = format!("{} を保存しました", file_name(path));
                if shrunk.images > 0 {
                    text += &format!("（画像{}枚を縮めて、{}軽くしました）", shrunk.images, bytes(shrunk.saved));
                }
                if !drawn {
                    return self.say(text, Some(path.clone()), cx);
                }
                let (shelf, keep) = (tab.read(cx).shelf.is_some(), tab.read(cx).can_keep(cx));
                text += "。保存したPDFでは、書き足した図形や文字を選び直せません";
                text += match (shelf, keep) {
                    (true, _) => "。直すときは、このシェルフで続けられます",
                    (_, true) => "",
                    _ => "。後で直したいときは、上の「保存」から「シェルフに残す」を選んでください",
                };
                self.say_for(NOTICE_LONG, text, Some(path.clone()), cx);
                if let Some(notice) = self.notice.as_mut().filter(|_| keep) {
                    notice.keep = Some(tab.clone());
                }
            }
            Note::Open(paths) => self.open_joined(paths.clone(), window, cx),
            Note::Shelve(part, to) => self.shelve(tab, part.clone(), to.clone(), window, cx),
            Note::Shelf(shelf) => self.keep_shelf(shelf.clone(), cx),
            Note::Took(part) => self.mark_kept(part, cx),
            Note::Continue(shelf, mode, page) => {
                self.keep_shelf(shelf.clone(), cx);
                self.closed(tab, window, cx);
                self.target = Some(shelf.dir.clone());
                let text = format!("「{}」に残しました。この続きは自動で残ります", shelf.name);
                let next = cx.new(|cx| Tab::go_on(shelf.clone(), *mode, *page, window, cx));
                self.push(next, window, cx);
                self.say(text, None, cx);
            }
            Note::Indexed => self.search(window, cx),
            Note::Replaced { count, left, next } => {
                self.goal = next.map(|(page, nth)| (tab.entity_id(), page, nth));
                let stuck = "文字が途中で分かれているか、縦書きや画像の文字のため";
                let text = match (count, left) {
                    (0, _) => format!("{stuck}、置き換えられませんでした"),
                    (n, 0) => format!("{n} か所を置き換えました"),
                    (n, left) => format!("{n} か所を置き換えました。残りの {left} か所は、{stuck}できませんでした"),
                };
                self.say_for(NOTICE_LONG, text, None, cx);
                if *count > 0 && let Some(notice) = &mut self.notice {
                    notice.undo = Some(tab.clone());
                }
            }
            Note::Hit(card, nth) => {
                let key = Some((tab.entity_id(), *card, Some(*nth)));
                self.picked = self.rows.iter().position(|r| r.key() == key);
                self.pointed = false;
                if let Some(i) = self.picked {
                    self.list.scroll_to_item(i, ScrollStrategy::Center);
                }
                cx.notify();
            }
            Note::Again { page, top } => {
                let (page, top) = (*page, *top);
                let next = tab.update(cx, |tab, cx| tab.again(page, top, window, cx));
                self.push(next, window, cx);
            }
            Note::Mark(nth) => {
                let outline = tab.read(cx).outline().cloned();
                if let Some((outline, mark)) = outline.and_then(|o| Some((o.clone(), o.read(cx).places.marks.get(*nth)?.clone()))) {
                    self.open_dialog(Ask::Mark(outline, mark), window, cx);
                }
            }
            Note::Closed => self.closed(tab, window, cx),
            Note::Stay => {
                self.quitting = false;
                update::after_close(None);
                // 並びを反映できなかった
                if let Some(Recording { stage, .. }) = &mut self.recording {
                    match std::mem::replace(stage, Stage::Starting) {
                        Stage::On(shot, swaps) | Stage::Ending(shot, swaps) => *stage = Stage::On(shot, swaps),
                        Stage::Starting | Stage::Edits => self.recording = None,
                    }
                }
            }
        }
    }

    fn say(&mut self, text: impl Into<SharedString>, file: Option<PathBuf>, cx: &mut Context<Self>) {
        self.say_for(NOTICE, text, file, cx);
    }

    fn say_for(&mut self, long: Duration, text: impl Into<SharedString>, file: Option<PathBuf>, cx: &mut Context<Self>) {
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(long).await;
            let _ = this.update(cx, |this, cx| {
                this.notice = None;
                cx.notify();
            });
        });
        self.notice = Some(Notice { text: text.into(), file, undo: None, keep: None, shelf: None, _timer: timer });
        cx.notify();
    }

    // ------------------------------------------------------------ マクロ

    fn open_macros(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let macros = match &self.macros {
            Some((macros, _)) => macros.clone(),
            None => {
                let macros = cx.new(|cx| Macros::new(window, cx));
                let heard = cx.subscribe_in(&macros, window, |this, _, answer, window, cx| {
                    this.close_macros(window, cx);
                    match answer {
                        macros::Answer::Close => {}
                        macros::Answer::Record => this.record(Stage::Starting, window, cx),
                        macros::Answer::Edits => this.record(Stage::Edits, window, cx),
                    }
                });
                self.macros = Some((macros.clone(), heard));
                macros
            }
        };
        self.macroing = true;
        let tab = self.tab().map(|t| t.read(cx)).filter(|t| !t.failed() && macros::usable(&t.origin));
        // シェルフの中のPDFは、アプリが決めた名前と場所にあるので相手にしない
        let (editing, current) = (tab.is_some(), tab.filter(|t| t.shelf.is_none()).map(|t| t.origin.clone()));
        macros.update(cx, |macros, cx| macros.shown(current, editing, window, cx));
        cx.notify();
    }

    fn close_macros(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.macroing = false;
        self.refocus(window, cx);
    }

    fn record(&mut self, stage: Stage, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tab().cloned() else { return };
        self.recording = Some(Recording { tab: tab.clone(), stage });
        tab.update(cx, |tab, cx| tab.snapshot(window, cx));
        cx.notify();
    }

    /// 記録していれば終え、そうでなければ画面を出す
    fn stop_or_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let recorded = self.recording.as_ref().map(|r| &r.tab);
        if recorded.or(self.tab()).is_some_and(|t| t.read(cx).typing(cx).is_some()) {
            self.say("先に、文字の入力をOKかキャンセルで終えてください", None, cx);
            return self.refocus(window, cx);
        }
        match self.recording.as_ref().map(|r| &r.stage) {
            None => self.open_macros(window, cx),
            Some(Stage::On(..)) => self.stop_recording(window, cx),
            Some(_) => {}
        }
    }

    fn stop_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut recording) = self.recording.take() else { return };
        let tab = recording.tab.clone();
        recording.stage = match recording.stage {
            Stage::On(shot, swaps) => Stage::Ending(shot, swaps),
            other => other,
        };
        self.recording = Some(recording);
        tab.update(cx, |tab, cx| tab.snapshot(window, cx));
    }

    /// タブの内容が届いた。始めなら控え、終わりなら手順にする
    fn shot(&mut self, tab: &Entity<Tab>, shot: &Shot, swaps: &[record::Swap], window: &mut Window, cx: &mut Context<Self>) {
        let Some(recording) = self.recording.take_if(|r| r.tab == *tab) else { return };
        let (before, used) = match recording.stage {
            Stage::Starting | Stage::On(..) => {
                let stage = Stage::On(Box::new(shot.clone()), swaps.len());
                self.recording = Some(Recording { tab: tab.clone(), stage });
                return cx.notify();
            }
            Stage::Ending(before, used) => (Some(before), used),
            Stage::Edits => (None, 0),
        };
        let (after, swaps, (base, whole)) = (shot.clone(), swaps[used.min(swaps.len())..].to_vec(), tab.read(cx).first());
        self.open_macros(window, cx);
        let Some((macros, _)) = &self.macros else { return };
        macros.update(cx, |macros, cx| macros.make(cx));
        let macros = macros.downgrade();
        let task = cx.background_executor().spawn(async move {
            engine::run(move |e| {
                let mut earlier = false;
                let before = match before {
                    Some(before) => {
                        let s = &before.state;
                        earlier = !(s.regions.is_empty() && s.texts.is_empty() && s.boxes.is_empty() && s.arrows.is_empty())
                            || !(s.edits.is_empty() && s.images.is_empty())
                            || before.cards.len() != whole
                            || before.cards.iter().enumerate().any(|(i, c)| c.page != i || c.rotate != 0);
                        *before
                    }
                    None => Shot {
                        sizes: e.pages(&base)?.iter().map(|p| (p.width, p.height)).collect(),
                        cards: cards_of(&base, whole),
                        state: Default::default(),
                        pdf: base,
                    },
                };
                let mut made = record::steps(e, &before, &after, &swaps)?;
                if earlier {
                    made.notes.push("記録を始める前の編集は、手順に入っていません。「今の編集から作る」なら、どちらも入ります".into());
                }
                Ok(made)
            })
        });
        cx.spawn_in(window, async move |_, cx| {
            let result = task.await;
            let _ = macros.update_in(cx, |macros, window, cx| macros.recorded(result, window, cx));
        })
        .detach();
    }

    /// 記録している間、本文の上に出す帯
    fn recording_bar(&self, recording: &Recording, cx: &mut Context<Self>) -> Div {
        let here = self.tab() == Some(&recording.tab);
        let on = matches!(recording.stage, Stage::On(..));
        let text = match (&recording.stage, here) {
            (Stage::Starting, _) => "記録の準備をしています…".to_owned(),
            (Stage::On(..), true) => "記録中。いつもどおり操作してください（ページを外す・文字を直す・消す・足す など）".to_owned(),
            (Stage::On(..), false) => format!("「{}」の操作を記録中", recording.tab.read(cx).name),
            _ => "操作を集めています…".to_owned(),
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .mx(px(8.))
            .mb(px(6.))
            .px(px(12.))
            .py(px(4.))
            .rounded(px(10.))
            .bg(rgb(theme::PANEL))
            .shadow_sm()
            .child(div().text_color(rgb(theme::BRAND)).child("●"))
            .child(div().flex_1().min_w_0().truncate().child(text))
            .when(on, |d| {
                d.child(
                    theme::primary(button("stop-record", "記録を終える"))
                        .tooltip(tip("ここまでの操作を手順にする (F11)"))
                        .on_click(cx.listener(|this, _, window, cx| this.stop_or_open(window, cx))),
                )
                .child(button("drop-record", "やめる").tooltip(tip("記録だけをやめる。編集はそのまま残ります")).on_click(cx.listener(|this, _, _, cx| {
                    this.recording = None;
                    cx.notify();
                })))
            })
    }

    // ------------------------------------------------------------ シェルフ

    /// 一覧に加える。すでにあれば置き換える
    fn keep_shelf(&mut self, shelf: Shelf, cx: &mut Context<Self>) {
        // 中身が変わっているかもしれないので、数え直す
        self.counts.remove(&shelf.pdf);
        match self.shelves.iter_mut().find(|s| s.dir == shelf.dir) {
            Some(old) => *old = shelf,
            None => self.shelves.insert(0, shelf),
        }
        self.count_shelves(cx);
        cx.notify();
    }

    /// まだ分からないシェルフのページ数を、背景で数える
    fn count_shelves(&mut self, cx: &mut Context<Self>) {
        let unknown = |s: &&Shelf| !s.is_empty() && !self.counts.contains_key(&s.pdf);
        for pdf in self.shelves.iter().filter(unknown).map(|s| s.pdf.clone()) {
            let source = pdf.clone();
            let task = cx.background_executor().spawn(async move { engine::run(move |e| e.pages(&source)) });
            cx.spawn(async move |this, cx| {
                let Ok(pages) = task.await else { return };
                let _ = this.update(cx, |this, cx| {
                    this.counts.insert(pdf, pages.len());
                    cx.notify();
                });
            })
            .detach();
        }
    }

    fn mark_kept(&self, part: &Part, cx: &mut Context<Self>) {
        for opened in &self.tabs {
            opened.tab.update(cx, |tab, _| tab.mark_kept(part));
        }
    }

    fn shelf(&self, dir: &Path) -> Option<&Shelf> {
        self.shelves.iter().find(|s| s.dir == dir)
    }

    /// 次にページが入るシェルフ
    fn target(&self) -> Option<&Shelf> {
        self.target.as_ref().and_then(|dir| self.shelf(dir))
    }

    fn shelf_tab(&self, dir: &Path, cx: &App) -> Option<usize> {
        self.tabs.iter().position(|t| t.tab.read(cx).shelf.as_ref().is_some_and(|s| s.dir == dir))
    }

    fn place(&self, to: &Place) -> Option<PathBuf> {
        match to {
            Place::Current => self.target.clone(),
            Place::New => None,
            Place::Dir(dir) => Some(dir.clone()),
        }
    }

    fn shelve(&mut self, tab: &Entity<Tab>, part: Part, to: Place, window: &mut Window, cx: &mut Context<Self>) {
        let own = tab.read(cx).shelf.as_ref().map(|s| s.dir.clone());
        if own.is_some() && own == self.place(&to) {
            return self.say("このシェルフのページです。別のシェルフへは、左の一覧へドラッグしてください", None, cx);
        }
        self.queue.push_back((part, to));
        self.next_part(window, cx);
    }

    /// 1つずつ順に入れる
    fn next_part(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some((part, to)) = self.queue.pop_front() else {
            if self.quitting {
                self.quit_next(window, cx);
            }
            return;
        };
        let shelf = self.place(&to).and_then(|dir| self.shelf(&dir).cloned());
        let count = part.pages.len();
        if let Some(shelf) = &shelf {
            self.target = Some(shelf.dir.clone());
            if let Some(i) = self.shelf_tab(&shelf.dir, cx) {
                self.tabs[i].tab.clone().update(cx, |tab, cx| tab.take_in(part, window, cx));
                self.say(format!("「{}」に {count} ページ入れました", shelf.name), None, cx);
                return self.next_part(window, cx);
            }
        }
        let name = self.new_name(&part, cx);
        self.busy = true;
        self.adding = shelf.as_ref().map(|s| s.dir.clone());
        cx.notify();
        let took = part.clone();
        cx.spawn_in(window, async move |this, cx| {
            let task = cx.background_executor().spawn(async move {
                match shelf {
                    Some(shelf) => tab::add_to_shelf(shelf, part),
                    None => tab::new_shelf(name, part),
                }
            });
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                (this.busy, this.adding) = (false, None);
                match result {
                    Ok(shelf) => {
                        this.say(format!("「{}」に {count} ページ入れました", shelf.name), None, cx);
                        if let Some(notice) = &mut this.notice {
                            notice.shelf = Some(shelf.dir.clone());
                        }
                        this.target = Some(shelf.dir.clone());
                        this.mark_kept(&took, cx);
                        this.keep_shelf(shelf, cx);
                    }
                    Err(e) => show_error("シェルフに入れられませんでした", &e.to_string(), window, cx),
                }
                this.next_part(window, cx);
            });
        })
        .detach();
    }

    /// 「<元>の抜粋」。同じ名前があれば番号を付ける
    fn new_name(&self, part: &Part, cx: &App) -> String {
        let source = self.tabs.iter().map(|t| t.tab.read(cx)).find(|t| t.shows(&part.path));
        let stem = source.map_or_else(|| workfile::stem(&part.path), |t| t.stem());
        let base = format!("{stem}の抜粋");
        let taken = |name: &String| self.shelves.iter().any(|s| s.name == *name);
        std::iter::once(base.clone()).chain((2..).map(|n| format!("{base} {n}"))).find(|name| !taken(name)).unwrap_or(base)
    }

    fn open_shelf(&mut self, shelf: Shelf, window: &mut Window, cx: &mut Context<Self>) {
        if self.adding.as_ref() == Some(&shelf.dir) {
            return self.say("ページを入れています。少し待ってから開いてください", None, cx);
        }
        self.target = Some(shelf.dir.clone());
        if let Some(i) = self.shelf_tab(&shelf.dir, cx) {
            return self.show(i, window, cx);
        }
        if shelf.is_empty() {
            let text = format!("「{}」はまだ空です。PDFを見ながら S キーか「シェルフへ」で、ページを入れられます", shelf.name);
            return self.say(text, None, cx);
        }
        let tab = cx.new(|cx| Tab::open_shelf(shelf, window, cx));
        self.push(tab, window, cx);
    }

    /// 空のシェルフを作り、名前を付けてもらう。次にページが入るのはここになる
    fn create_shelf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let taken = |name: &String| self.shelves.iter().any(|s| s.name == *name);
        let name = (1..).map(|n| format!("シェルフ{n}")).find(|name| !taken(name)).unwrap_or_default();
        match Shelf::create(name) {
            Ok(shelf) => {
                self.target = Some(shelf.dir.clone());
                self.keep_shelf(shelf.clone(), cx);
                self.open_dialog(Ask::Rename(shelf), window, cx);
            }
            Err(e) => show_error("シェルフを作れませんでした", &e.to_string(), window, cx),
        }
    }

    fn drop_on_shelf(&mut self, to: Place, dragged: &Dragged, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tab().cloned() else { return };
        tab.update(cx, |tab, cx| tab.shelve_dragged(dragged, to, window, cx));
    }

    fn delete_shelf(&mut self, shelf: Shelf, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return self.say("ページを入れています。少し待ってください", None, cx);
        }
        let title = format!("シェルフ「{}」を削除しますか？", shelf.name);
        let detail = "このシェルフで編集した内容も消えます。元のPDFはそのままです。";
        let answer = ask(PromptLevel::Warning, &title, detail, &["戻る", "削除"], window, cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != 1 {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(i) = this.shelf_tab(&shelf.dir, cx) {
                    let tab = this.tabs[i].tab.clone();
                    this.closed(&tab, window, cx);
                }
                if let Err(e) = shelf.delete() {
                    return show_error("シェルフを削除できませんでした", &e.to_string(), window, cx);
                }
                this.shelves.retain(|s| s.dir != shelf.dir);
                for opened in &this.tabs {
                    opened.tab.update(cx, |tab, _| tab.unmark_kept());
                }
                this.target.take_if(|dir| *dir == shelf.dir);
                cx.notify();
            });
        })
        .detach();
    }

    // ------------------------------------------------------------ 小窓

    fn open_dialog(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        let (text, hint) = match &ask {
            Ask::Rename(shelf) => (shelf.name.clone(), ""),
            Ask::Mark(_, mark) => (mark.name.clone(), ""),
            Ask::Pages { tab, .. } => ((tab.read(cx).page(cx) + 1).to_string(), "例：3, 5-8"),
        };
        let input = cx.new(|cx| TextInput::new(&text, hint, false, cx));
        let subscription = cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::Changed | InputEvent::Previous => {}
            InputEvent::Confirm => this.confirm_dialog(window, cx),
            InputEvent::Cancel => this.close_dialog(window, cx),
        });
        input.focus_handle(cx).focus(window, cx);
        self.dialog = Some(Dialog { ask, input, error: None, _subscription: subscription });
        cx.notify();
    }

    fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dialog = None;
        self.refocus(window, cx);
    }

    fn confirm_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut dialog) = self.dialog.take() else { return };
        let text = dialog.input.read(cx).text().trim().to_owned();
        match &dialog.ask {
            Ask::Rename(shelf) => {
                if self.adding.as_ref() == Some(&shelf.dir) {
                    dialog.error = Some("ページを入れています。少し待ってください".into());
                    self.dialog = Some(dialog);
                    return cx.notify();
                }
                if let Some(mut shelf) = self.shelf(&shelf.dir).cloned().filter(|_| !text.is_empty()) {
                    shelf.name = text;
                    if let Err(e) = shelf.save() {
                        return show_error("名前を変更できませんでした", &e.to_string(), window, cx);
                    }
                    if let Some(i) = self.shelf_tab(&shelf.dir, cx) {
                        self.tabs[i].tab.update(cx, |tab, cx| tab.rename(&shelf.name, cx));
                    }
                    self.keep_shelf(shelf, cx);
                }
            }
            Ask::Mark(outline, mark) => {
                if !text.is_empty() && let Err(e) = outline.update(cx, |outline, cx| outline.rename(mark, text, cx)) {
                    return show_error("名前を変更できませんでした", &e.to_string(), window, cx);
                }
            }
            Ask::Pages { tab, to } => match parse_pages(&text, tab.read(cx).count(cx)) {
                Ok(pages) => {
                    let to = to.clone();
                    tab.clone().update(cx, |tab, cx| tab.shelve(Some(pages), to, window, cx));
                }
                Err(e) => {
                    dialog.error = Some(e.into());
                    self.dialog = Some(dialog);
                    return cx.notify();
                }
            },
        }
        self.close_dialog(window, cx);
    }

    // ------------------------------------------------------------ 検索

    /// 開いている全部のPDFから探す。今のPDFを先頭に出す
    fn search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = search::normalize(self.input.read(cx).text());
        for opened in &self.tabs {
            opened.tab.update(cx, |tab, cx| tab.search(&query, cx));
        }
        if query.is_empty() {
            self.rows.clear();
            (self.picked, self.pointed, self.search_task) = (None, false, None);
            return cx.notify();
        }
        let mut tabs: Vec<_> = self.tabs.iter().map(|t| &t.tab).collect();
        if !tabs.is_empty() {
            tabs.rotate_left(self.current);
        }
        let source = |tab: &Entity<Tab>| {
            let read = tab.read(cx);
            (tab.entity_id(), read.name.clone(), read.index.clone(), read.cards())
        };
        let sources: Vec<_> = tabs.iter().map(|t| source(t)).collect();
        let mut rows = Vec::new();
        if let (Some(tab), Ok(n)) = (tabs.first(), query.parse::<usize>())
            && (1..=tab.read(cx).count(cx)).contains(&n)
        {
            rows.push(Row::Page { tab: tab.entity_id(), page: n - 1 });
        }
        self.search_task = Some(cx.spawn_in(window, async move |this, cx| {
            let task = cx.background_executor().spawn(async move {
                let mut spots = Vec::new();
                for (tab, name, index, cards) in sources {
                    let found = index.read().unwrap().search(&query, HITS);
                    if !found.spots.is_empty() {
                        rows.push(Row::Head { name, total: found.spots.len() });
                        let row = |hit: Hit| cards.get(hit.page).map(|&card| Row::Hit { tab, card, hit });
                        rows.extend(found.hits.into_iter().filter_map(row));
                    }
                    spots.push((tab, found.spots));
                }
                (rows, spots)
            });
            let (rows, spots) = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                for (id, spots) in spots {
                    if let Some(opened) = this.tabs.iter().find(|t| t.tab.entity_id() == id) {
                        opened.tab.update(cx, |t, cx| t.set_spots(&spots, cx));
                    }
                }
                // 索引が増えて探し直したときは、選んでいる行を保つ
                let key = this.picked.and_then(|i| this.rows.get(i)).and_then(Row::key);
                this.picked = key.and_then(|key| rows.iter().position(|r| r.key() == Some(key)));
                this.rows = rows;
                this.pointed &= this.picked.is_some();
                this.show_goal(window, cx);
                cx.notify();
            });
        }));
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.set_text("", cx));
        self.finding = false;
        self.search(window, cx);
        self.refocus(window, cx);
    }

    fn go_back(&self, back: bool, cx: &mut Context<Self>) {
        if let Some(tab) = self.tab().cloned() {
            tab.update(cx, |tab, cx| tab.step(back, cx));
        }
    }

    /// 閲覧で文字を選んでいれば、それを探す
    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.sidebar, self.finding) = (true, true);
        let tab = self.tab().filter(|t| t.read(cx).focused(window, cx)).cloned();
        if let Some(text) = tab.and_then(|t| t.update(cx, |t, cx| t.take_picked(cx))) {
            self.input.update(cx, |input, cx| input.set_text(&text, cx));
            self.search(window, cx);
        }
        self.input.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// 目次を出してアクティブにする。検索した文字は残すので、Ctrl+Fで結果に戻れる
    fn show_outline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.sidebar, self.finding) = (true, false);
        self.refocus(window, cx);
        if let Some(focus) = self.left(cx) {
            focus.focus(window, cx);
        }
    }

    /// 左でアクティブにできる物。出している方の、目次か検索の結果
    fn left(&self, cx: &App) -> Option<FocusHandle> {
        if !self.sidebar {
            return None;
        }
        if self.finding {
            return (!self.rows.is_empty()).then(|| self.results.clone());
        }
        let outline = self.tab()?.read(cx).outline()?.read(cx);
        outline.has_lines().then(|| outline.focus.clone())
    }

    /// 本文・左・右の一覧の順に、アクティブな所を移す
    fn next_pane(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tab().cloned() else { return };
        let right = tab.read(cx).beside().filter(|_| self.panel && room_for_panel(window));
        let parts = [self.left(cx), right.map(|grid| grid.read(cx).focus.clone())];
        let now = parts.iter().position(|p| p.as_ref().is_some_and(|f| f.is_focused(window))).map_or(0, |i| i + 1);
        let order = (1..3).map(|n| (now + if back { 3 - n } else { n }) % 3);
        // 0は本文
        match order.take_while(|&n| n > 0).find_map(|n| parts[n - 1].clone()) {
            Some(focus) => focus.focus(window, cx),
            None => self.refocus(window, cx),
        }
        cx.notify();
    }

    /// 検索の結果がアクティブなときのキー
    fn results_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = event.keystroke.modifiers;
        if m.control || m.alt || m.platform {
            return;
        }
        match event.keystroke.key.as_str() {
            "up" => self.point(-1, self.results.clone(), cx),
            "down" => self.point(1, self.results.clone(), cx),
            "enter" => {
                self.enter_hit(window, cx);
                self.refocus(window, cx);
            }
            "escape" => self.refocus(window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// 1か所置き換えた後に、次の一致を見せる。後ろに無ければ先頭から
    fn show_goal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, page, nth)) = self.goal.take() else { return };
        let hits = || {
            let hit = |(i, row): (usize, &Row)| match row {
                Row::Hit { tab, card, hit } if *tab == id => Some((i, *card, (hit.page, hit.nth))),
                _ => None,
            };
            self.rows.iter().enumerate().filter_map(hit)
        };
        let next = hits().find(|(.., at)| *at >= (page, nth)).or_else(|| hits().next());
        self.picked = next.map(|(i, ..)| i);
        let Some((i, card, (_, nth))) = next else { return };
        self.list.scroll_to_item(i, ScrollStrategy::Center);
        let tab = self.tabs.iter().find(|t| t.tab.entity_id() == id).map(|t| t.tab.clone());
        if let Some(tab) = tab {
            tab.update(cx, |tab, cx| tab.show_hit(card, nth, window, cx));
        }
    }

    // ------------------------------------------------------------ 置き換え

    fn open_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.sidebar, self.swapping) = (true, true);
        // 閲覧ではPDFを変えないので、編集に移る
        if let Some(tab) = self.tab().filter(|t| t.read(cx).mode == Mode::View).cloned() {
            tab.update(cx, |tab, cx| tab.set_mode(Mode::Edit, window, cx));
        }
        let empty = self.input.read(cx).text().trim().is_empty();
        let to = if empty { &self.input } else { &self.swap };
        to.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// 置き換える欄を出しているか。閲覧の間は出さない
    fn swapping(&self, cx: &App) -> bool {
        self.swapping && self.tab().is_none_or(|t| t.read(cx).mode != Mode::View)
    }

    fn close_replace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.swapping = false;
        self.focus_search(window, cx);
    }

    /// 選んでいる一致を置き換えて次へ。まだ選んでいなければ、最初の一致を見せる
    fn replace_one(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 選んだだけで本文に出ていない一致は、先に見せる
        if self.pointed {
            return self.enter_hit(window, cx);
        }
        let picked = self.picked.and_then(|i| self.rows.get(i)).and_then(Row::key);
        let current = self.tab().cloned();
        match (current, picked) {
            (Some(tab), Some((id, card, Some(nth)))) if tab.entity_id() == id => {
                let to = self.swap.read(cx).text().to_owned();
                tab.update(cx, |tab, cx| tab.replace(to, Some((card, nth)), window, cx));
            }
            _ => self.step(1, window, cx),
        }
    }

    fn replace_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.read(cx).text().trim().is_empty() {
            return self.say("先に、検索する文字を入れてください", None, cx);
        }
        let to = self.swap.read(cx).text().to_owned();
        match self.tab().cloned() {
            Some(tab) => tab.update(cx, |tab, cx| tab.replace(to, None, window, cx)),
            None => self.say("先にPDFを開いてください", None, cx),
        }
    }

    fn undo_replace(&mut self, tab: &Entity<Tab>, cx: &mut Context<Self>) -> bool {
        let done = tab.update(cx, |tab, cx| tab.undo_replace(cx));
        if done {
            self.say("置き換えを元に戻しました", None, cx);
        }
        done
    }

    fn toggle_side(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar = !self.sidebar;
        // 隠した所にフォーカスを残さない
        self.refocus(window, cx);
    }

    fn toggle_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.panel = !self.panel;
        if !self.panel {
            for opened in &self.tabs {
                opened.tab.update(cx, |tab, cx| tab.unpick(cx));
            }
        }
        self.refocus(window, cx);
    }

    /// 次か前の一致へ。端まで行ったら反対側へ回る
    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.next_hit(by) {
            self.pick(i, window, cx);
            self.list.scroll_to_item(i, ScrollStrategy::Center);
        }
    }

    fn next_hit(&self, by: isize) -> Option<usize> {
        let len = self.rows.len() as isize;
        let from = self.picked.map_or(if by > 0 { -1 } else { len }, |i| i as isize);
        (1..=len).map(|n| (from + by * n).rem_euclid(len) as usize).find(|&i| self.rows[i].key().is_some())
    }

    /// 矢印キーで次か前の一致を選ぶ。行き先は小窓で見せ、移るのはEnterで
    fn point(&mut self, by: isize, focus: FocusHandle, cx: &mut Context<Self>) {
        let Some(i) = self.next_hit(by) else { return };
        (self.picked, self.pointed) = (Some(i), true);
        self.list.scroll_to_item(i, ScrollStrategy::Nearest);
        self.aim(i, theme::row_middle(&self.list, i, ROW), Some(focus), cx);
        cx.notify();
    }

    /// 選んでおいた一致へ
    fn enter_hit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.picked {
            self.pick(i, window, cx);
        }
    }

    /// 結果の行の行き先を小窓で見せる。ほかのPDFの物は出さない
    fn aim(&self, i: usize, y: Pixels, focus: Option<FocusHandle>, cx: &mut Context<Self>) {
        let Some(tab) = self.tab().cloned() else { return };
        let key = self.rows.get(i).and_then(Row::key).filter(|(id, ..)| *id == tab.entity_id());
        let aim = key.and_then(|(_, at, nth)| {
            let page = if nth.is_some() { tab.read(cx).place(at)? } else { at as usize };
            Some(Aim { page, top: None, nth, y, focus })
        });
        tab.update(cx, |tab, cx| tab.aim(aim, cx));
    }

    fn hover_hit(&mut self, i: usize, on: bool, y: Pixels, cx: &mut Context<Self>) {
        if on {
            self.over = Some(i);
            self.aim(i, y, None, cx);
        } else if self.over == Some(i) {
            self.over = None;
            if let Some(tab) = self.tab().cloned() {
                tab.update(cx, |tab, cx| tab.aim(None, cx));
            }
        }
    }

    fn pick(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, to, nth)) = self.rows.get(i).and_then(Row::key) else { return };
        let Some(at) = self.tabs.iter().position(|t| t.tab.entity_id() == id) else { return };
        (self.picked, self.pointed) = (Some(i), false);
        (self.current, self.fresh) = (at, false);
        self.tabs[at].tab.clone().update(cx, |tab, cx| match nth {
            Some(nth) => tab.show_hit(to, nth, window, cx),
            None => tab.go_to(to as usize, window, cx),
        });
        cx.notify();
    }

    // ------------------------------------------------------------ キー

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (key, m) = (event.keystroke.key.as_str(), event.keystroke.modifiers);
        if self.macroing || self.dialog.is_some() || self.tab().is_some_and(|t| t.read(cx).printing().is_some()) {
            return;
        }
        if self.helping {
            if matches!(key, "escape" | "enter" | "f1") {
                self.close_help(window, cx);
            }
            return cx.stop_propagation();
        }
        if m.control && m.alt && key == "b" {
            self.toggle_panel(window, cx);
            return cx.stop_propagation();
        }
        if m.alt && !m.control && matches!(key, "left" | "right") {
            self.go_back(key == "left", cx);
            return cx.stop_propagation();
        }
        if m.alt || m.platform {
            return;
        }
        let tab = self.tab().cloned();
        let count = self.tabs.len();
        match (m.control, key) {
            (true, "o") => self.pick_files(window, cx),
            (true, "f" | "k") => self.focus_search(window, cx),
            (true, "i") => self.show_outline(window, cx),
            (true, "j" | "g") => _ = tab.map(|t| t.update(cx, |t, cx| t.ask_page(window, cx))),
            (true, "r") => _ = tab.map(|t| t.update(cx, |t, cx| t.turn(if m.shift { -90 } else { 90 }, window, cx))),
            (true, "n") => self.create_shelf(window, cx),
            (true, "h") => self.open_replace(window, cx),
            (true, "z") if !m.shift => {
                if let Some(tab) = tab.filter(|tab| !self.undo_replace(tab, cx)) {
                    return self.pass(&tab, event, window, cx);
                }
            }
            (false, "f11") if event.is_held => {}
            (false, "f11") => self.stop_or_open(window, cx),
            (false, "f6") => self.next_pane(m.shift, window, cx),
            (false, "up" | "down") if self.finding && self.input.focus_handle(cx).is_focused(window) => {
                self.point(if key == "up" { -1 } else { 1 }, self.input.focus_handle(cx), cx);
            }
            (false, "tab") if self.swapping(cx) => {
                let (find, swap) = (self.input.focus_handle(cx), self.swap.focus_handle(cx));
                match (find.is_focused(window), swap.is_focused(window)) {
                    (true, _) => swap.focus(window, cx),
                    (_, true) => find.focus(window, cx),
                    _ => return,
                }
            }
            (true, "b") if m.shift => self.toggle_side(window, cx),
            (true, "\\" | "¥") => _ = tab.map(|t| t.update(cx, |t, cx| t.split(window, cx))),
            (true, "t") => self.show_fresh(window, cx),
            (true, "d") if event.is_held => {}
            (true, "d") => _ = tab.map(|t| t.update(cx, |t, cx| t.mark_or_duplicate(window, cx))),
            (true, "tab") if self.fresh => self.show(if m.shift { count - 1 } else { 0 }, window, cx),
            (true, "tab") if count > 1 => {
                let by = if m.shift { count - 1 } else { 1 };
                self.show((self.current + by) % count, window, cx);
            }
            (true, "w") if self.fresh => self.show(self.current, window, cx),
            (true, "w") => self.close(self.current, window, cx),
            (false, "f1") => {
                self.helping = true;
                self.focus.focus(window, cx);
                cx.notify();
            }
            (false, "f2") | (true, "2") => _ = tab.map(|t| t.update(cx, |t, cx| t.set_mode(Mode::Edit, window, cx))),
            (false, "f3") | (true, "1") => _ = tab.map(|t| t.update(cx, |t, cx| t.set_mode(Mode::View, window, cx))),
            (true, "3") => _ = tab.map(|t| t.update(cx, |t, cx| t.spread(window, cx))),
            (true, "p") => _ = tab.map(|t| t.update(cx, |t, cx| t.print(window, cx))),
            (true, "b") if event.is_held => {}
            (true, "b") => _ = tab.map(|t| t.update(cx, |t, cx| t.shelve(None, Place::Current, window, cx))),
            (false, "f12") => _ = tab.map(|t| t.update(cx, |t, cx| t.save_new(window, cx))),
            (true, "s") if m.shift => _ = tab.map(|t| t.update(cx, |t, cx| t.save_new(window, cx))),
            (true, "s") if !event.is_held => _ = tab.map(|t| t.update(cx, |t, cx| t.save_over(window, cx))),
            (false, "s") if !event.is_held => {
                let Some(tab) = tab.filter(|t| t.read(cx).focused(window, cx) || self.results.is_focused(window)) else { return };
                tab.update(cx, |t, cx| t.shelve(None, Place::Current, window, cx));
            }
            (true, _) => {
                if let Some(tab) = tab {
                    self.pass(&tab, event, window, cx);
                }
                return;
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// 目次や一覧がアクティブなときの、本文のキー
    fn pass(&self, tab: &Entity<Tab>, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if tab.read(cx).focused(window, cx) || self.results.is_focused(window) {
            tab.update(cx, |tab, cx| tab.press(event, window, cx));
        }
    }

    // ------------------------------------------------------------ 画面

    fn side(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let head = drag_area(div().h(px(BAR)).flex_none().flex().items_center().gap(px(8.)).px(px(12.)))
            .child(img(icons::app_small()).size(px(24.)))
            .child(div().flex_1().font_weight(FontWeight::BOLD).child(APP))
            .child(self.side_button(cx));
        let search = div()
            .mx(px(10.))
            .h(px(34.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(7.))
            .px(px(10.))
            .rounded(px(10.))
            .bg(white().opacity(0.75))
            .border_1()
            .border_color(white())
            .child(theme::glyph(Icon::Search, 15.))
            .child(div().flex_1().min_w_0().child(self.input.clone()))
            .child(theme::key("Ctrl+F"));
        let swap = self.swapping(cx).then(|| {
            div()
                .mx(px(10.))
                .mt(px(6.))
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(theme::input_box(&self.swap).h(px(34.)).px(px(10.)).rounded(px(10.)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            theme::primary(button("replace-all", "すべて置換"))
                                .tooltip(tip("今見ているPDFの、見つかった所を全部置き換える"))
                                .on_click(cx.listener(|this, _, window, cx| this.replace_all(window, cx))),
                        )
                        .child(
                            button("replace-one", "1つずつ")
                                .tooltip(tip("選んでいる所だけを置き換えて、次へ進む (Enter)。飛ばすときは検索欄で Enter"))
                                .on_click(cx.listener(|this, _, window, cx| this.replace_one(window, cx))),
                        )
                        .child(div().flex_1())
                        .child(
                            icon_button("close-replace", Icon::Close)
                                .tooltip(tip("置換をやめる (Esc)"))
                                .on_click(cx.listener(|this, _, window, cx| this.close_replace(window, cx))),
                        ),
                )
        });
        let outline = self.tab().and_then(|t| t.read(cx).outline().cloned());
        let part = match outline {
            _ if self.finding && !self.tabs.is_empty() => self.results(cx).into_any_element(),
            Some(outline) => div().flex_1().min_h_0().child(outline).into_any_element(),
            None => div().flex_1().into_any_element(),
        };
        div()
            .id("side")
            .w(px(SIDE))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .child(head)
            .child(search)
            .children(swap)
            .child(self.files(cx))
            .when(self.tab().is_some() || self.finding && self.fresh, |d| d.child(self.parts(cx)))
            .child(part)
            .child(self.library(cx))
            .child(
                div().flex_none().flex().px(px(10.)).pb(px(8.)).child(
                    button("macros", "マクロ")
                        .text_color(rgb(theme::MUTED))
                        .child(theme::key("F11"))
                        .tooltip(tip("同じ手直しを、たくさんのPDFにまとめて行う。操作の記録もできる (F11)"))
                        .on_click(cx.listener(|this, _, window, cx| this.stop_or_open(window, cx))),
                ),
            )
            .on_drop(cx.listener(|this, files: &ExternalPaths, window, cx| {
                cx.stop_propagation();
                this.open(files.paths().to_vec(), window, cx);
            }))
    }

    fn side_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        icon_button("sidebar", Icon::Sidebar).occlude().tooltip(tip("左のメニューを出す・隠す (Ctrl+Shift+B)")).on_click(cx.listener(
            |this, _, window, cx| this.toggle_side(window, cx),
        ))
    }

    /// 開いているPDF
    fn files(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let files = self.tabs.iter().enumerate().filter(|(_, t)| t.tab.read(cx).shelf.is_none()).map(|(i, opened)| {
            let name = opened.tab.read(cx).name.clone();
            line(("tab", opened.tab.entity_id()), Icon::File, name.clone(), i == self.current && !self.fresh)
                .tooltip(tip(opened.tab.read(cx).origin.to_string_lossy().into_owned()))
                .on_click(cx.listener(move |this, _, window, cx| this.show(i, window, cx)))
                .on_mouse_down(MouseButton::Middle, cx.listener(move |this, _, window, cx| this.close(i, window, cx)))
                .child(small(("close", opened.tab.entity_id()), Icon::Close, "閉じる (Ctrl+W)").on_click(cx.listener(
                    move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close(i, window, cx);
                    },
                )))
        });
        let files: Vec<_> = files.collect();
        let empty = files.is_empty();
        div()
            .flex_none()
            .flex()
            .flex_col()
            .px(px(8.))
            .pt(px(8.))
            .child(
                title("開いているPDF")
                    .child(
                        button("open", "開く")
                            .tooltip(tip("PDFや画像を選んで、新しいタブで開く (Ctrl+O)"))
                            .on_click(cx.listener(|this, _, window, cx| this.pick_files(window, cx))),
                    )
                    .child(
                        icon_button("new-tab", Icon::Plus)
                            .tooltip(tip("新しいタブ。最近開いたPDFを選べる (Ctrl+T)"))
                            .on_click(cx.listener(|this, _, window, cx| this.show_fresh(window, cx))),
                    ),
            )
            .when(!empty, |d| d.child(div().id("files").max_h(px(FILES)).overflow_y_scroll().children(files)))
            .when(self.fresh, |d| {
                d.child(line("fresh", Icon::Plus, "新しいタブ".into(), true).child(
                    small("close-fresh", Icon::Close, "閉じる (Ctrl+W)")
                        .on_click(cx.listener(|this, _, window, cx| this.show(this.current, window, cx))),
                ))
            })
    }

    /// 目次と検索の切り替え
    fn parts(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let hits = self.hits();
        let find = if hits > 0 { format!("検索 {hits}") } else { "検索".to_owned() };
        let marks = self.tab().is_some_and(|t| t.read(cx).outline().is_some_and(|o| o.read(cx).keeps()));
        let part = |id, icon, text: SharedString, on: bool| {
            button(id, text).child(theme::glyph(icon, 15.)).flex_row_reverse().when(on, |b| b.bg(white().opacity(0.85)).font_weight(FontWeight::SEMIBOLD))
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .mx(px(10.))
            .mt(px(6.))
            .pt(px(6.))
            .pb(px(4.))
            .border_t_1()
            .border_color(black().opacity(0.08))
            .child(
                part("show-outline", Icon::Outline, "目次".into(), !self.finding)
                    .tooltip(tip("目次を出す (Ctrl+I)"))
                    .on_click(cx.listener(|this, _, window, cx| this.show_outline(window, cx))),
            )
            .child(
                part("show-results", Icon::Search, find.into(), self.finding)
                    .tooltip(tip("検索の結果を出す (Ctrl+F)"))
                    .on_click(cx.listener(|this, _, window, cx| this.focus_search(window, cx))),
            )
            .child(div().flex_1())
            .when(marks, |d| {
                d.child(icon_button("mark", Icon::MarkAdd).tooltip(tip("今の所にしおりを付ける (閲覧では Ctrl+D)")).on_click(cx.listener(
                    |this, _, window, cx| _ = this.tab().cloned().map(|t| t.update(cx, |t, cx| t.mark(window, cx))),
                )))
            })
    }

    /// シェルフ。どの画面でも下に出しておき、いつでもページを入れられるようにする
    fn library(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let shelves = self.shelves.iter().enumerate().map(|(n, shelf)| {
            let opened = self.shelf_tab(&shelf.dir, cx);
            let (open, rename, delete, dir) = (shelf.clone(), shelf.clone(), shelf.clone(), shelf.dir.clone());
            let target = self.target.as_ref() == Some(&shelf.dir);
            let note = format!("{}{}", if target { "追加先・" } else { "" }, self.pages_in(shelf));
            let name = div()
                .flex_1()
                .min_w_0()
                .child(div().truncate().child(shelf.name.clone()))
                .child(theme::key(note).when(target, |k| k.text_color(rgb(theme::BRAND)).font_weight(FontWeight::BOLD)));
            let aim = shelf.clone();
            line_with(("shelf", n), Icon::Shelf, name, opened.is_some_and(|i| i == self.current && !self.fresh))
                .h(px(48.))
                .when(target, |d| d.border_color(rgb(theme::BRAND)).bg(rgb(theme::TINT)).hover(|s| s.bg(rgb(theme::TINT))))
                .drag_over::<Dragged>(|s, _, _, _| s.bg(rgb(theme::TINT)).border_color(rgb(theme::BRAND)))
                .on_drop(cx.listener(move |this, dragged: &Dragged, window, cx| {
                    this.drop_on_shelf(Place::Dir(dir.clone()), dragged, window, cx);
                }))
                .tooltip(tip("クリックで加工の続きを開く。「追加先」のシェルフに、S キーや「シェルフへ」のページが入ります"))
                .on_click(cx.listener(move |this, _, window, cx| this.open_shelf(open.clone(), window, cx)))
                .when_some(opened, |d, i| {
                    d.child(small(("shelf-close", n), Icon::Close, "閉じる（中身は残ります）").on_click(cx.listener(
                        move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.close(i, window, cx);
                        },
                    )))
                })
                .when(!target, |d| {
                    d.child(small(("aim", n), Icon::Plus, "ここを追加先にする（開かずに選ぶ）").on_click(cx.listener(
                        move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.target = Some(aim.dir.clone());
                            this.say(format!("次のページは「{}」に入ります", aim.name), None, cx);
                        },
                    )))
                })
                .child(small(("rename", n), Icon::Edit, "名前を変更").on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_dialog(Ask::Rename(rename.clone()), window, cx);
                })))
                .child(small(("delete", n), Icon::Trash, "シェルフを削除").on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.delete_shelf(delete.clone(), window, cx);
                })))
        });
        let shelves: Vec<_> = shelves.collect();
        let about = "必要なページだけを集める所です。PDFを見ながら S を押すと、今のページが入ります。右の一覧からここへドラッグしても入ります";
        div()
            .flex_none()
            .flex()
            .flex_col()
            .mx(px(10.))
            .pt(px(6.))
            .pb(px(8.))
            .max_h(relative(0.35))
            .border_t_1()
            .border_color(black().opacity(0.08))
            .child(title("シェルフ").child(label("ページを集めてPDFを作る")))
            .when(shelves.is_empty(), |d| d.child(label(about).px(px(8.)).pb(px(6.))))
            .child(
                div().id("library").flex_1().min_h_0().overflow_y_scroll().children(shelves).child(
                    line("drop-new", Icon::Plus, "新しいシェルフ".into(), false)
                        .text_color(rgb(theme::MUTED))
                        .tooltip(tip("空のシェルフを作る (Ctrl+N)。ページをここへ落とすと、そのページが入ったシェルフができます"))
                        .drag_over::<Dragged>(|s, _, _, _| s.bg(rgb(theme::TINT)).border_color(rgb(theme::BRAND)))
                        .on_drop(cx.listener(|this, dragged: &Dragged, window, cx| this.drop_on_shelf(Place::New, dragged, window, cx)))
                        .on_click(cx.listener(|this, _, window, cx| this.create_shelf(window, cx))),
                ),
            )
    }

    fn pages_in(&self, shelf: &Shelf) -> String {
        match self.counts.get(&shelf.pdf) {
            _ if shelf.is_empty() => "まだ空".into(),
            Some(count) => format!("{count} ページ"),
            None => "…".into(),
        }
    }

    fn hits(&self) -> usize {
        self.rows.iter().map(|r| if let Row::Head { total, .. } = r { *total } else { 0 }).sum()
    }

    fn results(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let hits = self.hits();
        let blank = self.input.read(cx).text().trim().is_empty();
        let (done, all) = self.tabs.iter().map(|t| t.tab.read(cx).indexed()).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        let summary = match (done < all, hits) {
            _ if blank => "上の欄に文字を入れると、開いている全部のPDFから探します".into(),
            (true, _) => format!("{hits} 件（{done} / {all} ページまで調べました）"),
            (false, 0) => "見つかりません".into(),
            (false, _) => format!("{hits} 件　↑↓で選びEnterで移動"),
        };
        let list = uniform_list(
            "results",
            self.rows.len(),
            cx.processor(|this, range: Range<usize>, window, cx| {
                let active = this.results.is_focused(window) || this.input.focus_handle(cx).is_focused(window);
                range.map(|i| this.result(i, active, cx)).collect::<Vec<_>>()
            }),
        );
        div()
            .id("found")
            .track_focus(&self.results)
            .on_key_down(cx.listener(Self::results_key))
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .pl(px(18.))
                    .pr(px(10.))
                    .py(px(4.))
                    .child(label(summary).flex_1().min_w_0())
                    .when(!self.swapping(cx) && !blank, |d| {
                        d.child(
                            button("replace", "置換")
                                .tooltip(tip("見つけた文字を置き換える (Ctrl+H)"))
                                .on_click(cx.listener(|this, _, window, cx| this.open_replace(window, cx))),
                        )
                    }),
            )
            .child(list.track_scroll(&self.list).flex_1().px(px(8.)))
    }

    fn result(&self, i: usize, active: bool, cx: &mut Context<Self>) -> AnyElement {
        let row = div().id(i).h(px(ROW)).w_full().px(px(10.)).flex().items_center().gap(px(8.)).rounded(px(10.)).overflow_hidden();
        let on = self.picked == Some(i);
        let row = match &self.rows[i] {
            Row::Head { name, total } => {
                return row
                    .items_end()
                    .pb(px(6.))
                    .text_size(px(12.))
                    .text_color(rgb(theme::MUTED))
                    .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(name.clone()))
                    .child(total.to_string())
                    .into_any_element();
            }
            Row::Page { page, .. } => row.child(theme::glyph(Icon::File, 16.)).child(format!("{} ページへ移動", page + 1)),
            Row::Hit { hit, .. } => {
                let skip = hit.before.chars().count().saturating_sub(BEFORE);
                let before: String = hit.before.chars().skip(skip).collect();
                let found = before.len()..before.len() + hit.found.len();
                let style = HighlightStyle {
                    background_color: Some(rgb(0xffd98a).into()),
                    font_weight: Some(FontWeight::BOLD),
                    ..Default::default()
                };
                let text = StyledText::new(format!("{before}{}{}", hit.found, hit.after)).with_highlights([(found, style)]);
                row.child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().child(text))
                    .child(label((hit.page + 1).to_string()).flex_none())
            }
        };
        row.cursor_pointer()
            .border_1()
            .border_color(transparent_black())
            .when(on, |d| d.bg(white().opacity(0.85)).shadow_sm())
            .when(on && active, |d| d.border_color(rgb(theme::BRAND)))
            .hover(|s| s.bg(white().opacity(if on { 0.85 } else { 0.45 })))
            .on_hover(cx.listener(move |this, on: &bool, window, cx| this.hover_hit(i, *on, window.mouse_position().y, cx)))
            .on_click(cx.listener(move |this, _, window, cx| this.pick(i, window, cx)))
            .into_any_element()
    }

    fn top(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let room = f32::from(window.viewport_size().width) - if self.sidebar { SIDE } else { 0. };
        let bar = self.tab().cloned().map(|tab| {
            let pages = tab.clone();
            let to = self.target().map_or("新しいシェルフ".to_owned(), |s| format!("「{}」", s.name));
            let help = format!("今のページ（一覧では選んだページ）だけを{to}に入れる (S)");
            let shelf = div()
                .flex()
                .child(
                    button("shelve", "")
                        .child(theme::glyph(Icon::Shelf, 17.))
                        .when(room > 900., |b| b.child(div().max_w(px(150.)).truncate().child(to)).child("に入れる"))
                        .child(theme::key("S"))
                        .tooltip(tip(help))
                        .on_click(cx.listener(move |_, _, window, cx| {
                            tab.update(cx, |tab, cx| tab.shelve(None, Place::Current, window, cx));
                        })),
                )
                .child(
                    icon_button("shelve-pages", Icon::More).w(px(24.)).tooltip(tip("ページ番号と入れ先を指定してシェルフに入れる")).on_click(
                        cx.listener(move |this, _, window, cx| {
                            let to = this.target.clone().map_or(Place::New, Place::Dir);
                            this.open_dialog(Ask::Pages { tab: pages.clone(), to }, window, cx);
                        }),
                    ),
                )
                .into_any_element();
            self.tabs[self.current].tab.update(cx, |tab, cx| tab.bar(room < 860., shelf, window, cx))
        });
        let empty = bar.is_none();
        drag_area(div().h(px(BAR)).flex_none().flex().items_center().gap(px(8.)).pl(px(8.)))
            .when(!self.sidebar, |d| d.child(self.side_button(cx)))
            .children(bar)
            .when(empty, |d| d.child(div().flex_1()))
            .when(room_for_panel(window) && self.tab().is_some_and(|t| t.read(cx).beside().is_some()), |d| {
                d.child(
                    icon_button("panel", Icon::Panel)
                        .occlude()
                        .when(self.panel, |b| b.text_color(rgb(theme::BRAND)))
                        .tooltip(tip("右のページ一覧を出す・隠す (Ctrl+Alt+B)"))
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_panel(window, cx))),
                )
            })
            .children(self.update_button(cx))
            .child(self.window_buttons(window, cx))
    }

    /// 最小化・最大化・閉じる。Windowsでは、押したときの動きもOSに任せる
    fn window_buttons(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let middle = if window.is_maximized() { Icon::Restore } else { Icon::Maximize };
        let one = |id: &'static str, icon, area, run: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let close = area == WindowControlArea::Close;
            div()
                .id(id)
                .w(px(44.))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .occlude()
                .window_control_area(area)
                .hover(|s| if close { s.bg(rgb(0xe81123)).text_color(white()) } else { s.bg(black().opacity(0.08)) })
                .child(theme::glyph(icon, 15.))
                .when(!cfg!(windows), |d| d.on_click(cx.listener(move |this, _, window, cx| run(this, window, cx))))
        };
        div()
            .flex()
            .flex_none()
            .h_full()
            .child(one("minimize", Icon::Minimize, WindowControlArea::Min, |_, window, _| window.minimize_window()))
            .child(one("maximize", middle, WindowControlArea::Max, |_, window, _| window.zoom_window()))
            .child(one("close-window", Icon::Close, WindowControlArea::Close, |this, window, cx| {
                if this.quit(window, cx) {
                    window.remove_window();
                }
            }))
    }

    /// 何も開いていないときと、新しいタブ
    fn empty(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let half = |title: &'static str| div().flex_1().min_w_0().flex().flex_col().child(self::title(title));
        let recent = self.recent.iter().enumerate().map(|(n, pdf)| {
            let (open, forget) = (pdf.clone(), pdf.clone());
            let dir = pdf.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
            let name = div().flex_1().min_w_0().child(div().truncate().child(file_name(pdf))).child(div().truncate().child(theme::key(dir)));
            line_with(("recent", n), Icon::File, name, false)
                .h(px(48.))
                .hover(|s| s.bg(rgb(theme::TINT)))
                .tooltip(tip(pdf.to_string_lossy().into_owned()))
                .on_click(cx.listener(move |this, _, window, cx| this.open(vec![open.clone()], window, cx)))
                .child(small(("forget", n), Icon::Close, "この一覧から外す（PDFは消えません）").on_click(cx.listener(
                    move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.forget_recent(Some(&forget), cx);
                    },
                )))
        });
        let recent: Vec<_> = recent.collect();
        let shelves = self.shelves.iter().enumerate().map(|(n, shelf)| {
            let open = shelf.clone();
            let name = div().flex_1().min_w_0().child(div().truncate().child(shelf.name.clone())).child(theme::key(self.pages_in(shelf)));
            line_with(("start-shelf", n), Icon::Shelf, name, false)
                .h(px(48.))
                .hover(|s| s.bg(rgb(theme::TINT)))
                .on_click(cx.listener(move |this, _, window, cx| this.open_shelf(open.clone(), window, cx)))
        });
        let shelves: Vec<_> = shelves.collect();
        let steps = [
            ("1", "ページを入れる", "PDFを見ながら S を押すと、今のページがシェルフに入ります"),
            ("2", "整える", "シェルフを開いて、並べ替えや書き込みをします。元のPDFは変わりません"),
            ("3", "使う", "保存や印刷で、集めたページが1つのPDFになります"),
        ];
        let steps = steps.map(|(n, head, text)| {
            div()
                .flex_1()
                .min_w_0()
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .rounded(px(12.))
                .bg(rgb(theme::DESK))
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(div().text_color(rgb(theme::BRAND)).child(n))
                        .child(head),
                )
                .child(label(text))
        });
        div().id("start").size_full().overflow_y_scroll().rounded(px(theme::ROUND)).bg(rgb(theme::PANEL)).child(
            div()
                .w_full()
                .max_w(px(820.))
                .mx_auto()
                .px(px(28.))
                .py(px(32.))
                .flex()
                .flex_col()
                .gap(px(22.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(18.))
                        .child(img(icons::app()).size(px(72.)).flex_none())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(div().text_size(px(20.)).line_height(px(30.)).font_weight(FontWeight::BOLD).child("PDFや画像をここに落としてください"))
                                .child(label("1つなら閲覧で開きます。複数なら、つなげて並べ替えられます")),
                        )
                        .child(
                            theme::primary(button("open-first", "PDFを開く (Ctrl+O)"))
                                .flex_none()
                                .h(px(38.))
                                .px(px(22.))
                                .rounded(px(12.))
                                .on_click(cx.listener(|this, _, window, cx| this.pick_files(window, cx))),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(24.))
                        .child(
                            half("最近開いたPDF")
                                .when(recent.is_empty(), |d| d.child(label("まだありません").px(px(10.))))
                                .when(!recent.is_empty(), |d| {
                                    d.children(recent).child(
                                        div().flex().child(
                                            button("forget-all", "一覧を消す")
                                                .text_color(rgb(theme::MUTED))
                                                .on_click(cx.listener(|this, _, _, cx| this.forget_recent(None, cx))),
                                        ),
                                    )
                                }),
                        )
                        .child(
                            half("シェルフ")
                                .when(shelves.is_empty(), |d| d.child(label("まだありません").px(px(10.))))
                                .children(shelves),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(title("シェルフの使い方：ページを集めて、1つのPDFを作る"))
                        .child(div().flex().gap(px(10.)).children(steps)),
                ),
        )
    }

    fn forget_recent(&mut self, pdf: Option<&Path>, cx: &mut Context<Self>) {
        if let Err(e) = places::forget_recent(pdf) {
            self.say(format!("一覧を変えられませんでした: {e}"), None, cx);
        }
        self.recent = places::recent();
        cx.notify();
    }

    fn notice(&self, notice: &Notice, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let file = notice.file.clone();
        let undo = notice.undo.clone();
        let keep = notice.keep.clone().filter(|tab| self.tabs.iter().any(|t| t.tab == *tab));
        let shelf = notice.shelf.as_ref().and_then(|dir| self.shelf(dir)).cloned();
        let action = |id, text, run: fn(&Path, &App)| {
            let file = file.clone();
            button(id, text).text_color(rgb(0xffb4ad)).hover(|s| s.bg(white().opacity(0.12))).on_click(move |_, _, cx| {
                if let Some(file) = &file {
                    run(file, cx);
                }
            })
        };
        let bar = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .min_h(px(42.))
            .max_w(px(640.))
            .px(px(16.))
            .py(px(6.))
            .rounded(px(14.))
            .bg(rgb(theme::INK))
            .text_color(white())
            .shadow_lg()
            .occlude()
            .child(div().min_w_0().child(notice.text.clone()))
            .when_some(undo, |d, tab| {
                d.child(
                    button("undo-replace", "元に戻す")
                        .text_color(rgb(0xffb4ad))
                        .hover(|s| s.bg(white().opacity(0.12)))
                        .tooltip(tip("置き換えた分をまとめて元に戻す (Ctrl+Z)"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.undo_replace(&tab, cx) {
                                this.say("その後に別の変更をしたので、ここからは戻せません。編集画面の Ctrl+Z で1つずつ戻せます", None, cx);
                            }
                        })),
                )
            })
            .when_some(keep, |d, tab| {
                d.child(
                    button("notice-keep", "後で直せるように残す")
                        .text_color(rgb(0xffb4ad))
                        .hover(|s| s.bg(white().opacity(0.12)))
                        .tooltip(tip("図形や文字を選び直せるまま、シェルフに残して続ける。元のPDFは変わりません"))
                        .on_click(cx.listener(move |_, _, window, cx| tab.update(cx, |tab, cx| tab.keep(false, window, cx)))),
                )
            })
            .when_some(shelf, |d, shelf| {
                d.child(
                    button("notice-shelf", "シェルフを開く")
                        .text_color(rgb(0xffb4ad))
                        .hover(|s| s.bg(white().opacity(0.12)))
                        .on_click(cx.listener(move |this, _, window, cx| this.open_shelf(shelf.clone(), window, cx))),
                )
            })
            .when(file.is_some(), |d| {
                d.child(action("open-saved", "開く", |file, cx| cx.open_with_system(file)))
                    .child(action("show-saved", "フォルダーを表示", |file, cx| cx.reveal_path(file)))
            });
        // 閲覧の倍率と定規の帯に重ねない
        div().absolute().bottom(px(124.)).left_0().right_0().flex().justify_center().child(bar)
    }

    fn close_help(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.helping = false;
        self.refocus(window, cx);
    }

    fn help_view(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let part = |(title, keys): &(&'static str, &[(&'static str, &'static str)])| {
            let row = |(key, text): &(&'static str, &'static str)| {
                div().flex().items_center().h(px(25.)).child(div().w(px(138.)).flex_none().child(theme::key(*key))).child(*text)
            };
            div()
                .flex()
                .flex_col()
                .pb(px(12.))
                .child(div().pb(px(3.)).font_weight(FontWeight::BOLD).text_color(rgb(theme::BRAND)).child(*title))
                .children(keys.iter().map(row))
        };
        let column = |parts: &[(&'static str, &[(&'static str, &'static str)])]| div().flex_1().min_w_0().children(parts.iter().map(part));
        let panel = div()
            .id("help")
            .w(px(900.))
            .max_w(relative(0.94))
            .max_h(relative(0.94))
            .overflow_y_scroll()
            .p(px(20.))
            .rounded(px(16.))
            .bg(rgb(theme::PANEL))
            .shadow_lg()
            // 中を押しても閉じない
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .pb(px(10.))
                    .child(div().flex_1().text_size(px(16.)).font_weight(FontWeight::BOLD).child("キーの一覧"))
                    .child(
                        icon_button("close-help", Icon::Close)
                            .tooltip(tip("閉じる (Esc)"))
                            .on_click(cx.listener(|this, _, window, cx| this.close_help(window, cx))),
                    ),
            )
            .child(div().flex().gap(px(24.)).child(column(HELP[0])).child(column(HELP[1])))
            .child(self.about(cx));
        div()
            .id("help-back")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(black().opacity(0.3))
            .occlude()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
                window.prevent_default();
                this.close_help(window, cx);
            }))
            .child(panel)
    }

    fn dialog_view(&self, dialog: &Dialog, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (title, ok) = match &dialog.ask {
            Ask::Rename(_) => ("シェルフの名前", "変更"),
            Ask::Mark(..) => ("しおりの名前", "変更"),
            Ask::Pages { .. } => ("シェルフに入れるページ", "入れる"),
        };
        let places = match &dialog.ask {
            Ask::Rename(_) | Ask::Mark(..) => None,
            Ask::Pages { tab, to } => {
                let own = tab.read(cx).shelf.as_ref().map(|s| s.dir.clone());
                let others = self.shelves.iter().filter(|s| Some(&s.dir) != own.as_ref());
                let all = std::iter::once((Place::New, "新しいシェルフ".to_owned())).chain(others.map(|s| (Place::Dir(s.dir.clone()), s.name.clone())));
                let places = all.enumerate().map(|(n, (dir, name))| {
                    let icon = if dir == Place::New { Icon::Plus } else { Icon::Shelf };
                    line(("place", n), icon, name.into(), *to == dir).when(*to == dir, |d| d.bg(rgb(theme::TINT))).on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Some(Dialog { ask: Ask::Pages { to, .. }, .. }) = &mut this.dialog {
                                *to = dir.clone();
                            }
                            cx.notify();
                        },
                    ))
                });
                let places: Vec<_> = places.collect();
                Some(div().id("places").max_h(px(220.)).overflow_y_scroll().children(places))
            }
        };
        let panel = div()
            .w(px(400.))
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .rounded(px(16.))
            .bg(rgb(theme::PANEL))
            .shadow_lg()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(theme::input_box(&dialog.input))
            .children(dialog.error.clone().map(|e| div().text_color(rgb(theme::WARN)).child(e)))
            .children(places.map(|places| div().child(label("入れ先").pb(px(4.))).child(places)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(button("cancel", "キャンセル").on_click(cx.listener(|this, _, window, cx| this.close_dialog(window, cx))))
                    .child(theme::primary(button("ok", ok)).on_click(cx.listener(|this, _, window, cx| this.confirm_dialog(window, cx)))),
            );
        div()
            .id("shell-dialog")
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
}

fn room_for_panel(window: &Window) -> bool {
    f32::from(window.viewport_size().width) >= ROOMY
}

/// 一覧の見出し
fn title(text: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .min_h(px(30.))
        .px(px(10.))
        .child(label(text).flex_1().font_weight(FontWeight::SEMIBOLD))
}

/// つかんで窓を動かせる所
fn drag_area(area: Div) -> Div {
    let area = area.window_control_area(WindowControlArea::Drag);
    if cfg!(windows) { area } else { area.on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move()) }
}

/// 左の一覧の1行
fn line(id: impl Into<ElementId>, icon: Icon, name: SharedString, on: bool) -> Stateful<Div> {
    line_with(id, icon, div().flex_1().min_w_0().truncate().child(name), on)
}

fn line_with(id: impl Into<ElementId>, icon: Icon, name: Div, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .group("line")
        .h(px(36.))
        .w_full()
        .px(px(10.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(10.))
        .border_1()
        .border_color(transparent_black())
        .cursor_pointer()
        .when(on, |d| d.bg(white().opacity(0.85)).shadow_sm().font_weight(FontWeight::SEMIBOLD))
        .hover(|s| s.bg(white().opacity(if on { 0.85 } else { 0.45 })))
        .child(theme::glyph(icon, 16.))
        .child(name)
}

/// 行を指している間だけ出るボタン
fn small(id: impl Into<ElementId>, icon: Icon, help: &'static str) -> Stateful<Div> {
    icon_button(id, icon).size(px(22.)).opacity(0.).group_hover("line", |s| s.opacity(1.)).tooltip(tip(help))
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.tab() {
            Some(tab) => tab.clone().into_any_element(),
            None => self.empty(cx).into_any_element(),
        };
        let card = div()
            .id("body")
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .rounded(px(theme::ROUND))
            .overflow_hidden()
            .shadow_md()
            .child(body)
            .children(self.notice.as_ref().map(|notice| self.notice(notice, cx)))
            .on_drop(cx.listener(|this, files: &ExternalPaths, window, cx| {
                this.open_joined(files.paths().to_vec(), window, cx);
            }));
        let panel = self.tab().filter(|_| self.panel && room_for_panel(window)).and_then(|t| t.read(cx).beside());
        // 本文が細くなりすぎないようにする
        let most = f32::from(window.viewport_size().width) - if self.sidebar { SIDE } else { 0. } - 400.;
        let width = self.panel_width.min(most.max(*PANEL_WIDTH.start()));
        let content = div()
            .flex_1()
            .min_h_0()
            .flex()
            .pr(px(8.))
            .pb(px(8.))
            .when(!self.sidebar, |d| d.pl(px(8.)))
            .child(card)
            .when_some(panel, |d, grid| {
                d.child(
                    div()
                        .id("resize")
                        .w(px(8.))
                        .h_full()
                        .flex_none()
                        .cursor(CursorStyle::ResizeLeftRight)
                        .on_drag(Resize, |_, _, _, cx| cx.new(|_| Resize)),
                )
                .child(div().w(px(width)).h_full().flex_none().rounded(px(theme::ROUND)).overflow_hidden().shadow_md().child(grid))
            });
        theme::root()
            .relative()
            .on_drag_move(cx.listener(|this, e: &DragMoveEvent<Resize>, _, cx| {
                let width = f32::from(e.bounds.right() - e.event.position.x) - 12.;
                this.panel_width = width.clamp(*PANEL_WIDTH.start(), *PANEL_WIDTH.end());
                cx.notify();
            }))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_mouse_down(MouseButton::Navigate(NavigationDirection::Back), cx.listener(|this, _, _, cx| this.go_back(true, cx)))
            .on_mouse_down(MouseButton::Navigate(NavigationDirection::Forward), cx.listener(|this, _, _, cx| this.go_back(false, cx)))
            .when(self.sidebar, |d| d.child(self.side(cx)))
            .child(div().flex_1().min_w_0().h_full().flex().flex_col().child(self.top(window, cx)).children(self.recording.as_ref().map(|r| self.recording_bar(r, cx))).child(content))
            .children(self.tab().and_then(|tab| tab.read(cx).printing().cloned()))
            .children(self.macros.as_ref().filter(|_| self.macroing).map(|(macros, _)| macros.clone()))
            .children(self.helping.then(|| self.help_view(cx)))
            .children(self.dialog.as_ref().map(|dialog| self.dialog_view(dialog, cx)))
    }
}
