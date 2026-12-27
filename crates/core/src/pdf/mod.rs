//! PDFの読み書き。中身の処理は itosiki-engine に任せ、編集内容をエンジンの言葉に直して渡す。
//! できないことは、できたように見せずエラーにする。

mod document;
mod edit;
mod fonts;
mod picture;
#[cfg(test)]
mod shrink_tests;
#[cfg(test)]
mod widths_tests;

pub use document::{Document, PageView};

use crate::edit::{Mode, Region, State, Text};
use crate::merge::Item;
use crate::picture::Picture;
use crate::shrink::Shrunk;
use crate::{text_font, Result};
use itosiki_engine::{Editor, Pick, Source};
use std::collections::hash_map::Entry;
use std::collections::HashMap;
use std::path::Path;

/// 検索用の文字を一度に取り出すページ数。まとめて渡すほど、並列に進む
pub const TEXT_PAGES: usize = 32;

/// PCに使えるフォントが無いときに、書き足す文字に使うもの
pub fn builtin_font() -> Result<&'static [u8]> {
    Ok(include_bytes!("../../assets/DroidSansFallbackFull.ttf"))
}

/// 編集していないPDFは、元の中身のまま書き出す（印刷もこれを使う）。
/// `compact`なら、使われている大きさに対して細かすぎる画像を縮める
pub fn export(data: &[u8], state: &State, groups_on: Option<&[String]>, out: &Path, compact: bool) -> Result<Shrunk> {
    let pages = state.applied(groups_on);
    let has = |word: &str| memchr::memmem::find(data, word.as_bytes()).is_some();
    // 画像の辞書は圧縮されないので、画像が無いことは読み込まなくても分かる。
    // 和文フォントは、まとめて圧縮されていたり暗号になっていたりすると、読み込むまで分からない
    let looks = compact && has("/Width") || ["Japan1", "/ObjStm", "/Encrypt"].into_iter().any(has);
    if pages.is_empty() && !looks {
        crate::write_whole(out, data)?;
        return Ok(Shrunk::default());
    }
    // 書き出す中身は元のデータを指すので、読み込む分だけ複製する
    let doc = document::open(data.to_vec())?;
    let source = doc.source();
    let mut built = edit::apply(&doc, Editor::new(&source), &pages)?;
    let shrunk = if compact { built.shrink(&doc, &picture::JPEG) } else { Default::default() };
    let filled = built.fill_widths(fonts::system().as_ref());
    if pages.is_empty() && shrunk.images == 0 && filled == 0 {
        crate::write_whole(out, data)?;
    } else {
        crate::write_whole(out, &built.finish())?;
    }
    Ok(Shrunk { images: shrunk.images, saved: shrunk.saved })
}

pub fn assemble(items: &[Item], out: &Path) -> Result<()> {
    Ok(std::fs::write(out, combine(items)?)?)
}

pub fn merge(items: &[Item], out: &Path) -> Result<()> {
    crate::write_whole(out, &combine(items)?)
}

fn combine(items: &[Item]) -> Result<Vec<u8>> {
    if items.is_empty() {
        return Err("ページがありません".into());
    }
    let (mut sources, mut known) = (Vec::new(), HashMap::new());
    let mut picks = Vec::with_capacity(items.len());
    for item in items {
        let source = match known.entry(item.path.as_path()) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                sources.push(Source::from_bytes(std::fs::read(&item.path)?)?);
                *entry.insert(sources.len() - 1)
            }
        };
        picks.push(Pick { source, page: item.page, rotate: item.rotate });
    }
    Ok(itosiki_engine::combine(&sources, &picks, fonts::system().as_ref())?)
}

/// 画像を1枚貼っただけの、1ページのPDF
pub fn picture_page(width: f32, height: f32, picture: &Picture) -> Result<Vec<u8>> {
    picture::page(width, height, picture)
}

/// 小さなPDFを開き、描画と文字の読み取りを試す
pub fn selftest() -> Result<String> {
    let mut doc = Document::from_bytes(&std::sync::Arc::new(sample()))?;
    let view = doc.view(0)?;
    let dark = view.render(1.)?.bgra.iter().filter(|&&v| v < 100).count();
    let text = view.text()?;
    if text.trim_end() != "Test ABC" || dark < 1000 {
        return Err(format!("動作確認の結果が違います（文字「{text}」、濃い画素{dark}）").into());
    }
    let added = Text { page: 0, x: 100., y: 20., text: "テスト".into(), size: 12., color: None, bg: false };
    let text = doc.preview(&[], &State { texts: vec![added], ..Default::default() }, 0)?.text()?;
    if !text.contains("テスト") {
        return Err(format!("書き足した文字が読めません（文字「{text}」）").into());
    }
    let all = Region { x1: 600., y1: 800., mode: Mode::Touch, ..Default::default() };
    let left = doc.preview(&[], &State { regions: vec![all], ..Default::default() }, 0)?;
    let text = left.text()?;
    if !text.trim().is_empty() || left.render(1.)?.bgra.iter().any(|&v| v != 255) {
        return Err(format!("消したはずのものが残っています（文字「{text}」）").into());
    }
    Ok(text_font::default_name())
}

