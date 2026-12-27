//! ほかのPDFソフトと比べるための計測。引数は下のとおり。
//! bench_compare draw <倍率> <回数> <PDF>...    … 開いて1ページ目を描く時間と、もう一度描く時間
//! bench_compare merge <回数> <PDF> <出力>      … 同じPDFを2つつないで保存する時間
//! 結果は1回ごとに JSON の1行で出す

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use itosiki_core::{document::Document, engine, merge::Item, Result};

fn ms(from: Instant) -> f64 {
    from.elapsed().as_secs_f64() * 1000.
}

fn draw(path: &Path, scale: f32, threads: usize) -> Result<(f64, f64)> {
    let start = Instant::now();
    let mut doc = Document::from_bytes(&Arc::new(std::fs::read(path)?))?;
    let view = doc.view(0)?;
    view.render_with(scale, threads)?;
    let first = ms(start);
    let start = Instant::now();
    view.render_with(scale, threads)?;
    Ok((first, ms(start)))
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["draw", scale, count, ref pdfs @ ..] => {
            let (scale, count): (f32, usize) = (scale.parse()?, count.parse()?);
            for pdf in pdfs {
                for threads in [1, 6] {
                    for _ in 0..count {
                        let path = PathBuf::from(pdf);
                        let (first, again) = engine::run(move |_| draw(&path, scale, threads))?;
                        println!("{{\"pdf\":{pdf:?},\"tool\":\"itosiki{threads}\",\"first\":{first:.3},\"again\":{again:.3}}}");
                    }
                }
            }
        }
        ["merge", count, pdf, out] => {
            for _ in 0..count.parse::<usize>()? {
                let (path, to) = (PathBuf::from(pdf), PathBuf::from(out));
                let start = Instant::now();
                engine::run(move |e| {
                    let pages = e.pages(&path)?.len();
                    let items: Vec<_> = (0..pages * 2).map(|i| Item { path: path.clone(), page: i % pages, rotate: 0 }).collect();
                    e.merge(&items, &to)
                })?;
                println!("{{\"pdf\":{pdf:?},\"tool\":\"itosiki\",\"merge\":{:.3}}}", ms(start));
            }
        }
        _ => return Err("使い方はファイルの先頭にあります".into()),
    }
    Ok(())
}
