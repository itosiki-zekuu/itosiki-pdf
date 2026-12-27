//! 組み込んだ部品の名前と、それぞれに付いているライセンスの文を集める。

use crate::{Result, cargo};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

const HEAD: &str = "\
Itosiki PDF の利用条件は、すぐ下の「Itosiki PDF 利用許諾契約書」です。組み込んだ部品には、それぞれのライセンスが適用されます。

日本語のフォント: Droid Sans Fallback（Copyright (c) 2005-2008, The Android Open Source Project、Apache-2.0）
文字の入力欄: GPUI の見本 examples/input.rs（Copyright Zed Industries, Inc.、Apache-2.0）を改変したもの
hayro・hayro-interpret・hayro-font・gpui_platform_windows: 手を加えたもの

以下は、Itosiki PDF の利用条件と、組み込んだ部品のライセンスです。
";

pub fn collect(target: &[&str]) -> Result<Vec<u8>> {
    let mut tree = cargo(&["tree", "-p", "itosiki-pdf", "-p", "itosiki-cli", "-p", "itosiki-setup", "-e", "normal", "--prefix", "none", "-f", "{p}|{l}|{r}"]);
    let tree = tree.args(target).output()?;
    if !tree.status.success() {
        return Err(String::from_utf8_lossy(&tree.stderr).into());
    }
    let tree = String::from_utf8(tree.stdout)?;
    let packages: BTreeSet<&str> = tree.lines().map(|l| l.trim_end_matches(" (*)")).filter(|l| !l.is_empty()).collect();

    let mut out = HEAD.as_bytes().to_vec();
    out.extend(texts(crate::root())?);
    let mut by_source: HashMap<&str, Vec<u8>> = HashMap::new();
    for package in packages {
        let [package, license, source] = package.split('|').collect::<Vec<_>>()[..] else {
            return Err("cargo treeの形が違います".into());
        };
        let mut words = package.split_whitespace();
        let name = words.next().unwrap_or_default();
        let version = words.next().unwrap_or_default();
        if name.starts_with("itosiki-") {
            continue;
        }
        if license.contains("GPL") && !license.contains(" OR ") {
            return Err(format!("配布の条件に合わない部品です: {package}（{license}）").into());
        }
        out.extend(format!("\n──────── {name} {version}（{license}）\nソース: {source}\n").as_bytes());
        // 写しを使う部品は、置き場所が付いている
        let local = package.rsplit_once(" (/").map(|(_, path)| PathBuf::from(format!("/{}", path.trim_end_matches(')'))));
        let dir = match local {
            Some(dir) => dir,
            None if crate::root().join("vendor").join(name).is_dir() => crate::root().join("vendor").join(name),
            None => registry(&format!("{name}-{}", version.trim_start_matches('v')))?,
        };
        let text = texts(&dir)?;
        if !text.is_empty() {
            out.extend(&text);
            by_source.insert(source, text);
        } else if license.contains("MIT") {
            out.extend(mit(&dir)?.as_bytes());
        } else if let Some(text) = by_source.get(source).filter(|_| !source.is_empty()) {
            // 同じ置き場所のほかの部品にだけ付いている
            out.extend(text);
        } else {
            return Err(format!("ライセンスの文が見つかりません: {package}（{license}）").into());
        }
    }
    Ok(out)
}

/// ダウンロードした部品の置き場所
fn registry(folder: &str) -> Result<PathBuf> {
    let home = std::env::var_os("CARGO_HOME").map(PathBuf::from);
    let home = home.or_else(|| std::env::home_dir().map(|h| h.join(".cargo"))).ok_or("CARGO_HOMEが分かりません")?;
    for source in std::fs::read_dir(home.join("registry/src"))? {
        let dir = source?.path().join(folder);
        if dir.is_dir() {
            return Ok(dir);
        }
    }
    Err(format!("部品が見つかりません: {folder}").into())
}

/// `dir`にあるライセンスの文
fn texts(dir: &Path) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?.map(|f| Ok(f?.path())).collect::<Result<_>>()?;
    files.sort();
    for file in files {
        let name = file.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        if file.is_file() && ["license", "licence", "copying", "notice", "copyright"].iter().any(|head| name.starts_with(head)) {
            out.extend(std::fs::read(file)?);
            out.push(b'\n');
        }
    }
    Ok(out)
}

/// 文の付いていないMITの部品のために、作者の名前を添えたMITの文を作る
fn mit(dir: &Path) -> Result<String> {
    let about = std::fs::read_to_string(dir.join("Cargo.toml"))?;
    let authors = about.split_once("\nauthors = [").and_then(|(_, rest)| rest.split_once(']')).map_or("", |(list, _)| list);
    let names: Vec<&str> = authors.split('"').skip(1).step_by(2).map(|a| a.split('<').next().unwrap_or(a).trim()).collect();
    let names = if names.is_empty() { "the authors".to_owned() } else { names.join(", ") };
    Ok(format!("Copyright (c) {names}\n\n{}\n", include_str!("mit.txt")))
}
