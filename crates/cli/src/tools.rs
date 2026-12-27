//! 道具の中身。JSONを受け取り、JSON（と絵）を返す。渡す側から見たページ番号は1から、場所の単位は pt。

use crate::batch::{self, Out, Report};
use crate::{library, macros};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use itosiki_core::combine::{How, combine};
use itosiki_core::curve::{self, Fit, Super};
use itosiki_core::document::PageInfo;
use itosiki_core::edit::{Mode, Region, Shape, State, Text};
use itosiki_core::engine::{self, Engine};
use itosiki_core::links::Target;
use itosiki_core::merge::{Item, parse_pages};
use itosiki_core::picture::{self, Picture};
use itosiki_core::search::{Index, Place, normalize};
use itosiki_core::{Result, workfile};

/// 一度に返す文字の量の目安。AIが一度に読める量に収める
const MUCH: usize = 20_000;
/// 一度に返す目次の行数
const OUTLINE: usize = 300;
const HITS: usize = 50;
/// マクロを試した結果で返す、1つのPDFのメモと注意の数
const NOTES: usize = 20;
/// 絵の長い辺の画素数。指定が無いときと、上限
const LONG_SIDE: f32 = 1400.;
const LONGEST_SIDE: f32 = 4000.;
/// 目盛りの間隔の候補（pt）と、長い辺に引く本数の目安
const STEPS: [f32; 7] = [5., 10., 20., 50., 100., 200., 500.];
const LINES: f32 = 18.;

type Area = [f32; 4];

pub struct Tool {
    pub name: &'static str,
    pub about: &'static str,
    /// ファイルを作らない
    pub reads_only: bool,
    pub schema: fn() -> Value,
    run: fn(&mut Engine, Value) -> Result<Done>,
}

pub struct Done {
    pub value: Value,
    pub png: Option<Vec<u8>>,
}

impl Tool {
    pub fn call(&self, request: Value) -> Result<Done> {
        let run = self.run;
        engine::run(move |e| run(e, request))
    }

    /// 自分で持っている`Engine`で行う。いくつものPDFを同時に進めるとき
    pub fn call_on(&self, e: &mut Engine, request: Value) -> Result<Value> {
        Ok((self.run)(e, request)?.value)
    }
}

pub const TOOLS: [Tool; 9] = [
    Tool {
        name: "info",
        about: "PDFのページ数、ページの大きさ、目次、文字を読めるPDFかどうかを調べる。最初に使う。",
        reads_only: true,
        schema: || object(json!({ "pdf": pdf_path() }), &["pdf"]),
        run: info,
    },
    Tool {
        name: "read",
        about: "PDFの文字を、ページごとに読む。長いときは途中で切り、続きのページを next_page で知らせる。\
                positions を付けると、文字列ごとの場所・大きさ・色・書体も返す（表や図面で、どこに何があるかを知るとき）。",
        reads_only: true,
        schema: || {
            object(
                json!({ "pdf": pdf_path(), "pages": pages("省くと全ページ"),
                    "positions": { "type": "boolean", "description": "場所・大きさ・色・書体も返す" } }),
                &["pdf"],
            )
        },
        run: read,
    },
    Tool {
        name: "search",
        about: "PDFの全ページから文字を探し、ページと場所を返す。全角と半角、大文字と小文字、空白の違いは区別しない。",
        reads_only: true,
        schema: || {
            object(
                json!({ "pdf": pdf_path(), "query": { "type": "string", "description": "探す文字" },
                    "pages": pages("省くと全ページ"),
                    "limit": { "type": "integer", "description": "返す件数の上限（省くと50）。全体の件数は total で分かる" } }),
                &["pdf", "query"],
            )
        },
        run: search,
    },
    Tool {
        name: "view",
        about: "PDFの1ページを絵にして見る。図面・表・スキャンしたページを読むときと、編集の結果を確かめるときに使う。\
                area で一部だけを大きく見られる。grid を付けると座標（pt）の目盛りが重なり、edit に渡す場所を決めやすい。",
        reads_only: true,
        schema: || {
            object(
                json!({ "pdf": pdf_path(), "page": { "type": "integer", "description": "ページ番号（1から）" },
                    "area": area("見る範囲。省くとページ全体"),
                    "dpi": { "type": "number", "description": "細かさ。省くと、長い辺が1400画素になる大きさ" },
                    "grid": { "type": "boolean", "description": "座標の目盛りを重ねる（見るだけで、PDFには書かない）" } }),
                &["pdf", "page"],
            )
        },
        run: view,
    },
    Tool {
        name: "edit",
        about: "PDFをまとめて編集し、別のPDFに保存する。元のPDFは変えない。operations は何個でも一度に渡せる。\
                1つでも失敗したら何も保存しない。場所は、どれも元のPDFでの位置で書く。\n\
                op の種類:\n\
                - replace: 元からある文字 find を to に書き換える（書体・大きさ・色は引き継ぐ。to が空なら消す）。pages・area で絞れる\n\
                - erase: データから取り除く（墨消し）。find の文字、または pages と area の範囲内の文字・線・画像。\
                保存した後に消し残りを調べ、あれば warnings で知らせる\n\
                - cover: pages の area を白く塗る。下のデータは残るので、秘密を隠す目的には使わない\n\
                - text: pages の x,y（1行目の左上）に text を書き足す\n\
                - box・ellipse: pages の area に枠か、範囲いっぱいの円・楕円を描く\n\
                - triangle: 3つの頂点 points の三角\n\
                - path: SVGのパス d の形。直線も曲線も角も、何でも描ける。例: ハート M50 90C0 60 0 0 50 25C100 0 100 60 50 90Z\n\
                - spline: 点 points を順に通る滑らかな曲線。雲や手描きのような、角の無い形に。いちばん書きやすい\n\
                - fourier: 回る円の足し合わせ terms の形。花・歯車・波のような、繰り返す模様に\n\
                - superformula: スーパーフォーミュラ formula の形。円・丸い四角・星・花が、1つの式の数を変えるだけで描ける\n\
                - combine: 図形どうしを合わせて1つの形にする\n\
                path・spline・fourier・superformula は、好きな大きさで書いて area に収められる。area を省くと、数をそのままページの位置とする。\
                図形は線だけで、中は塗らない。返す area は、実際に描いた範囲\n\
                - arrow・line: pages の from から to へ、矢印か線を描く\n\
                - image: pages の x,y（左上）に画像ファイル path を貼る\n\
                保存した後、変えたページを view で見て確かめること。長い文字に書き換えると、右隣に重なることがある。",
        reads_only: false,
        schema: edit_schema,
        run: edit,
    },
    Tool {
        name: "arrange",
        about: "ページの抜き出し・並べ替え・削除・回転・複製・結合。parts の順にページを並べた、新しいPDFを作る。元のPDFは変えない。\
                ページを消すには、残すページだけを書く（例: 3ページ目を消す → \"1-2,4-\"）。画像は1枚で1ページになる。",
        reads_only: false,
        schema: || {
            let part = object(
                json!({ "path": { "type": "string", "description": "PDFか画像（JPEG・PNG・BMP・GIF・WebP）の場所" },
                    "pages": pages("使うページを、並べたい順に。省くと全ページ"),
                    "rotate": { "type": "integer", "enum": [0, 90, 180, 270], "description": "右に回す角度" } }),
                &["path"],
            );
            object(json!({ "parts": { "type": "array", "items": part }, "out": out_path(), "overwrite": overwrite() }), &["parts", "out"])
        },
        run: arrange,
    },
    Tool {
        name: "macro_help",
        about: "マクロ（たくさんのPDFに同じ作業を行う、短い文章）の書き方と例を読む。マクロを書く前に使う。",
        reads_only: true,
        schema: || object(json!({}), &[]),
        run: macro_help,
    },
    Tool {
        name: "macro_try",
        about: "書いたマクロを、本物のPDFで試す。何も保存せず、できるはずのPDFの名前・注意・失敗の理由と、Excelの一覧の中身を返す。\
                page を付けると、初めにできたPDFのそのページを絵で返すので、書き足した物の位置を確かめられる。",
        reads_only: true,
        schema: || {
            object(
                json!({ "script": script_text(),
                    "inputs": { "type": "array", "items": { "type": "string" }, "minItems": 1, "description": "PDFかフォルダーの場所。初めは2、3個で試すと早い" },
                    "page": { "type": "integer", "description": "絵で見るページ番号（1から）。省くと絵は返さない" } }),
                &["script", "inputs"],
            )
        },
        run: macro_try,
    },
    Tool {
        name: "macro_offer",
        about: "できたマクロを、下書きとして利用者に渡す。登録も実行もしない。利用者がItosiki PDFの F11 で中身を確かめて保存すると、\
                AIなしで何度でも使えるようになる。同じ名前の下書きは置き換わる。",
        reads_only: false,
        schema: || {
            object(json!({ "name": { "type": "string", "description": "マクロの名前（例: 図番の一覧）" }, "script": script_text() }), &["name", "script"])
        },
        run: macro_offer,
    },
];

