//! 確かめる窓を出しながら、入れる・消す。

use crate::shell::{self, ID, NAME};
use crate::files;
use std::path::PathBuf;
use std::process::Command;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.bin"));

pub fn main() {
    let mut args = std::env::args_os().skip(1).peekable();
    let update = args.next_if(|a| a == "--update").is_some();
    let quiet = args.next_if(|a| a == "--quiet").is_some();
    let done = match (PAYLOAD.is_empty(), update) {
        (true, _) => uninstall(quiet),
        (false, true) => install().and_then(|dir| start(&dir, args.collect())),
        (false, false) => ask_and_install(quiet),
    };
    if let Err(e) = done {
        if quiet {
            eprintln!("{e}");
        } else {
            say(rfd::MessageLevel::Error, &e.to_string(), rfd::MessageButtons::Ok);
        }
        std::process::exit(1);
    }
}

/// 答えが「はい」か「OK」なら true
fn say(level: rfd::MessageLevel, text: &str, buttons: rfd::MessageButtons) -> bool {
    let title = format!("{NAME} セットアップ");
    let answer = rfd::MessageDialog::new().set_level(level).set_title(title).set_description(text).set_buttons(buttons).show();
    matches!(answer, rfd::MessageDialogResult::Yes | rfd::MessageDialogResult::Ok)
}

/// シェルフなどのデータは`%LOCALAPPDATA%\ItosikiPDF`にあるので、別の所に入れる
fn target(id: &str) -> Result<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATAが分かりません")?;
    Ok(PathBuf::from(local).join("Programs").join(id))
}

fn install() -> Result<PathBuf> {
    let dir = target(ID)?;
    let files = itosiki_setup::unpack(PAYLOAD)?;
    files::install(&dir, &files).map_err(|e| format!("入れられませんでした。前の版があれば、そのまま残っています。\n\n{e}"))?;
    shell::register(&dir, files.iter().map(|(_, data)| data.len() as u64).sum())?;
    Ok(dir)
}

fn ask_and_install(quiet: bool) -> Result<()> {
    let about = format!(
        "{NAME} {VERSION} を入れます。\n\n場所: {}\n今のユーザーの分だけで、管理者の許可は要りません。\nシェルフやマクロは、前の版の物をそのまま使います。",
        target(ID)?.display()
    );
    if !quiet && !say(rfd::MessageLevel::Info, &about, rfd::MessageButtons::OkCancel) {
        return Ok(());
    }
    let dir = install()?;
    shell::add_links(&dir)?;
    if quiet {
        return Ok(());
    }
    let next = "入れました。スタートメニューと、PDFの右クリックの「送る」から使えます。\n\n\
        PDFをダブルクリックしたときも、このアプリで開くようにしますか？\n\
        「はい」で開くWindowsの画面で「.pdf」を押し、「Itosiki PDF」を選んでください。";
    if say(rfd::MessageLevel::Info, next, rfd::MessageButtons::YesNo) {
        Command::new("explorer.exe").arg("ms-settings:defaultapps?registeredAppUser=ItosikiPDF").spawn()?;
        return Ok(());
    }
    start(&dir, Vec::new())
}

/// 前に開いていたPDFは、つなげずに1つずつ開く
fn start(dir: &std::path::Path, pdfs: Vec<std::ffi::OsString>) -> Result<()> {
    Command::new(dir.join("ItosikiPDF.exe")).arg("--tabs").args(pdfs).current_dir(dir).spawn()?;
    Ok(())
}

fn uninstall(quiet: bool) -> Result<()> {
    let me = std::env::current_exe()?;
    let dir = me.parent().ok_or("場所が分かりません")?;
    let name = me.file_name().ok_or("名前が分かりません")?.to_string_lossy();
    if !dir.join("ItosikiPDF.exe").exists() {
        return Err("このファイルには、入れる物が入っていません。".into());
    }
    if !quiet && !say(rfd::MessageLevel::Warning, &format!("{NAME} を消しますか？"), rfd::MessageButtons::YesNo) {
        return Ok(());
    }
    files::uninstall(dir, &name, &std::env::temp_dir())
        .map_err(|e| format!("消せませんでした。{NAME} の窓を全部閉じてから、もう一度行ってください。\n\n{e}"))?;
    shell::remove_links(NAME);
    shell::unregister(ID);
    let local = dir.parent().and_then(|programs| programs.parent());
    let data = local.map(|local| local.join(ID)).filter(|d| d.exists());
    if !quiet {
        let rest = data.map(|d| format!("\n\nシェルフやマクロは残してあります。要らなければ、次のフォルダーも消してください。\n{}", d.display()));
        say(rfd::MessageLevel::Info, &format!("消しました。{}", rest.unwrap_or_default()), rfd::MessageButtons::Ok);
    }
    Ok(())
}
