//! マクロを、選んだPDFの全部に動かす。作るのは全部が終わってからで、元のPDFには触れない。

use crate::macros::{CHECK, FILE, Outcome, Row, Runner};
use crate::tools::Temp;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use itosiki_core::Result;
use itosiki_core::sheet::xlsx;
use itosiki_core::table::Cell;
use itosiki_core::workfile::{same_path, stem};

/// 1つのPDF（まとめて扱うマクロなら、全部のPDF）の結果。後ろに、Excelの一覧の結果が付く
#[derive(Default, Debug)]
pub struct Report {
    pub source: String,
    /// 保存した（試すだけのときは、保存するはずの）名前
    pub saved: Vec<String>,
    pub notes: Vec<String>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
    /// Excelの一覧の中身。1行目が見出し。PDFの結果では空
    pub table: Vec<Vec<String>>,
}

impl Report {
    pub fn is_list(&self) -> bool {
        !self.table.is_empty()
    }

    pub fn to_json(&self) -> Value {
        let mut value = json!({ "source": self.source, "saved": self.saved, "notes": self.notes, "warnings": self.warnings, "error": self.error });
        if self.is_list() {
            value["table"] = json!(self.table);
        }
        value
    }

    /// 人が確かめる理由
    fn reason(&self) -> String {
        self.error.clone().unwrap_or_else(|| self.warnings.join(" / "))
    }
}

/// できたPDFの置き場所。無ければ、試すだけで何も残さない
pub struct Out {
    pub dir: PathBuf,
    pub overwrite: bool,
}

/// 指定されたフォルダーとPDFから、対象のPDFを集める。フォルダーごとに、名前の数字は大きさの順
pub fn collect(inputs: &[PathBuf], deep: bool, out: Option<&Path>) -> Result<Vec<PathBuf>> {
    let real = |p: &Path| p.canonicalize().map_err(|e| format!("開けません: {}: {e}", p.display()));
    let out = out.and_then(|o| o.canonicalize().ok());
    let mut files = Vec::new();
    for input in inputs {
        let path = real(input)?;
        if !path.is_dir() {
            if !is_pdf(&path) {
                return Err(format!("PDFではありません: {}", input.display()).into());
            }
            files.push(std::path::absolute(input)?);
            continue;
        }
        if out.as_ref().is_some_and(|o| same_path(o, &path)) {
            return Err("保存先は、元のPDFと別のフォルダーにしてください".into());
        }
        let mut found = Vec::new();
        let mut folders = vec![std::path::absolute(input)?];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder)? {
                let entry = entry?;
                let (kind, path) = (entry.file_type()?, entry.path());
                // 前にできたPDFを、もう一度の対象にしない
                let made = || out.as_ref().is_some_and(|o| path.canonicalize().is_ok_and(|p| same_path(o, &p)));
                if kind.is_dir() && deep && !made() {
                    folders.push(path);
                } else if kind.is_file() && is_pdf(&path) {
                    found.push(path);
                }
            }
        }
        found.sort_by_cached_key(|p| natural(&p.to_string_lossy()));
        files.extend(found);
    }
    let mut seen = std::collections::HashSet::new();
    files.retain(|f| seen.insert(f.canonicalize().unwrap_or_else(|_| f.clone())));
    if files.is_empty() {
        return Err("PDFがありません".into());
    }
    Ok(files)
}

fn is_pdf(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

/// 並べるための形。数字は桁数を先に比べて、2を10より前にする
fn natural(name: &str) -> Vec<(usize, String)> {
    let name: Vec<char> = name.to_lowercase().chars().collect();
    let parts = name.chunk_by(|a, b| a.is_ascii_digit() == b.is_ascii_digit());
    parts
        .map(|part| {
            let text: String = part.iter().collect();
            if !part[0].is_ascii_digit() {
                return (usize::MAX, text);
            }
            let digits = text.trim_start_matches('0');
            (digits.len(), digits.to_owned())
        })
        .collect()
}

/// `step`には、終わった数と全部の数が渡る。`false`を返すと、残りをやめて何も置かない
pub fn run(script: &str, files: &[PathBuf], out: Option<&Out>, step: &(dyn Fn(usize, usize) -> bool + Sync)) -> Result<Vec<Report>> {
    let whole = Runner::new(script)?.whole();
    let jobs: Vec<&[PathBuf]> = if whole { vec![files] } else { files.chunks(1).collect() };
    let (next, finished) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let results = Mutex::new(BTreeMap::new());
    let stop = AtomicBool::new(false);
    let work = || {
        let mut runner = None;
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(job) = jobs.get(at).filter(|_| !stop.load(Ordering::Relaxed)) else { break };
            let done = catch_unwind(AssertUnwindSafe(|| {
                let runner = match &mut runner {
                    Some(runner) => runner,
                    empty => empty.insert(Runner::new(script)?),
                };
                runner.run(job)
            }));
            let done = done.unwrap_or_else(|_| {
                // 途中の状態を残さない
                runner = None;
                Err("処理中に問題が起きました".into())
            });
            results.lock().unwrap_or_else(|e| e.into_inner()).insert(at, done);
            if !step(finished.fetch_add(1, Ordering::Relaxed) + 1, jobs.len()) {
                stop.store(true, Ordering::Relaxed);
            }
        }
    };
    let threads = thread::available_parallelism().map_or(1, usize::from).min(jobs.len());
    thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(work);
        }
    });
    if stop.into_inner() {
        return Err("やめました。何も保存していません".into());
    }
    let results = results.into_inner().unwrap_or_else(|e| e.into_inner()).into_values().collect();
    finish(&jobs, results, files, out)
}

