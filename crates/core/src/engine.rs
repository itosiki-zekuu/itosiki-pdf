//! 画面から使う入口。開いたPDFを覚えておき、描画のたびに読み直さない。
//!
//! 開いているPDFの管理は、専用の1スレッドで順に行う。重い処理は、その中でページごとに並列に分ける。
//! 描画手順（`PageView`）はPDFから切り離されているので、どのスレッドで何並列に描いてもよい。

use crate::document::{Document, Image, PageInfo, PageView};
use crate::edit::{State, TextEdit};
use crate::links::Entry;
use crate::merge::Item;
use crate::ruler::Lines;
use crate::shrink::Shrunk;
use crate::text_font::TextFont;
use crate::text_run::TextRun;
use crate::{headings, pdf, replace, Result};
use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// 描画手順を残しておく、前後のページ数
const KEEP_PAGES: usize = 40;
/// 同時に覚えておくPDFの数（行き来や結合で読み直さないため）
const KEEP_FILES: usize = 24;

/// 索引作りを続けて行う時間。長くすると、その間は表示の処理が待たされる
const INDEX_SLICE: Duration = Duration::from_millis(6);

type Job = Box<dyn FnOnce(&mut Engine) + Send>;

thread_local! {
    static IS_PDF_THREAD: Cell<bool> = const { Cell::new(false) };
}

/// PDFの処理を専用のスレッドで行い、終わるまで待つ。`f` の中からもう一度呼んではいけない
pub fn run<T: Send + 'static>(f: impl FnOnce(&mut Engine) -> Result<T> + Send + 'static) -> Result<T> {
    static JOBS: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    if on_pdf_thread() {
        return Err("PDFの処理が入れ子になっています".into());
    }
    let jobs = JOBS.get_or_init(|| {
        let (jobs, queue) = mpsc::channel::<Job>();
        thread::spawn(move || {
            IS_PDF_THREAD.set(true);
            let mut engine = Engine::default();
            for job in queue {
                job(&mut engine);
            }
        });
        jobs
    });
    let (done, result) = mpsc::channel();
    jobs.send(Box::new(move |engine| {
        let result = catch_unwind(AssertUnwindSafe(|| f(engine))).unwrap_or_else(|_| {
            // 途中の状態を残さない
            *engine = Engine::default();
            Err("PDFの処理中に問題が起きました".into())
        });
        let _ = done.send(result);
    }))
    .map_err(|_| "PDFの処理を始められません")?;
    result.recv()?
}

pub(crate) fn on_pdf_thread() -> bool {
    IS_PDF_THREAD.get()
}

struct Opened {
    path: PathBuf,
    /// 他のアプリで上書きされたら読み直す
    stamp: (u64, Option<SystemTime>),
    data: Arc<Vec<u8>>,
    doc: Document,
}

#[derive(Default)]
pub struct Engine {
    /// 最後に使ったものが末尾
    opened: Vec<Opened>,
}

impl Engine {
    fn open(&mut self, path: &Path) -> Result<&mut Opened> {
        let meta = std::fs::metadata(path)?;
        let stamp = (meta.len(), meta.modified().ok());
        let kept = self.opened.iter().position(|o| o.path == path).map(|i| self.opened.remove(i));
        let opened = match kept.filter(|o| o.stamp == stamp) {
            Some(opened) => opened,
            None => {
                let data = Arc::new(std::fs::read(path)?);
                let doc = Document::from_bytes(&data)?;
                Opened { path: path.into(), stamp, data, doc }
            }
        };
        if self.opened.len() >= KEEP_FILES {
            self.opened.remove(0);
        }
        self.opened.push(opened);
        Ok(self.opened.last_mut().ok_or("PDFを開けません")?)
    }

    pub fn pages(&mut self, path: &Path) -> Result<Vec<PageInfo>> {
        let doc = &self.open(path)?.doc;
        (0..doc.page_count()?).map(|p| doc.page_info(p)).collect()
    }

