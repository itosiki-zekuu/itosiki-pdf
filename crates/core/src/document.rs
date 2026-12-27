//! 開いたPDFとページ。読み込みと描画の中身は`pdf`にある。

pub use crate::pdf::{Document, PageView};
pub use itosiki_engine::Figure;

use crate::Result;
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageInfo {
    /// 見た目どおり（回転後）の大きさ。単位は pt
    pub width: f32,
    pub height: f32,
    pub rotation: i32,
    /// 大きさの1が、紙の上で1/72インチの何倍か
    pub unit: f32,
}

/// 1画素4バイト（BGRA、不透明）の画像。画面にそのまま渡せる並び
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl Image {
    pub fn to_rgb(&self) -> Vec<u8> {
        self.bgra.as_chunks::<4>().0.iter().flat_map(|&[b, g, r, _]| [r, g, b]).collect()
    }

    pub fn to_png(&self) -> Result<Vec<u8>> {
        let mut png = Vec::new();
        PngEncoder::new(&mut png).write_image(&self.to_rgb(), self.width, self.height, ExtendedColorType::Rgb8)?;
        Ok(png)
    }
}