/// 名前の重なりを確かめてから、入力の順に置いていく
fn finish(jobs: &[&[PathBuf]], results: Vec<Result<Outcome>>, files: &[PathBuf], out: Option<&Out>) -> Result<Vec<Report>> {
    let mut results = results;
    let rows: Vec<Vec<Row>> = results.iter_mut().map(|r| r.as_mut().map_or(Vec::new(), |done| std::mem::take(&mut done.rows))).collect();
    if let Some(out) = out.filter(|o| !o.overwrite) {
        // PDFだけ置いて一覧が無い、という半端な形にしない
        if let Some(row) = rows.iter().flatten().find(|r| out.dir.join(&r.list).exists()) {
            return Err(format!("すでにあります: {}。何も保存していません", row.list).into());
        }
    }
    let mut wanted: HashMap<String, usize> = HashMap::new();
    for done in results.iter().flatten().filter(|d| d.error.is_none()) {
        for (name, _) in &done.saved {
            *wanted.entry(name.to_lowercase()).or_default() += 1;
        }
    }
    let name = |job: &[PathBuf]| match job {
        [one] => one.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        many => format!("{}個のPDF", many.len()),
    };
    let place = |(job, done): (&&[PathBuf], Result<Outcome>)| {
        let source = name(job);
        let done = match done {
            Ok(done) => done,
            Err(e) => return Report { source, error: Some(e.to_string()), ..Report::default() },
        };
        let mut report = Report { source, notes: done.notes, warnings: done.warnings, error: done.error, ..Report::default() };
        if report.error.is_some() {
            return report;
        }
        if let Some((name, _)) = done.saved.iter().find(|(n, _)| wanted[&n.to_lowercase()] > 1) {
            report.error = Some(format!("「{name}」という名前が、ほかと重なっています"));
            return report;
        }
        match out.map_or(Ok(()), |out| put(&done.saved, files, out)) {
            Ok(()) => report.saved = done.saved.into_iter().map(|(name, _)| name).collect(),
            Err(e) => report.error = Some(e.to_string()),
        }
        report
    };
    let mut reports: Vec<_> = jobs.iter().zip(results).map(place).collect();
    if reports.iter().any(|r| r.error.is_none()) {
        let lists = lists(jobs, &reports, rows).into_iter().map(|(name, table)| list(name, table, files, out));
        let lists: Vec<_> = lists.collect();
        reports.extend(lists);
    }
    Ok(reports)
}

/// 行を、一覧の名前ごとに1つの表へまとめる。確かめる物のあるPDFは、行が無くても載せる
fn lists(jobs: &[&[PathBuf]], reports: &[Report], rows: Vec<Vec<Row>>) -> Vec<(String, Vec<Vec<String>>)> {
    struct List {
        name: String,
        heads: Vec<String>,
        /// ファイル、見出しの順の値、要確認
        rows: Vec<(String, Vec<String>, String)>,
    }
    let mut lists: Vec<List> = Vec::new();
    let mut at = HashMap::new();
    for row in rows.iter().flatten() {
        let i = *at.entry(row.list.to_lowercase()).or_insert_with(|| {
            lists.push(List { name: row.list.clone(), heads: Vec::new(), rows: Vec::new() });
            lists.len() - 1
        });
        for (head, _) in &row.cells {
            if !lists[i].heads.contains(head) {
                lists[i].heads.push(head.clone());
            }
        }
    }
    for ((job, report), rows) in jobs.iter().zip(reports).zip(rows) {
        // まとめて扱うマクロの理由は、どの行の物か分からない
        let one = if let [one] = job { Some(one) } else { None };
        let reason = one.map(|_| report.reason()).unwrap_or_default();
        if let Some(one) = one.filter(|_| rows.is_empty() && !reason.is_empty()) {
            lists.iter_mut().for_each(|l| l.rows.push((stem(one), Vec::new(), reason.clone())));
        }
        for mut row in rows {
            let list = &mut lists[at[&row.list.to_lowercase()]];
            let value = |head: &String| row.cells.iter_mut().find(|(h, _)| h == head).map(|(_, v)| std::mem::take(v)).unwrap_or_default();
            let values = list.heads.iter().map(value).collect();
            list.rows.push((row.file, values, reason.clone()));
        }
    }
    let table = |list: List| {
        let check = list.rows.iter().any(|(_, _, reason)| !reason.is_empty());
        let wide = list.heads.len();
        let line = |file: String, mut values: Vec<String>, last: String| {
            values.resize(wide, String::new());
            values.insert(0, file);
            values.extend(check.then_some(last));
            values
        };
        let head = line(FILE.into(), list.heads, CHECK.into());
        let rows = list.rows.into_iter().map(|(file, values, reason)| line(file, values, reason));
        (list.name, std::iter::once(head).chain(rows).collect())
    };
    lists.into_iter().map(table).collect()
}

