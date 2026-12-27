//! 埋め込まれていないフォントを、PCにある同じフォント（無ければ明朝/ゴシックを合わせた代用）で描く。
//! PCに日中韓のフォントが無ければ、内蔵のものを使う。
//! 環境変数 ITOSIKI_NO_FONT_SUBST=1 で無効にできる（比較用）。

use crate::font_index::{self, Face, FontIndex};
use itosiki_engine::{CidFamily, FallbackFontQuery, FindFont, FontData, FontQuery};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

pub fn system() -> Option<FindFont> {
    static FIND: OnceLock<Option<FindFont>> = OnceLock::new();
    let find = || std::env::var_os("ITOSIKI_NO_FONT_SUBST").is_none().then(finder);
    FIND.get_or_init(find).clone()
}

/// 一度読んだフォントは、どのPDF・どのスレッドでも使い回す
fn finder() -> FindFont {
    let files: Mutex<HashMap<Face, FontData>> = Mutex::default();
    Arc::new(move |query| {
        // 標準の欧文フォントは、内蔵のものを使う
        let FontQuery::Fallback(query) = query else { return None };
        let Some(face) = choose(font_index::system(), query) else {
            use CidFamily::{AdobeCNS1, AdobeGB1, AdobeJapan1, AdobeKorea1};
            let family = &query.character_collection.as_ref()?.family;
            let cjk = matches!(family, AdobeJapan1 | AdobeGB1 | AdobeCNS1 | AdobeKorea1);
            return cjk.then(|| Some((Arc::new(super::builtin_font().ok()?) as FontData, 0))).flatten();
        };
        let mut files = files.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(data) = files.get(face) {
            return Some((data.clone(), face.index));
        }
        let data: FontData = Arc::new(std::fs::read(&face.path).ok()?);
        files.insert(face.clone(), data.clone());
        Some((data, face.index))
    })
}

/// PDFに書かれているフォントの名前。無ければ空
pub fn name(query: &FallbackFontQuery) -> String {
    names(query).next().unwrap_or_default().into_owned()
}

fn names(query: &FallbackFontQuery) -> impl Iterator<Item = Cow<'_, str>> {
    let names = [&query.post_script_name, &query.font_name, &query.font_family];
    // 古い日本語のPDFには、Shift_JISのままの名前がある
    let raw = query.raw_name.as_deref().map(|n| font_index::decode_name(n).into());
    raw.into_iter().chain(names.into_iter().flatten().map(|n| n.as_str().into()))
}

fn choose<'a>(index: &'a FontIndex, query: &FallbackFontQuery) -> Option<&'a Face> {
    let same = names(query).find_map(|n| index.find(&n, query.is_bold, query.is_italic));
    let japanese = query.character_collection.as_ref().is_some_and(|c| c.family == CidFamily::AdobeJapan1);
    same.or_else(|| japanese.then(|| index.fallback(query.is_serif)).flatten())
}