    pub fn page_info(&mut self, path: &Path, page: usize) -> Result<PageInfo> {
        self.open(path)?.doc.page_info(page)
    }

    /// `from`ページ目から、短い時間で済む分だけ検索用の文字を取り出す
    pub fn page_texts(&mut self, path: &Path, from: usize) -> Result<Vec<String>> {
        let doc = &self.open(path)?.doc;
        let count = doc.page_count()?;
        let start = Instant::now();
        let mut texts = Vec::new();
        for page in (from..count).step_by(pdf::TEXT_PAGES) {
            texts.extend(doc.page_texts(page..count.min(page + pdf::TEXT_PAGES)));
            if start.elapsed() > INDEX_SLICE {
                break;
            }
        }
        Ok(texts)
    }

    /// `from`ページ目から、短い時間で済む分だけ見出しを探すための行を取り出す
    pub fn rows(&mut self, path: &Path, from: usize) -> Result<Vec<Vec<headings::Row>>> {
        let doc = &self.open(path)?.doc;
        let count = doc.page_count()?;
        let start = Instant::now();
        let mut rows = Vec::new();
        for page in (from..count).step_by(pdf::TEXT_PAGES) {
            rows.extend(doc.rows(page..count.min(page + pdf::TEXT_PAGES)));
            if start.elapsed() > INDEX_SLICE {
                break;
            }
        }
        Ok(rows)
    }

    pub fn outline(&mut self, path: &Path) -> Result<Vec<Entry>> {
        Ok(self.open(path)?.doc.outline())
    }

    /// 文書のプロパティ（題名・作成者など）に書かれた文字
    pub fn properties(&mut self, path: &Path) -> Result<Vec<String>> {
        Ok(self.open(path)?.doc.properties())
    }

    pub fn labels(&mut self, path: &Path) -> Result<Vec<String>> {
        Ok(self.open(path)?.doc.labels())
    }

    /// ページの描画手順。渡した先のスレッドで、好きな倍率・範囲で描ける
    pub fn view(&mut self, path: &Path, page: usize) -> Result<Arc<PageView>> {
        let doc = &mut self.open(path)?.doc;
        let view = doc.view(page)?;
        doc.keep_near(page, KEEP_PAGES);
        Ok(view)
    }

    pub fn render(&mut self, path: &Path, page: usize, dpi: f32) -> Result<Image> {
        self.view(path, page)?.render(dpi_scale(dpi))
    }

    /// ページに元からある文字。`edits`で直した所は、直した時の区切りに合わせる
    pub fn text_runs(&mut self, path: &Path, page: usize, edits: &[TextEdit]) -> Result<Vec<TextRun>> {
        self.open(path)?.doc.text_runs(page, edits)
    }

    /// ページに元からある、長さを測れる線
    pub fn lines(&mut self, path: &Path, page: usize) -> Result<Lines> {
        self.open(path)?.doc.lines(page)
    }

    /// 編集内容を反映した1ページの画像
    pub fn preview(&mut self, path: &Path, state: &State, page: usize, dpi: f32) -> Result<Image> {
        self.preview_view(path, state, page)?.render(dpi_scale(dpi))
    }

    /// 編集内容を反映した1ページの描画手順
    pub fn preview_view(&mut self, path: &Path, state: &State, page: usize) -> Result<Arc<PageView>> {
        let Opened { data, doc, .. } = self.open(path)?;
        doc.preview(data, state, page)
    }

    /// 編集内容を反映した1ページの、検索用の文字
    pub fn edited_text(&mut self, path: &Path, state: Option<&State>, page: usize) -> Result<String> {
        match state {
            Some(state) => self.preview_view(path, state, page)?.text(),
            None => self.open(path)?.doc.page_text(page),
        }
    }

