//! 描画の速さを測る: cargo run --release -p itosiki-core --example bench -- 図面.pdf

use itosiki_core::{document::Document, engine, Result};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

fn median(mut f: impl FnMut() -> Result<()>) -> Result<f64> {
    let mut ms = Vec::new();
    for _ in 0..5 {
        let t = Instant::now();
        f()?;
        ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    ms.sort_by(f64::total_cmp);
    Ok(ms[2])
}

fn open(path: &Path) -> Result<Document> {
    Document::from_bytes(&Arc::new(std::fs::read(path)?))
}

fn main() -> Result<()> {
    let path = std::env::args_os().nth(1).ok_or("PDFを指定してください")?;
    let path = std::path::PathBuf::from(path);
    let view = engine::run(move |_| {
        println!("開いて描画手順を作る {:.0} ms", median(|| open(&path)?.view(0).map(drop))?);
        open(&path)?.view(0)
    })?;
    for dpi in [60.0, 150.0, 300.0] {
        let one = view.render_with(dpi / 72.0, 1)?;
        print!("{dpi} dpi:");
        for threads in [1, 2, 4, 6, 8] {
            let ms = median(|| view.render_with(dpi / 72.0, threads).map(drop))?;
            let many = view.render_with(dpi / 72.0, threads)?;
            let diff = one.bgra.iter().zip(&many.bgra).filter(|(a, b)| a != b).count();
            print!("  {threads}並列 {ms:.0} ms(差{diff})");
        }
        println!();
    }
    Ok(())
}
