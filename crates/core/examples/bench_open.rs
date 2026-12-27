//! 大きいPDFを開く速さと検索の速さを測る: cargo run --release -p itosiki-core --example bench_open -- 取説.pdf 検索語

use itosiki_core::book::{Book, Card};
use itosiki_core::search::{normalize, Index};
use itosiki_core::{engine, workfile, Result};
use std::path::PathBuf;
use std::time::Instant;

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let path = PathBuf::from(args.next().ok_or("PDFを指定してください")?);
    let query = args.next().map_or_else(|| "説明".into(), |q| q.to_string_lossy().into_owned());
    let mut start = Instant::now();
    let mut lap = |what: &str| {
        println!("{what} {:.2} ms", start.elapsed().as_secs_f64() * 1000.);
        start = Instant::now();
    };

    let at = path.clone();
    let pages = engine::run(move |e| e.pages(&at))?.len();
    lap(&format!("開いて全{pages}ページの大きさを調べる"));
    let at = path.clone();
    let view = engine::run(move |e| e.view(&at, pages / 2))?;
    view.render(1.3)?;
    lap("中ほどのページを出す");

    let mut index = Index::default();
    while index.page_count() < pages {
        let (at, from) = (path.clone(), index.page_count());
        engine::run(move |e| e.page_texts(&at, from))?.into_iter().for_each(|t| index.push(t));
    }
    lap("索引を作る（初回だけ）");
    index.save(&path)?;
    lap("索引を残す");
    let index = Index::load(&path).ok_or("索引を読めません")?;
    lap("索引を読む（2回目から）");
    let found = index.search(&normalize(&query), 300);
    lap(&format!("「{query}」を探す（{}件）", found.spots.len()));
    let marks = view.find(&normalize(&query))?.len();
    lap(&format!("ページの中の場所を調べる（{marks}件）"));

    let cards: Vec<_> = (0..pages).rev().map(|p| Card { id: p as u64, path: path.clone(), page: p, rotate: 0 }).collect();
    engine::run(move |e| {
        let dir = Book::work_dir();
        let mut book = Book::new(dir.clone(), PathBuf::new(), Vec::new());
        let result = book.arrange(e, &path, &workfile::default_state(), cards);
        itosiki_core::book::discard(&dir);
        result
    })?;
    lap("全ページを逆順に並べ替える");
    Ok(())
}