/// 一覧を1つ、Excelのファイルにして置く
fn list(name: String, table: Vec<Vec<String>>, files: &[PathBuf], out: Option<&Out>) -> Report {
    let mut report = Report { source: "Excelの一覧".into(), notes: vec![format!("{}行", table.len() - 1)], ..Report::default() };
    let make = |out: Option<&Out>| -> Result<()> {
        let cells = table.iter().enumerate().flat_map(|(row, line)| {
            line.iter().enumerate().filter(|(_, text)| !text.is_empty()).map(move |(column, text)| Cell { row, column, rows: 1, columns: 1, text: text.clone() })
        });
        let data = xlsx(&stem(Path::new(&name)), &cells.collect::<Vec<_>>(), (table.len(), table[0].len()))?;
        let Some(out) = out else { return Ok(()) };
        let temp = Temp::new();
        std::fs::create_dir_all(&temp.0)?;
        let made = temp.0.join("list.xlsx");
        std::fs::write(&made, data)?;
        put(&[(name.clone(), made)], files, out)
    };
    match make(out) {
        Ok(()) => report.saved.push(name),
        Err(e) => report.error = Some(format!("{name} を作れません。Excelで開いていれば、閉じてからもう一度行ってください: {e}")),
    }
    report.table = table;
    report
}

