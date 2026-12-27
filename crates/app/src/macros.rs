//! マクロの画面（F11）。手順を日本語のまま並べて作り、PDFにまとめて行う。
//!
//! 文章（Rhai）は「中身を見る」を押したときと、文章で書かれたマクロを開いたときだけ見せる。
//! 閉じても、作りかけの手順は残る。

use crate::editor::{ask, file_name};
use crate::icons::Icon;
use crate::text_input::{InputEvent, TextInput};
use crate::theme::{self, button, icon_button, label, pressed, primary, tip};
use crate::tryout::{Back, Sheets, Tryout};
use gpui::{prelude::*, *};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use itosiki_cli::batch::{self, Out, Report};
use itosiki_cli::record::Recorded;
use itosiki_cli::steps::{KINDS, Kind, PLACES, Recipe, Step};
use itosiki_cli::{library, macros};
use itosiki_core::{Result, workfile};

/// 窓の端との間と、画面の大きさの上限
const EDGE: f32 = 24.;
const LARGEST: Size<f32> = Size { width: 1080., height: 820. };
const SIDE: f32 = 236.;
/// 結果の一覧に出す数
const SHOWN: usize = 300;
/// Excelの一覧のうち、結果で見せる行の数
const LINES: usize = 8;
const BLACK: &str = "#000000";
/// 説明の表の桁が揃う字
const CODE: &str = "MS Gothic";

/// 差し込みの名前と、入れる文字。終わりの2つはページに書くときだけ
const FILL: [(&str, &str); 5] =
    [("日付", "{日付}"), ("年月日", "{年月日}"), ("元の名前", "{名前}"), ("ページ番号", "{ページ}"), ("全ページ数", "{全ページ}")];
const FILL_NAME: usize = 3;

pub enum Answer {
    Close,
    /// 操作を記録したい
    Record,
    /// 開いているPDFにした編集を、手順にしたい
    Edits,
}

/// 手順の入力欄の順番
#[derive(Clone, Copy)]
enum Field {
    Pages,
    Find,
    Text,
    Size,
    Margin,
}

const FIELDS: [Field; 5] = [Field::Find, Field::Text, Field::Pages, Field::Size, Field::Margin];

fn slot(step: &mut Step, field: Field) -> &mut String {
    match field {
        Field::Pages => &mut step.pages,
        Field::Find => &mut step.find,
        Field::Text => &mut step.text,
        Field::Size => &mut step.size,
        Field::Margin => &mut step.margin,
    }
}

/// その種類で使う欄
fn uses(kind: Kind, field: Field) -> bool {
    use Kind::*;
    match field {
        Field::Pages => true,
        Field::Find => matches!(kind, Replace | Erase),
        Field::Text => matches!(kind, Replace | Text | Put),
        Field::Size => matches!(kind, Replace | Text | Put),
        Field::Margin => kind == Text,
    }
}

struct Row {
    /// 入力欄の文字は入っていない
    step: Step,
    inputs: [Entity<TextInput>; 5],
    _subscriptions: Vec<Subscription>,
}

impl Row {
    fn step(&self, cx: &App) -> Step {
        let mut step = self.step.clone();
        for (field, input) in FIELDS.into_iter().zip(&self.inputs) {
            *slot(&mut step, field) = input.read(cx).text().to_owned();
        }
        step
    }
}

/// 行う相手
enum Target {
    Open,
    Files(Vec<PathBuf>),
    Folder(PathBuf),
}

struct Run {
    real: bool,
    done: Arc<AtomicUsize>,
    all: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

struct Results {
    real: bool,
    dir: PathBuf,
    script: String,
    files: Vec<PathBuf>,
    list: std::result::Result<Vec<Report>, SharedString>,
}

/// 仕上がりを見せている所
enum Look {
    None,
    /// 作っている。捨てると、できても見せない
    Making { _task: Task<()> },
    On { view: Entity<Tryout>, _heard: Subscription },
    Failed(SharedString),
}

pub struct Macros {
    list: Vec<(String, String)>,
    /// AIが置いた、まだ登録していない下書き
    drafts: Vec<(String, String)>,
    /// 確かめている下書きの名前
    draft: Option<String>,
    /// 直している、登録したマクロの名前
    opened: Option<String>,
    /// 最後に保存したか開いたときの内容
    kept: (String, Recipe),
    kept_script: Option<String>,
    name: Entity<TextInput>,
    save_as: Entity<TextInput>,
    join: bool,
    rows: Vec<Row>,
    /// 欄を広げている手順
    wide: Option<usize>,
    /// 手で書いたマクロの文章。手順には直せない
    script: Option<(Entity<TextInput>, [Subscription; 2])>,
    /// 書き方の説明を出している
    guide: bool,
    scroll: ScrollHandle,
    /// 外から取り込んで、まだ保存していない。保存するまで動かさない
    foreign: bool,
    adding: bool,
    showing: bool,
    notes: Vec<SharedString>,
    trouble: Option<SharedString>,
    /// 記録を手順にしている
    making: bool,
    /// 今のタブのPDF
    current: Option<PathBuf>,
    /// 今のタブに、手順にできる編集があるか
    editing: bool,
    target: Target,
    /// 選んだ保存先。無ければ、相手と同じ場所の「マクロの結果」
    dir: Option<PathBuf>,
    /// 中のフォルダーのPDFにも行う
    deep: bool,
    overwrite: bool,
    running: Option<Run>,
    results: Option<Results>,
    look: Look,
    /// 仕上がりを見ている、結果の番号
    seen: usize,
    focus: FocusHandle,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<Answer> for Macros {}

fn listen(input: &Entity<TextInput>, window: &mut Window, cx: &mut Context<Macros>) -> Subscription {
    cx.subscribe_in(input, window, |this: &mut Macros, _, event, _, cx| match event {
        InputEvent::Changed => {
            this.changed(cx);
        }
        InputEvent::Cancel => cx.emit(Answer::Close),
        InputEvent::Confirm | InputEvent::Previous => {}
    })
}

impl Macros {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let recipe = Recipe::default();
        let name = cx.new(|cx| TextInput::new("", "例: 日付を入れて表紙を外す", false, cx));
        let save_as = cx.new(|cx| TextInput::new(&recipe.name, "", false, cx));
        // AIのソフトから戻ったときに、置かれた下書きを出す
        let back = cx.observe_window_activation(window, |this: &mut Self, window, cx| {
            if window.is_window_active() {
                this.reload(cx);
            }
        });
        let subscriptions = [listen(&name, window, cx), listen(&save_as, window, cx), back];
        let mut this = Self {
            list: Vec::new(),
            drafts: Vec::new(),
            draft: None,
            opened: None,
            kept: (String::new(), recipe),
            kept_script: None,
            name,
            save_as,
            join: false,
            rows: Vec::new(),
            wide: None,
            script: None,
            guide: false,
            scroll: ScrollHandle::new(),
            foreign: false,
            adding: false,
            showing: false,
            notes: Vec::new(),
            trouble: None,
            making: false,
            current: None,
            editing: false,
            target: Target::Open,
            dir: None,
            deep: false,
            overwrite: false,
            running: None,
            results: None,
            look: Look::None,
            seen: 0,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.reload(cx);
        this
    }

