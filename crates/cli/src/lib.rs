//! Itosiki PDFを、画面を出さずに使う入口。人はコマンドで、AIはMCPで、同じ道具（tools.rs）を呼ぶ。
//! マクロを動かす所は、画面（crates/app）からも使う。

pub mod batch;
pub mod library;
pub mod macros;
mod mcp;
pub mod record;
pub mod steps;
mod tools;

use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use itosiki_core::{Result, engine, picture};

const HELP: &str = "\
Itosiki PDF（コマンド版）  元のPDFは変えません。結果はJSONで出ます

  itosiki info    PDF                          ページ数・大きさ・目次
  itosiki read    PDF [--pages 1-3] [--positions]   文字を読む（--positions で場所も）
  itosiki search  PDF 文字 [--pages 1-3] [--limit 50]
  itosiki view    PDF ページ --out 絵.png [--area 左,上,右,下] [--dpi 150] [--grid]
  itosiki replace PDF 前 後 --out 出力.pdf [--pages 1-3] [--area 左,上,右,下]
  itosiki erase   PDF 文字 --out 出力.pdf [--pages 1-3]   文字をデータから取り除く
  itosiki edit    PDF --out 出力.pdf --ops 編集.json     まとめて編集（- なら標準入力から読む）
  itosiki arrange --out 出力.pdf a.pdf 1-3 b.pdf 5- --rotate 90 写真.jpg
                                               抜き出し・並べ替え・回転・結合

  itosiki macro                                マクロ（同じ作業を、たくさんのPDFにまとめて行う）の使い方

  itosiki mcp                                  AI（MCP）から使う。普通はAIのソフトが起動する
  itosiki mcp --config                         AIのソフトに登録するときの書き方
  itosiki schema  edit                         道具の説明と、渡すJSONの形
  itosiki selftest

  場所の単位は pt（1/72インチ）、ページの左上が 0,0。ページ番号は1から。
  出力がすでにあるときは断ります。置き換えるなら --overwrite。「--」より後ろは、すべて文字として扱います。
";

pub fn start(args: Vec<String>) -> Result<()> {
    let mut args = args.into_iter();
    let Some(name) = args.next() else { return say(HELP) };
    let rest: Vec<String> = args.collect();
    match name.as_str() {
        "help" | "--help" | "-h" => say(HELP),
        "version" | "--version" | "-V" => say(concat!("itosiki ", env!("CARGO_PKG_VERSION"), "\n")),
        "selftest" => say(&format!("selftest ok（フォント: {}）\n", engine::selftest()?)),
        "macro" => library::start(rest),
        "mcp" if rest.iter().any(|a| a == "--config") => say(&mcp::config()?),
        "mcp" => mcp::serve(std::io::stdin().lock(), std::io::stdout().lock()),
        "schema" => {
            let list: Vec<Value> = match rest.first() {
                Some(name) => vec![mcp::describe(tools::find(name)?)],
                None => tools::TOOLS.iter().map(mcp::describe).collect(),
            };
            say(&(serde_json::to_string_pretty(&list)? + "\n"))
        }
        _ => {
            let (name, request, png) = request(&name, rest)?;
            let done = tools::find(name)?.call(request)?;
            let mut value = done.value;
            if let (Some(out), Some(data)) = (png, done.png) {
                std::fs::write(&out, data)?;
                value["out"] = json!(out.to_string_lossy());
            }
            say(&(serde_json::to_string_pretty(&value)? + "\n"))
        }
    }
}

/// 受け取る側が先に閉じても、止まらないように書く
fn say(text: &str) -> Result<()> {
    use std::io::{ErrorKind, Write};
    match std::io::stdout().write_all(text.as_bytes()) {
        Err(e) if e.kind() != ErrorKind::BrokenPipe => Err(e.into()),
        _ => Ok(()),
    }
}

