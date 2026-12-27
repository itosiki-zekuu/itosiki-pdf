//! 保存の速さを、画像を縮めるときと縮めないときで比べる:
//! cargo run --release -p itosiki-core --example bench_save -- 取説.pdf

use itosiki_core::{edit::State, engine, Result};
use std::time::Instant;

fn main() -> Result<()> {
    let path = std::path::PathBuf::from(std::env::args_os().nth(1).ok_or("PDFを指定してください")?);
    let out = std::env::temp_dir().join(format!("bench_save_{}.pdf", std::process::id()));
    engine::run(move |engine| {
        engine.pages(&path)?;
        for compact in [false, true] {
            let mut ms = Vec::new();
            let mut shrunk = Default::default();
            for _ in 0..3 {
                let start = Instant::now();
                shrunk = engine.export(&path, &State::default(), None, &out, compact)?;
                ms.push(start.elapsed().as_millis());
            }
            ms.sort();
            let size = std::fs::metadata(&out)?.len() / 1024;
            println!("縮める={compact}: {} ms、{size} KB、画像 {} 枚", ms[1], shrunk.images);
        }
        std::fs::remove_file(&out)?;
        Ok(())
    })
}
