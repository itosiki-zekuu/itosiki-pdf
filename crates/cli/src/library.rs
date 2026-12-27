//! `itosiki macro …`。登録したマクロの置き場所と、人が打つコマンド。
//!
//! 登録は、本人が中身を見て決める。端末か画面からしかできないので、AIやほかのソフトが勝手に登録することはない。

use crate::batch::{self, Out, Report};
use crate::macros;
use serde_json::{Value, json};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use itosiki_core::{Result, book, workfile};

/// 試したときに見せる、一覧の行数
const ROWS: usize = 20;

const HELP: &str = "\
マクロ（同じ作業を、たくさんのPDFにまとめて行う）

  itosiki macro try    マクロ フォルダーかPDF…          試す。何も保存せず、できる名前と注意だけを出す
  itosiki macro add    ファイル.rhai [--name 名前]       中身を確かめて登録する
  itosiki macro run    名前 フォルダーかPDF… --out 保存先  登録したマクロを実行する
  itosiki macro offer  ファイル.rhai [--name 名前]       下書きを画面（F11）に渡す。登録は、本人が画面で中身を確かめて行う
  itosiki macro list | show 名前 | remove 名前
  itosiki macro sample [名前]                           説明の付いた例。名前を付けると中身を出す
  itosiki macro help                                    マクロの書き方

  try の「マクロ」は、登録した名前でも、登録する前の .rhai ファイルでもかまいません。
  --sub 中のフォルダーも対象にする   --overwrite すでにある物を置き換える   --json 結果をJSONで出す
  元のPDFは変えません。実行できるのは、登録したマクロだけです。

";

/// AIなどが置いた下書きの場所。ここの物は動かせない
const DRAFTS: &str = "drafts";

fn home() -> Result<PathBuf> {
    Ok(book::app_dir().ok_or("マクロを置く場所が分かりません")?.join("macros"))
}

/// 登録したマクロのファイル
fn registered(name: &str) -> Result<PathBuf> {
    file_in(home()?, name)
}

fn drafted(name: &str) -> Result<PathBuf> {
    file_in(home()?.join(DRAFTS), name)
}

fn file_in(dir: PathBuf, name: &str) -> Result<PathBuf> {
    if name.is_empty() || name.starts_with('.') || macros::safe_name(name) != name {
        return Err(format!("「{name}」はマクロの名前に使えません").into());
    }
    Ok(dir.join(format!("{name}.rhai")))
}

/// 登録したマクロの中身
pub fn load(name: &str) -> Result<String> {
    let file = registered(name)?;
    if !file.is_file() {
        return Err(format!("「{name}」は登録されていません。itosiki macro add で、中身を確かめて登録してください").into());
    }
    macros::read(&file)
}

/// 登録する。画面か端末で、本人が中身を確かめた後に呼ぶ
pub fn store(name: &str, script: &str) -> Result<()> {
    write(registered(name)?, script)
}

/// 下書きとして置く。登録ではないので、本人が画面で中身を確かめて保存するまで動かない
pub fn offer(name: &str, script: &str) -> Result<()> {
    if macros::about(script).trim().is_empty() {
        return Err("何をするマクロかを、初めの行に // で書いてください。本人が中身を確かめるときに読みます".into());
    }
    write(drafted(name)?, script)
}

fn write(target: PathBuf, script: &str) -> Result<()> {
    macros::check(script)?;
    std::fs::create_dir_all(target.parent().ok_or("マクロを置く場所が分かりません")?)?;
    let half = target.with_extension("part");
    std::fs::write(&half, script)?;
    Ok(std::fs::rename(half, target)?)
}

pub fn exists(name: &str) -> bool {
    registered(name).is_ok_and(|f| f.exists())
}

pub fn remove(name: &str) -> Result<()> {
    Ok(std::fs::remove_file(registered(name)?)?)
}

pub fn draft(name: &str) -> Result<String> {
    macros::read(&drafted(name)?)
}

pub fn remove_draft(name: &str) -> Result<()> {
    Ok(std::fs::remove_file(drafted(name)?)?)
}

/// 登録したマクロの名前と説明。読めない物は、説明の代わりにその理由
pub fn all() -> Result<Vec<(String, String)>> {
    listed(&home()?)
}

/// 下書きの名前と説明
pub fn drafts() -> Result<Vec<(String, String)>> {
    listed(&home()?.join(DRAFTS))
}

fn listed(dir: &Path) -> Result<Vec<(String, String)>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten() {
        let path = entry?.path();
        if is_script(&path.to_string_lossy()) {
            let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            found.push((name, macros::read(&path).map_or_else(|e| e.to_string(), |s| macros::about(&s))));
        }
    }
    found.sort();
    Ok(found)
}

fn is_script(name: &str) -> bool {
    Path::new(name).extension().is_some_and(|e| e.eq_ignore_ascii_case("rhai"))
}

