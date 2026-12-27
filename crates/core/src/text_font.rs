//! 書き足す文字のフォント。使った文字だけを取り出す。PDFへの埋め込みは、それぞれのエンジンが行う。

use crate::{pdf, font_index::Face, Result};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;
use subsetter::GlyphRemapper;
use ttf_parser::{GlyphId, Tag};

/// 書き足す文字に使うフォント（上から順に、最初にあったもの）
const DEFAULT_FILES: [&str; 4] = ["BIZ-UDGothicR.ttc", "msgothic.ttc", "YuGothR.ttc", "meiryo.ttc"];

pub struct TextFont {
    data: Cow<'static, [u8]>,
    index: u32,
    glyphs: GlyphRemapper,
    /// 埋め込み後の番号 → 文字
    chars: BTreeMap<u16, char>,
}

/// PDFに埋め込む形にしたフォント。長さの単位は、文字の大きさの1000分の1
pub struct Subset {
    pub name: String,
    /// `file`がCFF（違えばTrueType）
    pub cff: bool,
    pub file: Vec<u8>,
    pub bbox: [f32; 4],
    pub italic_angle: f32,
    pub ascent: f32,
    pub descent: f32,
    pub cap_height: f32,
    /// 埋め込み後の番号順
    pub widths: Vec<f32>,
    /// コピーや検索のときに文字へ戻すための表
    pub to_unicode: String,
}

impl TextFont {
    pub fn load(face: &Face) -> Result<Self> {
        Self::new(std::fs::read(&face.path)?.into(), face.index)
    }

    /// 既定のフォント。Windowsのフォントが無ければ内蔵のもの
    pub fn default_font() -> Result<Self> {
        if let Some(font) = default_file().and_then(|path| Self::load(&Face { path, index: 0 }).ok()) {
            return Ok(font);
        }
        Self::new(pdf::builtin_font()?.into(), 0)
    }

    fn new(data: Cow<'static, [u8]>, index: u32) -> Result<Self> {
        ttf_parser::Face::parse(&data, index)?;
        Ok(Self { data, index, glyphs: GlyphRemapper::new(), chars: BTreeMap::new() })
    }

    fn face(&self) -> ttf_parser::Face<'_> {
        ttf_parser::Face::parse(&self.data, self.index).expect("作成時に確認済み")
    }

    /// 全部の文字を持っているか
    pub fn covers(&self, text: &str) -> bool {
        let face = self.face();
        text.chars().all(|c| face.glyph_index(c).is_some())
    }

    /// 大きさ1で書いたときの幅
    pub fn width(&self, text: &str) -> f32 {
        let face = self.face();
        let sum: f32 = text.chars().map(|c| advance(&face, face.glyph_index(c).unwrap_or_default())).sum();
        sum / 1000.0
    }

    /// 使う文字として登録し、埋め込み後の番号（16進）にする
    pub fn encode(&mut self, text: &str) -> String {
        let ids: Vec<_> = {
            let face = self.face();
            text.chars().map(|c| (c, face.glyph_index(c).unwrap_or_default().0)).collect()
        };
        let mut out = String::new();
        for (c, id) in ids {
            let gid = self.glyphs.remap(id);
            if gid != 0 {
                self.chars.entry(gid).or_insert(c);
            }
            let _ = write!(out, "{gid:04X}");
        }
        out
    }

    /// 使った文字だけのフォント
    pub fn subset(&self) -> Result<Subset> {
        let face = self.face();
        let subset = subsetter::subset(&self.data, self.index, &self.glyphs)?;
        // CFF のフォントは CFF の表だけを埋め込む決まり
        let cff = ttf_parser::RawFace::parse(&subset, 0)?.table(Tag::from_bytes(b"CFF ")).map(<[u8]>::to_vec);
        let em = 1000.0 / f32::from(face.units_per_em());
        let b = face.global_bounding_box();
        let ascent = (f32::from(face.ascender()) * em).round();
        Ok(Subset {
            name: self.pdf_name(&face),
            cff: cff.is_some(),
            file: cff.unwrap_or(subset),
            bbox: [b.x_min, b.y_min, b.x_max, b.y_max].map(|v| (f32::from(v) * em).round()),
            italic_angle: face.italic_angle(),
            ascent,
            descent: (f32::from(face.descender()) * em).round(),
            cap_height: face.capital_height().map_or(ascent, |h| (f32::from(h) * em).round()),
            widths: self.glyphs.remapped_gids().map(|g| advance(&face, GlyphId(g)).round()).collect(),
            to_unicode: self.to_unicode(),
        })
    }

    /// 「ABCDEF+名前」。前半は使った文字の組み合わせごとに変える決まり
    fn pdf_name(&self, face: &ttf_parser::Face) -> String {
        let hash = self.glyphs.remapped_gids().fold(5381u64, |h, g| h.wrapping_mul(33) ^ u64::from(g));
        let tag: String = (0..6).map(|i| char::from(b'A' + (hash / 26u64.pow(i) % 26) as u8)).collect();
        let name = face.names().into_iter().filter(|n| n.name_id == 6).find_map(|n| n.to_string());
        let mut name = name.unwrap_or_default();
        name.retain(|c| c.is_ascii_alphanumeric() || c == '-');
        format!("{tag}+{}", if name.is_empty() { "Font" } else { &name })
    }

    fn to_unicode(&self) -> String {
        let mut out = String::from(
            "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
             /CIDSystemInfo <</Registry (Adobe) /Ordering (UCS) /Supplement 0>> def\n\
             /CMapName /Adobe-Identity-UCS def /CMapType 2 def\n\
             1 begincodespacerange <0000> <FFFF> endcodespacerange\n",
        );
        let entries: Vec<_> = self.chars.iter().collect();
        for part in entries.chunks(100) {
            let _ = writeln!(out, "{} beginbfchar", part.len());
            for (gid, c) in part {
                let units: String = c.encode_utf16(&mut [0; 2]).iter().map(|u| format!("{u:04X}")).collect();
                let _ = writeln!(out, "<{gid:04X}> <{units}>");
            }
            out += "endbfchar\n";
        }
        out + "endcmap CMapName currentdict /CMap defineresource pop end end\n"
    }
}

fn default_file() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| r"C:\Windows".into())).join("Fonts");
    DEFAULT_FILES.iter().map(|f| dir.join(f)).find(|p| p.exists())
}

/// 既定のフォントのファイル名（動作確認の表示用）
pub fn default_name() -> String {
    default_file()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "内蔵フォント".into())
}

/// 1000分のいくつかで表した文字幅
fn advance(face: &ttf_parser::Face, glyph: GlyphId) -> f32 {
    f32::from(face.glyph_hor_advance(glyph).unwrap_or(0)) * 1000.0 / f32::from(face.units_per_em())
}