    /// `pages`の中で`query`（`search::normalize`したもの）と一致する文字を置き換えた、書き換えの一覧と、その数。
    /// `only`があれば、各ページのその番号の一致だけ
    pub fn replace(
        &mut self,
        path: &Path,
        state: &State,
        pages: &[usize],
        query: &str,
        to: &str,
        only: Option<usize>,
    ) -> Result<(Vec<TextEdit>, usize)> {
        let (mut edits, mut count) = (state.edits.clone(), 0);
        for &page in pages {
            let area = match only {
                None => None,
                Some(nth) => {
                    let places = self.preview_view(path, state, page)?.find(query)?;
                    let Some(area) = places.get(nth).and_then(|p| p.areas.first()) else { continue };
                    Some(*area)
                }
            };
            let runs = self.text_runs(path, page, &edits)?;
            count += replace::replace(&mut edits, page, &runs, query, to, area)?;
        }
        Ok((edits, count))
    }

    /// 編集内容を反映したPDFを`out`に作る。`compact`なら、画素数の多すぎる画像を縮める
    pub fn export(
        &mut self,
        path: &Path,
        state: &State,
        groups_on: Option<&[String]>,
        out: &Path,
        compact: bool,
    ) -> Result<Shrunk> {
        let lower = |p: &Path| std::path::absolute(p).map(|p| p.to_string_lossy().to_lowercase());
        if lower(out)? == lower(path)? {
            return Err("元のPDFと同じ名前には保存できません".into());
        }
        pdf::export(&self.open(path)?.data, state, groups_on, out, compact)
    }

    /// 編集内容を反映したPDFで`out`を置き換える。`path`と同じでもよい。
    /// 全部できてから入れ替えるので、途中で失敗しても元のPDFは残る。戻せなくなるので、画像は縮めない
    pub fn overwrite(&mut self, path: &Path, state: &State, out: &Path) -> Result<()> {
        pdf::export(&self.open(path)?.data, state, None, out, false).map(drop)
    }

    /// 作業用のPDFを組み立てる。速さを優先して、圧縮や整理はしない
    pub(crate) fn assemble(&mut self, items: &[Item], out: &Path) -> Result<()> {
        pdf::assemble(items, out)
    }

    pub fn merge(&mut self, items: &[Item], out: &Path) -> Result<()> {
        pdf::merge(items, out)
    }
}

/// `edit::Text`で書いたときの、行ごとの幅。大きさ1の時
pub fn text_widths(text: &str) -> Result<Vec<f32>> {
    static FONT: OnceLock<Option<TextFont>> = OnceLock::new();
    let font = FONT.get_or_init(|| TextFont::default_font().ok()).as_ref().ok_or("フォントを読めません")?;
    Ok(text.split('\n').map(|line| font.width(line)).collect())
}

/// 解像度（dpi）を1ptあたりの画素数に直す
fn dpi_scale(dpi: f32) -> f32 {
    dpi.clamp(20.0, 400.0) / 72.0
}

/// 描画・墨消し・追記・保存・読み直しを一通り試し、使っているフォントを返す
pub fn selftest() -> Result<String> {
    run(|_| pdf::selftest())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selftest_passes() {
        selftest().unwrap();
    }

    #[test]
    fn survives_a_panic() {
        assert!(run(|_| -> Result<()> { panic!("試験用") }).is_err());
        assert_eq!(run(|_| Ok(1)).unwrap(), 1);
        assert!(run(|_| run(|_| Ok(()))).is_err());
    }

    #[test]
    fn reopens_changed_files_and_protects_the_source() {
        run(|engine| {
            let dir = std::env::temp_dir().join(format!("itosiki_engine_{}", std::process::id()));
            std::fs::create_dir_all(&dir)?;
            let (path, out) = (dir.join("a.pdf"), dir.join("b.pdf"));
            let image = dir.join("a.png");
            image::RgbImage::new(20, 30).save(&image)?;
            assert_eq!(crate::picture::to_pdf(&image, &dir)?, path);
            assert_eq!(engine.render(&path, 0, 72.0)?.width, 595);
            let one = || Item { path: path.clone(), page: 0, rotate: 0 };
            engine.merge(&[one(), one()], &out)?;
            std::fs::rename(&out, &path)?;
            assert_eq!(engine.pages(&path)?.len(), 2);
            assert!(engine.export(&path, &State::default(), None, &path, false).is_err());
            engine.export(&path, &State::default(), None, &out, false)?;
            assert_eq!(engine.pages(&out)?.len(), 2);
            std::fs::remove_dir_all(&dir)?;
            Ok(())
        })
        .unwrap();
    }
}

