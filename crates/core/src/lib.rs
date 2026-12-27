//! Itosiki PDFの、画面に依存しない部分。編集内容・ページの並べ替え・検索・保存を受け持つ。
//! PDFの読み込み・描画・書き出しは itosiki-engine が行う。

/// アプリの名前。窓やエラーの見出しに出す
pub const APP: &str = "Itosiki PDF";
/// シェルフなどを置くフォルダーの名前
const APP_DIR: &str = "ItosikiPDF";

pub mod book;
pub mod canvas;
pub mod combine;
pub mod curve;
pub mod document;
mod draw;
pub mod edit;
pub mod engine;
pub mod font_index;
pub mod headings;
pub mod links;
pub mod merge;
mod pdf;
pub mod picture;
pub mod places;
mod replace;
pub mod ruler;
pub mod search;
pub mod select;
pub mod sheet;
pub mod shrink;
mod smooth;
pub mod table;
mod text_font;
pub mod text_run;
pub mod workfile;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// 途中で失敗しても、前からある`out`は壊さない
fn write_whole(out: &std::path::Path, data: &[u8]) -> Result<()> {
    let mut tmp = out.as_os_str().to_owned();
    tmp.push(".tmp");
    let done = std::fs::write(&tmp, data).and_then(|()| std::fs::rename(&tmp, out));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(done?)
}