fn script_text() -> Value {
    json!({ "type": "string", "description": "マクロの全文（書き方は macro_help）。初めの行に // で、何をするマクロかを日本語で書く" })
}

/// `pdf_edit`でも`edit`でもよい
pub fn find(name: &str) -> Result<&'static Tool> {
    let short = name.strip_prefix("pdf_").unwrap_or(name);
    Ok(TOOLS.iter().find(|t| t.name == short).ok_or_else(|| format!("「{name}」という道具はありません"))?)
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required, "additionalProperties": false })
}

fn pdf_path() -> Value {
    json!({ "type": "string", "description": "PDFの場所（絶対パスが確実）" })
}

fn out_path() -> Value {
    json!({ "type": "string", "description": "保存先（.pdf）。元のPDFとは別の名前にする" })
}

fn overwrite() -> Value {
    json!({ "type": "boolean", "description": "out がすでにあるとき置き換える。元のPDFには使えない" })
}

fn pages(note: &str) -> Value {
    json!({ "type": "string", "description": format!("ページ番号（1から）。「3」「1-3,8」「5-」（5から終わりまで）。{note}") })
}

fn area(note: &str) -> Value {
    json!({ "type": "array", "items": { "type": "number" }, "minItems": 4, "maxItems": 4,
        "description": format!("[左, 上, 右, 下]（pt）。{note}") })
}