    /// 画面を出すとき。`current`は今のタブのPDF。`editing`は、今のタブの編集を手順にできるか
    pub fn shown(&mut self, current: Option<PathBuf>, editing: bool, window: &mut Window, cx: &mut Context<Self>) {
        (self.current, self.editing) = (current, editing);
        self.reload(cx);
        self.focus.focus(window, cx);
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        match library::all().and_then(|list| Ok((list, library::drafts()?))) {
            Ok((list, drafts)) => (self.list, self.drafts) = (list, drafts),
            Err(e) => self.trouble = Some(e.to_string().into()),
        }
        cx.notify();
    }

    // ------------------------------------------------------------ 手順

    fn recipe(&self, cx: &App) -> Recipe {
        let steps = self.rows.iter().map(|r| r.step(cx)).collect();
        Recipe { steps, join: self.join, name: self.save_as.read(cx).text().to_owned() }
    }

    /// 手で書いた文章
    fn written(&self, cx: &App) -> Option<String> {
        self.script.as_ref().map(|(input, _)| input.read(cx).text().to_owned())
    }

    fn text(&self, cx: &App) -> Result<String> {
        self.written(cx).map_or_else(|| self.recipe(cx).script(), Ok)
    }

    /// 保存していない変更があるか
    pub fn dirty(&self, cx: &App) -> bool {
        let (name, recipe) = &self.kept;
        let script = self.written(cx);
        self.foreign || self.name.read(cx).text() != name || script != self.kept_script || (script.is_none() && self.recipe(cx) != *recipe)
    }

    fn row(&self, step: Step, window: &mut Window, cx: &mut Context<Self>) -> Row {
        let mut from = step.clone();
        let must = matches!(step.kind, Kind::Keep | Kind::Delete);
        let inputs = FIELDS.map(|field| {
            let hint = match field {
                Field::Pages if must => "例: 1, 3-5",
                Field::Pages => "全部（例: 1, 3-5, 2-）",
                Field::Find => "探す文字",
                Field::Text => "文字",
                Field::Size if step.kind == Kind::Replace => "元のまま",
                Field::Size | Field::Margin => "おまかせ",
            };
            let long = matches!(field, Field::Text) && step.kind != Kind::Replace;
            cx.new(|cx| TextInput::new(slot(&mut from, field), hint, long, cx))
        });
        let subscriptions = inputs.iter().map(|input| listen(input, window, cx)).collect();
        Row { step, inputs, _subscriptions: subscriptions }
    }

    /// 内容を入れ替える
    fn put(&mut self, name: &str, recipe: Recipe, window: &mut Window, cx: &mut Context<Self>) {
        self.name.update(cx, |input, cx| input.set_text(name, cx));
        self.save_as.update(cx, |input, cx| input.set_text(&recipe.name, cx));
        self.rows = recipe.steps.iter().map(|step| self.row(step.clone(), window, cx)).collect();
        self.join = recipe.join;
        self.kept = (name.to_owned(), recipe);
        (self.opened, self.draft, self.script, self.kept_script) = (None, None, None, None);
        (self.foreign, self.guide) = (false, false);
        self.scroll.set_offset(Point::default());
        (self.wide, self.adding, self.showing) = (None, false, false);
        (self.trouble, self.results) = (None, None);
        self.notes.clear();
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// マクロの文章を出す。画面で作った物なら手順に戻す
    fn put_script(&mut self, name: &str, script: &str, window: &mut Window, cx: &mut Context<Self>) {
        let script = script.replace("\r\n", "\n");
        let recipe = Recipe::read(&script);
        let by_hand = recipe.is_none();
        self.put(name, recipe.unwrap_or_default(), window, cx);
        if by_hand {
            self.write(&script, window, cx);
            self.kept_script = Some(script);
        }
    }

    /// 文章で直す欄を出す
    fn write(&mut self, script: &str, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| TextInput::code(script, cx));
        let follow = cx.observe_in(&input, window, |_, _, window, cx| {
            // 描いた後でないと、カーソルの場所が決まらない
            cx.on_next_frame(window, |this, window, cx| this.follow(window, cx));
        });
        self.script = Some((input.clone(), [listen(&input, window, cx), follow]));
        self.showing = false;
    }

    /// 文章のカーソルが見える所まで送る
    fn follow(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some((input, _)) = &self.script else { return };
        if !input.focus_handle(cx).is_focused(window) {
            return;
        }
        let ((top, bottom), view) = (input.read(cx).caret(), self.scroll.bounds());
        let by = if top < view.top() {
            view.top() - top
        } else if bottom > view.bottom() {
            view.bottom() - bottom
        } else {
            return;
        };
        self.scroll.set_offset(self.scroll.offset() + point(px(0.), by));
        cx.notify();
    }

    /// 手順を文章に変える。手順には戻せない
    fn rewrite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.text(cx) {
            Ok(text) => {
                // 手順に戻すための行は、直した文章と食い違うので残さない
                let text: Vec<_> = text.lines().filter(|l| !l.starts_with("//= ")).collect();
                self.write(&(text.join("\n") + "\n"), window, cx);
                self.changed(cx);
            }
            Err(e) => self.trouble = Some(e.to_string().into()),
        }
        cx.notify();
    }