/// PDFを作って確かめる試験
#[cfg(test)]
mod pdf_tests {
    use super::*;

    /// 開いているPDFを上書きでき、書けないときは元のPDFが残る
    #[test]
    fn overwrites_the_opened_pdf_or_leaves_it_alone() {
        crate::engine::run(|engine| {
            let dir = std::env::temp_dir().join(format!("itosiki_overwrite_{}", std::process::id()));
            std::fs::create_dir_all(&dir)?;
            let path = dir.join("a.pdf");
            let plain = pdf::plain("/MediaBox[0 0 400 300]", &["BT /F 12 Tf 40 200 Td (No.12) Tj ET"]);
            std::fs::write(&path, &plain)?;
            let mut state = State::default();
            (state.edits, _) = engine.replace(&path, &state, &[0], &crate::search::normalize("No.12"), "X-99", None)?;

            let readonly = |on| {
                let mut p = std::fs::metadata(&path).unwrap().permissions();
                p.set_readonly(on);
                std::fs::set_permissions(&path, p).unwrap();
            };
            if cfg!(windows) {
                readonly(true);
                assert!(engine.overwrite(&path, &state, &path).is_err());
                readonly(false);
                assert_eq!(std::fs::read(&path)?, plain.as_slice());
            }
            engine.overwrite(&path, &state, &path)?;
            assert_eq!(engine.edited_text(&path, None, 0)?.trim(), "X-99");
            assert_eq!(std::fs::read_dir(&dir)?.count(), 1, "余計なファイルが残った");
            std::fs::remove_dir_all(&dir)?;
            Ok(())
        })
        .unwrap();
    }

    /// 全部でも1か所だけでも置き換えられ、もう一度置き換えても重ならず、検索用の文字にも出る
    #[test]
    fn replaces_what_the_search_finds() {
        crate::engine::run(|_| {
            let dir = std::env::temp_dir().join(format!("itosiki_replace_{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("a.pdf");
            let ops = "BT /F 12 Tf 40 200 Td (No.12 and No.12) Tj 0 -40 Td (no.12 end) Tj ET";
            std::fs::write(&path, pdf::plain("/MediaBox[0 0 400 300]", &[ops])).unwrap();

            let mut engine = Engine::default();
            let mut state = State::default();
            let query = crate::search::normalize("NO.12");
            let mut run = |state: &mut State, query: &str, to: &str, only| {
                let (edits, count) = engine.replace(&path, state, &[0], query, to, only).unwrap();
                state.edits = edits;
                (count, engine.edited_text(&path, Some(state), 0).unwrap().trim().to_owned())
            };
            // 2番目だけ
            let (count, text) = run(&mut state, &query, "X", Some(1));
            assert_eq!((count, state.edits.len()), (1, 1));
            assert_eq!(state.edits[0].text, "No.12 and X");
            assert!(text.contains("No.12 and X") && text.contains("no.12 end"), "{text}");
            // 残りの全部。直した行にも重ねて効く
            let (count, text) = run(&mut state, &query, "Y-345", None);
            assert_eq!((count, state.edits.len()), (2, 2));
            assert!(text.contains("Y-345 and X") && text.contains("Y-345 end"), "{text}");
            // 元と同じ文字に戻れば、書き換えの記録も消える
            run(&mut state, "y-345", "no.12", None);
            assert_eq!(state.edits.len(), 1);
            assert_eq!(run(&mut state, "ない文字", "Z", None).0, 0);
            std::fs::remove_dir_all(&dir).unwrap();
            Ok(())
        })
        .unwrap();
    }
}