fn edit_schema() -> Value {
    let number = |note: &str| json!({ "type": "number", "description": note });
    let text = |note: &str| json!({ "type": "string", "description": note });
    let point = |note: &str| json!({ "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2, "description": note });
    let points = json!({ "type": "array", "items": point("[x, y]"), "description": "triangle: 3つの頂点 / spline: 順に通る点。閉じた形なら3つ以上" });
    let d = text("path: SVGのパスの書き方。使えるのは M L H V Q T C S A Z と、その小文字。閉じた形は Z で終える。y は下向き");
    let terms = json!({ "type": "array", "items": { "type": "array", "items": { "type": "number" }, "minItems": 3, "maxItems": 3 },
        "description": "fourier: [回転数k, a, b] の並び。x+iy = Σ(a+ib)e^(ikt)。k は -256〜256 の整数で、負は逆回り。\
            例: 円 [[1,10,0]]、5つの角が丸い星 [[1,10,0],[-4,2,0]]、楕円 [[1,8,0],[-1,2,0]]" });
    let any = |note: &str| json!({ "type": "number", "description": note });
    let mut formula = object(
        json!({ "m": { "type": "integer", "minimum": 1, "maximum": 64, "description": "角や花びらの数" }, "n1": any("0.1〜100、負も可"), "n2": any("0.1〜100"), "n3": any("0.1〜100"),
            "a": any("0.1〜10。省くと1"), "b": any("0.1〜10。省くと1"), "turn": any("右回りに回す角度（度）。省くと0で、最初の角が右を向く。-90 で上") }),
        &["m", "n1", "n2", "n3"],
    );
    formula["description"] = json!("superformula: r(φ) = (|cos(mφ/4)/a|^n2 + |sin(mφ/4)/b|^n3)^(-1/n1)。\
        例 [m,n1,n2,n3]: 円 [4,2,2,2]、丸い四角 [4,5,5,5]、星 [5,0.3,1.7,1.7]、花 [6,1,4,4]。辺がまっすぐな多角形や星は path で書く");
    let fit = json!({ "type": "string", "enum": ["contain", "stretch"],
        "description": "path・spline・fourier・superformula を area に収める方法。contain は縦横の比を保って真ん中に、stretch はいっぱいに伸ばす。省くと contain" });
    let closed = json!({ "type": "boolean", "description": "spline: 最後の点から最初の点へつないで閉じる。省くと true" });
    let shape = json!({ "type": "string", "enum": ["box", "ellipse", "triangle", "path", "spline", "fourier", "superformula"], "description": "書き方は同じ名前の op と同じ" });
    let operation = object(
        json!({
            "op": { "type": "string", "enum": ["replace", "erase", "cover", "text", "box", "ellipse", "triangle", "path", "spline", "fourier", "superformula", "arrow", "line", "combine", "image"] },
            "pages": pages("replace と、find での erase では省ける（全ページ）。ほかは必ず書く"),
            "find": text("replace・erase: 対象の文字。全角と半角、大文字と小文字は区別しない"),
            "to": { "description": "replace: 新しい文字 / arrow・line: 矢の先か、線の終わり [x, y]",
                "anyOf": [{ "type": "string" }, { "type": "array", "items": { "type": "number" } }] },
            "area": area("replace・erase・cover・box・ellipse の範囲。ellipse はその中いっぱいの楕円で、正方形なら真円。find と一緒なら、その中にある文字だけが対象。path・spline・fourier・superformula では形を収める範囲で、省ける"),
            "touch": { "type": "boolean", "description": "erase の area: はみ出している線も、触れていれば丸ごと消す" },
            "x": number("text・image: 左端"),
            "y": number("text・image: 上端"),
            "text": text("text: 書き足す文字。\\n で改行"),
            "size": number("text・replace: 文字の大きさ（pt）。text は省くと10、replace は省くと元のまま"),
            "how": { "type": "string", "enum": ["join", "cut", "common"],
                "description": "combine: join は全部を合わせた形、cut は最初の図形から残りを切り取った形、common は全部が重なっている所" },
            "shapes": { "type": "array", "minItems": 2, "description": "combine: 1つの形にする図形。閉じた形だけが使える",
                "items": object(json!({ "shape": shape, "area": area("図形の範囲"), "points": points, "d": d, "terms": terms, "formula": formula, "fit": fit, "closed": closed }), &["shape"]) },
            "points": points,
            "d": d,
            "terms": terms,
            "formula": formula,
            "fit": fit,
            "closed": closed,
            "color": text("文字・図形・線の色「#d92d20」の形。省くと黒、replace は元のまま"),
            "white": { "type": "boolean", "description": "text: 文字の下を白く塗る" },
            "line_width": number("図形・線の太さ（pt）。省くと1"),
            "from": point("arrow・line: 始まり [x, y]"),
            "path": text("image: 画像ファイルの場所"),
            "width": number("image: 幅（pt）。width と height の片方だけなら、縦横の比を保つ"),
            "height": number("image: 高さ（pt）")
        }),
        &["op"],
    );
    object(
        json!({ "pdf": pdf_path(), "out": out_path(), "operations": { "type": "array", "items": operation },
            "overwrite": overwrite(),
            "compact": { "type": "boolean", "description": "細かすぎる画像を縮めて、ファイルを軽くする" } }),
        &["pdf", "out", "operations"],
    )
}

fn macro_help(_: &mut Engine, _: Value) -> Result<Done> {
    let samples: Vec<_> = macros::SAMPLES.iter().map(|(name, script)| json!({ "name": name, "script": script })).collect();
    Ok(Done { value: json!({ "guide": macros::help(), "samples": samples }), png: None })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MacroTry {
    script: String,
    inputs: Vec<PathBuf>,
    page: Option<Pages>,
}

/// 一時の場所に本当に作ってみて、結果だけを返す
fn macro_try(e: &mut Engine, request: Value) -> Result<Done> {
    let MacroTry { script, inputs, page } = parse(request)?;
    let files = batch::collect(&inputs, false, None)?;
    let temp = Temp::new();
    std::fs::create_dir_all(&temp.0)?;
    let mut reports = batch::run(&script, &files, Some(&Out { dir: temp.0.clone(), overwrite: true }), &|_, _| true)?;
    let failed = reports.iter().filter(|r| r.error.is_some()).count();
    let made = reports.iter().filter(|r| !r.is_list()).find_map(|r| r.saved.first().cloned());
    let left = shorten(&mut reports);
    let mut value = library::summary(&reports, failed);
    value["count"] = json!(files.len());
    value["note"] = json!("試しただけで、何も保存していません");
    if left > 0 {
        value["left_out"] = json!(format!("長いので、{left}件の結果や行を省きました"));
    }
    let mut png = None;
    if let (Some(page), Some(made)) = (page, made) {
        let page = match page {
            Pages::Number(n) => json!(n),
            Pages::Text(text) => json!(text),
        };
        match view(e, json!({ "pdf": temp.0.join(&made), "page": page })) {
            Ok(done) => {
                value["shown"] = json!({ "pdf": made, "page": page });
                png = done.png;
            }
            Err(e) => value["shown"] = json!({ "pdf": made, "error": e.to_string() }),
        }
    }
    Ok(Done { value, png })
}

/// AIが一度に読める量に減らし、省いた数を返す。一覧と、できなかった物を先に残す
fn shorten(reports: &mut Vec<Report>) -> usize {
    let mut left = 0;
    let mut room = MUCH;
    let mut order: Vec<_> = (0..reports.len()).collect();
    order.sort_by_key(|&i| (!reports[i].is_list(), reports[i].error.is_none(), i));
    let mut keep = BTreeSet::new();
    for i in order {
        let report = &mut reports[i];
        left += report.notes.len().saturating_sub(NOTES) + report.warnings.len().saturating_sub(NOTES);
        report.notes.truncate(NOTES);
        report.warnings.truncate(NOTES);
        for note in report.notes.iter_mut().chain(&mut report.warnings) {
            if let Some((at, _)) = note.char_indices().nth(1000) {
                note.truncate(at);
                note.push('…');
            }
        }
        // 一覧だけで使い切らないよう、半分までにする
        let mut half = room / 2;
        let rows = report.table.iter().take_while(|line| {
            let size = line.iter().map(|t| t.chars().count() + 3).sum::<usize>();
            let fits = size <= half;
            half = half.saturating_sub(size);
            fits
        });
        let rows = rows.count().max(1);
        left += report.table.len().saturating_sub(rows);
        report.table.truncate(rows);
        let size = report.to_json().to_string().chars().count();
        if size <= room || keep.is_empty() {
            room = room.saturating_sub(size);
            keep.insert(i);
        } else {
            left += 1;
        }
    }
    let mut at = 0..;
    reports.retain(|_| at.next().is_some_and(|i| keep.contains(&i)));
    left
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MacroOffer {
    name: String,
    script: String,
}

fn macro_offer(_: &mut Engine, request: Value) -> Result<Done> {
    let MacroOffer { name, script } = parse(request)?;
    library::offer(&name, &script)?;
    let note = "下書きを渡しました。まだ使えません。Itosiki PDFで F11 を押し、左の「AIからの下書き」で中身を確かめて保存するよう、利用者に伝えてください";
    Ok(Done { value: json!({ "name": name, "note": note }), png: None })
}

fn parse<T: DeserializeOwned>(request: Value) -> Result<T> {
    serde_json::from_value(request).map_err(|e| format!("指定の形が違います: {e}").into())
}

/// 番号だけでも「1-3」の形でもよい
#[derive(Clone, Deserialize)]
#[serde(untagged)]
enum Pages {
    Number(u64),
    Text(String),
}

impl Pages {
    fn list(&self, count: usize) -> Result<Vec<usize>> {
        match self {
            Self::Number(n) => Ok(parse_pages(&n.to_string(), count)?),
            Self::Text(text) => Ok(parse_pages(text, count)?),
        }
    }
}

fn pages_or_all(pages: Option<&Pages>, count: usize) -> Result<Vec<usize>> {
    pages.map_or_else(|| Ok((0..count).collect()), |p| p.list(count))
}

fn source(path: &str) -> Result<PathBuf> {
    let path = std::path::absolute(path)?;
    if path.is_file() { Ok(path) } else { Err(format!("ファイルがありません: {}", path.display()).into()) }
}

/// 保存してよい場所か確かめる。`sources`は、書き換えてはいけない元のファイル
pub fn target(out: &str, extension: &str, sources: &[&Path], overwrite: bool) -> Result<PathBuf> {
    let out = std::path::absolute(out)?;
    if !out.extension().is_some_and(|e| e.eq_ignore_ascii_case(extension)) {
        return Err(format!("保存先の名前は .{extension} で終わらせてください: {}", out.display()).into());
    }
    if !out.parent().is_some_and(Path::is_dir) {
        return Err(format!("保存先のフォルダーがありません: {}", out.display()).into());
    }
    // 書き方の違う同じ場所も見分ける
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.into());
    if sources.iter().any(|s| workfile::same_path(&real(s), &real(&out))) {
        return Err("元のファイルと同じ場所には保存できません。out を別の名前にしてください".into());
    }
    if !overwrite && out.exists() {
        return Err(format!("すでにあります: {}。別の名前にするか、overwrite を指定してください", out.display()).into());
    }
    Ok(out)
}

/// 返す数は小数1桁で足りる
fn short(v: f32) -> Value {
    json!((f64::from(v) * 10.).round() / 10.)
}

fn shorts(values: &[f32]) -> Value {
    values.iter().map(|v| short(*v)).collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Info {
    pdf: String,
}

fn info(e: &mut Engine, request: Value) -> Result<Done> {
    let Info { pdf } = parse(request)?;
    let pdf = source(&pdf)?;
    let pages = e.pages(&pdf)?;
    let mut sizes: Vec<(usize, usize, PageInfo)> = Vec::new();
    for (i, page) in pages.iter().enumerate() {
        match sizes.last_mut() {
            Some((_, last, p)) if (p.width, p.height) == (page.width, page.height) => *last = i,
            _ => sizes.push((i, i, *page)),
        }
    }
    let sizes: Vec<_> = sizes
        .iter()
        .map(|(a, b, p)| json!({ "pages": ranges(&(*a..=*b).collect::<Vec<_>>()), "width": short(p.width), "height": short(p.height) }))
        .collect();
    let outline = e.outline(&pdf)?;
    let lines: Vec<_> = outline
        .iter()
        .take(OUTLINE)
        .map(|entry| {
            let page = entry.to.as_ref().and_then(|to| if let Target::Page { page, .. } = to { Some(page + 1) } else { None });
            json!({ "title": entry.title, "depth": entry.depth, "page": page })
        })
        .collect();
    let has_text = e.page_texts(&pdf, 0)?.iter().any(|t| !t.trim().is_empty());
    let mut value = json!({ "pages": pages.len(), "sizes": sizes, "has_text": has_text, "outline": lines });
    if outline.len() > OUTLINE {
        value["outline_total"] = json!(outline.len());
    }
    if !has_text {
        value["note"] = json!("初めの方のページに、読める文字がありません。スキャンしたPDFなら view で見てください");
    }
    Ok(Done { value, png: None })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    pdf: String,
    pages: Option<Pages>,
    #[serde(default)]
    positions: bool,
}

fn read(e: &mut Engine, request: Value) -> Result<Done> {
    let Read { pdf, pages, positions } = parse(request)?;
    let pdf = source(&pdf)?;
    let count = e.pages(&pdf)?.len();
    let (mut out, mut used, mut next) = (Vec::new(), 0, None);
    for page in pages_or_all(pages.as_ref(), count)? {
        let mut one = json!({ "page": page + 1 });
        if positions {
            one["texts"] = e.text_runs(&pdf, page, &[])?.iter().map(run_of).collect();
        } else {
            one["text"] = json!(e.view(&pdf, page)?.lines()?.join("\n"));
        }
        used += one.to_string().chars().count();
        if used > MUCH && !out.is_empty() {
            next = Some(page + 1);
            break;
        }
        out.push(one);
    }
    let mut value = json!({ "pages": out, "total_pages": count });
    if let Some(next) = next {
        value["next_page"] = json!(next);
        value["note"] = json!("長いので途中までです。続きは、pages に next_page からのページを指定してください");
    }
    Ok(Done { value, png: None })
}

fn run_of(run: &itosiki_core::text_run::TextRun) -> Value {
    let (xs, ys) = (run.quad.map(|p| p.x), run.quad.map(|p| p.y));
    let least = |v: [f32; 4]| v.into_iter().fold(f32::MAX, f32::min);
    let most = |v: [f32; 4]| v.into_iter().fold(f32::MIN, f32::max);
    let mut value = json!({ "text": run.text, "area": shorts(&[least(xs), least(ys), most(xs), most(ys)]), "size": short(run.size) });
    let [r, g, b] = run.color.map(|v| (v.clamp(0., 1.) * 255.).round() as u8);
    if [r, g, b] != [0; 3] {
        value["color"] = json!(format!("#{r:02x}{g:02x}{b:02x}"));
    }
    if !run.font.is_empty() {
        value["font"] = json!(run.font);
    }
    if run.bold {
        value["bold"] = json!(true);
    }
    value
}

/// 全ページの検索用の文字。画面の方で作った索引があれば、それを使う
fn index(e: &mut Engine, pdf: &Path, count: usize) -> Result<Index> {
    let mut index = Index::load(pdf).unwrap_or_default();
    while index.page_count() < count {
        let texts = e.page_texts(pdf, index.page_count())?;
        if texts.is_empty() {
            return Err("文字を読み取れません".into());
        }
        texts.into_iter().for_each(|t| index.push(t));
    }
    Ok(index)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    pdf: String,
    query: String,
    pages: Option<Pages>,
    limit: Option<usize>,
}

fn search(e: &mut Engine, request: Value) -> Result<Done> {
    let Search { pdf, query, pages, limit } = parse(request)?;
    let pdf = source(&pdf)?;
    let query = wanted(&query)?;
    let count = e.pages(&pdf)?.len();
    let pages: BTreeSet<_> = pages_or_all(pages.as_ref(), count)?.into_iter().collect();
    let hits = index(e, &pdf, count)?.search(&query, usize::MAX).hits;
    let hits: Vec<_> = hits.iter().filter(|h| pages.contains(&h.page)).collect();
    let mut places: (usize, Vec<Place>) = (usize::MAX, Vec::new());
    let mut out = Vec::new();
    for hit in hits.iter().take(limit.unwrap_or(HITS)) {
        if places.0 != hit.page {
            places = (hit.page, e.view(&pdf, hit.page)?.find(&query)?);
        }
        let areas: Vec<_> = places.1.get(hit.nth).map_or(Vec::new(), |p| p.areas.iter().map(|a| shorts(a)).collect());
        out.push(json!({ "page": hit.page + 1, "areas": areas, "found": hit.found,
            "around": format!("{}{}{}", hit.before, hit.found, hit.after) }));
    }
    let mut value = json!({ "total": hits.len(), "hits": out });
    if hits.is_empty() {
        value["note"] = json!("見つかりません。画像や図形として描かれた文字は探せないので、必要なら view で見てください");
    }
    Ok(Done { value, png: None })
}

/// 比べるための形にする
fn wanted(text: &str) -> Result<String> {
    let query = normalize(text);
    if query.is_empty() { Err("探す文字が空です".into()) } else { Ok(query) }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct View {
    pdf: String,
    page: Pages,
    area: Option<Area>,
    dpi: Option<f32>,
    #[serde(default)]
    grid: bool,
}

fn view(e: &mut Engine, request: Value) -> Result<Done> {
    let View { pdf, page, area, dpi, grid } = parse(request)?;
    let pdf = source(&pdf)?;
    let pages = e.pages(&pdf)?;
    let [page] = page.list(pages.len())?[..] else { return Err("page には1ページだけを指定してください".into()) };
    let info = pages[page];
    let whole = [0., 0., info.width, info.height];
    let [x0, y0, x1, y1] = area.map_or(Ok(whole), |a| inside(a, &info, page))?;
    let long = (x1 - x0).max(y1 - y0);
    let scale = dpi.map_or(LONG_SIDE / long, |d| d.clamp(10., 1200.) / 72.).min(LONGEST_SIDE / long);
    let state = if grid { rulers([x0, y0, x1, y1], page) } else { State::default() };
    let [left, top, right, bottom] = [x0, y0, x1, y1].map(|v| (v * scale).round() as i32);
    let drawn = e.preview_view(&pdf, &state, page)?.render_area(scale, left, top, (right - left).max(1), (bottom - top).max(1))?;
    let value = json!({ "page": page + 1, "area": shorts(&[x0, y0, x1, y1]), "pixels": [drawn.width, drawn.height],
        "pt_per_pixel": (1e4 / f64::from(scale)).round() / 1e4,
        "page_size": shorts(&[info.width, info.height]) });
    Ok(Done { value, png: Some(drawn.to_png()?) })
}

/// ページの中に収めた範囲。向きが逆のものと、ページの外は断る
fn inside(area: Area, info: &PageInfo, page: usize) -> Result<Area> {
    let [x0, y0, x1, y1] = area;
    let cut = [x0.max(0.), y0.max(0.), x1.min(info.width), y1.min(info.height)];
    if cut[0] < cut[2] && cut[1] < cut[3] {
        return Ok(cut);
    }
    let (width, height) = (info.width, info.height);
    Err(format!("範囲 {area:?} は [左, 上, 右, 下] の順で、{} ページ（幅{width:.0}×高さ{height:.0}pt）の中にしてください", page + 1).into())
}

/// 座標の目盛り。見るときだけ、書き足した形にして重ねる
fn rulers([x0, y0, x1, y1]: Area, page: usize) -> State {
    let long = (x1 - x0).max(y1 - y0);
    let step = STEPS.into_iter().find(|s| long / s <= LINES).unwrap_or((long / LINES).ceil());
    let size = long / 100.;
    // 下の文字を読めるように、線は淡く
    let (pale, color) = (Some("#f7c5c7".to_owned()), Some("#d92d20".to_owned()));
    let mut state = State::default();
    let line = |x0, y0, x1, y1| Shape { page, x0, y0, x1, y1, color: pale.clone(), width: long / 3000., round: false, plain: false, rings: Vec::new() };
    let label = |x, y, v: f32| Text { page, x, y, text: format!("{v:.0}"), size, color: color.clone(), bg: true };
    let marks = |from: f32, to: f32| (((from / step).ceil() as i32)..=((to / step).floor() as i32)).map(move |i| i as f32 * step);
    for x in marks(x0, x1) {
        state.boxes.push(line(x, y0, x, y1));
        state.texts.push(label(x + size * 0.1, y0 + size * 0.1, x));
    }
    for y in marks(y0, y1) {
        state.boxes.push(line(x0, y, x1, y));
        state.texts.push(label(x0 + size * 0.1, y + size * 0.1, y));
    }
    state
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    pdf: String,
    out: String,
    operations: Vec<Op>,
    #[serde(default)]
    overwrite: bool,
    #[serde(default)]
    compact: bool,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Op {
    Replace { find: String, to: String, pages: Option<Pages>, area: Option<Area>, size: Option<f32>, color: Option<String> },
    Erase { find: Option<String>, pages: Option<Pages>, area: Option<Area>, #[serde(default)] touch: bool },
    Cover { pages: Pages, area: Area },
    Text { pages: Pages, x: f32, y: f32, text: String, size: Option<f32>, color: Option<String>, #[serde(default)] white: bool },
    Box { pages: Pages, area: Area, color: Option<String>, line_width: Option<f32> },
    Ellipse { pages: Pages, area: Area, color: Option<String>, line_width: Option<f32> },
    Triangle { pages: Pages, points: [[f32; 2]; 3], color: Option<String>, line_width: Option<f32> },
    Path { pages: Pages, d: String, area: Option<Area>, fit: Option<Fit>, color: Option<String>, line_width: Option<f32> },
    Spline { pages: Pages, points: Vec<[f64; 2]>, #[serde(default = "yes")] closed: bool, area: Option<Area>, fit: Option<Fit>, color: Option<String>, line_width: Option<f32> },
    Fourier { pages: Pages, terms: Vec<(i64, f64, f64)>, area: Option<Area>, fit: Option<Fit>, color: Option<String>, line_width: Option<f32> },
    Superformula { pages: Pages, formula: Super, area: Option<Area>, fit: Option<Fit>, color: Option<String>, line_width: Option<f32> },
    Arrow { pages: Pages, from: [f32; 2], to: [f32; 2], color: Option<String>, line_width: Option<f32> },
    Line { pages: Pages, from: [f32; 2], to: [f32; 2], color: Option<String>, line_width: Option<f32> },
    Combine { pages: Pages, how: How, shapes: Vec<Figure>, color: Option<String>, line_width: Option<f32> },
    Image { pages: Pages, path: String, x: f32, y: f32, width: Option<f32>, height: Option<f32> },
}

fn yes() -> bool {
    true
}

/// 図形の形。合成の材料にもなる
#[derive(Clone, Deserialize)]
#[serde(tag = "shape", rename_all = "lowercase", deny_unknown_fields)]
enum Figure {
    Box { area: Area },
    Ellipse { area: Area },
    Triangle { points: [[f32; 2]; 3] },
    Path { d: String, area: Option<Area>, fit: Option<Fit> },
    Spline { points: Vec<[f64; 2]>, #[serde(default = "yes")] closed: bool, area: Option<Area>, fit: Option<Fit> },
    Fourier { terms: Vec<(i64, f64, f64)>, area: Option<Area>, fit: Option<Fit> },
    Superformula { formula: Super, area: Option<Area>, fit: Option<Fit> },
}

impl Figure {
    /// ページの上の図形にする。ページからはみ出すものは断る
    fn shape(&self, info: &PageInfo, page: usize, color: &Option<String>, width: f32) -> Result<Shape> {
        let frame = |[x0, y0, x1, y1]: Area, round| Shape { page, x0, y0, x1, y1, color: color.clone(), width, round, plain: false, rings: Vec::new() };
        let place = |area: &Option<Area>, fit: &Option<Fit>| -> Result<curve::Place> {
            match (area, fit) {
                (Some(area), fit) => Ok(Some((inside(*area, info, page)?, fit.unwrap_or_default()))),
                (None, None) => Ok(None),
                (None, Some(_)) => Err("fit は、area と一緒に書いてください".into()),
            }
        };
        let base = frame([0.; 4], false);
        let made = match self {
            Self::Box { area } => return Ok(frame(inside(*area, info, page)?, false)),
            Self::Ellipse { area } => return Ok(frame(inside(*area, info, page)?, true)),
            Self::Triangle { points: [a, b, c] } => {
                if (b[0] - a[0]) * (c[1] - a[1]) == (b[1] - a[1]) * (c[0] - a[0]) {
                    return Err("三角の頂点が、一直線に並んでいます".into());
                }
                base.with_rings(&[vec![*a, *b, *c]])
            }
            Self::Path { d, area, fit } => base.drawn(&curve::path(d, place(area, fit)?)?),
            Self::Spline { points, closed, area, fit } => base.drawn(&curve::spline(points, *closed, place(area, fit)?)?),
            Self::Fourier { terms, area, fit } => base.drawn(&curve::fourier(terms, place(area, fit)?)?),
            Self::Superformula { formula, area, fit } => base.drawn(&curve::superformula(formula, place(area, fit)?)?),
        };
        let made = made.ok_or("平らすぎて、形になりません。まっすぐな線は line で引いてください")?;
        let area @ [x0, y0, x1, y1] = [made.x0, made.y0, made.x1, made.y1];
        // 計算の端数の分は許す
        if x0 < -0.01 || y0 < -0.01 || x1 > info.width + 0.01 || y1 > info.height + 0.01 {
            let (width, height) = (info.width, info.height);
            let area = area.map(|v| v.round());
            return Err(format!("図形の範囲 {area:?} が、{} ページ（幅{width:.0}×高さ{height:.0}pt）からはみ出しています。area を書くと、その中に収まります", page + 1).into());
        }
        Ok(made)
    }
}

/// 編集を組み立てている途中のもの
struct Work<'a> {
    e: &'a mut Engine,
    pdf: &'a Path,
    pages: Vec<PageInfo>,
    /// 検索用の文字。文字を探す編集があるときだけ作る
    index: Option<Index>,
    state: State,
    /// 消した文字。目次やプロパティにも残っていないか、保存した後に確かめる
    gone: Vec<String>,
}

fn edit(e: &mut Engine, request: Value) -> Result<Done> {
    let Edit { pdf, out, operations, overwrite, compact } = parse(request)?;
    let pdf = source(&pdf)?;
    let out = target(&out, "pdf", &[&pdf], overwrite)?;
    if operations.is_empty() && !compact {
        return Err("operations が空です".into());
    }
    let pages = e.pages(&pdf)?;
    let mut work = Work { e, pdf: &pdf, pages, index: None, state: State::default(), gone: Vec::new() };
    let mut results = Vec::new();
    for (i, op) in operations.iter().enumerate() {
        results.push(work.add(op).map_err(|e| format!("{}番目の編集: {e}（何も保存していません）", i + 1))?);
    }
    let Work { state, gone, .. } = work;
    let changed: Vec<_> = state.by_page().into_keys().collect();
    let shrunk = e.export(&pdf, &state, None, &out, compact)?;
    let mut value = json!({ "out": out.to_string_lossy(), "changed_pages": ranges(&changed), "operations": results });
    if compact {
        value["shrunk_images"] = json!(shrunk.images);
    }
    let mut warnings = Vec::new();
    let left = leftovers(e, &pdf, &out, &state)?;
    if !left.is_empty() {
        warnings.push(format!("消す範囲の文字が、{} ページに残っています。view で確かめてください", ranges(&left)));
    }
    let titles: Vec<_> = e.outline(&out)?.into_iter().map(|entry| entry.title).collect();
    let titles: Vec<_> = titles.into_iter().filter(|t| gone.iter().any(|g| normalize(t).contains(g))).collect();
    if !titles.is_empty() {
        warnings.push(format!("消した文字が、目次（しおり）の見出しには残っています: {}", titles.join("、")));
    }
    if e.properties(&out)?.iter().any(|t| gone.iter().any(|g| normalize(t).contains(g))) {
        warnings.push("消した文字が、文書のプロパティ（題名・作成者など）には残っています".into());
    }
    if !warnings.is_empty() {
        value["warnings"] = json!(warnings);
    }
    Ok(Done { value, png: None })
}

/// 消したはずの文字が残っているページ。見た目ではなく、保存したPDFを開き直して確かめる
fn leftovers(e: &mut Engine, pdf: &Path, out: &Path, state: &State) -> Result<Vec<usize>> {
    let erased = state.regions.iter().filter(|r| r.mode != Mode::White);
    let pages: BTreeSet<_> = erased.clone().map(|r| r.page).collect();
    let mut left = Vec::new();
    for page in pages {
        let areas: Vec<_> = erased.clone().filter(|r| r.page == page).map(|r| [r.x0, r.y0, r.x1, r.y1]).collect();
        let before = e.view(pdf, page)?.letters()?;
        let after = e.view(out, page)?.letters()?;
        // 同じ所に書き足した文字と間違えないように、元と同じ文字が同じ位置にあるかを見る
        let same = |a: &Area, b: &Area| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.5);
        let erased = before.iter().filter(|(c, own)| !c.is_whitespace() && areas.iter().any(|a| holds(a, own)));
        if erased.into_iter().any(|(c, own)| after.iter().any(|(d, there)| c == d && same(own, there))) {
            left.push(page);
        }
    }
    Ok(left)
}

/// 0始まりの番号を「2,5-44」の形に
pub(crate) fn ranges(pages: &[usize]) -> String {
    let runs = pages.chunk_by(|a, b| a + 1 == *b).filter_map(|run| Some((run.first()? + 1, run.last()? + 1)));
    runs.map(|(a, b)| if a == b { a.to_string() } else { format!("{a}-{b}") }).collect::<Vec<_>>().join(",")
}

/// `own`の真ん中が`area`の中にあるか
pub fn holds(area: &Area, own: &Area) -> bool {
    let (x, y) = ((own[0] + own[2]) / 2., (own[1] + own[3]) / 2.);
    (area[0]..=area[2]).contains(&x) && (area[1]..=area[3]).contains(&y)
}

fn color_of(color: &Option<String>) -> Result<Option<String>> {
    let Some(text) = color else { return Ok(None) };
    let hex = text.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()));
    if hex.is_some() { Ok(color.clone()) } else { Err(format!("色は「#d92d20」の形で書いてください: {text}").into()) }
}

/// 文字の大きさや線の太さ。0以下は断る
fn positive(value: Option<f32>, usual: f32) -> Result<f32> {
    let value = value.unwrap_or(usual);
    if value > 0. && value.is_finite() { Ok(value) } else { Err(format!("大きさや太さは0より大きくしてください: {value}").into()) }
}

impl Work<'_> {
    fn add(&mut self, op: &Op) -> Result<Value> {
        match op {
            Op::Replace { find, to, pages, area, size, color } => self.replace(find, to, pages.as_ref(), *area, *size, color),
            Op::Erase { find: Some(find), pages, area, touch: false } => self.erase_text(find, pages.as_ref(), *area),
            Op::Erase { find: Some(_), .. } => Err("touch は、find を書かずに area で消すときだけ使えます".into()),
            Op::Erase { find: None, pages: Some(pages), area: Some(area), touch } => {
                self.region("erase", pages, *area, if *touch { Mode::Touch } else { Mode::Erase })
            }
            Op::Erase { .. } => Err("erase には、find（消す文字）か、pages と area（消す範囲）を書いてください".into()),
            Op::Cover { pages, area } => self.region("cover", pages, *area, Mode::White),
            Op::Text { pages, x, y, text, size, color, white } => {
                if text.trim().is_empty() {
                    return Err("書き足す文字が空です".into());
                }
                let (size, color) = (positive(*size, 10.)?, color_of(color)?);
                self.each("text", pages, |state, page, info| {
                    on_page(&[[*x, *y]], info, page)?;
                    state.texts.push(Text { page, x: *x, y: *y, text: text.clone(), size, color: color.clone(), bg: *white });
                    Ok(())
                })
            }
            Op::Box { pages, area, color, line_width } => self.figure("box", pages, Figure::Box { area: *area }, color, *line_width),
            Op::Ellipse { pages, area, color, line_width } => self.figure("ellipse", pages, Figure::Ellipse { area: *area }, color, *line_width),
            Op::Triangle { pages, points, color, line_width } => self.figure("triangle", pages, Figure::Triangle { points: *points }, color, *line_width),
            Op::Path { pages, d, area, fit, color, line_width } => {
                self.figure("path", pages, Figure::Path { d: d.clone(), area: *area, fit: *fit }, color, *line_width)
            }
            Op::Spline { pages, points, closed, area, fit, color, line_width } => {
                let figure = Figure::Spline { points: points.clone(), closed: *closed, area: *area, fit: *fit };
                self.figure("spline", pages, figure, color, *line_width)
            }
            Op::Fourier { pages, terms, area, fit, color, line_width } => {
                self.figure("fourier", pages, Figure::Fourier { terms: terms.clone(), area: *area, fit: *fit }, color, *line_width)
            }
            Op::Combine { pages, how, shapes, color, line_width } => {
                if shapes.len() < 2 {
                    return Err("shapes には、図形を2つ以上書いてください".into());
                }
                let (width, color) = (positive(*line_width, 1.)?, color_of(color)?);
                self.shapes("combine", pages, |page, info| {
                    let parts = shapes.iter().map(|p| p.shape(info, page, &color, width)).collect::<Result<Vec<_>>>()?;
                    Ok(combine(&parts.iter().collect::<Vec<_>>(), *how)?)
                })
            }
            Op::Superformula { pages, formula, area, fit, color, line_width } => {
                self.figure("superformula", pages, Figure::Superformula { formula: *formula, area: *area, fit: *fit }, color, *line_width)
            }
            Op::Arrow { pages, from, to, color, line_width } | Op::Line { pages, from, to, color, line_width } => {
                let plain = matches!(op, Op::Line { .. });
                let (width, color) = (positive(*line_width, 1.)?, color_of(color)?);
                self.each(if plain { "line" } else { "arrow" }, pages, |state, page, info| {
                    on_page(&[*from, *to], info, page)?;
                    let ([x0, y0], [x1, y1]) = (*from, *to);
                    state.arrows.push(Shape { page, x0, y0, x1, y1, color: color.clone(), width, round: false, plain, rings: Vec::new() });
                    Ok(())
                })
            }
            Op::Image { pages, path, x, y, width, height } => {
                let loaded = picture::read(&source(path)?)?;
                let ratio = loaded.height.max(1) as f32 / loaded.width.max(1) as f32;
                self.each("image", pages, |state, page, info| {
                    on_page(&[[*x, *y]], info, page)?;
                    let (w, h) = match (*width, *height) {
                        (None, None) => loaded.fit(info.width - x, info.height - y),
                        (Some(w), None) => (w, w * ratio),
                        (None, Some(h)) => (h / ratio, h),
                        (Some(w), Some(h)) => (w, h),
                    };
                    let (w, h) = (positive(Some(w), 0.)?, positive(Some(h), 0.)?);
                    let (x1, y1) = (x + w, y + h);
                    state.images.push(Picture { page, x0: *x, y0: *y, x1, y1, rotate: loaded.rotate, data: loaded.data.clone() });
                    Ok(())
                })
            }
        }
    }

    /// 指定したページのそれぞれに足す
    fn each(&mut self, op: &str, pages: &Pages, mut add: impl FnMut(&mut State, usize, &PageInfo) -> Result<()>) -> Result<Value> {
        let pages: BTreeSet<_> = pages.list(self.pages.len())?.into_iter().collect();
        for &page in &pages {
            add(&mut self.state, page, &self.pages[page])?;
        }
        Ok(json!({ "op": op, "count": pages.len() }))
    }

    /// 図形を足し、実際に描いた範囲も返す
    fn shapes(&mut self, op: &str, pages: &Pages, make: impl Fn(usize, &PageInfo) -> Result<Shape>) -> Result<Value> {
        let mut area = Value::Null;
        let mut value = self.each(op, pages, |state, page, info| {
            let made = make(page, info)?;
            area = shorts(&[made.x0, made.y0, made.x1, made.y1]);
            state.boxes.push(made);
            Ok(())
        })?;
        value["area"] = area;
        Ok(value)
    }

    fn figure(&mut self, op: &str, pages: &Pages, figure: Figure, color: &Option<String>, line_width: Option<f32>) -> Result<Value> {
        let (width, color) = (positive(line_width, 1.)?, color_of(color)?);
        self.shapes(op, pages, |page, info| figure.shape(info, page, &color, width))
    }

    fn region(&mut self, op: &str, pages: &Pages, area: Area, mode: Mode) -> Result<Value> {
        self.each(op, pages, |state, page, info| {
            let [x0, y0, x1, y1] = inside(area, info, page)?;
            state.regions.push(Region { page, x0, y0, x1, y1, mode, group: None });
            Ok(())
        })
    }

    /// 元のPDFで`query`のある所を、ページごとに。`area`があれば、その中だけ
    fn places(&mut self, query: &str, pages: Option<&Pages>, area: Option<Area>) -> Result<Vec<(usize, Vec<Place>)>> {
        let asked: BTreeSet<_> = pages_or_all(pages, self.pages.len())?.into_iter().collect();
        if self.index.is_none() {
            self.index = Some(index(self.e, self.pdf, self.pages.len())?);
        }
        let Some(index) = &self.index else { return Ok(Vec::new()) };
        let hit: BTreeSet<_> = index.search(query, 0).spots.iter().map(|s| s.page).collect();
        let mut out = Vec::new();
        for page in hit.intersection(&asked).copied() {
            let mut places = self.e.view(self.pdf, page)?.find(query)?;
            places.retain(|p| area.is_none_or(|a| p.areas.first().is_some_and(|own| holds(&a, own))));
            if !places.is_empty() {
                out.push((page, places));
            }
        }
        Ok(out)
    }

    fn erase_text(&mut self, find: &str, pages: Option<&Pages>, area: Option<Area>) -> Result<Value> {
        let query = wanted(find)?;
        let places = self.places(&query, pages, area)?;
        if places.is_empty() {
            return Err(missing(find));
        }
        let mut count = 0;
        for (page, places) in places {
            count += places.len();
            for [x0, y0, x1, y1] in places.into_iter().flat_map(|p| p.areas) {
                self.state.regions.push(Region { page, x0, y0, x1, y1, mode: Mode::Erase, group: None });
            }
        }
        self.gone.push(query);
        Ok(json!({ "op": "erase", "count": count }))
    }

    fn replace(
        &mut self,
        find: &str,
        to: &str,
        pages: Option<&Pages>,
        area: Option<Area>,
        size: Option<f32>,
        color: &Option<String>,
    ) -> Result<Value> {
        let query = wanted(find)?;
        let (size, color) = (size.map(|s| positive(Some(s), 0.)).transpose()?, color_of(color)?);
        let before = self.state.edits.clone();
        let (mut found, mut count) = (0, 0);
        if let Some(area) = area {
            for (page, places) in self.places(&query, pages, None)? {
                // 置き換えると後ろの番号がずれるので、後ろから
                for (nth, place) in places.iter().enumerate().rev() {
                    if place.areas.first().is_some_and(|own| holds(&area, own)) {
                        found += 1;
                        let (edits, done) = self.e.replace(self.pdf, &self.state, &[page], &query, to, Some(nth))?;
                        self.state.edits = edits;
                        count += done;
                    }
                }
            }
        } else {
            let places = self.places(&query, pages, None)?;
            found = places.iter().map(|(_, p)| p.len()).sum();
            // 前の編集で書き換えた文字も対象にする
            let asked: BTreeSet<_> = pages_or_all(pages, self.pages.len())?.into_iter().collect();
            let mut on: BTreeSet<_> = places.into_iter().map(|(page, _)| page).collect();
            on.extend(before.iter().map(|e| e.page).filter(|p| asked.contains(p)));
            let on: Vec<_> = on.into_iter().collect();
            (self.state.edits, count) = self.e.replace(self.pdf, &self.state, &on, &query, to, None)?;
        }
        if count == 0 {
            return Err(if found == 0 {
                missing(find)
            } else {
                format!("「{find}」は{found}か所ありますが、縦書きか、途中で書体が変わる文字なので書き換えられません。erase で消して text で書き足してください").into()
            });
        }
        for edit in self.state.edits.iter_mut().filter(|e| !before.contains(e)) {
            edit.size = size.or(edit.size);
            edit.color = color.clone().or(edit.color.take());
        }
        let mut value = json!({ "op": "replace", "count": count });
        if found > count {
            value["skipped"] = json!(found - count);
            value["note"] = json!("skipped は、縦書きや途中で書体が変わるなどで書き換えられなかった数");
        }
        Ok(value)
    }
}

fn missing(find: &str) -> Box<dyn std::error::Error + Send + Sync> {
    format!("「{find}」が見つかりません。search や read で、書かれているとおりの文字を確かめてください。画像になっている文字は探せません").into()
}

fn on_page(points: &[[f32; 2]], info: &PageInfo, page: usize) -> Result<()> {
    let (width, height) = (info.width, info.height);
    match points.iter().find(|[x, y]| !(0. ..width).contains(x) || !(0. ..height).contains(y)) {
        Some([x, y]) => Err(format!("位置 {x},{y} は、{} ページ（幅{width:.0}×高さ{height:.0}pt）の外です", page + 1).into()),
        None => Ok(()),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arrange {
    parts: Vec<Part>,
    out: String,
    #[serde(default)]
    overwrite: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Part {
    path: String,
    pages: Option<Pages>,
    #[serde(default)]
    rotate: i32,
}

/// 途中のPDFを一時的に置くフォルダー。使い終わったら消す
pub struct Temp(pub PathBuf);

impl Temp {
    pub fn new() -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        Self(std::env::temp_dir().join(format!("itosiki-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed))))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn arrange(e: &mut Engine, request: Value) -> Result<Done> {
    let Arrange { parts, out, overwrite } = parse(request)?;
    let paths = parts.iter().map(|p| source(&p.path)).collect::<Result<Vec<_>>>()?;
    let sources: Vec<_> = paths.iter().map(PathBuf::as_path).collect();
    let out = target(&out, "pdf", &sources, overwrite)?;
    if let Some(part) = parts.iter().find(|p| p.rotate % 90 != 0) {
        return Err(format!("rotate は90の倍数にしてください: {}", part.rotate).into());
    }
    let temp = Temp::new();
    let mut items = Vec::new();
    for (part, path) in parts.iter().zip(paths) {
        let path = if picture::is_image(&path) { picture::to_pdf(&path, &temp.0)? } else { path };
        let count = e.pages(&path).map_err(|e| format!("{}: {e}", part.path))?.len();
        let pages = pages_or_all(part.pages.as_ref(), count).map_err(|e| format!("{}: {e}", part.path))?;
        items.extend(pages.into_iter().map(|page| Item { path: path.clone(), page, rotate: part.rotate }));
    }
    e.merge(&items, &out)?;
    Ok(Done { value: json!({ "out": out.to_string_lossy(), "pages": items.len() }), png: None })
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// 試験ごとのフォルダー。中身は、白紙に文字と枠を書いた2ページのPDF
    pub fn sample(name: &str) -> (Temp, PathBuf) {
        let dir = Temp(std::env::temp_dir().join(format!("itosiki-test-{name}-{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let picture = dir.0.join("絵.png");
        let png = itosiki_core::document::Image { width: 40, height: 20, bgra: [255, 220, 200, 255].repeat(800) }.to_png().unwrap();
        std::fs::write(&picture, png).unwrap();
        let (blank, pdf) = (dir.0.join("白紙.pdf"), dir.0.join("元.pdf"));
        ask("arrange", json!({ "out": blank, "parts": [{ "path": picture }, { "path": picture }] }));
        ask("edit", json!({ "pdf": blank, "out": pdf, "operations": [
            { "op": "text", "pages": "1-2", "x": 50, "y": 50, "text": "品番 ABC-100\n品番 ABC-200" },
            { "op": "text", "pages": 1, "x": 50, "y": 100, "text": "秘密の値 777" }] }));
        (dir, pdf)
    }

    fn ask(tool: &str, request: Value) -> Value {
        find(tool).unwrap().call(request).unwrap().value
    }

    fn refuse(tool: &str, request: Value) -> String {
        find(tool).unwrap().call(request).err().unwrap().to_string()
    }

    fn total(pdf: &Path, query: &str) -> Value {
        ask("search", json!({ "pdf": pdf, "query": query }))["total"].clone()
    }

    #[test]
    fn edits_into_a_new_file() {
        let (dir, pdf) = sample("edit");
        let out = dir.0.join("後.pdf");
        let original = std::fs::read(&pdf).unwrap();
        let done = ask("edit", json!({ "pdf": pdf, "out": out, "operations": [
            { "op": "replace", "find": "ＡＢＣ", "to": "鑿X", "pages": 2 },
            { "op": "replace", "find": "abc", "to": "Z", "pages": 1, "area": [0, 45, 300, 62] },
            { "op": "erase", "find": "秘密の値 777" },
            { "op": "text", "pages": 1, "x": 50, "y": 100, "text": "公開" }] }));
        assert_eq!(done["changed_pages"], "1-2");
        assert_eq!(done.get("warnings"), None);
        assert_eq!([total(&out, "鑿X-"), total(&out, "Z-100"), total(&out, "abc-200")], [json!(2), json!(1), json!(1)]);
        assert_eq!([total(&out, "777"), total(&out, "公開"), total(&pdf, "777")], [json!(0), json!(1), json!(1)]);
        assert_eq!(std::fs::read(&pdf).unwrap(), original);
    }

    #[test]
    fn refuses_what_would_do_harm() {
        let (dir, pdf) = sample("refuse");
        let out = dir.0.join("後.pdf");
        let edit = |out: &Path, op: Value| refuse("edit", json!({ "pdf": pdf, "out": out, "overwrite": true, "operations": [op] }));
        let erase = json!({ "op": "erase", "find": "777" });
        assert!(edit(&pdf, erase.clone()).contains("元のファイルと同じ"));
        assert!(edit(&dir.0.join("後.txt"), erase).contains(".pdf"));
        assert!(edit(&out, json!({ "op": "erase", "find": "無い文字" })).contains("見つかりません"));
        assert!(edit(&out, json!({ "op": "box", "pages": 3, "area": [1, 1, 9, 9] })).contains("ページ"));
        assert!(edit(&out, json!({ "op": "box", "pages": 1, "area": [9, 1, 1, 9] })).contains("左, 上, 右, 下"));
        assert!(edit(&out, json!({ "op": "text", "pages": 1, "x": 1, "y": 1, "text": "a", "color": "red" })).contains("色"));
        assert!(!out.exists());
        assert!(refuse("arrange", json!({ "parts": [{ "path": pdf }], "out": pdf, "overwrite": true })).contains("元のファイルと同じ"));
    }

    #[test]
    fn arranges_and_draws() {
        let (dir, pdf) = sample("arrange");
        let out = dir.0.join("組.pdf");
        assert_eq!(ask("arrange", json!({ "out": out, "parts": [{ "path": pdf, "pages": "2,1", "rotate": 90 }, { "path": pdf, "pages": 1 }] }))["pages"], 3);
        assert_eq!(ask("info", json!({ "pdf": out }))["sizes"].as_array().unwrap().len(), 2);
        assert_eq!(ask("search", json!({ "pdf": out, "query": "777" }))["hits"][0]["page"], 2);
        let drawn = find("view").unwrap().call(json!({ "pdf": pdf, "page": 1, "area": [0, 0, 200, 100], "dpi": 72, "grid": true })).unwrap();
        assert_eq!(drawn.value["pixels"], json!([200, 100]));
        assert!(drawn.png.unwrap().starts_with(b"\x89PNG"));
    }

    #[test]
    fn combines_shapes() {
        let (dir, pdf) = sample("combine");
        let out = dir.0.join("後.pdf");
        let op = |how: &str, second: Value| {
            let shapes = json!([{ "shape": "box", "area": [20, 20, 80, 80] }, { "shape": "ellipse", "area": second }]);
            json!({ "pdf": pdf, "out": out, "overwrite": true, "operations": [{ "op": "combine", "pages": 1, "how": how, "shapes": shapes, "color": "#ff0000", "line_width": 4 }] })
        };
        // くり抜くと、右の辺の真ん中が消えて、内側に円の線が出る
        ask("edit", op("cut", json!([60, 30, 100, 70])));
        let path = out.clone();
        let image = engine::run(move |e| e.render(&path, 0, 72.)).unwrap();
        let red = |x: usize, y: usize| image.bgra[(y * image.width as usize + x) * 4..][..3] == [0, 0, 255];
        assert_eq!([red(20, 50), red(60, 50), red(80, 25), red(80, 50), red(100, 50)], [true, true, true, false, false]);
        assert!(refuse("edit", op("cut", json!([90, 30, 99, 70]))).contains("重なっていません"));
        assert!(refuse("edit", op("common", json!([90, 30, 99, 70]))).contains("ありません"));
    }

    #[test]
    fn draws_free_shapes() {
        let (dir, pdf) = sample("free");
        let out = dir.0.join("後.pdf");
        let edit = |op: Value| json!({ "pdf": pdf, "out": out, "overwrite": true, "operations": [op] });
        let area = |op: Value| ask("edit", edit(op))["operations"][0]["area"].clone();
        let shapes = [
            json!({ "op": "triangle", "pages": 1, "points": [[50, 10], [90, 90], [10, 90]] }),
            json!({ "op": "path", "pages": 1, "d": "M0 0H8V8H0Z", "area": [10, 10, 90, 90] }),
            json!({ "op": "spline", "pages": 1, "points": [[0, 0], [1, 0], [1, 1], [0, 1]], "area": [10, 10, 90, 90] }),
            json!({ "op": "fourier", "pages": 1, "terms": [[1, 5, 0]], "area": [10, 10, 90, 90] }),
            json!({ "op": "superformula", "pages": 1, "formula": { "m": 4, "n1": 5, "n2": 5, "n3": 5 }, "area": [10, 10, 90, 90] }),
        ];
        for op in &shapes {
            let at: Vec<f64> = serde_json::from_value(area(op.clone())).unwrap();
            assert!(at.iter().zip([10., 10., 90., 90.]).all(|(a, b)| (a - b).abs() < 0.1), "{op} {at:?}");
            // 同じ書き方で、合成の材料にもなる
            let mut piece = op.clone();
            let kind = piece["op"].take();
            piece.as_object_mut().unwrap().retain(|k, _| k != "op" && k != "pages");
            piece["shape"] = kind;
            let cut = area(json!({ "op": "combine", "pages": 1, "how": "common", "shapes": [piece, { "shape": "box", "area": [5, 50, 95, 95] }] }));
            assert!((cut[1].as_f64().unwrap() - 50.).abs() < 0.1, "{cut}");
        }
        let line = json!({ "shape": "path", "d": "M10 10L50 50L90 10" });
        for (op, why) in [
            (json!({ "op": "path", "pages": 1, "d": "M0 0L9999 9V20Z" }), "はみ出して"),
            (json!({ "op": "path", "pages": 1, "d": "M1 1K" }), "文字目"),
            (json!({ "op": "path", "pages": 1, "d": "M1 1H9" }), "line"),
            (json!({ "op": "path", "pages": 1, "d": "M1 1H9V9Z", "fit": "stretch" }), "area"),
            (json!({ "op": "triangle", "pages": 1, "points": [[1, 1], [5, 5], [9, 9]] }), "一直線"),
            (json!({ "op": "combine", "pages": 1, "how": "join", "shapes": [line, { "shape": "box", "area": [5, 5, 95, 95] }] }), "閉じていない"),
        ] {
            let e = refuse("edit", edit(op));
            assert!(e.contains(why), "{e}");
        }
    }

    #[test]
    fn page_ranges() {
        assert_eq!(ranges(&[1, 4, 5, 6, 9]), "2,5-7,10");
    }
}