    /// 作りかけがあれば確かめてから`then`を行う
    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>, then: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static) {
        if self.running.is_some() || self.making {
            return;
        }
        if !self.dirty(cx) {
            return then(self, window, cx);
        }
        let answer = ask(PromptLevel::Warning, "作りかけのマクロがあります", "保存していない変更は無くなります。", &["戻る", "保存しないで進む"], window, cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == 1 {
                let _ = this.update_in(cx, |this, window, cx| then(this, window, cx));
            }
        })
        .detach();
    }

    fn open(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        match library::load(&name) {
            Ok(script) => {
                self.put_script(&name, &script, window, cx);
                self.opened = Some(name);
            }
            Err(e) => self.trouble = Some(e.to_string().into()),
        }
        cx.notify();
    }

    /// 取り込んだ物と同じく、保存するまで動かさない
    fn open_draft(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        match library::draft(&name) {
            Ok(script) => {
                self.put_script(&name, &script, window, cx);
                (self.foreign, self.showing, self.draft) = (true, true, Some(name));
            }
            Err(e) => self.trouble = Some(e.to_string().into()),
        }
        cx.notify();
    }

    fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let options = PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("取り込む".into()) };
        let picked = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(path) = paths.first() else { return };
                match macros::read(path).and_then(|script| macros::check(&script).map(|()| script)) {
                    Ok(script) => {
                        this.put_script(&workfile::stem(path), &script, window, cx);
                        (this.foreign, this.showing) = (true, true);
                    }
                    Err(e) => this.trouble = Some(format!("取り込めません: {e}").into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 記録を手順にし始めた
    pub fn make(&mut self, cx: &mut Context<Self>) {
        self.making = true;
        cx.notify();
    }

    pub fn recorded(&mut self, result: Result<Recorded>, window: &mut Window, cx: &mut Context<Self>) {
        self.making = false;
        match result {
            Ok(Recorded { steps, notes }) => {
                let empty = steps.is_empty();
                self.put("", Recipe::default(), window, cx);
                self.rows = steps.into_iter().map(|step| self.row(step, window, cx)).collect();
                self.notes = notes.into_iter().map(Into::into).collect();
                if empty {
                    self.notes.insert(0, "手順にできる変更がありませんでした".into());
                } else {
                    self.name.focus_handle(cx).focus(window, cx);
                }
            }
            Err(e) => self.trouble = Some(format!("手順にできませんでした: {e}").into()),
        }
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = macros::safe_name(self.name.read(cx).text());
        if name.is_empty() {
            self.trouble = Some("マクロの名前を入れてください".into());
            self.name.focus_handle(cx).focus(window, cx);
            return cx.notify();
        }
        let same = self.opened.as_ref().is_some_and(|old| old.to_lowercase() == name.to_lowercase());
        if same || !library::exists(&name) {
            return self.store(name, cx);
        }
        let title = format!("「{name}」はもうあります");
        let answer = ask(PromptLevel::Warning, &title, "今の内容に置き換えますか？", &["戻る", "置き換える"], window, cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == 1 {
                let _ = this.update(cx, |this, cx| this.store(name, cx));
            }
        })
        .detach();
    }

    /// 登録する。開いていた物の名前を変えたときは、前の名前の物を残さない
    fn store(&mut self, name: String, cx: &mut Context<Self>) {
        let done = self.text(cx).and_then(|script| library::store(&name, &script));
        match done {
            Ok(()) => {
                if let Some(old) = self.opened.take().filter(|old| old.to_lowercase() != name.to_lowercase()) {
                    let _ = library::remove(&old);
                }
                self.name.update(cx, |input, cx| input.set_text(&name, cx));
                self.kept = (name.clone(), self.recipe(cx));
                self.kept_script = self.written(cx);
                (self.opened, self.foreign, self.trouble) = (Some(name), false, None);
                if let Some(draft) = self.draft.take() {
                    let _ = library::remove_draft(&draft);
                }
            }
            Err(e) => self.trouble = Some(e.to_string().into()),
        }
        self.reload(cx);
    }

    fn remove(&mut self, name: String, draft: bool, window: &mut Window, cx: &mut Context<Self>) {
        let title = format!("{}「{name}」を消しますか？", if draft { "下書き" } else { "マクロ" });
        let answer = ask(PromptLevel::Warning, &title, "元に戻せません。", &["戻る", "消す"], window, cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != 1 {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                let (gone, on) = if draft { (library::remove_draft(&name), &this.draft) } else { (library::remove(&name), &this.opened) };
                match gone {
                    Ok(()) if on.as_ref() == Some(&name) => this.put("", Recipe::default(), window, cx),
                    Ok(()) => {}
                    Err(e) => this.trouble = Some(e.to_string().into()),
                }
                this.reload(cx);
            });
        })
        .detach();
    }

    /// 手順を変えたとき。前に試した結果は、もう合わない
    fn changed(&mut self, cx: &mut Context<Self>) {
        (self.trouble, self.results, self.look) = (None, None, Look::None);
        cx.notify();
    }

    fn add(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.row(Step::new(kind), window, cx);
        // すぐ打ち始められるように、初めの欄に入る
        let first = FIELDS.into_iter().zip(&row.inputs).find(|(field, _)| uses(kind, *field)).map(|(_, input)| input.clone());
        self.rows.push(row);
        (self.wide, self.adding) = (Some(self.rows.len() - 1), false);
        if let Some(input) = first {
            input.update(cx, |input, cx| input.enter_all(window, cx));
        }
        self.changed(cx);
    }

    // ------------------------------------------------------------ 行う

    fn inputs(&self) -> Vec<PathBuf> {
        match &self.target {
            Target::Open => self.current.clone().into_iter().collect(),
            Target::Files(files) => files.clone(),
            Target::Folder(dir) => vec![dir.clone()],
        }
    }

    fn out_dir(&self) -> Option<PathBuf> {
        let near = || match &self.target {
            Target::Folder(dir) => Some(dir.join("マクロの結果")),
            _ => Some(self.inputs().first()?.parent()?.join("マクロの結果")),
        };
        self.dir.clone().or_else(near)
    }

    fn pick(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>, then: fn(&mut Self, Vec<PathBuf>)) {
        let options = PathPromptOptions { files: !folder, directories: folder, multiple: !folder, prompt: Some("選ぶ".into()) };
        let picked = cx.prompt_for_paths(options);
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                let _ = this.update(cx, |this, cx| {
                    then(this, paths);
                    this.changed(cx);
                });
            }
        })
        .detach();
    }

    fn aim(&mut self, paths: Vec<PathBuf>) {
        match &paths[..] {
            [] => {}
            [dir] if dir.is_dir() => self.target = Target::Folder(dir.clone()),
            _ => self.target = Target::Files(paths),
        }
    }

    /// `real`でなければ試すだけで、何も保存しない
    fn run(&mut self, real: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.running.is_some() || self.making || self.foreign {
            return;
        }
        self.changed(cx);
        self.focus.focus(window, cx);
        let (inputs, script) = (self.inputs(), self.text(cx));
        let (script, dir) = match (script, self.out_dir()) {
            (Err(e), _) => return self.trouble = Some(e.to_string().into()),
            (_, None) => return self.trouble = Some("行うPDFかフォルダーを選んでください".into()),
            (Ok(script), Some(dir)) => (script, dir),
        };
        let run = Run { real, done: Arc::default(), all: Arc::default(), stop: Arc::default() };
        let (done, all, stop) = (run.done.clone(), run.all.clone(), run.stop.clone());
        self.running = Some(run);
        let (to, deep, overwrite, text) = (dir.clone(), self.deep, self.overwrite, script.clone());
        let task = cx.background_executor().spawn(async move {
            let files = batch::collect(&inputs, deep, Some(&to))?;
            let step = |n: usize, of: usize| {
                all.store(of, Ordering::Relaxed);
                done.fetch_max(n, Ordering::Relaxed);
                !stop.load(Ordering::Relaxed)
            };
            if !real {
                return Ok((batch::run(&text, &files, None, &step)?, files));
            }
            let made = !to.exists();
            std::fs::create_dir_all(&to).map_err(|e| format!("保存先を作れません: {}: {e}", to.display()))?;
            let result = batch::run(&text, &files, Some(&Out { dir: to.clone(), overwrite }), &step);
            if made {
                // 1つもできなかったときに、空のフォルダーを残さない
                let _ = std::fs::remove_dir(&to);
            }
            Ok((result?, files))
        });
        cx.spawn(async move |this, cx| {
            let result: Result<_> = task.await;
            let _ = this.update(cx, |this, cx| {
                this.running = None;
                let (list, files) = match result {
                    Ok((list, files)) => (Ok(list), files),
                    Err(e) => (Err(e.to_string().into()), Vec::new()),
                };
                let first = list.as_ref().ok().and_then(|l| l.iter().position(|r| !r.is_list() && !r.saved.is_empty()));
                this.results = Some(Results { real, dir, script, files, list });
                // 試したときは、置いた所をすぐ確かめられるように
                if let Some(first) = first.filter(|_| !real) {
                    this.see(first, cx);
                }
                cx.notify();
            });
        })
        .detach();
        // 進み具合を見せる
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let going = this.update(cx, |this, cx| {
                    cx.notify();
                    this.running.is_some()
                });
                if !going.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    /// `at`番目の結果の仕上がりを見せる
    fn see(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(results) = &self.results else { return };
        let Ok(list) = &results.list else { return };
        let (real, dir, names, script) = (results.real, results.dir.clone(), list[at].saved.clone(), results.script.clone());
        // まとめて扱うマクロは、結果が1つで相手が全部
        let files = if list.iter().filter(|r| !r.is_list()).count() == results.files.len() { vec![results.files[at].clone()] } else { results.files.clone() };
        let task = cx.background_executor().spawn(async move { if real { Sheets::saved(&dir, &names) } else { Sheets::made(&script, &files) } });
        (self.seen, self.guide) = (at, false);
        self.look = Look::Making { _task: cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.look = match result {
                    Ok(sheets) => {
                        let view = cx.new(|cx| Tryout::new(sheets, cx));
                        let heard = cx.subscribe(&view, |this: &mut Self, _, _: &Back, cx| {
                            this.look = Look::None;
                            cx.notify();
                        });
                        Look::On { view, _heard: heard }
                    }
                    Err(e) => Look::Failed(format!("仕上がりを見せられません: {e}").into()),
                };
                cx.notify();
            });
        }) };
        cx.notify();
    }

    // ------------------------------------------------------------ キー

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = event.keystroke.modifiers;
        let writing = self.script.as_ref().map(|(input, _)| input).filter(|input| input.focus_handle(cx).is_focused(window)).cloned();
        match event.keystroke.key.as_str() {
            "escape" if self.adding => {
                self.adding = false;
                cx.notify();
            }
            "escape" if self.guide => {
                self.guide = false;
                cx.notify();
            }
            "escape" if matches!(self.look, Look::On { .. }) => {
                self.look = Look::None;
                cx.notify();
            }
            key @ ("left" | "right" | "pageup" | "pagedown") if !self.guide => {
                let Look::On { view, .. } = &self.look else { return };
                let by = if matches!(key, "left" | "pageup") { -1 } else { 1 };
                view.update(cx, |view, cx| view.turn(by, cx));
            }
            "escape" | "f11" if !event.is_held => cx.emit(Answer::Close),
            "s" if m.control && !event.is_held => self.save(window, cx),
            "tab" if !m.shift && writing.is_some() => {
                if let Some(input) = writing {
                    input.update(cx, |input, cx| input.insert("    ", window, cx));
                }
            }
            "tab" => self.next_input(m.shift, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    /// 見えている次の入力欄へ
    fn next_input(&self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut all = vec![self.name.clone()];
        if let Some(row) = self.wide.and_then(|i| self.rows.get(i)) {
            let used = FIELDS.into_iter().zip(&row.inputs).filter(|(field, _)| uses(row.step.kind, *field));
            all.extend(used.map(|(_, input)| input.clone()));
        }
        if self.script.is_none() {
            all.push(self.save_as.clone());
        }
        if self.guide || matches!(self.look, Look::On { .. }) {
            all.truncate(1);
        }
        let next = match all.iter().position(|i| i.focus_handle(cx).is_focused(window)) {
            Some(at) => (at + if back { all.len() - 1 } else { 1 }) % all.len(),
            None => 0,
        };
        all[next].update(cx, |input, cx| input.enter_all(window, cx));
    }

    // ------------------------------------------------------------ 画面

    fn side(&self, cx: &mut Context<Self>) -> Div {
        let row = |draft: bool, i: usize, (name, about): &(String, String)| {
            let (open, gone) = (name.clone(), name.clone());
            let on = if draft { &self.draft } else { &self.opened }.as_ref() == Some(name);
            pressed(button((if draft { "draft" } else { "macro" }, i), ""), on)
                .group("macro")
                .w_full()
                .justify_start()
                .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                .when(!about.is_empty(), |b| b.tooltip(tip(about.clone())))
                .child(
                    icon_button((if draft { "remove-draft" } else { "remove" }, i), Icon::Trash)
                        .size(px(22.))
                        .opacity(0.)
                        .group_hover("macro", |s| s.opacity(1.))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.remove(gone.clone(), draft, window, cx);
                        })),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    let name = open.clone();
                    this.leave(window, cx, move |this, window, cx| if draft { this.open_draft(name, window, cx) } else { this.open(name, window, cx) });
                }))
        };
        let make = |id, text: &'static str, help: &'static str| button(id, text).w_full().justify_start().border_color(rgb(theme::LINE)).tooltip(tip(help));
        let have = self.editing;
        let samples = macros::SAMPLES.into_iter().enumerate().map(|(i, (name, script))| {
            let on = self.opened.is_none() && self.kept.0 == name && self.kept_script.as_deref() == Some(script);
            pressed(button(("sample", i), name), on).w_full().justify_start().tooltip(tip(macros::about(script))).on_click(cx.listener(
                move |this, _, window, cx| this.leave(window, cx, move |this, window, cx| this.put_script(name, script, window, cx)),
            ))
        });
        let samples: Vec<_> = samples.collect();
        let head = |text: &'static str| label(text).pt(px(10.)).pb(px(4.)).font_weight(FontWeight::SEMIBOLD);
        div()
            .w(px(SIDE))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(14.))
            .bg(rgb(theme::DESK))
            .child(
                primary(button("record", "● 操作を記録する"))
                    .w_full()
                    .map(|b| theme::unusable(b, !have))
                    .tooltip(tip(if have { "いつもどおりの操作が、そのまま手順になります" } else { "先にPDFを開いてください" }))
                    .when(have, |b| {
                        b.on_click(cx.listener(|this, _, window, cx| this.leave(window, cx, |_, _, cx| cx.emit(Answer::Record))))
                    }),
            )
            .child(make("new", "手順を選んで作る", "記録を使わず、手順を1つずつ足して作ります").on_click(cx.listener(|this, _, window, cx| {
                this.leave(window, cx, |this, window, cx| {
                    this.put("", Recipe::default(), window, cx);
                    this.adding = true;
                });
            })))
            .when(have, |d| {
                d.child(make("edits", "今の編集から作る", "開いているPDFにもうした編集を、手順にします").on_click(
                    cx.listener(|this, _, window, cx| this.leave(window, cx, |_, _, cx| cx.emit(Answer::Edits))),
                ))
            })
            .child(make("import", "ファイルから取り込む…", "もらったマクロ（.rhai）を、中身を確かめて登録します").on_click(
                cx.listener(|this, _, window, cx| this.leave(window, cx, |this, window, cx| this.import(window, cx))),
            ))
            .child(
                div()
                    .id("macros")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .when(!self.drafts.is_empty(), |d| {
                        d.child(head("AIからの下書き")).children(self.drafts.iter().enumerate().map(|(i, item)| row(true, i, item)))
                    })
                    .child(head("登録したマクロ"))
                    .children(self.list.iter().enumerate().map(|(i, item)| row(false, i, item)))
                    .when(self.list.is_empty(), |d| d.child(label("まだありません")))
                    .child(head("例（説明付き）"))
                    .children(samples),
            )
            .child(pressed(make("guide", "マクロの書き方", "pdf など、マクロに出てくる物と命令の一覧"), self.guide).on_click(cx.listener(|this, _, _, cx| {
                this.guide = !this.guide;
                this.scroll.set_offset(Point::default());
                cx.notify();
            })))
    }

    /// 欄の終わりに差し込みを足すボタン
    fn fills(&self, id: usize, count: usize, input: &Entity<TextInput>, cx: &mut Context<Self>) -> Div {
        div().flex().flex_wrap().items_center().gap(px(4.)).children(FILL[..count].iter().enumerate().map(|(i, (name, text))| {
            let input = input.clone();
            button(("fill", id * FILL.len() + i), format!("＋{name}"))
                .h(px(24.))
                .text_size(px(12.))
                .border_color(rgb(theme::LINE))
                .tooltip(tip("動かしたときの値が入ります"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    input.update(cx, |input, cx| {
                        let all = format!("{}{text}", input.text());
                        input.set_text(&all, cx);
                    });
                    input.focus_handle(cx).focus(window, cx);
                    this.changed(cx);
                }))
        }))
    }

    /// 手順の中身を変えるボタンの動き
    fn change(i: usize, cx: &Context<Self>, f: fn(&mut Step)) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<> {
        let this = cx.weak_entity();
        move |_, _, cx| {
            let _ = this.update(cx, |this, cx| {
                if let Some(row) = this.rows.get_mut(i) {
                    f(&mut row.step);
                }
                this.changed(cx);
            });
        }
    }

    /// 広げた手順の欄
    fn fields(&self, i: usize, row: &Row, cx: &mut Context<Self>) -> Div {
        let kind = row.step.kind;
        let [find, text, pages, size, margin] = &row.inputs;
        let line = |name: &'static str| div().flex().items_start().gap(px(8.)).child(label(name).w(px(92.)).flex_none().pt(px(5.)));
        let wide = |input: &Entity<TextInput>| theme::input_box(input).flex_1().min_w_0().h_auto().min_h(px(30.)).overflow_hidden();
        let small = |input: &Entity<TextInput>| theme::input_box(input).w(px(100.)).overflow_hidden();
        let toggle = |id: &'static str, text: &'static str, on: bool| button((id, i), "").px(px(4.)).child(theme::check(on)).child(text);
        let mut all = div().flex().flex_col().gap(px(8.)).pt(px(8.)).pl(px(30.));
        if uses(kind, Field::Find) {
            all = all.child(line(if kind == Kind::Erase { "消す文字" } else { "探す文字" }).child(wide(find)));
        }
        if uses(kind, Field::Text) {
            let count = if kind == Kind::Replace { FILL_NAME } else { FILL.len() };
            let name = if kind == Kind::Replace { "置き換えた後" } else { "入れる文字" };
            let fill = self.fills(i + 1, count, text, cx);
            all = all.child(line(name).child(div().flex_1().min_w_0().flex().flex_col().gap(px(4.)).child(wide(text).flex_none()).child(fill)));
        }
        if kind == Kind::Rotate {
            let turns = [("左に90度", 270), ("180度", 180), ("右に90度", 90)].into_iter().enumerate().map(|(n, (name, angle))| {
                pressed(button(("turn", i * 3 + n), name), row.step.angle.rem_euclid(360) == angle).border_color(rgb(theme::LINE)).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(row) = this.rows.get_mut(i) {
                            row.step.angle = angle;
                        }
                        this.changed(cx);
                    },
                ))
            });
            all = all.child(line("向き").child(div().flex().gap(px(4.)).children(turns)));
        }
        all = all.child(line("ページ").child(wide(pages)));
        if kind == Kind::Text {
            let places = PLACES.into_iter().enumerate().map(|(n, place)| {
                pressed(button(("place", i * PLACES.len() + n), place), row.step.at == place)
                    .h(px(26.))
                    .w(px(58.))
                    .border_color(rgb(theme::LINE))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(row) = this.rows.get_mut(i) {
                            row.step.at = place.into();
                        }
                        this.changed(cx);
                    }))
            });
            let places = div().flex().flex_wrap().gap(px(4.)).w(px(184.)).children(places);
            all = all.child(line("位置").child(places)).child(line("端から（mm）").child(small(margin)));
        }
        if uses(kind, Field::Size) {
            all = all.child(line("文字の大きさ").child(small(size)));
        }
        if matches!(kind, Kind::Replace | Kind::Text | Kind::Put | Kind::Box | Kind::Ellipse | Kind::Line | Kind::Arrow | Kind::Path) {
            let count = theme::PALETTE.len() + 2;
            let plain = pressed(button(("color", i * count + count - 1), if kind == Kind::Replace { "元のまま" } else { "おまかせ" }), row.step.color.is_none())
                .h(px(24.))
                .on_click(Self::change(i, cx, |step| step.color = None));
            let colors = std::iter::once(BLACK).chain(theme::PALETTE).enumerate().map(|(n, color)| {
                let on = row.step.color.as_deref() == Some(color);
                button(("color", i * count + n), "")
                    .size(px(24.))
                    .p(px(0.))
                    .border_2()
                    .when(on, |b| b.border_color(rgb(theme::INK)))
                    .child(div().size(px(14.)).rounded_full().bg(theme::color(color)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(row) = this.rows.get_mut(i) {
                            row.step.color = Some(color.into());
                        }
                        this.changed(cx);
                    }))
            });
            all = all.child(line("色").child(div().flex().items_center().gap(px(2.)).child(plain).children(colors)));
        }
        if matches!(kind, Kind::Replace | Kind::Erase) && row.step.area.is_some() {
            let whole = toggle("whole", "記録した場所だけ（外すと、ページのどこにあっても行う）", true);
            all = all.child(line("場所").child(whole.on_click(Self::change(i, cx, |step| step.area = None))));
        }
        if kind == Kind::Put {
            let white = toggle("white", "文字の下を白く塗る", row.step.white);
            all = all.child(line("").child(white.on_click(Self::change(i, cx, |step| step.white = !step.white))));
        }
        if kind == Kind::Blank {
            let touch = toggle("touch", "範囲に触れた線も消す", row.step.touch);
            all = all.child(line("").child(touch.on_click(Self::change(i, cx, |step| step.touch = !step.touch))));
        }
        all
    }

    fn step_card(&self, i: usize, row: &Row, cx: &mut Context<Self>) -> Div {
        let wide = self.wide == Some(i);
        let last = i + 1 == self.rows.len();
        let shift = |id: &'static str, icon, help, off: bool, to: usize| {
            icon_button((id, i), icon).size(px(24.)).tooltip(tip(help)).map(|b| theme::unusable(b, off)).when(!off, |b| {
                b.on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if to < this.rows.len() {
                        this.rows.swap(i, to);
                        this.wide = this.wide.map(|w| if w == i { to } else if w == to { i } else { w });
                    }
                    this.changed(cx);
                }))
            })
        };
        let up = shift("up", Icon::Up, "上へ", i == 0, i.wrapping_sub(1));
        let down = shift("down", Icon::Down, "下へ", last, i + 1);
        let gone = icon_button(("gone", i), Icon::Trash).size(px(24.)).tooltip(tip("この手順を消す")).on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            if i < this.rows.len() {
                this.rows.remove(i);
            }
            this.wide = None;
            this.focus.focus(window, cx);
            this.changed(cx);
        }));
        div()
            .p(px(8.))
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(if wide { theme::BRAND } else { theme::LINE }))
            .child(
                div()
                    .id(("step", i))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .child(
                        div()
                            .size(px(22.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(rgb(theme::TINT))
                            .text_color(rgb(theme::BRAND))
                            .text_size(px(12.))
                            .child((i + 1).to_string()),
                    )
                    .child(div().flex_1().min_w_0().child(row.step(cx).told()))
                    .child(up)
                    .child(down)
                    .child(gone)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.wide = (this.wide != Some(i)).then_some(i);
                        this.focus.focus(window, cx);
                        cx.notify();
                    })),
            )
            .when(wide, |d| d.child(self.fields(i, row, cx)))
    }

    /// 手順の一覧
    fn steps(&self, cx: &mut Context<Self>) -> Div {
        let kinds = self.adding.then(|| {
            div().flex().flex_wrap().gap(px(6.)).children(KINDS.into_iter().enumerate().map(|(i, (kind, name))| {
                button(("kind", i), name).border_color(rgb(theme::LINE)).on_click(cx.listener(move |this, _, window, cx| this.add(kind, window, cx)))
            }))
        });
        let empty = self.rows.is_empty() && !self.adding;
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .when(empty, |d| {
                d.child(
                    div()
                        .p(px(16.))
                        .rounded(px(10.))
                        .bg(rgb(theme::DESK))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("同じ直し方を、ほかのPDFにもまとめて行えます"))
                        .child("1. 左の「操作を記録する」を押して、いつもどおり編集する")
                        .child("2. 「記録を終える」を押すと、ここに手順が並ぶ")
                        .child("3. 下でPDFかフォルダーを選んで「実行」。元のPDFは変わりません"),
                )
            })
            .children(self.rows.iter().enumerate().map(|(i, row)| self.step_card(i, row, cx)))
            .child(
                div().flex().child(
                    button("add", "")
                        .border_color(rgb(theme::LINE))
                        .child(theme::glyph(Icon::Plus, 15.))
                        .child("手順を足す")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.adding = !this.adding;
                            cx.notify();
                        })),
                ),
            )
            .children(kinds)
            .when(self.adding, |d| d.child(label("範囲を消す・白塗り・図形・決めた場所の文字は、記録で作れます")))
    }

    /// 保存する名前と、つなぐかどうか
    fn naming(&self, cx: &mut Context<Self>) -> Div {
        let join = |id: usize, text: &'static str, join: bool| {
            pressed(button(("join", id), text), self.join == join).border_color(rgb(theme::LINE)).on_click(cx.listener(move |this, _, _, cx| {
                if this.join != join {
                    this.join = join;
                    let usual = |join: bool| if join { "結合".to_owned() } else { Recipe::default().name };
                    // 名前を直していなければ、合う名前にする
                    if this.save_as.read(cx).text() == usual(!join) {
                        this.save_as.update(cx, |input, cx| input.set_text(&usual(join), cx));
                    }
                }
                this.changed(cx);
            }))
        };
        let line = |name: &'static str| div().flex().items_center().gap(px(8.)).child(label(name).w(px(122.)).flex_none());
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .pt(px(10.))
            .border_t_1()
            .border_color(rgb(theme::LINE))
            .child(line("PDFがいくつかなら").child(join(0, "1つずつ行う", false)).child(join(1, "全部つないで1つにする", true)))
            .child(
                line("できるPDFの名前")
                    .child(theme::input_box(&self.save_as).flex_1().min_w_0().overflow_hidden())
                    .child(self.fills(0, FILL_NAME, &self.save_as, cx)),
            )
    }

    fn code(&self, cx: &mut Context<Self>) -> Div {
        let (text, bad) = match self.text(cx) {
            Ok(text) => (text, false),
            Err(e) => (e.to_string(), true),
        };
        let copied = text.clone();
        div()
            .relative()
            .p(px(10.))
            .rounded(px(10.))
            .bg(rgb(theme::DESK))
            .text_size(px(12.))
            .line_height(px(18.))
            .children(text.lines().filter(|l| !l.starts_with("//= ")).map(|l| div().min_h(px(18.)).child(l.to_owned())))
            .when(!bad, |d| {
                d.child(
                    button("copy-code", "コピー")
                        .absolute()
                        .top(px(4.))
                        .right(px(4.))
                        .bg(rgb(theme::PANEL))
                        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))),
                )
            })
    }

    /// 文章を直す欄。左に、間違いの知らせで使う行の番号を出す
    fn writing(&self, input: &Entity<TextInput>, cx: &App) -> Div {
        let rows = input.read(cx).text().split('\n').count();
        let numbers = div().flex_none().text_color(rgb(theme::MUTED)).text_right().children((1..=rows).map(|n| div().child(n.to_string())));
        div()
            .flex()
            .gap(px(10.))
            .p(px(10.))
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(theme::LINE))
            .text_size(px(13.))
            .line_height(px(20.))
            .child(numbers)
            .child(div().flex_1().min_w_0().overflow_hidden().child(input.clone()))
    }

    /// 書き方の説明。文章は`itosiki macro help`と同じ物
    fn guide(&self) -> Div {
        let code = |text: &str| div().font_family(CODE).text_size(px(12.)).line_height(px(18.)).children(text.lines().map(|l| div().min_h(px(18.)).child(l.to_owned())));
        let part = |part: &macros::Part| {
            div()
                .p(px(12.))
                .rounded(px(10.))
                .border_1()
                .border_color(rgb(theme::LINE))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(theme::BRAND)).child(part.name))
                        .child(label(format!("ExcelのVBAなら {}", part.vba))),
                )
                .child(part.about)
                .child(code(part.example).p(px(8.)).rounded(px(8.)).bg(rgb(theme::DESK)))
        };
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("マクロに出てくる物は、この{}つです", macros::PARTS.len())))
            .children(macros::PARTS.iter().map(part))
            .child(code(macros::GUIDE).p(px(12.)).rounded(px(10.)).bg(rgb(theme::DESK)))
    }

    fn center(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let page = div().id("center").track_scroll(&self.scroll).flex_1().min_h_0().overflow_y_scroll().px(px(18.)).py(px(12.)).flex().flex_col().gap(px(10.));
        if self.guide {
            let back = button("guide-back", "← 戻る").border_color(rgb(theme::LINE)).on_click(cx.listener(|this, _, _, cx| {
                this.guide = false;
                cx.notify();
            }));
            return page.child(div().flex().child(back)).child(self.guide());
        }
        let note = |text: SharedString| div().flex().gap(px(6.)).text_size(px(12.)).child("・").child(div().flex_1().min_w_0().child(text));
        let see = button("see", if self.showing { "中身を隠す" } else { "中身を見る" }).text_color(rgb(theme::MUTED)).on_click(cx.listener(|this, _, _, cx| {
            this.showing = !this.showing;
            cx.notify();
        }));
        let rewrite = button("rewrite", "文章で直す")
            .text_color(rgb(theme::MUTED))
            .tooltip(tip("手順をマクロの文章に変えて、自由に書き足せるようにします。手順の形には戻せません"))
            .on_click(cx.listener(|this, _, window, cx| this.rewrite(window, cx)));
        page.when(self.foreign, |d| {
                d.child(
                    div()
                        .p(px(10.))
                        .rounded(px(10.))
                        .bg(rgb(theme::TINT))
                        .child(format!(
                            "{}、まだ登録していません。下の中身を確かめて「保存」すると、動かせるようになります",
                            if self.draft.is_some() { "AIが書いた下書きです" } else { "取り込んだだけで" }
                        )),
                )
            })
            .when(!self.notes.is_empty(), |d| {
                d.child(
                    div()
                        .p(px(10.))
                        .rounded(px(10.))
                        .bg(rgb(0xfff7e6))
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("記録について"))
                        .children(self.notes.iter().cloned().map(note)),
                )
            })
            .map(|d| match &self.script {
                Some((input, _)) => d.child(label("文章で書かれたマクロです。そのまま直せます。分からない言葉は、左下の「マクロの書き方」に")).child(self.writing(input, cx)),
                None => d
                    .child(self.steps(cx))
                    .child(self.naming(cx))
                    .child(div().flex().gap(px(6.)).child(see).when(self.showing, |d| d.child(rewrite)))
                    .when(self.showing, |d| d.child(self.code(cx))),
            })
    }

    fn result_view(&self, results: &Results, cx: &mut Context<Self>) -> Stateful<Div> {
        let listed = results.list.as_ref().is_ok_and(|l| l.iter().any(Report::is_list));
        let area = div().id("results").max_h(px(if listed { 260. } else { 170. })).overflow_y_scroll().p(px(10.)).rounded(px(10.)).bg(rgb(theme::DESK)).flex().flex_col().gap(px(4.));
        let list = match &results.list {
            Ok(list) => list,
            Err(e) => return area.child(div().text_color(rgb(theme::WARN)).child(e.clone())),
        };
        let bad = list.iter().filter(|r| r.error.is_some()).count();
        let (lists, pdfs): (Vec<_>, Vec<_>) = list.iter().enumerate().partition(|(_, r)| r.is_list());
        let good = pdfs.len() - bad;
        let mut told = match (results.real, good) {
            (true, 0) => "できたPDFはありません".to_owned(),
            (true, n) => format!("{n}件できました"),
            (false, n) => format!("試しました。{n}件は問題ありません（まだ何も保存していません）"),
        };
        if bad > 0 {
            told += &format!("。{bad}件はできません");
        }
        let small = |text: &str, color: u32| div().pl(px(20.)).text_size(px(12.)).text_color(rgb(color)).child(text.to_owned());
        // できなかった物を先に見せる
        let mut order = pdfs;
        let more = order.len().saturating_sub(SHOWN);
        order.sort_by_key(|(_, r)| (r.error.is_none(), r.warnings.is_empty()));
        let rows = order.into_iter().take(SHOWN).map(|(i, r)| {
            let (mark, color) = if r.error.is_some() { ("×", theme::WARN) } else { ("✓", 0x2e9e5b) };
            let to = if r.saved.is_empty() { String::new() } else { format!("  →  {}", r.saved.join("、")) };
            let on = self.seen == i && matches!(self.look, Look::Making { .. } | Look::On { .. });
            let see = (!r.saved.is_empty()).then(|| {
                let see = pressed(button(("see", i), "仕上がりを見る").h(px(22.)).text_size(px(12.)).border_color(rgb(theme::LINE)), on);
                see.on_click(cx.listener(move |this, _, window, cx| {
                    this.focus.focus(window, cx);
                    this.see(i, cx);
                }))
            });
            let row = div().flex().items_center().gap(px(8.)).child(div().w(px(12.)).flex_none().text_color(rgb(color)).child(mark));
            div()
                .child(row.child(div().flex_1().min_w_0().child(format!("{}{to}", r.source))).children(see))
                .children(r.error.iter().map(|e| small(e, theme::WARN)))
                .children(r.warnings.iter().map(|w| small(w, theme::DONE)))
                .children(r.notes.iter().map(|n| small(n, theme::MUTED)))
        });
        area.child(div().font_weight(FontWeight::SEMIBOLD).child(told))
            .children(lists.into_iter().map(|(_, r)| table(r)))
            .children(rows)
            .when(more > 0, |d| d.child(label(format!("ほか{more}件"))))
    }

    fn bottom(&self, cx: &mut Context<Self>) -> Div {
        let line = |name: &'static str| div().flex().items_center().gap(px(6.)).child(label(name).w(px(52.)).flex_none());
        let edge = |b: Stateful<Div>| b.border_color(rgb(theme::LINE));
        let open = self.current.as_ref().map(|path| {
            let on = matches!(self.target, Target::Open);
            let name = div().max_w(px(260.)).truncate().child(format!("開いているPDF（{}）", file_name(path)));
            pressed(edge(button("open-one", "")), on).child(name).tooltip(tip("保存してある元のファイルに行います。保存していない編集は入りません")).on_click(cx.listener(
                |this, _, _, cx| {
                    this.target = Target::Open;
                    this.changed(cx);
                },
            ))
        });
        let files = match &self.target {
            Target::Files(files) => format!("選んだPDF（{}件）", files.len()),
            _ => "PDFを選ぶ…".into(),
        };
        let folder = match &self.target {
            Target::Folder(dir) => format!("フォルダー「{}」の全PDF", file_name(dir)),
            _ => "フォルダーを選ぶ…".into(),
        };
        let files = pressed(edge(button("pick-files", files)), matches!(self.target, Target::Files(_)))
            .on_click(cx.listener(|this, _, window, cx| this.pick(false, window, cx, Self::aim)));
        let folder = pressed(edge(button("pick-folder", "")), matches!(self.target, Target::Folder(_)))
            .child(div().max_w(px(260.)).truncate().child(folder))
            .on_click(cx.listener(|this, _, window, cx| this.pick(true, window, cx, Self::aim)));
        let deep = matches!(self.target, Target::Folder(_)).then(|| {
            button("deep", "").child(theme::check(self.deep)).child("中のフォルダーも").on_click(cx.listener(|this, _, _, cx| {
                this.deep = !this.deep;
                this.changed(cx);
            }))
        });
        let dir = self.out_dir().map_or("（行う相手を選ぶと決まります）".into(), |dir| dir.display().to_string());
        let place = edge(button("pick-out", "変える…")).on_click(cx.listener(|this, _, window, cx| {
            this.pick(true, window, cx, |this, paths| this.dir = paths.into_iter().next());
        }));
        let over = button("overwrite", "").child(theme::check(self.overwrite)).child("同じ名前があれば置き換える").on_click(cx.listener(|this, _, _, cx| {
            this.overwrite = !this.overwrite;
            cx.notify();
        }));
        let ready = !self.foreign && !self.making && self.running.is_none();
        let act = |b: Stateful<Div>, real: bool, help: &'static str| {
            b.px(px(18.)).tooltip(tip(help)).map(|b| theme::unusable(b, !ready)).when(ready, |b| b.on_click(cx.listener(move |this, _, window, cx| this.run(real, window, cx))))
        };
        let trying = act(edge(button("try", "試す")), false, "保存せずに動かして、できるPDFの仕上がりと名前を確かめます");
        let going = act(primary(button("run", "実行")), true, "保存先に、直したPDFを作ります。元のPDFは変わりません");
        let progress = self.running.as_ref().map(|run| {
            let (done, all) = (run.done.load(Ordering::Relaxed), run.all.load(Ordering::Relaxed));
            let what = if run.real { "実行" } else { "試" };
            let text = if run.stop.load(Ordering::Relaxed) { "やめています…".into() } else { format!("{what}しています… {done} / {all}") };
            div().flex().items_center().gap(px(6.)).child(text).child(edge(button("stop", "中止")).on_click(cx.listener(|this, _, _, cx| {
                if let Some(run) = &this.running {
                    run.stop.store(true, Ordering::Relaxed);
                }
                cx.notify();
            })))
        });
        let made = self.results.as_ref().filter(|r| r.real && r.list.as_ref().is_ok_and(|l| l.iter().any(|r| !r.saved.is_empty())));
        let made = made.map(|r| {
            let dir = r.dir.clone();
            edge(button("show-made", "保存先を開く")).on_click(move |_, _, cx| cx.open_with_system(&dir))
        });
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(18.))
            .py(px(12.))
            .border_t_1()
            .border_color(rgb(theme::LINE))
            .child(line("行う相手").children(open).child(files).child(folder).children(deep))
            .child(line("保存先").child(div().min_w_0().truncate().child(dir)).child(place).child(over))
            .children(self.results.as_ref().map(|r| self.result_view(r, cx)))
            .children(self.trouble.clone().or(match &self.look {
                Look::Failed(text) => Some(text.clone()),
                _ => None,
            }).map(|text| div().text_color(rgb(theme::WARN)).child(text)))
            .child(div().flex().items_center().gap(px(8.)).children(progress).child(div().flex_1()).children(made).child(trying).child(going))
    }
}

