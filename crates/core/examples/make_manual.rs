//! 速さを測るための、取説に似せたPDFを作る: cargo run --release -p itosiki-core --example make_manual -- 1000 取説.pdf

use itosiki_core::edit::{State, Text};
use itosiki_core::{engine, Result};

const WORDS: [&str; 12] = [
    "電源を入れる前に", "配線を確認してください。", "異常停止の解除", "パラメータ設定", "通信エラー", "サーボアンプ", "原点復帰",
    "入出力ユニット", "ﾗﾀﾞｰ図の編集", "モジュール型名 FX5U-32MT/ES", "保守部品の交換", "タイマ T0 K100",
];

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let pages: usize = args.next().ok_or("ページ数を指定してください")?.parse()?;
    let out = std::path::PathBuf::from(args.next().ok_or("保存先を指定してください")?);
    engine::run(move |engine| {
        let mut state = State::default();
        for page in 0..pages {
            for line in 0..36 {
                let mut text = if line == 0 { format!("第{}章 E{:04}", page / 20 + 1, page) } else { String::new() };
                for k in 0..5 {
                    text += WORDS[(page * 7 + line * 5 + k * (page % 5 + 1)) % WORDS.len()];
                }
                let (x, y) = (40.0, 40.0 + line as f32 * 21.0);
                state.texts.push(Text { page, x, y, text, size: 9.0, color: None, bg: false });
            }
        }
        let blank = out.with_extension("blank.pdf");
        std::fs::write(&blank, empty(pages))?;
        engine.export(&blank, &state, None, &out, false)?;
        Ok(std::fs::remove_file(&blank)?)
    })
}

/// A4の白いページだけのPDF
fn empty(pages: usize) -> String {
    let kids: String = (0..pages).map(|i| format!("{} 0 R ", i + 3)).collect();
    let mut objects = vec!["<</Type/Catalog/Pages 2 0 R>>".to_owned(), format!("<</Type/Pages/Count {pages}/Kids[{kids}]>>")];
    objects.resize(pages + 2, "<</Type/Page/Parent 2 0 R/MediaBox[0 0 595 842]>>".to_owned());
    let mut out = "%PDF-1.7\n".to_owned();
    let mut table = "0000000000 65535 f \n".to_owned();
    for (i, body) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", out.len());
        out += &format!("{} 0 obj\n{body}\nendobj\n", i + 1);
    }
    let (at, count) = (out.len(), objects.len() + 1);
    out + &format!("xref\n0 {count}\n{table}trailer\n<</Size {count}/Root 1 0 R>>\nstartxref\n{at}\n%%EOF\n")
}
