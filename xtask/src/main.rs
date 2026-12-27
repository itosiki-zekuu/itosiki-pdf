//! 開発用の作業をまとめたもの。
//!   cargo xtask check  … clippyと試験
//!   cargo xtask dist   … 確認してから、Windows向けのインストーラーとポータブル版のZipを作る
//!   cargo xtask zip    … 確認を別に済ませたとき、配る物だけを作る

mod licenses;
mod zip;

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Linuxからはこの組み合わせで作る。Windowsでは、入っているRustの標準の組み合わせで作る
const CROSS_TARGET: &str = "x86_64-pc-windows-gnu";

fn main() -> ExitCode {
    let task = std::env::args().nth(1);
    let done = match task.as_deref() {
        Some("check") => check(),
        Some("dist") => check().and_then(|()| dist()),
        Some("zip") => dist(),
        _ => Err("使い方: cargo xtask check | dist | zip".into()),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// 今の作業場所。作られたときの場所を埋め込むと、別の写しと`target`を共有したときに古い方を見てしまう
fn root() -> &'static Path {
    static ROOT: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(|| {
        let here = std::env::var_os("CARGO_MANIFEST_DIR").expect("`cargo xtask`で動かす");
        Path::new(&here).parent().expect("xtaskは直下のフォルダーにある").to_path_buf()
    });
    &ROOT
}

fn cargo(args: &[&str]) -> Command {
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command.args(args).arg("--locked").current_dir(root());
    command
}

fn run(mut command: Command) -> Result<()> {
    if command.status()?.success() { Ok(()) } else { Err(format!("失敗しました: {command:?}").into()) }
}

fn check() -> Result<()> {
    let mut clippy = cargo(&["clippy", "--release", "--workspace", "--all-targets"]);
    clippy.args(["--", "-D", "warnings"]);
    run(clippy)?;
    run(cargo(&["test", "--release", "--workspace"]))
}

fn dist() -> Result<()> {
    let target: &[&str] = if cfg!(windows) { &[] } else { &["--target", CROSS_TARGET] };
    let mut build = cargo(&["build", "--release", "-p", "itosiki-pdf", "-p", "itosiki-cli"]);
    build.args(target);
    run(build)?;

    let out = std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root().join("target"), PathBuf::from);
    let built = if cfg!(windows) { out.clone() } else { out.join(CROSS_TARGET) };
    let mut files = Vec::new();
    for name in ["ItosikiPDF.exe", "itosiki.exe"] {
        files.push((name.to_owned(), std::fs::read(built.join("release").join(name))?));
    }
    let packaging = |name: &str| std::fs::read(root().join("packaging").join(name));
    files.push(("使い方.txt".to_owned(), packaging("使い方.txt")?));
    files.push(("ライセンス.txt".to_owned(), licenses::collect(target)?));

    // 入れる物を持たないインストーラーが、アンインストールの役をする
    let setup = |payload: &Path| -> Result<Vec<u8>> {
        let mut build = cargo(&["build", "--release", "-p", "itosiki-setup"]);
        build.args(target).env("ITOSIKI_PAYLOAD", payload);
        run(build)?;
        Ok(std::fs::read(built.join("release/ItosikiPDF-setup.exe"))?)
    };
    let mut installed = files.clone();
    installed.push(("uninstall.exe".to_owned(), setup(Path::new(""))?));
    let payload = out.join("payload.bin");
    std::fs::write(&payload, itosiki_setup::pack(&installed)?)?;
    let installer = setup(&payload)?;
    let name = format!("ItosikiPDF-{VERSION}-setup.exe");
    write(&out.join(&name), &installer)?;

    files.push(("データ/このフォルダーについて.txt".to_owned(), packaging("データについて.txt")?));
    let portable = zip::pack(&format!("ItosikiPDF-{VERSION}"), &files)?;
    write(&out.join(format!("ItosikiPDF-{VERSION}-portable.zip")), &portable)?;

    // アプリが新しい版を知るための情報。インストーラーと同じ場所に置く
    let sum: String = Sha256::digest(&installer).iter().map(|b| format!("{b:02x}")).collect();
    let notes = String::from_utf8(packaging("変わったこと.txt")?)?;
    let notes: Vec<&str> = notes.lines().filter(|line| !line.is_empty()).collect();
    let info = serde_json::json!({ "version": VERSION, "file": name, "sha256": sum, "notes": notes });
    write(&out.join("latest.json"), serde_json::to_string_pretty(&info)?.as_bytes())
}

fn write(path: &Path, data: &[u8]) -> Result<()> {
    std::fs::write(path, data)?;
    println!("完成: {}（{:.1} MB）", path.display(), data.len() as f64 / 1e6);
    Ok(())
}