/// 四角と文字が1つずつの、1ページのPDF
fn sample() -> Vec<u8> {
    one_page("/MediaBox[0 0 200 100]", "50 50 30 30 re f BT /F 12 Tf 20 20 Td (Test ABC) Tj ET")
}

fn one_page(page: &str, content: &str) -> Vec<u8> {
    plain(page, &[content])
}

/// `contents`を1ページずつ書いたPDF。文字は`F`（Helvetica）で書く。`page`は、全ページに付ける指定
pub(crate) fn plain(page: &str, contents: &[&str]) -> Vec<u8> {
    let kids: String = (0..contents.len()).map(|i| format!("{} 0 R ", 4 + i * 2)).collect();
    let mut objects = vec![
        "<</Type/Catalog/Pages 2 0 R>>".to_owned(),
        format!("<</Type/Pages/Count {}/Kids[{kids}]>>", contents.len()),
        "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".to_owned(),
    ];
    for (i, content) in contents.iter().enumerate() {
        let stream = 5 + i * 2;
        objects.push(format!("<</Type/Page/Parent 2 0 R{page}/Contents {stream} 0 R/Resources<</Font<</F 3 0 R>>>>>>"));
        objects.push(format!("<</Length {}>>\nstream\n{content}\nendstream", content.len()));
    }
    let mut out = "%PDF-1.7\n".to_owned();
    let mut table = "0000000000 65535 f \n".to_owned();
    for (i, body) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", out.len());
        out += &format!("{} 0 obj\n{body}\nendobj\n", i + 1);
    }
    let (at, count) = (out.len(), objects.len() + 1);
    out += &format!("xref\n0 {count}\n{table}trailer\n<</Size {count}/Root 1 0 R>>\nstartxref\n{at}\n%%EOF\n");
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{Group, Region};
    use crate::engine;
    use std::path::PathBuf;

    fn file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("itosiki_pure_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, sample()).unwrap();
        path
    }

    #[test]
    fn reads_draws_and_searches() {
        let path = file("read.pdf");
        engine::run(move |e| {
            let pages = e.pages(&path)?;
            assert_eq!((pages.len(), pages[0].width, pages[0].height), (1, 200., 100.));
            assert_eq!(e.page_texts(&path, 0)?, ["Test ABC "]);
            let view = e.view(&path, 0)?;
            let [x0, y0, x1, y1] = view.find("abc")?[0].areas[0];
            assert!(x0 > 40. && x1 < 80. && y0 > 60. && y1 < 90., "{x0} {y0} {x1} {y1}");
            let (one, many) = (view.render_with(3., 1)?, view.render(3.)?);
            assert_eq!((one.width, one.height, many.width, many.height), (600, 300, 600, 300));
            let part = view.render_area(3., 150, 60, 90, 90)?;
            assert_eq!((part.width, part.height), (90, 90));
            // 四角の内側（ページの下から50〜80pt）
            assert_eq!(part.bgra[(45 * 90 + 45) * 4..][..4], [0, 0, 0, 255]);
            assert!(view.render_area(3., 600, 0, 10, 10).is_err() && e.view(&path, 1).is_err());
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn unedited_files_stay_the_same() {
        let path = file("export.pdf");
        let out = path.with_extension("out.pdf");
        engine::run(move |e| {
            e.export(&path, &State::default(), None, &out, true)?;
            assert_eq!(std::fs::read(&out)?, sample());
            std::fs::remove_file(&out)?;
            // 表示していない範囲だけなら元のまま。範囲を出す指定があれば、編集したPDFになる
            let hidden = State {
                groups: vec![Group { name: "A".into(), on: false, ..Default::default() }],
                regions: vec![Region { group: Some("A".into()), x1: 9., y1: 9., ..Default::default() }],
                ..Default::default()
            };
            e.export(&path, &hidden, Some(&["A".into()]), &out, false)?;
            assert_ne!(std::fs::read(&out)?, sample());
            std::fs::remove_file(&out)?;
            e.preview_view(&path, &hidden, 0)?;
            e.export(&path, &hidden, None, &out, false)
        })
        .unwrap();
    }

    #[test]
    fn broken_pdf_is_an_error() {
        assert!(Document::from_bytes(&std::sync::Arc::new(b"not a pdf".to_vec())).is_err());
    }
}
