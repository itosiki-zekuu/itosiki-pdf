//! マクロの言葉。Rhaiのスクリプトから呼べる、PDFの操作を決める。
//!
//! スクリプトができるのは、ここで渡したものだけ。ほかのファイルを読む・通信する・ほかのソフトを動かす手段は無い。
//! 保存は名前を伝えるだけで、実際に置くのは呼んだ側（batch.rs）が行う。

use crate::tools::{self, Temp};
use rhai::{AST, Array, Dynamic, EvalAltResult, Map, Position, Scope};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use itosiki_core::Result;
use itosiki_core::engine::{self, Engine};
use itosiki_core::merge::parse_pages;
use itosiki_core::search::normalize;
use itosiki_core::select::text_in;
use itosiki_core::workfile::stem;

/// 終わらないマクロを止めるまでの手数
const STEPS: u64 = 50_000_000;
/// 1mmのpt
const MM: f64 = 72. / 25.4;
/// 書き足す文字の行の間隔。`edit::Text`の描き方と同じ
const LINE: f32 = 1.25;
/// この名前の関数があれば、ファイルごとではなく、全部のファイルを渡して1回だけ動かす
const WHOLE: &str = "main";

/// マクロに出てくる物
pub struct Part {
    pub name: &'static str,
    /// ExcelのVBAで近い物
    pub vba: &'static str,
    pub about: &'static str,
    pub example: &'static str,
}

pub const PARTS: [Part; 6] = [
    Part {
        name: "pdf",
        vba: "ActiveWorkbook",
        about: "いま扱っているPDF1つを表す物。クラスで言うオブジェクトで、作らなくても初めから入っています。「.」の後に（ ）が付かない物は調べる、付く物は命令です。",
        example: "pdf.pages        // 調べる: ページ数\npdf.delete(1);   // 命令: 1ページ目を外す",
    },
    Part {
        name: "files",
        vba: "Workbooks",
        about: "選んだPDFの全部。fn main(files) と書いたときだけ使います。1つずつ取り出した物も、join でつないだ物も、pdf と同じ命令が使えます。",
        example: "fn main(files) {\n    let book = join(files);\n    book.save(\"結合\");\n}",
    },
    Part {
        name: "ページ",
        vba: "Worksheets(3)",
        about: "どのページに行うか。命令の（ ）の初めに書きます。番号は1から。",
        example: "3   \"1-3,8\"   \"5-\"   \"全部\"",
    },
    Part {
        name: "範囲",
        vba: "Range(\"A1:C3\")",
        about: "ページの上の四角。[左, 上, 右, 下] の4つの数で、ページの左上が 0, 0。単位は pt（1mm は約2.83pt）で、mm(10) と書けば mm で決められます。",
        example: "pdf.read(1, [mm(10), mm(10), mm(60), mm(20)])",
    },
    Part {
        name: "保存",
        vba: "SaveAs",
        about: "pdf は写しなので、元のPDFは変わりません。pdf.save を書いて初めて、保存先に新しいPDFができます。",
        example: "pdf.save(pdf.name + \"_整理\");",
    },
    Part {
        name: "一覧",
        vba: "Cells(2, 1).Value = …",
        about: "PDFから読んだ文字を並べる、Excelの表です。pdf.row と書くたびに1行増え、何個のPDFに動かしても、同じ名前の一覧は1つのExcelファイル（.xlsx）にまとまります。",
        example: "pdf.row(\"一覧\", [\"図番\", \"ページ数\"], [number, pdf.pages]);",
    },
];

/// `itosiki macro help`で出す全部
pub fn help() -> String {
    let mut text = "マクロに出てくる物（VBA は、ExcelのVBAで近い物）\n".to_owned();
    for Part { name, vba, about, example } in PARTS {
        text += &format!("\n■ {name}    VBA: {vba}\n  {about}\n");
        for line in example.lines() {
            text += &format!("    {line}\n");
        }
    }
    text + "\n" + GUIDE
}

pub const GUIDE: &str = r##"マクロの書き方（言葉は Rhai。ファイルの名前は .rhai）

普通に書くと、選んだPDFの1つずつに対して動き、そのPDFが pdf に入ります。

  // 表紙を外し、右に90度回して、右下に日付を入れる
  pdf.delete(1);
  pdf.rotate("全部", 90);
  pdf.text("全部", "右下", today());
  pdf.save(pdf.name + "_整理");

全部のPDFをまとめて扱うときは main を書きます。名前の順（2 は 10 より前）に入っています。

  // 1つにつなぎ、ページ番号を振る
  fn main(files) {
      let book = join(files);
      for n in 1..=book.pages { book.text(n, "下", `${n} / ${book.pages}`); }
      book.save("結合");
  }

