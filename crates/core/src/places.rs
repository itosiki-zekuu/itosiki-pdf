//! PDFごとの、最後に見ていた所と、本人が付けたしおり。最近開いたPDF。PDFの隣には書かず、アプリの置き場所に残す。

use crate::search::{remove_old, unique_place};
use crate::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 使わなくなった記録を捨てるまで
const EXPIRE: Duration = Duration::from_secs(3 * 365 * 24 * 3600);

/// ページと、その上端からの位置（pt）
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Spot {
    pub page: usize,
    pub top: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    pub name: String,
    #[serde(flatten)]
    pub at: Spot,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Places {
    pub last: Option<Spot>,
    /// ページの順
    pub marks: Vec<Mark>,
}

fn place(pdf: &Path) -> Option<PathBuf> {
    unique_place(pdf, "places", "json")
}

impl Places {
    /// 記録が無いか読めなければ、空
    pub fn load(pdf: &Path) -> Self {
        let text = place(pdf).and_then(|p| std::fs::read(p).ok());
        text.and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self, pdf: &Path) -> Result<()> {
        let Some(to) = place(pdf) else { return Ok(()) };
        let dir = to.parent().ok_or("保存先がありません")?;
        std::fs::create_dir_all(dir)?;
        crate::write_whole(&to, &serde_json::to_vec(self)?)?;
        remove_old(dir, EXPIRE);
        Ok(())
    }

    /// しおりを足して、その番号を返す
    pub fn add(&mut self, mark: Mark) -> usize {
        let key = |m: &Mark| (m.at.page, m.at.top);
        let at = self.marks.partition_point(|m| key(m) <= key(&mark));
        self.marks.insert(at, mark);
        at
    }
}

/// 最近開いたPDFを覚えておく数
const RECENT: usize = 12;

fn recent_file() -> Option<PathBuf> {
    crate::book::app_dir().map(|dir| dir.join("recent.json"))
}

/// 最近開いたPDF。新しい順。今もあるかは確かめない（止まっているNASを待たないため）
pub fn recent() -> Vec<PathBuf> {
    let text = recent_file().and_then(|f| std::fs::read(f).ok());
    text.and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default()
}

fn save_recent(files: &[PathBuf]) -> Result<()> {
    let Some(to) = recent_file() else { return Ok(()) };
    std::fs::create_dir_all(to.parent().ok_or("保存先がありません")?)?;
    crate::write_whole(&to, &serde_json::to_vec(files)?)
}

pub fn note_recent(pdf: &Path) -> Result<()> {
    let mut files = recent();
    files.retain(|f| f != pdf);
    files.insert(0, pdf.to_owned());
    files.truncate(RECENT);
    save_recent(&files)
}

/// `pdf`を一覧から外す。指定が無ければ、全部
pub fn forget_recent(pdf: Option<&Path>) -> Result<()> {
    let mut files = recent();
    files.retain(|f| pdf.is_some_and(|pdf| f != pdf));
    save_recent(&files)
}

/// 閉じた時の、窓の場所と大きさ（左、上、幅、高さ）。最大化していたら、戻したときの物
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Frame {
    pub bounds: [f32; 4],
    pub maximized: bool,
}

fn frame_file() -> Option<PathBuf> {
    crate::book::app_dir().map(|dir| dir.join("window.json"))
}

pub fn frame() -> Option<Frame> {
    serde_json::from_slice(&std::fs::read(frame_file()?).ok()?).ok()
}

pub fn note_frame(frame: &Frame) -> Result<()> {
    let Some(to) = frame_file() else { return Ok(()) };
    std::fs::create_dir_all(to.parent().ok_or("保存先がありません")?)?;
    crate::write_whole(&to, &serde_json::to_vec(frame)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_stay_in_order_and_survive_as_text() {
        let mark = |name: &str, page, top| Mark { name: name.into(), at: Spot { page, top } };
        let mut places = Places { last: Some(Spot { page: 3, top: 12.5 }), ..Places::default() };
        assert_eq!([mark("配線", 8, 100.), mark("表紙", 0, 0.), mark("端子", 8, 40.)].map(|m| places.add(m)), [0, 0, 1]);
        assert_eq!(places.marks.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["表紙", "端子", "配線"]);
        let text = serde_json::to_string(&places).unwrap();
        assert_eq!(serde_json::from_str::<Places>(&text).unwrap(), places);
        assert_eq!(serde_json::from_str::<Places>("{}").unwrap(), Places::default());
    }
}