/// 引数を、道具に渡すJSONにする。`view`は絵の保存先も返す
fn request(command: &str, args: Vec<String>) -> Result<(&str, Value, Option<PathBuf>)> {
    let (mut plain, mut options) = (Vec::new(), Map::new());
    let mut parts: Vec<Value> = Vec::new();
    let mut args = args.into_iter();
    let mut only_text = false;
    while let Some(arg) = args.next() {
        let key = arg.strip_prefix("--").filter(|_| !only_text);
        match key {
            Some("") => only_text = true,
            Some(key @ ("positions" | "grid" | "overwrite" | "compact")) => drop(options.insert(key.into(), json!(true))),
            Some(key) => {
                let value = args.next().ok_or_else(|| format!("--{key} の値がありません"))?;
                match key {
                    "dpi" | "limit" => drop(options.insert(key.into(), number(&value)?)),
                    "area" => {
                        let area = value.split(',').map(|v| number(v.trim())).collect::<Result<Vec<_>>>()?;
                        options.insert(key.into(), json!(area));
                    }
                    "rotate" if command == "arrange" => {
                        parts.last_mut().ok_or("--rotate は、回すファイルの後ろに書いてください")?[key] = number(&value)?;
                    }
                    _ => drop(options.insert(key.into(), json!(value))),
                }
            }
            None if command == "arrange" => part(&mut parts, arg)?,
            None => plain.push(arg),
        }
    }
    let names: &[&str] = match command {
        "info" | "read" | "edit" => &["pdf"],
        "search" => &["pdf", "query"],
        "view" => &["pdf", "page"],
        "replace" => &["pdf", "find", "to"],
        "erase" => &["pdf", "find"],
        "arrange" => &[],
        _ => return Err(format!("「{command}」という使い方はありません。itosiki help で一覧が出ます").into()),
    };
    if plain.len() != names.len() {
        return Err(format!("{command} には {} を順に指定してください（itosiki help に例があります）", names.join("・")).into());
    }
    options.extend(names.iter().map(|n| n.to_string()).zip(plain.into_iter().map(Value::from)));
    let mut png = None;
    match command {
        "view" => {
            let out = options.remove("out").ok_or("--out で絵の保存先（.png）を指定してください")?;
            let overwrite = options.remove("overwrite").is_some();
            png = Some(tools::target(out.as_str().unwrap_or_default(), "png", &[], overwrite)?);
        }
        "arrange" => drop(options.insert("parts".into(), json!(parts))),
        "edit" => {
            let ops = options.remove("ops").ok_or("--ops で編集内容のJSONファイルを指定してください（形は itosiki schema edit）")?;
            let ops = ops.as_str().unwrap_or_default();
            let text = if ops == "-" { std::io::read_to_string(std::io::stdin())? } else { std::fs::read_to_string(ops)? };
            let ops: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
            options.insert("operations".into(), ops);
        }
        "replace" | "erase" => {
            let mut op = Map::from_iter([("op".to_owned(), json!(command))]);
            for key in ["find", "to", "pages", "area", "size", "color"] {
                op.extend(options.remove(key).map(|v| (key.to_owned(), v)));
            }
            if let Some(size) = op.get_mut("size") {
                *size = number(size.as_str().unwrap_or_default())?;
            }
            options.insert("operations".into(), json!([op]));
            return Ok(("edit", options.into(), None));
        }
        _ => {}
    }
    Ok((command, options.into(), png))
}

fn number(text: &str) -> Result<Value> {
    let value: f64 = text.parse().map_err(|_| format!("「{text}」は数ではありません"))?;
    // ページ数や件数は整数で渡す
    Ok(if value.fract() == 0. && value.abs() < 1e9 { json!(value as i64) } else { json!(value) })
}

/// `a.pdf 1-3 5` のように、ファイルの後ろにページ番号を続けて書ける
fn part(parts: &mut Vec<Value>, arg: String) -> Result<()> {
    let path = Path::new(&arg);
    if picture::is_image(path) || path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")) {
        parts.push(json!({ "path": arg }));
        return Ok(());
    }
    let last = parts.last_mut().ok_or_else(|| format!("「{arg}」の前に、PDFか画像を指定してください"))?;
    if last.get("pages").is_some() {
        let again = json!({ "path": last["path"], "pages": arg });
        parts.push(again);
    } else {
        last["pages"] = arg.into();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(command: &'static str, args: &[&str]) -> Value {
        request(command, args.iter().map(|a| a.to_string()).collect()).unwrap().1
    }

    #[test]
    fn arguments_become_requests() {
        assert_eq!(
            asked("arrange", &["--out", "o.pdf", "a.pdf", "1-3", "5", "--rotate", "90", "b.JPG"]),
            json!({"out": "o.pdf", "parts": [
                {"path": "a.pdf", "pages": "1-3"}, {"path": "a.pdf", "pages": "5", "rotate": 90}, {"path": "b.JPG"}]})
        );
        assert_eq!(
            asked("replace", &["a.pdf", "--out", "o.pdf", "--area", "1,2, 3.5,4", "--", "--前", ""]),
            json!({"pdf": "a.pdf", "out": "o.pdf",
                "operations": [{"op": "replace", "find": "--前", "to": "", "area": [1, 2, 3.5, 4]}]})
        );
        for wrong in [&["a.pdf"][..], &["a.pdf", "1"], &["a.pdf", "1", "--out", "o.pdf"]] {
            assert!(request("view", wrong.iter().map(|a| a.to_string()).collect()).is_err(), "{wrong:?}");
        }
    }
}