ページは 3、"1-3,8"、"5-"、"全部"。場所の単位は pt で、ページの左上が 0,0。mm(10) で mm から直せます。
位置は 左上 上 右上 左 中央 右 左下 下 右下。

  調べる  pdf.name                     ファイルの名前（.pdf は付かない）
          pdf.pages                    ページ数
          pdf.list("2-")               ページ番号の並び。for n in pdf.list("2-") { … } と使う
          pdf.width(3) pdf.height(3)   3ページ目の大きさ
          pdf.read()  pdf.read(3)      文字を読む
          pdf.read(3, 範囲)            範囲の中の文字だけを読む
          pdf.count("文字")            見つかった数
          pdf.area(3, "右下", 横の余白, 縦の余白, 幅, 高さ)   隅から測った範囲 [左, 上, 右, 下]
  ページ  pdf.keep("1-3")  pdf.delete(1)  pdf.rotate("全部", 90)
          join([a, b])                 つないだ新しいPDF
  直す    pdf.replace("前", "後")      書き換えた数を返す
          pdf.erase("文字")            データから取り除き、消した数を返す
          pdf.erase_area(ページ, 範囲)  範囲の中をデータから取り除く（#{touch: true} で、触れた線も）
          pdf.cover(ページ, 範囲)       白く塗るだけ（下のデータは残る）
          pdf.box(ページ, 範囲)         枠
          pdf.ellipse(ページ, 範囲)     範囲いっぱいの円・楕円
          pdf.line(ページ, [x, y], [x, y])   線。pdf.arrow は、終わりに矢の先が付く
          pdf.triangle(ページ, [[x, y], [x, y], [x, y]])   3つの頂点の三角
          pdf.path(ページ, 範囲, "M0 0 L10 0 L5 8 Z")      SVGのパスの形を、範囲に収める
          pdf.spline(ページ, 範囲, [[x, y], …])            点を順に通る滑らかな曲線
          pdf.fourier(ページ, 範囲, [[1, 10, 0], [-4, 2, 0]])   回る円 [回転数, a, b] の足し合わせ。花や歯車の形
          pdf.superformula(ページ, 範囲, #{m: 5, n1: 0.3, n2: 1.7, n3: 1.7})   1つの式で、円・丸い四角・星・花
                                       r(φ) = (|cos(mφ/4)/a|^n2 + |sin(mφ/4)/b|^n3)^(-1/n1)。a と b は省ける。turn: -90 で上向き
                                       この4つは、範囲を省くと、数をそのままページの位置とする
          pdf.combine(ページ, "cut", [["box", 範囲], ["ellipse", 範囲]])   図形を1つの形にする
                                       "join" 合体、"cut" 最初の図形をくり抜く、"common" 重なりだけ
                                       材料は ["triangle", 点] ["path", 範囲, "M…"] ["spline", 範囲, 点] ["fourier", 範囲, 項] ["superformula", 範囲, #{…}] も
          pdf.text(ページ, "右下", "文字")
          pdf.text_at(ページ, x, y, "文字")
          最後に #{size: 12, color: "#d92d20", margin: mm(15), white: true} のように足せます
          （replace は size color pages area、erase は pages area、図形は color line_width。
           path spline fourier superformula は fit: "stretch" で範囲いっぱいに伸ばす。spline は closed: false で閉じない線に）
  保存    pdf.save("名前")             保存先のフォルダーの中に作る。"図面/A-001" で中のフォルダーに分けられる
  Excel   pdf.row("一覧", ["図番", "図名"], [number, title])   保存先に「一覧.xlsx」を作り、1行足す
                                       全部のPDFの行が、名前ごとに1つの表にまとまる。1列目にファイルの名前が入る
                                       warn や throw の理由は、最後の「要確認」の列に入る
  ほか    today()  today("%Y年%-m月%-d日")
          safe_name("A/B")             ファイル名に使えない文字を _ に直す
          warn("理由")                 人が確かめる物として、結果に出す
          throw "理由"                 このファイルは保存せずにやめる
          print("文字")                結果に出す
"##;

/// 同梱する例。名前と文章
pub const SAMPLES: [(&str, &str); 8] = [
    ("はじめに", include_str!("../samples/1_はじめに.rhai")),
    ("ページ番号", include_str!("../samples/2_ページ番号.rhai")),
    ("文字の置き換え", include_str!("../samples/3_文字の置き換え.rhai")),
    ("図番で名前を付ける", include_str!("../samples/4_図番で名前を付ける.rhai")),
    ("1つにつなぐ", include_str!("../samples/5_1つにつなぐ.rhai")),
    ("印と枠", include_str!("../samples/6_印と枠.rhai")),
    ("中身で分ける", include_str!("../samples/7_中身で分ける.rhai")),
    ("一覧をExcelに", include_str!("../samples/8_一覧をExcelに.rhai")),
];

/// 一覧の1列目と最後の列。batch.rsが入れる
pub const FILE: &str = "ファイル";
pub const CHECK: &str = "要確認";

type Fallible<T> = std::result::Result<T, Box<EvalAltResult>>;

fn wrong(e: impl std::fmt::Display) -> Box<EvalAltResult> {
    EvalAltResult::ErrorRuntime(e.to_string().into(), Position::NONE).into()
}

/// Excelの一覧に足す1行
pub struct Row {
    /// 保存先のフォルダーから見た、一覧の名前
    pub list: String,
    /// どのPDFの行か
    pub file: String,
    /// 見出しと値
    pub cells: Vec<(String, String)>,
}

/// 1回の実行で起きたこと
#[derive(Default)]
struct Log {
    dir: PathBuf,
    /// 途中のPDFの通し番号
    files: usize,
    saved: Vec<(String, PathBuf)>,
    rows: Vec<Row>,
    notes: Vec<String>,
    warnings: Vec<String>,
}

pub struct Outcome {
    /// 保存先のフォルダーから見た名前と、できたPDF。`_dir`が消えるまで有効
    pub saved: Vec<(String, PathBuf)>,
    pub rows: Vec<Row>,
    pub notes: Vec<String>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
    /// できたPDFを置いてある所
    pub _dir: Temp,
}

#[derive(Clone, Default)]
struct Shared {
    pdf: Rc<RefCell<Engine>>,
    log: Rc<RefCell<Log>>,
}

impl Shared {
    fn call(&self, tool: &str, request: Value) -> Fallible<Value> {
        let tool = tools::find(tool).map_err(wrong)?;
        tool.call_on(&mut self.pdf.borrow_mut(), request).map_err(wrong)
    }

    fn next(&self) -> PathBuf {
        let mut log = self.log.borrow_mut();
        log.files += 1;
        log.dir.join(format!("{}.pdf", log.files))
    }
}

/// マクロの中のPDF。変えるたびに途中のPDFを作り、元のPDFには触れない
struct Doc {
    shared: Shared,
    file: PathBuf,
    name: String,
    /// まだ書き出していない、書き足す編集
    pending: Vec<Value>,
}

type Handle = Rc<RefCell<Doc>>;

/// マクロを動かすもの。スレッドごとに1つ作る
pub struct Runner {
    rhai: rhai::Engine,
    ast: AST,
    shared: Shared,
}

impl Runner {
    pub fn new(script: &str) -> Result<Self> {
        let shared = Shared::default();
        let rhai = language(&shared);
        let ast = compile(&rhai, script)?;
        Ok(Self { rhai, ast, shared })
    }

    /// 全部のファイルを渡して1回だけ動かすマクロか
    pub fn whole(&self) -> bool {
        self.ast.iter_functions().any(|f| f.name == WHOLE && f.params.len() == 1)
    }

    pub fn run(&self, files: &[PathBuf]) -> Result<Outcome> {
        let dir = Temp::new();
        std::fs::create_dir_all(&dir.0)?;
        // 前のファイルを抱えたままにしない
        *self.shared.pdf.borrow_mut() = Engine::default();
        *self.shared.log.borrow_mut() = Log { dir: dir.0.clone(), ..Log::default() };
        let doc = |file: &PathBuf| {
            let name = stem(file);
            Dynamic::from(Rc::new(RefCell::new(Doc { shared: self.shared.clone(), file: file.clone(), name, pending: Vec::new() })))
        };
        let mut scope = Scope::new();
        let done = if self.whole() {
            let files: Array = files.iter().map(doc).collect();
            self.rhai.call_fn::<Dynamic>(&mut scope, &self.ast, WHOLE, (files,))
        } else {
            scope.extend(files.first().map(|f| ("pdf", doc(f))));
            self.rhai.eval_ast_with_scope::<Dynamic>(&mut scope, &self.ast)
        };
        let error = done.err().map(|e| explain(&e));
        let Log { files, saved, rows, notes, warnings, .. } = std::mem::take(&mut *self.shared.log.borrow_mut());
        // 途中のPDFは、ここで片付ける
        for n in 1..=files {
            let file = dir.0.join(format!("{n}.pdf"));
            if error.is_some() || !saved.iter().any(|(_, made)| *made == file) {
                let _ = std::fs::remove_file(file);
            }
        }
        Ok(Outcome { saved, rows, notes, warnings, error, _dir: dir })
    }
}

fn compile(rhai: &rhai::Engine, script: &str) -> Result<AST> {
    // 画面に出ない文字で、見た目と違う動きを隠せないようにする
    let hidden = |c: char| (c.is_control() && !"\n\r\t".contains(c)) || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}');
    if let Some(line) = script.lines().position(|l| l.chars().any(hidden)) {
        return Err(format!("{}行目に、画面に出ない文字が入っています", line + 1).into());
    }
    let ast = rhai.compile(script).map_err(|e| format!("マクロを読めません: {}", place(e.1, &e.0.to_string())))?;
    Ok(ast)
}

/// 動かさずに、書き方だけを確かめる
pub fn check(script: &str) -> Result<()> {
    compile(&language(&Shared::default()), script.trim_start_matches('\u{feff}')).map(drop)
}

fn place(at: Position, text: &str) -> String {
    at.line().map_or_else(|| text.to_owned(), |line| format!("{line}行目: {text}"))
}

/// 本人が読む形にする。どの行で起きたかを付ける
fn explain(error: &EvalAltResult) -> String {
    let text = match error.unwrap_inner() {
        EvalAltResult::ErrorRuntime(value, _) => value.to_string(),
        EvalAltResult::ErrorTooManyOperations(_) => "手数が多すぎるので止めました。終わらない繰り返しがないか確かめてください".into(),
        EvalAltResult::ErrorFunctionNotFound(what, _) => format!("この使い方はありません: {}", what.replace(std::any::type_name::<Handle>(), "PDF")),
        EvalAltResult::ErrorVariableNotFound(what, _) => format!("「{what}」が何か分かりません"),
        other => {
            let mut other = other.to_string();
            other.truncate(other.rfind(" (line ").unwrap_or(other.len()));
            other
        }
    };
    place(error.position(), &text)
}

fn language(shared: &Shared) -> rhai::Engine {
    let mut rhai = rhai::Engine::new();
    rhai.set_max_operations(STEPS).set_max_call_levels(64).set_max_expr_depths(64, 64).set_max_string_size(50_000_000).set_max_array_size(1_000_000).set_max_map_size(100_000);
    rhai.disable_symbol("eval");
    rhai.set_strict_variables(false);
    rhai.on_debug(|_, _, _| {});
    let log = shared.log.clone();
    rhai.on_print(move |text| log.borrow_mut().notes.push(text.into()));
    let log = shared.log.clone();
    rhai.register_fn("warn", move |text: &str| log.borrow_mut().warnings.push(text.into()));

    rhai.register_fn("mm", |v: i64| v as f64 * MM).register_fn("mm", |v: f64| v * MM);
    rhai.register_fn("safe_name", safe_name);
    rhai.register_fn("today", || today("%Y-%m-%d")).register_fn("today", today);
    let own = shared.clone();
    rhai.register_fn("join", move |files: Array| join(&own, files));

    rhai.register_type_with_name::<Handle>("PDF");
    rhai.register_get("name", |d: &mut Handle| d.borrow().name.clone());
    rhai.register_get("pages", |d: &mut Handle| Ok::<_, Box<EvalAltResult>>(d.borrow_mut().sizes()?.len() as i64));
    rhai.register_fn("list", |d: &mut Handle, pages: Dynamic| {
        let pages = d.borrow_mut().list(&pages)?;
        Ok::<Array, Box<EvalAltResult>>(pages.into_iter().map(|p| Dynamic::from(p as i64 + 1)).collect())
    });
    rhai.register_fn("width", |d: &mut Handle, page: i64| d.borrow_mut().size(page).map(|s| f64::from(s.0)));
    rhai.register_fn("height", |d: &mut Handle, page: i64| d.borrow_mut().size(page).map(|s| f64::from(s.1)));
    rhai.register_fn("area", |d: &mut Handle, page: i64, corner: &str, dx: Dynamic, dy: Dynamic, w: Dynamic, h: Dynamic| {
        d.borrow_mut().area(page, corner, [number(&dx)?, number(&dy)?, number(&w)?, number(&h)?])
    });
    rhai.register_fn("read", |d: &mut Handle| d.borrow_mut().read(&"全部".into(), None));
    rhai.register_fn("read", |d: &mut Handle, pages: Dynamic| d.borrow_mut().read(&pages, None));
    rhai.register_fn("read", |d: &mut Handle, pages: Dynamic, area: Array| d.borrow_mut().read(&pages, Some(&area)));
    rhai.register_fn("count", |d: &mut Handle, text: &str| d.borrow_mut().count(text, &json!({})));

    rhai.register_fn("keep", |d: &mut Handle, pages: Dynamic| d.borrow_mut().keep(&pages));
    rhai.register_fn("delete", |d: &mut Handle, pages: Dynamic| d.borrow_mut().delete(&pages));
    rhai.register_fn("rotate", |d: &mut Handle, pages: Dynamic, angle: i64| d.borrow_mut().rotate(&pages, angle));

    rhai.register_fn("replace", |d: &mut Handle, find: &str, to: &str| d.borrow_mut().replace(find, to, Map::new()));
    rhai.register_fn("replace", |d: &mut Handle, find: &str, to: &str, more: Map| d.borrow_mut().replace(find, to, more));
    rhai.register_fn("erase", |d: &mut Handle, find: &str| d.borrow_mut().erase(find, Map::new()));
    rhai.register_fn("erase", |d: &mut Handle, find: &str, more: Map| d.borrow_mut().erase(find, more));
    rhai.register_fn("erase_area", |d: &mut Handle, pages: Dynamic, area: Array| d.borrow_mut().region("erase", &pages, &area, Map::new()));
    rhai.register_fn("erase_area", |d: &mut Handle, pages: Dynamic, area: Array, more: Map| d.borrow_mut().region("erase", &pages, &area, more));
    rhai.register_fn("cover", |d: &mut Handle, pages: Dynamic, area: Array| d.borrow_mut().region("cover", &pages, &area, Map::new()));
    for op in ["box", "ellipse"] {
        rhai.register_fn(op, move |d: &mut Handle, pages: Dynamic, area: Array| d.borrow_mut().frame(op, &pages, &area, Map::new()));
        rhai.register_fn(op, move |d: &mut Handle, pages: Dynamic, area: Array, more: Map| d.borrow_mut().frame(op, &pages, &area, more));
    }
    for op in ["line", "arrow"] {
        rhai.register_fn(op, move |d: &mut Handle, pages: Dynamic, from: Array, to: Array| d.borrow_mut().line(op, &pages, [from, to], Map::new()));
        rhai.register_fn(op, move |d: &mut Handle, pages: Dynamic, from: Array, to: Array, more: Map| d.borrow_mut().line(op, &pages, [from, to], more));
    }
    rhai.register_fn("triangle", |d: &mut Handle, pages: Dynamic, points: Array| d.borrow_mut().draw("triangle", &pages, vec![points.into()], Map::new()));
    rhai.register_fn("triangle", |d: &mut Handle, pages: Dynamic, points: Array, more: Map| d.borrow_mut().draw("triangle", &pages, vec![points.into()], more));
    for op in ["path", "spline", "fourier"] {
        rhai.register_fn(op, move |d: &mut Handle, pages: Dynamic, shape: Dynamic| d.borrow_mut().draw(op, &pages, vec![shape], Map::new()));
        rhai.register_fn(op, move |d: &mut Handle, pages: Dynamic, shape: Dynamic, more: Map| d.borrow_mut().draw(op, &pages, vec![shape], more));
        rhai.register_fn(op, move |d: &mut Handle, pages: Dynamic, area: Array, shape: Dynamic| d.borrow_mut().draw(op, &pages, vec![area.into(), shape], Map::new()));
        rhai.register_fn(op, move |d: &mut Handle, pages: Dynamic, area: Array, shape: Dynamic, more: Map| {
            d.borrow_mut().draw(op, &pages, vec![area.into(), shape], more)
        });
    }
    // 式も指定も #{…} なので、取り違えないように別に登録する
    let op = "superformula";
    rhai.register_fn(op, move |d: &mut Handle, pages: Dynamic, shape: Map| d.borrow_mut().draw(op, &pages, vec![shape.into()], Map::new()));
    rhai.register_fn(op, move |d: &mut Handle, pages: Dynamic, shape: Map, more: Map| d.borrow_mut().draw(op, &pages, vec![shape.into()], more));
    rhai.register_fn(op, move |d: &mut Handle, pages: Dynamic, area: Array, shape: Map| d.borrow_mut().draw(op, &pages, vec![area.into(), shape.into()], Map::new()));
    rhai.register_fn(op, move |d: &mut Handle, pages: Dynamic, area: Array, shape: Map, more: Map| {
        d.borrow_mut().draw(op, &pages, vec![area.into(), shape.into()], more)
    });
    rhai.register_fn("combine", |d: &mut Handle, pages: Dynamic, how: &str, shapes: Array| d.borrow_mut().combine(&pages, how, shapes, Map::new()));
    rhai.register_fn("combine", |d: &mut Handle, pages: Dynamic, how: &str, shapes: Array, more: Map| d.borrow_mut().combine(&pages, how, shapes, more));
    rhai.register_fn("text", |d: &mut Handle, pages: Dynamic, at: &str, text: Dynamic| d.borrow_mut().text(&pages, at, &text, Map::new()));
    rhai.register_fn("text", |d: &mut Handle, pages: Dynamic, at: &str, text: Dynamic, more: Map| d.borrow_mut().text(&pages, at, &text, more));
    rhai.register_fn("text_at", |d: &mut Handle, pages: Dynamic, x: Dynamic, y: Dynamic, text: Dynamic| {
        d.borrow_mut().text_at(&pages, [number(&x)?, number(&y)?], &text, Map::new())
    });
    rhai.register_fn("text_at", |d: &mut Handle, pages: Dynamic, x: Dynamic, y: Dynamic, text: Dynamic, more: Map| {
        d.borrow_mut().text_at(&pages, [number(&x)?, number(&y)?], &text, more)
    });
    rhai.register_fn("save", |d: &mut Handle, name: &str| d.borrow_mut().save(name));
    rhai.register_fn("row", |d: &mut Handle, list: &str, heads: Array, values: Array| d.borrow().row(list, heads, values));
    rhai
}

fn number(value: &Dynamic) -> Fallible<f32> {
    let float = value.as_float().or_else(|_| value.as_int().map(|v| v as f64));
    float.map(|v| v as f32).map_err(|kind| wrong(format!("数を書く所に {kind} があります")))
}

fn four(area: &Array) -> Fallible<[f32; 4]> {
    let values = area.iter().map(number).collect::<Fallible<Vec<_>>>()?;
    values.try_into().map_err(|_| wrong("範囲は [左, 上, 右, 下] の4つの数で書いてください"))
}

/// 数と、その並び
fn numbers(value: Dynamic) -> Fallible<Value> {
    if let Ok(v) = value.as_int() {
        return Ok(json!(v));
    }
    if let Ok(v) = value.as_float() {
        return Ok(json!(v));
    }
    let list = value.into_array().map_err(|kind| wrong(format!("図形は、点や項を数の並びで書いてください（{kind} があります）")))?;
    list.into_iter().map(numbers).collect()
}

/// 図形の書き方`[範囲, 形]`か`[形]`を、編集のJSONに
fn figure(kind: &str, mut parts: Array) -> Fallible<Value> {
    let shape = parts.pop();
    let area = parts.pop();
    let (Some(shape), true) = (shape, parts.is_empty()) else {
        return Err(wrong("図形は [\"box\", 範囲] か [\"path\", 範囲, \"M…\"] のような形で書いてください"));
    };
    let array = |v: Dynamic| v.into_array().map_err(|kind| wrong(format!("図形の範囲は [左, 上, 右, 下] で書いてください（{kind} があります）")));
    let mut made = match kind {
        "box" | "ellipse" => json!({ "area": four(&array(shape)?)? }),
        "triangle" | "spline" => json!({ "points": numbers(shape)? }),
        "fourier" => json!({ "terms": numbers(shape)? }),
        "superformula" => {
            let formula = shape.try_cast::<Map>().ok_or_else(|| wrong("図形の式は #{m: 5, n1: 0.3, n2: 1.7, n3: 1.7} のように書いてください"))?;
            json!({ "formula": formula.into_iter().map(|(k, v)| Ok((k.to_string(), numbers(v)?))).collect::<Fallible<serde_json::Map<_, _>>>()? })
        }
        "path" => json!({ "d": shape.into_string().map_err(|kind| wrong(format!("図形のパスは \"M0 0 …\" の文字で書いてください（{kind} があります）")))? }),
        _ => return Err(wrong(format!("図形は box・ellipse・triangle・path・spline・fourier・superformula から選んでください: {kind}"))),
    };
    match area {
        Some(_) if matches!(kind, "box" | "ellipse" | "triangle") => return Err(wrong(format!("図形の {kind} に書く物が多すぎます"))),
        Some(area) => made["area"] = json!(four(&array(area)?)?),
        None => {}
    }
    Ok(made)
}

/// `#{…}`で足した指定を、編集のJSONに加える。書き間違いは、黙って無視せずに断る
fn with(mut op: Value, more: Map, allowed: &[&str]) -> Fallible<Value> {
    for (key, value) in more {
        if !allowed.contains(&key.as_str()) {
            return Err(wrong(format!("「{key}」という指定はありません。使えるのは {} です", allowed.join("・"))));
        }
        op[key.as_str()] = match key.as_str() {
            "area" => json!(four(&value.into_array().map_err(wrong)?)?),
            "pages" => json!(pages_text(&value)?),
            _ if value.is_int() || value.is_float() => json!(number(&value)?),
            _ if value.is_bool() => json!(value.as_bool().unwrap_or_default()),
            _ => json!(value.to_string()),
        };
    }
    Ok(op)
}

fn pages_text(pages: &Dynamic) -> Fallible<String> {
    if let Ok(page) = pages.as_int() {
        return Ok(page.to_string());
    }
    match pages.clone().into_immutable_string() {
        Ok(text) if text == "全部" => Ok("1-".into()),
        Ok(text) => Ok(text.into()),
        Err(kind) => Err(wrong(format!("ページは 3 か \"1-3,8\" か \"全部\" と書いてください（{kind} があります）"))),
    }
}

/// 位置の名前を、横と縦の割合に
fn anchor(name: &str) -> Fallible<(f32, f32)> {
    let names = ["左上", "上", "右上", "左", "中央", "右", "左下", "下", "右下"];
    let at = names.iter().position(|n| *n == name).ok_or_else(|| wrong(format!("「{name}」という位置はありません。使えるのは {} です", names.join("・"))))?;
    Ok(((at % 3) as f32 / 2., (at / 3) as f32 / 2.))
}

fn today(format: &str) -> Fallible<String> {
    jiff::fmt::strtime::format(format, &jiff::Zoned::now()).map_err(|e| wrong(format!("日付の書き方が違います: {e}")))
}

/// Windowsのファイル名に使えない文字
fn forbidden(c: char) -> bool {
    c.is_control() || "<>:\"/\\|?*".contains(c)
}

pub fn safe_name(text: &str) -> String {
    let text = text.replace(forbidden, "_");
    text.trim().trim_end_matches(['.', ' ']).to_owned()
}

/// 保存先のフォルダーの中の名前にそろえる。外に出る名前は断る
fn inner_name(name: &str, extension: &str) -> Result<String> {
    for part in name.split(['/', '\\']) {
        let device = part.split('.').next().unwrap_or_default().trim().to_uppercase();
        let reserved = ["CON", "PRN", "AUX", "NUL"].contains(&device.as_str())
            || (device.len() == 4 && (device.starts_with("COM") || device.starts_with("LPT")) && device.ends_with(|c: char| c.is_ascii_digit()));
        if part.is_empty() || part.starts_with('.') || *part != safe_name(part) || part.len() > 240 || reserved {
            return Err(format!("「{name}」は保存する名前に使えません。読み取った文字を使うときは safe_name() を通してください").into());
        }
    }
    let name = name.replace('\\', "/");
    Ok(if name.to_lowercase().ends_with(extension) { name } else { name + extension })
}

fn join(shared: &Shared, files: Array) -> Fallible<Handle> {
    let mut parts = Vec::new();
    let mut name = None;
    for file in files {
        let doc = file.try_cast::<Handle>().ok_or_else(|| wrong("join には、PDFの並びを渡してください"))?;
        let mut doc = doc.borrow_mut();
        doc.flush()?;
        name.get_or_insert_with(|| doc.name.clone());
        parts.push(json!({ "path": doc.file }));
    }
    let name = name.ok_or_else(|| wrong("つなぐPDFがありません"))?;
    let out = shared.next();
    shared.call("arrange", json!({ "parts": parts, "out": out }))?;
    Ok(Rc::new(RefCell::new(Doc { shared: shared.clone(), file: out, name, pending: Vec::new() })))
}

impl Doc {
    fn sizes(&mut self) -> Fallible<Vec<(f32, f32)>> {
        let pages = self.shared.pdf.borrow_mut().pages(&self.file).map_err(wrong)?;
        Ok(pages.iter().map(|p| (p.width, p.height)).collect())
    }

    fn size(&mut self, page: i64) -> Fallible<(f32, f32)> {
        let sizes = self.sizes()?;
        let size = usize::try_from(page).ok().and_then(|p| sizes.get(p.checked_sub(1)?));
        size.copied().ok_or_else(|| wrong(format!("{page} ページはありません（全 {} ページ）", sizes.len())))
    }

    fn list(&mut self, pages: &Dynamic) -> Fallible<Vec<usize>> {
        parse_pages(&pages_text(pages)?, self.sizes()?.len()).map_err(wrong)
    }

    fn area(&mut self, page: i64, corner: &str, [dx, dy, w, h]: [f32; 4]) -> Fallible<Array> {
        let (width, height) = self.size(page)?;
        let (cx, cy) = anchor(corner)?;
        if cx == 0.5 || cy == 0.5 {
            return Err(wrong("area の位置は、左上・右上・左下・右下 のどれかにしてください"));
        }
        let left = (1. - cx) * dx + cx * (width - dx - w);
        let top = (1. - cy) * dy + cy * (height - dy - h);
        Ok([left, top, left + w, top + h].map(|v| Dynamic::from(f64::from(v))).to_vec())
    }

    /// 溜めた編集を書き出す
    fn flush(&mut self) -> Fallible<Vec<Value>> {
        if self.pending.is_empty() {
            return Ok(Vec::new());
        }
        let out = self.shared.next();
        let mut done = self.shared.call("edit", json!({ "pdf": self.file, "out": out, "operations": std::mem::take(&mut self.pending) }))?;
        if let Some(warnings) = done["warnings"].as_array() {
            self.shared.log.borrow_mut().warnings.extend(warnings.iter().filter_map(|w| Some(w.as_str()?.to_owned())));
        }
        self.file = out;
        Ok(done["operations"].as_array_mut().map(std::mem::take).unwrap_or_default())
    }

    fn read(&mut self, pages: &Dynamic, area: Option<&Array>) -> Fallible<String> {
        self.flush()?;
        let area = area.map(four).transpose()?;
        let mut out = Vec::new();
        for page in self.list(pages)? {
            let view = self.shared.pdf.borrow_mut().view(&self.file, page).map_err(wrong)?;
            out.push(match area {
                Some(area) => text_in(&view.letters().map_err(wrong)?, area),
                None => view.lines().map_err(wrong)?.join("\n"),
            });
        }
        Ok(out.join("\n"))
    }

    /// 見つかった数。`more`は、`pages`と`area`で絞るとき
    fn count(&mut self, find: &str, more: &Value) -> Fallible<i64> {
        self.flush()?;
        let mut request = json!({ "pdf": self.file, "query": find, "limit": 0 });
        if let Some(pages) = more.get("pages") {
            request["pages"] = pages.clone();
        }
        if more.get("area").is_none() {
            return Ok(self.shared.call("search", request)?["total"].as_i64().unwrap_or(0));
        }
        let area: [f32; 4] = serde_json::from_value(more["area"].clone()).map_err(wrong)?;
        let mut count = 0;
        for page in self.list(&more["pages"].as_str().unwrap_or("全部").into())? {
            let places = self.shared.pdf.borrow_mut().view(&self.file, page).and_then(|v| v.find(&normalize(find))).map_err(wrong)?;
            count += places.iter().filter(|p| p.areas.first().is_some_and(|own| tools::holds(&area, own))).count();
        }
        Ok(count as i64)
    }

    /// ページを並べ直す。(0からのページ番号, 右に回す角度)
    fn arrange(&mut self, pages: &[(usize, i64)]) -> Fallible<()> {
        if pages.is_empty() {
            return Err(wrong("ページが1つも残りません"));
        }
        self.flush()?;
        let out = self.shared.next();
        let runs = pages.chunk_by(|a, b| a.1 == b.1);
        let parts: Vec<_> = runs
            .map(|run| {
                let numbers: Vec<_> = run.iter().map(|(page, _)| (page + 1).to_string()).collect();
                json!({ "path": self.file, "pages": numbers.join(","), "rotate": run[0].1 })
            })
            .collect();
        self.shared.call("arrange", json!({ "parts": parts, "out": out }))?;
        self.file = out;
        Ok(())
    }

    fn keep(&mut self, pages: &Dynamic) -> Fallible<()> {
        let pages: Vec<_> = self.list(pages)?.into_iter().map(|p| (p, 0)).collect();
        self.arrange(&pages)
    }

    fn delete(&mut self, pages: &Dynamic) -> Fallible<()> {
        let gone = self.list(pages)?;
        let rest: Vec<_> = (0..self.sizes()?.len()).filter(|p| !gone.contains(p)).map(|p| (p, 0)).collect();
        self.arrange(&rest)
    }

    fn rotate(&mut self, pages: &Dynamic, angle: i64) -> Fallible<()> {
        if angle % 90 != 0 {
            return Err(wrong(format!("回す角度は90の倍数にしてください: {angle}")));
        }
        let turned = self.list(pages)?;
        let angle = angle.rem_euclid(360);
        let all: Vec<_> = (0..self.sizes()?.len()).map(|p| (p, if turned.contains(&p) { angle } else { 0 })).collect();
        self.arrange(&all)
    }

    /// 文字を探して行う編集。無ければ0を返す
    fn found(&mut self, find: &str, op: Value) -> Fallible<i64> {
        if self.count(find, &op)? == 0 {
            return Ok(0);
        }
        self.pending.push(op);
        let done = self.flush()?;
        let done = done.first().cloned().unwrap_or_default();
        if let Some(skipped) = done["skipped"].as_u64() {
            self.shared.log.borrow_mut().warnings.push(format!("「{find}」のうち{skipped}か所は、書き換えられずに残っています"));
        }
        Ok(done["count"].as_i64().unwrap_or(0))
    }

    fn replace(&mut self, find: &str, to: &str, more: Map) -> Fallible<i64> {
        self.found(find, with(json!({ "op": "replace", "find": find, "to": to }), more, &["pages", "area", "size", "color"])?)
    }

    fn erase(&mut self, find: &str, more: Map) -> Fallible<i64> {
        self.found(find, with(json!({ "op": "erase", "find": find }), more, &["pages", "area"])?)
    }

    fn region(&mut self, op: &str, pages: &Dynamic, area: &Array, more: Map) -> Fallible<()> {
        // 前に書き足した物も、範囲の中なら消えるように
        self.flush()?;
        self.pending.push(with(json!({ "op": op, "pages": pages_text(pages)?, "area": four(area)? }), more, &["touch"])?);
        self.flush().map(drop)
    }

    fn frame(&mut self, op: &str, pages: &Dynamic, area: &Array, more: Map) -> Fallible<()> {
        self.list(pages)?;
        let op = json!({ "op": op, "pages": pages_text(pages)?, "area": four(area)? });
        self.pending.push(with(op, more, &["color", "line_width"])?);
        Ok(())
    }

    fn line(&mut self, op: &str, pages: &Dynamic, [from, to]: [Array; 2], more: Map) -> Fallible<()> {
        self.list(pages)?;
        let op = json!({ "op": op, "pages": pages_text(pages)?, "from": numbers(from.into())?, "to": numbers(to.into())? });
        self.pending.push(with(op, more, &["color", "line_width"])?);
        Ok(())
    }

    fn draw(&mut self, kind: &str, pages: &Dynamic, parts: Array, more: Map) -> Fallible<()> {
        self.list(pages)?;
        let mut op = figure(kind, parts)?;
        op["op"] = json!(kind);
        op["pages"] = json!(pages_text(pages)?);
        let allowed: &[_] = match kind {
            "triangle" => &["color", "line_width"],
            "spline" => &["color", "line_width", "fit", "closed"],
            _ => &["color", "line_width", "fit"],
        };
        self.pending.push(with(op, more, allowed)?);
        Ok(())
    }

    fn combine(&mut self, pages: &Dynamic, how: &str, shapes: Array, more: Map) -> Fallible<()> {
        self.list(pages)?;
        let part = |shape: Dynamic| {
            let mut parts = shape.into_array().unwrap_or_default();
            if parts.is_empty() {
                return Err(wrong("図形は [\"box\", 範囲] か [\"path\", 範囲, \"M…\"] のような形で書いてください"));
            }
            let kind = parts.remove(0).to_string();
            let mut made = figure(&kind, parts)?;
            made["shape"] = json!(kind);
            Ok(made)
        };
        let shapes = shapes.into_iter().map(part).collect::<Fallible<Vec<_>>>()?;
        let op = json!({ "op": "combine", "pages": pages_text(pages)?, "how": how, "shapes": shapes });
        self.pending.push(with(op, more, &["color", "line_width"])?);
        Ok(())
    }

    fn text_at(&mut self, pages: &Dynamic, [x, y]: [f32; 2], text: &Dynamic, more: Map) -> Fallible<()> {
        self.list(pages)?;
        let op = json!({ "op": "text", "pages": pages_text(pages)?, "x": x, "y": y, "text": text.to_string() });
        self.pending.push(with(op, more, &["size", "color", "white"])?);
        Ok(())
    }

    /// 文字の塊を隅や中央に置き、行もそちらにそろえる。はみ出すときは断る
    fn text(&mut self, pages: &Dynamic, at: &str, text: &Dynamic, mut more: Map) -> Fallible<()> {
        let (a, b) = anchor(at)?;
        let margin = more.remove("margin").map_or(Ok((10. * MM) as f32), |m| number(&m))?;
        let size = more.get("size").map_or(Ok(10.), number)?;
        let text = text.to_string();
        let widths = engine::text_widths(&text).map_err(wrong)?;
        let line = size * LINE;
        let tall = size + (widths.len() - 1) as f32 * line;
        let sizes = self.sizes()?;
        for page in self.list(pages)? {
            let (width, height) = sizes[page];
            let (free_x, free_y) = (width - 2. * margin, height - 2. * margin);
            if widths.iter().any(|w| w * size > free_x) || tall > free_y {
                return Err(wrong(format!("「{}」は{}ページに収まりません。size か margin を小さくしてください", text.lines().next().unwrap_or_default(), page + 1)));
            }
            let page = Dynamic::from(page as i64 + 1);
            for (i, (text, wide)) in text.split('\n').zip(&widths).enumerate().filter(|(_, (t, _))| !t.trim().is_empty()) {
                let x = margin + a * (free_x - wide * size);
                let y = margin + b * (free_y - tall) + i as f32 * line;
                self.text_at(&page, [x, y], &text.into(), more.clone())?;
            }
        }
        Ok(())
    }

    fn save(&mut self, name: &str) -> Fallible<()> {
        let name = inner_name(name, ".pdf").map_err(wrong)?;
        self.flush()?;
        let out = self.shared.next();
        std::fs::copy(&self.file, &out).map_err(wrong)?;
        self.shared.log.borrow_mut().saved.push((name, out));
        Ok(())
    }

    fn row(&self, list: &str, heads: Array, values: Array) -> Fallible<()> {
        let list = inner_name(list, ".xlsx").map_err(wrong)?;
        if heads.is_empty() || heads.len() != values.len() {
            return Err(wrong(format!("一覧の見出しは{}個、値は{}個です。同じ数にしてください", heads.len(), values.len())));
        }
        let mut cells: Vec<(String, String)> = Vec::new();
        for (head, value) in heads.iter().zip(&values) {
            let head = head.to_string().trim().to_owned();
            if head.is_empty() || head == FILE || head == CHECK || cells.iter().any(|(h, _)| *h == head) {
                return Err(wrong(format!("一覧の見出しに「{head}」は使えません。空・重なり・「{FILE}」「{CHECK}」（自動で入ります）は避けてください")));
            }
            if value.is_array() || value.is_map() || value.is::<Handle>() {
                return Err(wrong(format!("一覧の「{head}」には、文字か数を1つだけ書いてください")));
            }
            cells.push((head, value.to_string().trim().to_owned()));
        }
        self.shared.log.borrow_mut().rows.push(Row { list, file: self.name.clone(), cells });
        Ok(())
    }
}

/// マクロの初めの説明（続いた // の行）
pub fn about(script: &str) -> String {
    let lines = script.trim_start_matches('\u{feff}').lines().map_while(|l| l.trim().strip_prefix("//"));
    lines.map(str::trim).collect::<Vec<_>>().join(" ")
}

pub fn read(path: &Path) -> Result<String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("マクロを読めません: {}: {e}", path.display()))?;
    Ok(text.trim_start_matches('\u{feff}').to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::sample;

    fn run(pdf: &Path, script: &str) -> Outcome {
        Runner::new(script).unwrap().run(&[pdf.into()]).unwrap()
    }

    fn fails(pdf: &Path, script: &str) -> String {
        run(pdf, script).error.unwrap()
    }

    #[test]
    fn does_the_recorded_job() {
        let (_dir, pdf) = sample("macro");
        let original = std::fs::read(&pdf).unwrap();
        let done = run(
            &pdf,
            r##"
            let all = pdf.count("品番");
            pdf.delete(1);
            pdf.rotate("全部", 90);
            pdf.text("全部", "右下", "承認\n検査済み", #{size: 12, color: "#d92d20"});
            print(`${all} ${pdf.pages} ${pdf.count("品番")} ${pdf.replace("ABC", "XYZ")} ${pdf.erase("無い")}`);
            let near = pdf.area(1, "右下", mm(8), mm(8), 80, 40);
            print(pdf.read(1, near));
            pdf.save("図面/" + pdf.name + "_整理");
            "##,
        );
        assert_eq!((done.error, done.warnings), (None, vec![]));
        assert_eq!(done.notes, ["4 1 2 2 0", "承認\n検査済み"]);
        assert_eq!(done.saved.len(), 1);
        assert_eq!(done.saved[0].0, "図面/元_整理.pdf");
        assert!(done.saved[0].1.is_file());
        assert_eq!(std::fs::read(&pdf).unwrap(), original);
    }

    #[test]
    fn draws_lines_and_counts_pages() {
        let (_dir, pdf) = sample("macro-line");
        let done = run(
            &pdf,
            r##"for n in pdf.list("2-") { pdf.text(n, "下", "" + n + "/" + pdf.pages); }
            pdf.line("全部", [10, 10], [90, 10], #{color: "#ff0000"});
            pdf.arrow(1, [10, 20], [90, 20.5]);
            print(pdf.read(2));
            pdf.erase_area(2, [0, 0, 200, 70], #{touch: true});
            pdf.save("線");"##,
        );
        assert_eq!((done.error, done.saved.len()), (None, 1));
        assert!(done.notes[0].ends_with("2/2"), "{:?}", done.notes);
        assert!(fails(&pdf, "pdf.cover(1, 5)").contains("この使い方はありません: cover (PDF, i64, i64)"));
    }

    #[test]
    fn combines_shapes() {
        let (_dir, pdf) = sample("macro-combine");
        let shapes = r#"[["box", [20, 20, 80, 80]], ["ellipse", [60, 30, 100, 70]]]"#;
        let done = run(&pdf, &format!(r##"pdf.combine("全部", "cut", {shapes}, #{{color: "#ff0000"}}); pdf.save("合成");"##));
        assert_eq!((done.error, done.saved.len()), (None, 1));
        assert!(fails(&pdf, r#"pdf.combine(1, "cut", [["box"]]); pdf.save("a")"#).contains("図形は"));
    }

    #[test]
    fn draws_free_shapes() {
        let (_dir, pdf) = sample("macro-free");
        let done = run(
            &pdf,
            r##"let at = [10, 10, 90, 90];
            pdf.triangle(1, [[50, 10], [90, 90.5], [10, 90]], #{color: "#ff0000"});
            pdf.path(1, at, "M0 0H8V8H0Z", #{fit: "stretch"});
            pdf.path(1, "M20 20H80V80");
            pdf.spline("全部", at, [[0, 0], [1, 0], [1, 1]], #{closed: false});
            pdf.fourier(1, at, [[1, 10, 0], [-4, 2.5, 0]]);
            pdf.superformula(1, at, #{m: 5, n1: 0.3, n2: 1.7, n3: 1.7, turn: -90});
            pdf.superformula(1, at, #{m: 6, n1: 1, n2: 4, n3: 4}, #{color: "#ff0000", fit: "stretch"});
            pdf.combine(1, "join", [["superformula", at, #{m: 5, n1: 0.3, n2: 1.7, n3: 1.7}], ["box", [40, 40, 60, 60]]]);
            pdf.combine(1, "cut", [["path", at, "M0 0H8V8H0Z"], ["triangle", [[50, 0], [60, 50], [40, 50]]], ["fourier", at, [[1, 1, 0]]]]);
            pdf.save("形");"##,
        );
        assert_eq!((done.error, done.saved.len()), (None, 1));
        for shape in [r#"["star", 1]"#, r#"["path", 3]"#, r#"["box", 1, 2]"#, r#"["path", [1], [2], 3]"#, r#"["superformula", 3]"#, "3"] {
            assert!(fails(&pdf, &format!(r#"pdf.combine(1, "cut", [{shape}]); pdf.save("a")"#)).contains("図形"), "{shape}");
        }
    }

    #[test]
    fn joins_the_whole_folder() {
        let (_dir, pdf) = sample("macro-join");
        let runner = Runner::new("fn main(files) { let b = join(files); for n in 1..=b.pages { b.text(n, \"下\", `${n}/${b.pages}`); } b.save(\"全部\"); print(b.count(\"/4\")); }").unwrap();
        assert!(runner.whole());
        let done = runner.run(&[pdf.clone(), pdf]).unwrap();
        assert_eq!((done.error, done.notes), (None, vec!["4".to_owned()]));
    }

    #[test]
    fn stops_what_it_should_not_do() {
        let (_dir, pdf) = sample("macro-stop");
        for name in ["../外", "C:/外", "/外", "a//b", "a?", "CON", "", "a/..", "空白 /x", "図番.PDF."] {
            assert!(fails(&pdf, &format!("pdf.save(\"{name}\")")).contains("名前に使えません"), "{name}");
        }
        assert_eq!(inner_name("A-1.5", ".pdf").unwrap(), "A-1.5.pdf");
        assert_eq!(safe_name(" A/B:1. "), "A_B_1");
        assert!(fails(&pdf, "loop {}").contains("手数"));
        assert!(fails(&pdf, "\npdf.text(1, \"右した\", \"a\")").starts_with("2行目: 「右した」"));
        assert!(fails(&pdf, "pdf.text(1, \"右下\", \"a\", #{colour: 1})").contains("colour"));
        assert!(fails(&pdf, "pdf.text(1, \"右下\", \"長\", #{size: 900})").contains("収まりません"));
        assert!(fails(&pdf, "pdf.delete(\"全部\")").contains("1つも残りません"));
        assert!(fails(&pdf, "throw \"図番なし\"").contains("図番なし"));
        assert!(fails(&pdf, "open(\"a\")").contains("この使い方はありません"));
        for script in ["let x = ;", "eval(\"1\")", "import \"a\" as a;", "// \u{202e}隠し"] {
            assert!(check(script).is_err(), "{script}");
        }
    }

    #[test]
    fn shows_what_a_macro_is_for() {
        assert_eq!(about("// 表紙を外す\n// 日付を入れる\n\npdf.delete(1); // 1枚目"), "表紙を外す 日付を入れる");
    }

    #[test]
    fn sample_names_the_file_after_the_drawing_number() {
        let (_dir, pdf) = sample("sample-number");
        let made = run(&pdf, r#"pdf.text_at(1, pdf.width(1) - mm(65), pdf.height(1) - mm(18), "A/001"); pdf.save("図面");"#);
        let (_, script) = SAMPLES.iter().find(|(name, _)| *name == "図番で名前を付ける").unwrap();
        let done = run(&made.saved[0].1, script);
        assert_eq!(done.error, None);
        assert_eq!(done.saved[0].0, "図番/A_001.pdf");
    }

    #[test]
    fn writes_rows_for_excel() {
        let (_dir, pdf) = sample("macro-row");
        let done = run(&pdf, r#"pdf.row("図面\\一覧", ["図番", " 数 "], [" A-1 ", 1.5]); pdf.row("b.XLSX", ["空"], [()]);"#);
        assert_eq!(done.error, None);
        let cells = [("図番", "A-1"), ("数", "1.5")].map(|(h, v)| (h.to_owned(), v.to_owned()));
        assert_eq!((done.rows[0].list.as_str(), done.rows[0].file.as_str(), &done.rows[0].cells[..]), ("図面/一覧.xlsx", "元", &cells[..]));
        assert_eq!((done.rows[1].list.as_str(), done.rows[1].cells[0].1.as_str()), ("b.XLSX", ""));
        for (row, why) in [
            (r#""a", ["x"], []"#, "同じ数"),
            (r#""a", ["x", "x"], [1, 2]"#, "見出しに"),
            (r#""a", ["要確認"], [1]"#, "見出しに"),
            (r#""a", ["x"], [[1]]"#, "1つだけ"),
            (r#""../a", ["x"], [1]"#, "名前に使えません"),
        ] {
            assert!(fails(&pdf, &format!("pdf.row({row})")).contains(why), "{row}");
        }
    }

    #[test]
    fn samples_work_as_they_are() {
        let (_dir, pdf) = sample("samples");
        for (name, script) in SAMPLES {
            let done = run(&pdf, script);
            assert!(!about(script).is_empty(), "{name}");
            // 見つからない・読めないという答えも、例の働きのうち
            let stopped = done.error.as_ref().is_some_and(|e| e.contains("図番を読めません"));
            assert!(stopped || done.error.is_none(), "{name}: {:?}", done.error);
            assert!(stopped || !done.saved.is_empty() || !done.warnings.is_empty(), "{name}");
        }
    }
}