/// 全部置けると分かってから置く
fn put(saved: &[(String, PathBuf)], files: &[PathBuf], out: &Out) -> Result<()> {
    let real = |p: &Path| p.canonicalize().ok();
    let root = real(&out.dir).ok_or("保存先のフォルダーがありません")?;
    let mut targets = Vec::new();
    for (name, made) in saved {
        let target = root.join(name);
        if let Some(there) = real(&target) {
            if files.iter().filter_map(|f| real(f)).any(|f| same_path(&f, &there)) {
                return Err(format!("元のPDFと同じ場所には保存できません: {name}").into());
            }
            if !out.overwrite {
                return Err(format!("すでにあります: {name}").into());
            }
        }
        targets.push((target, made));
    }
    for (target, made) in targets {
        let folder = target.parent().ok_or("保存先のフォルダーがありません")?;
        std::fs::create_dir_all(folder)?;
        // 途中のリンクで、保存先の外へ出ないように
        if !real(folder).is_some_and(|f| f.starts_with(&root)) {
            return Err(format!("保存先の外になります: {}", target.display()).into());
        }
        let half = target.with_extension("pdf.part");
        let placed = std::fs::copy(made, &half).and_then(|_| std::fs::rename(&half, &target));
        placed.inspect_err(|_| drop(std::fs::remove_file(&half)))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::tests::sample;

    #[test]
    fn numbers_go_by_size() {
        let mut names = ["図10.pdf", "図2.pdf", "図002b.pdf", "図1.pdf", "A.pdf"];
        names.sort_by_cached_key(|n| natural(n));
        assert_eq!(names, ["A.pdf", "図1.pdf", "図2.pdf", "図002b.pdf", "図10.pdf"]);
    }

    #[test]
    fn runs_over_a_folder_and_leaves_the_originals() {
        let (dir, pdf) = sample("batch");
        let (from, to) = (dir.0.join("元の物"), dir.0.join("できた物"));
        std::fs::create_dir_all(from.join("中")).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        for name in ["2.pdf", "10.pdf", "中/3.pdf"] {
            std::fs::copy(&pdf, from.join(name)).unwrap();
        }
        std::fs::write(from.join("壊れ.pdf"), "PDFではない").unwrap();
        let original = std::fs::read(&pdf).unwrap();

        let inputs = [from.clone()];
        assert!(collect(&inputs, false, Some(&from)).is_err());
        assert_eq!(collect(&inputs, true, None).unwrap().len(), 4);
        let files = collect(&inputs, false, Some(&to)).unwrap();
        let out = |overwrite| Out { dir: to.clone(), overwrite };
        let script = "pdf.keep(1); pdf.save(`整理/${pdf.name}`);";
        let go = |script: &str, out: Option<&Out>| run(script, &files, out, &|_, _| true).unwrap();

        let tried = go(script, None);
        assert_eq!(tried[0].saved, ["整理/2.pdf"]);
        assert_eq!(std::fs::read_dir(&to).unwrap().count(), 0);

        let done = go(script, Some(&out(false)));
        let sources: Vec<_> = done.iter().map(|r| (r.source.as_str(), r.error.is_some())).collect();
        assert_eq!(sources, [("2.pdf", false), ("10.pdf", false), ("壊れ.pdf", true)]);
        assert!(to.join("整理/10.pdf").is_file());
        assert_eq!(std::fs::read(from.join("2.pdf")).unwrap(), original);

        assert!(go(script, Some(&out(false)))[0].error.as_ref().unwrap().contains("すでにあります"));
        assert_eq!(go(script, Some(&out(true)))[0].error, None);
        assert!(run(script, &files, Some(&out(true)), &|_, _| false).unwrap_err().to_string().contains("やめました"));
        // 同じ名前になる物は、どちらも作らない
        let same = go("pdf.save(\"同じ\")", Some(&out(false)));
        assert!(same[..2].iter().all(|r| r.error.as_ref().unwrap().contains("重なって")));
        assert!(!to.join("同じ.pdf").exists());
        // 途中でやめたファイルは、先に保存した分も残さない
        go("pdf.save(\"先\" + pdf.name); throw \"だめ\"", Some(&out(false)));
        assert!(!to.join("先2.pdf").exists());
    }

    #[test]
    fn gathers_rows_into_one_list() {
        let (dir, pdf) = sample("batch-list");
        let (from, to) = (dir.0.join("元の物"), dir.0.join("できた物"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&to).unwrap();
        for name in ["10.pdf", "2.pdf", "3.pdf", "4.pdf"] {
            std::fs::copy(&pdf, from.join(name)).unwrap();
        }
        std::fs::write(from.join("壊れ.pdf"), "PDFではない").unwrap();
        let files = collect(&[from], false, Some(&to)).unwrap();
        let out = |overwrite| Out { dir: to.clone(), overwrite };
        let go = |script: &str, out: Option<&Out>| run(script, &files, out, &|_, _| true);
        let script = r#"
            if pdf.name == "3" { warn("薄い"); }
            if pdf.name == "10" { pdf.row("表/一覧", ["追加", "図番"], ["あ", "010"]); } else { pdf.row("表/一覧", ["図番"], [pdf.pages]); }
            if pdf.name == "4" { throw "だめ"; }
            pdf.save(pdf.name);"#;

        let tried = go(script, None).unwrap();
        assert_eq!(std::fs::read_dir(&to).unwrap().count(), 0);
        assert_eq!((tried.len(), tried[..5].iter().any(Report::is_list)), (6, false));
        let list = &tried[5];
        assert_eq!((&list.saved[..], &list.notes[..]), (&["表/一覧.xlsx".to_owned()][..], &["5行".to_owned()][..]));
        assert_eq!(list.table[..4], [["ファイル", "図番", "追加", "要確認"], ["2", "2", "", ""], ["3", "2", "", "薄い"], ["4", "2", "", "4行目: だめ"]].map(|l| l.map(String::from).to_vec()));
        assert_eq!(list.table[4][..3], ["10", "010", "あ"].map(String::from));
        assert!(list.table[5][0] == "壊れ" && !list.table[5][3].is_empty());

        let done = go(script, Some(&out(false))).unwrap();
        assert!(done[5].error.is_none() && std::fs::read(to.join("表/一覧.xlsx")).unwrap().starts_with(b"PK"));
        // 一覧がもうあれば、PDFも置かない
        std::fs::remove_file(to.join("2.pdf")).unwrap();
        assert!(go(script, Some(&out(false))).unwrap_err().to_string().contains("すでにあります: 表/一覧.xlsx"));
        assert!(!to.join("2.pdf").exists());
        assert_eq!(go(script, Some(&out(true))).unwrap()[5].error, None);

        // 確かめる物が無ければ、その列も無い。まとめて扱うマクロでも同じに書ける
        let whole = go(r#"fn main(files) { for one in files { if one.name != "壊れ" { one.row("全部", ["数"], [one.pages]); } } }"#, None).unwrap();
        assert_eq!((whole.len(), whole[1].table.len(), &whole[1].table[1][..]), (2, 5, &["2".to_owned(), "2".to_owned()][..]));
        // 全部できなければ、一覧も作らない
        assert_eq!(go(r#"pdf.row("一覧", ["数"], [1]); throw "だめ""#, None).unwrap().len(), 5);
    }
}
