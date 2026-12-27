//! 保存するときに、画素数の多すぎる画像を縮めた結果。

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shrunk {
    pub images: usize,
    /// 軽くなったバイト数
    pub saved: usize,
}
