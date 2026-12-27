//! Itosiki PDFのインストーラー。今のユーザーの分だけを入れるので、管理者の許可は要らない。
//!
//! 使い方:
//!   ItosikiPDF-…-setup.exe                       確かめてから入れて、開く
//!   ItosikiPDF-…-setup.exe --quiet               何も聞かずに入れる
//!   ItosikiPDF-…-setup.exe --update [PDF…]       アプリの「更新」から。入れ替えて、PDFを開き直す
//!   uninstall.exe [--quiet]                      消す（入れる物を持たない、同じプログラム）

#![windows_subsystem = "windows"]

#[cfg(any(windows, test))]
mod files;
#[cfg(windows)]
mod shell;
#[cfg(windows)]
mod windows_main;

#[cfg(windows)]
fn main() {
    windows_main::main();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Windowsで使ってください");
    std::process::exit(1);
}
