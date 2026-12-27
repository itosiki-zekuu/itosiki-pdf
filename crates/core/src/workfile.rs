//! 作業内容（編集の途中経過）の置き場所と、保存名の決め方。
//!
//! 使う人のPDFの分は、開いている間だけメモリーに置く。フォルダーに黙ってファイルを増やさない。
//! シェルフと組み立てたPDFの分は、アプリ専用のフォルダーの中で、PDFの隣のファイルに書く。

use crate::edit::{Group, State};
use crate::Result;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

/// 最初から用意しておくレイヤー
const GROUPS: [(&str, &str); 3] = [("レイヤー1", "#e5484d"), ("レイヤー2", "#2f6fed"), ("レイヤー3", "#2e9e5b")];

/// 拡張子の後ろに文字を足した名前
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name: OsString = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

pub fn sidecar(pdf: &Path) -> PathBuf {
    with_suffix(pdf, ".erase.json")
}

pub fn default_state() -> State {
    let groups = GROUPS.iter().map(|&(name, color)| Group { name: name.into(), color: color.into(), on: true }).collect();
    State { groups, ..Default::default() }
}

/// 開いているPDFの作業内容
fn memory() -> MutexGuard<'static, HashMap<String, State>> {
    static MEMORY: LazyLock<Mutex<HashMap<String, State>>> = LazyLock::new(Mutex::default);
    MEMORY.lock().unwrap_or_else(PoisonError::into_inner)
}

fn key(pdf: &Path) -> String {
    pdf.to_string_lossy().to_lowercase()
}

/// アプリが作ったPDFで、作業内容もファイルに残すものか
fn is_ours(pdf: &Path) -> bool {
    crate::book::app_dir().is_some_and(|home| pdf.starts_with(home))
}

/// 今の作業内容。使う人のPDFを初めて開いたときは、何も無い状態
pub fn load(pdf: &Path) -> State {
    if is_ours(pdf) { load_file(pdf) } else { memory().get(&key(pdf)).cloned().unwrap_or_else(default_state) }
}

/// 閉じたPDFの作業内容を捨てる
pub fn forget(pdf: &Path) {
    memory().remove(&key(pdf));
}

/// 作業内容を書き込んだPDFを、続けて使う。縮尺だけは、次に測るときのために残す
pub fn written(pdf: &Path, state: State) {
    memory().insert(key(pdf), State { scales: state.scales, ..default_state() });
}

/// PDFの隣のファイルから読む。項目ごとに読むので、一部が壊れていても残りは使える
pub fn load_file(pdf: &Path) -> State {
    let mut state = default_state();
    let path = sidecar(pdf);
    let Ok(text) = std::fs::read_to_string(&path) else { return state };
    let Ok(saved) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else {
        // 次の自動保存で上書きする前に残しておく
        let _ = std::fs::copy(&path, with_suffix(&path, ".bak"));
        return state;
    };
    let mut complete = true;
    complete &= read(&saved, "groups", &mut state.groups);
    complete &= read(&saved, "regions", &mut state.regions);
    complete &= read(&saved, "texts", &mut state.texts);
    complete &= read(&saved, "boxes", &mut state.boxes);
    complete &= read(&saved, "arrows", &mut state.arrows);
    complete &= read(&saved, "edits", &mut state.edits);
    complete &= read(&saved, "images", &mut state.images);
    complete &= read(&saved, "dims", &mut state.dims);
    complete &= read(&saved, "scales", &mut state.scales);
    state.scales.retain(|s| s.by.is_finite() && s.by > 0.);
    if !complete {
        let _ = std::fs::copy(&path, with_suffix(&path, ".bak"));
    }
    if state.groups.is_empty() {
        state.groups = default_state().groups;
    }
    state
}

/// 読めない要素だけを飛ばす。全部読めたら true
fn read<T: DeserializeOwned>(saved: &Value, key: &str, to: &mut Vec<T>) -> bool {
    let Some(value) = saved.get(key) else { return true };
    let Some(items) = value.as_array() else { return false };
    *to = items.iter().filter_map(|v| T::deserialize(v).ok()).collect();
    to.len() == items.len()
}

pub fn save(pdf: &Path, state: &State) -> Result<()> {
    if is_ours(pdf) {
        return save_file(pdf, state);
    }
    memory().insert(key(pdf), state.clone());
    Ok(())
}

fn save_file(pdf: &Path, state: &State) -> Result<()> {
    // 自動保存と終了時の保存が重なっても、書きかけのファイルを取り合わない
    static WRITING: Mutex<()> = Mutex::new(());
    let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let path = sidecar(pdf);
    let tmp = with_suffix(&path, ".tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(state)?)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

pub fn stem(path: &Path) -> String {
    path.file_stem().map_or_else(|| "output".into(), |s| s.to_string_lossy().into_owned())
}

/// 保存名を「フォルダ名を含まない .pdf の名前」にそろえる
pub fn clean_name(name: &str, fallback: &str) -> String {
    let base = Path::new(name.trim())
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback.to_string());
    if base.to_lowercase().ends_with(".pdf") {
        base
    } else {
        format!("{base}.pdf")
    }
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::Region;

    #[test]
    fn keeps_what_it_can_read() {
        let dir = std::env::temp_dir().join(format!("itosiki_work_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pdf = dir.join("図面.pdf");
        assert_eq!(load_file(&pdf).groups.len(), 3);

        let mut state = default_state();
        state.regions.push(Region { x1: 12.34, y1: 5.0, group: Some("レイヤー1".into()), ..Default::default() });
        save_file(&pdf, &state).unwrap();
        assert_eq!(load_file(&pdf).regions[0].x1, 12.34);

        let text = std::fs::read_to_string(sidecar(&pdf)).unwrap();
        std::fs::write(sidecar(&pdf), format!("\u{feff}{}", text.replace("\"regions\": [", "\"regions\": [7,"))).unwrap();
        assert_eq!(load_file(&pdf).regions.len(), 1);
        assert!(with_suffix(&sidecar(&pdf), ".bak").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn leaves_nothing_beside_the_users_pdf() {
        let dir = std::env::temp_dir().join(format!("itosiki_memory_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pdf = dir.join("図面.pdf");
        let state = State { regions: vec![Region { x1: 5., ..Default::default() }], ..default_state() };
        save(&pdf, &state).unwrap();
        assert_eq!(load(&pdf), state);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        forget(&pdf);
        assert_eq!(load(&pdf), default_state());
        // 前の版が残したファイルは、画面では使わない
        save_file(&pdf, &state).unwrap();
        assert_eq!((load(&pdf), load_file(&pdf)), (default_state(), state));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cleans_names() {
        assert_eq!(clean_name(" 図面 ", "a.pdf"), "図面.pdf");
        assert_eq!(clean_name("", "a.pdf"), "a.pdf");
        assert_eq!(clean_name("x/y.PDF", "a.pdf"), "y.PDF");
    }
}