pub fn start(args: Vec<String>) -> Result<()> {
    let (mut plain, mut out, mut name) = (Vec::new(), None, None);
    let (mut deep, mut overwrite, mut as_json) = (false, false, false);
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--sub" => deep = true,
            "--overwrite" => overwrite = true,
            "--json" => as_json = true,
            "--out" | "--name" => {
                let value = args.next().ok_or_else(|| format!("{arg} の値がありません"))?;
                *if arg == "--out" { &mut out } else { &mut name } = Some(value);
            }
            _ if arg.starts_with("--") => return Err(format!("{arg} という指定はありません（itosiki macro help）").into()),
            _ => plain.push(arg),
        }
    }
    let plain: Vec<&str> = plain.iter().map(String::as_str).collect();
    match plain[..] {
        [] | ["help"] => crate::say(&format!("{HELP}{}", macros::help())),
        ["sample"] => crate::say(&macros::SAMPLES.map(|(name, script)| format!("{name}\n    {}\n", macros::about(script))).concat()),
        ["sample", name] => {
            let found = macros::SAMPLES.iter().find(|(n, _)| *n == name);
            crate::say(found.ok_or_else(|| format!("「{name}」という例はありません"))?.1)
        }
        ["list"] => list(as_json),
        ["show", name] => crate::say(&load(name)?),
        ["add", file] => add(Path::new(file), name),
        ["offer", file] => {
            let file = Path::new(file);
            let name = name.unwrap_or_else(|| workfile::stem(file));
            offer(&name, &macros::read(file)?)?;
            crate::say(&format!("下書き「{name}」を渡しました。Itosiki PDFの F11 で中身を確かめて保存すると、使えるようになります\n"))
        }
        ["remove", name] => {
            load(name)?;
            remove(name)?;
            crate::say(&format!("「{name}」の登録をやめました\n"))
        }
        ["try", name, ref inputs @ ..] if !inputs.is_empty() => {
            let script = if is_script(name) { macros::read(Path::new(name))? } else { load(name)? };
            go(&script, inputs, None, deep, as_json)
        }
        ["run", name, ref inputs @ ..] if !inputs.is_empty() => {
            let script = load(name)?;
            let dir = PathBuf::from(out.ok_or("--out で保存先のフォルダーを指定してください")?);
            go(&script, inputs, Some(Out { dir, overwrite }), deep, as_json)
        }
        _ => Err("使い方が違います。itosiki macro help で説明が出ます".into()),
    }
}

fn list(as_json: bool) -> Result<()> {
    let found = all()?;
    if as_json {
        let all: Vec<_> = found.iter().map(|(name, about)| json!({ "name": name, "about": about })).collect();
        return crate::say(&(serde_json::to_string_pretty(&all)? + "\n"));
    }
    if found.is_empty() {
        return crate::say("登録したマクロはありません\n");
    }
    crate::say(&found.iter().map(|(name, about)| format!("{name}\n    {about}\n")).collect::<String>())
}

fn add(file: &Path, name: Option<String>) -> Result<()> {
    let script = macros::read(file)?;
    macros::check(&script)?;
    let name = name.unwrap_or_else(|| workfile::stem(file));
    registered(&name)?;
    if !std::io::stdin().is_terminal() {
        return Err("登録は、本人が端末で中身を確かめて行ってください。AIやほかのソフトからは登録できません".into());
    }
    let again = if exists(&name) { "（今の物と置き換えます）" } else { "" };
    crate::say(&format!("{script}\n――――――――――\n上のマクロを「{name}」として登録します{again}。よければ y を押して Enter: "))?;
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    if !["y", "yes", "ｙ"].contains(&answer.trim().to_lowercase().as_str()) {
        return crate::say("登録しませんでした\n");
    }
    store(&name, &script)?;
    crate::say(&format!("登録しました。使うとき: itosiki macro run {name} フォルダー --out 保存先\n"))
}

fn go(script: &str, inputs: &[&str], out: Option<Out>, deep: bool, as_json: bool) -> Result<()> {
    let inputs: Vec<PathBuf> = inputs.iter().map(PathBuf::from).collect();
    if let Some(out) = &out {
        std::fs::create_dir_all(&out.dir)?;
    }
    let files = batch::collect(&inputs, deep, out.as_ref().map(|o| o.dir.as_path()))?;
    let shown = std::io::stderr().is_terminal();
    let reports = batch::run(script, &files, out.as_ref(), &|done, all| {
        if shown {
            eprint!("\r{done} / {all}");
        }
        true
    })?;
    if shown {
        eprintln!();
    }
    let failed = reports.iter().filter(|r| r.error.is_some()).count();
    let text = if as_json { serde_json::to_string_pretty(&summary(&reports, failed))? + "\n" } else { told(&reports, failed, out.is_none()) };
    crate::say(&text)?;
    if failed > 0 { Err(format!("{failed}件ができていません").into()) } else { Ok(()) }
}

pub fn summary(reports: &[Report], failed: usize) -> Value {
    json!({ "count": reports.iter().filter(|r| !r.is_list()).count(), "failed": failed, "results": reports.iter().map(Report::to_json).collect::<Vec<_>>() })
}

fn told(reports: &[Report], failed: usize, trial: bool) -> String {
    let mut text = String::new();
    for r in reports {
        let result = match &r.error {
            Some(e) => format!("× {e}"),
            None if r.saved.is_empty() => "（保存なし）".into(),
            None => r.saved.join("、"),
        };
        text += &format!("{} → {result}\n", r.source);
        text.extend(r.warnings.iter().map(|w| format!("    注意: {w}\n")));
        text.extend(r.notes.iter().map(|n| format!("    {}\n", n.replace('\n', "\n    "))));
        if trial {
            text.extend(r.table.iter().take(ROWS).map(|line| format!("    | {}\n", line.join(" | ").replace('\n', " "))));
        }
    }
    let warned = reports.iter().filter(|r| r.error.is_none() && !r.warnings.is_empty()).count();
    let head = if trial { "試しました（何も保存していません）" } else { "終わりました" };
    text += &format!("{head}: 成功 {}件、注意 {warned}件、失敗 {failed}件\n", reports.iter().filter(|r| r.error.is_none() && !r.is_list()).count());
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_registered_names() {
        for name in ["", "..", "../a", "a/b", "a\\b", ".隠し", "a?"] {
            assert!(registered(name).is_err(), "{name}");
        }
        assert!(registered("図面の整理").unwrap().ends_with("macros/図面の整理.rhai"));
        assert!(start(["run", "無いマクロ", ".", "--out", "x"].map(String::from).to_vec()).unwrap_err().to_string().contains("登録されていません"));
    }
}