/// Excelの一覧にできる表の、初めの所
fn table(report: &Report) -> Div {
    let rows = report.table.len() - 1;
    let line = |(i, cells): (usize, &Vec<String>)| {
        let cell = |text: &String| div().flex_1().min_w_0().truncate().px(px(8.)).py(px(3.)).child(text.clone());
        div()
            .flex()
            .text_size(px(12.))
            .when(i == 0, |d| d.font_weight(FontWeight::SEMIBOLD).bg(rgb(theme::TINT)))
            .when(i > 0, |d| d.border_t_1().border_color(rgb(theme::LINE)))
            .children(cells.iter().map(cell))
    };
    div()
        .flex()
        .flex_col()
        .gap(px(4.))
        .pb(px(4.))
        .child(format!("Excelの一覧  →  {}（{rows}行）", report.saved.join("、")))
        .child(div().rounded(px(6.)).overflow_hidden().bg(rgb(theme::PANEL)).children(report.table.iter().take(LINES + 1).enumerate().map(line)))
        .when(rows > LINES, |d| d.child(label(format!("ほか{}行", rows - LINES))))
}

impl Render for Macros {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let room = window.viewport_size();
        let width = (f32::from(room.width) - EDGE * 2.).min(LARGEST.width);
        let height = (f32::from(room.height) - EDGE * 2.).min(LARGEST.height);
        let dirty = self.dirty(cx);
        let head = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(18.))
            .pt(px(14.))
            .child(label("マクロの名前"))
            .child(theme::input_box(&self.name).flex_1().min_w_0().overflow_hidden())
            .child(
                button("save", "保存")
                    .border_color(rgb(theme::LINE))
                    .when(dirty, |b| b.border_color(rgb(theme::BRAND)).text_color(rgb(theme::BRAND)))
                    .tooltip(tip("登録して、いつでも使えるようにする (Ctrl+S)"))
                    .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            )
            .child(icon_button("close-macros", Icon::Close).tooltip(tip("閉じる (Esc)。作りかけは残ります")).on_click(cx.listener(|_, _, _, cx| cx.emit(Answer::Close))));
        let main = div().flex_1().min_w_0().h_full().flex().flex_col().child(head).map(|d| match self.making {
            true => d.child(div().flex_1().flex().items_center().justify_center().child("操作を手順にしています…")),
            false => d
                .map(|d| match &self.look {
                    Look::On { view, .. } if !self.guide => d.child(view.clone()),
                    Look::Making { .. } if !self.guide => d.child(div().flex_1().flex().items_center().justify_center().child("仕上がりを作っています…")),
                    _ => d.child(self.center(cx)),
                })
                .child(self.bottom(cx)),
        });
        div()
            .id("macros-back")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(black().opacity(0.3))
            .occlude()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down))
            .on_drop(cx.listener(|this, files: &ExternalPaths, _, cx| {
                this.aim(files.paths().to_vec());
                this.changed(cx);
            }))
            .child(
                div()
                    .w(px(width))
                    .h(px(height))
                    .flex()
                    .overflow_hidden()
                    .rounded(px(theme::ROUND))
                    .bg(rgb(theme::PANEL))
                    .shadow_lg()
                    .child(self.side(cx))
                    .child(main),
            )
    }
}

/// マクロを行えるPDFか
pub fn usable(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}
