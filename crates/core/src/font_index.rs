//! PCに入っているフォントを名前で探す。
//!
//! フォントファイルは「名前の表(name テーブル)」だけを読むので、全部読み込むより速い。

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

/// 見つからなかったときの代わり（上から順に、インストールされている最初のもの）
const FALLBACK_SERIF: [&str; 6] =
    ["BIZ UDMincho Medium", "BIZ UD明朝 Medium", "Yu Mincho", "游明朝", "MS Mincho", "ＭＳ 明朝"];
const FALLBACK_SANS: [&str; 8] = [
    "BIZ UDGothic",
    "BIZ UDゴシック",
    "Yu Gothic",
    "游ゴシック",
    "Meiryo",
    "メイリオ",
    "MS Gothic",
    "ＭＳ ゴシック",
];
/// 欧文の代わり。PDFの標準書体（Helveticaなど）は、同じ名前の物がPCに無いことが多い
const LATIN_SERIF: [&str; 3] = ["Times New Roman", "Liberation Serif", "Georgia"];
const LATIN_SANS: [&str; 4] = ["Arial", "Liberation Sans", "Segoe UI", "Calibri"];
const LATIN_MONO: [&str; 3] = ["Courier New", "Liberation Mono", "Consolas"];
/// 長い語を先に並べる（"bolditalic" を "italic" として外さないため）
const STYLE_WORDS: [&str; 9] =
    ["bolditalic", "boldoblique", "italic", "oblique", "bold", "regular", "roman", "normal", "medium"];
/// 壊れたファイルで巨大なメモリを確保しないための上限
const MAX_NAME_TABLE: u64 = 4 << 20;
const MAX_FACES: u32 = 256;

/// フォントファイルと、その中の何番目の書体か
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Face {
    pub path: PathBuf,
    pub index: u32,
}

#[derive(Default)]
pub struct FontIndex {
    faces: HashMap<String, Face>,
}

impl FontIndex {
    /// Windows の全ユーザー用・個人用のフォントフォルダから作る
    pub fn system() -> Self {
        let windir = std::env::var_os("WINDIR").unwrap_or_else(|| r"C:\Windows".into());
        let mut dirs = vec![PathBuf::from(windir).join("Fonts")];
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(PathBuf::from(local).join("Microsoft").join("Windows").join("Fonts"));
        }
        Self::from_dirs(&dirs)
    }

    /// 同じ名前は先に見つけたものを使う。読めないファイルは飛ばす。
    pub fn from_dirs(dirs: &[PathBuf]) -> Self {
        let mut index = Self::default();
        for dir in dirs {
            let Ok(entries) = std::fs::read_dir(dir) else { continue };
            let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).filter(|p| is_font(p)).collect();
            paths.sort();
            for path in paths {
                for (i, names) in read_faces(&path).unwrap_or_default() {
                    for key in names.keys() {
                        index.faces.entry(key).or_insert_with(|| Face { path: path.clone(), index: i });
                    }
                }
            }
        }
        index
    }

    /// PDFのフォント名（「ABCDEF+」付きでも可）と同じフォントを探す
    pub fn find(&self, name: &str, bold: bool, italic: bool) -> Option<&Face> {
        candidates(name, bold, italic).iter().find_map(|c| self.faces.get(c))
    }

    /// 明朝/ゴシックを合わせた代用
    pub fn fallback(&self, serif: bool) -> Option<&Face> {
        let names: &[&str] = if serif { &FALLBACK_SERIF } else { &FALLBACK_SANS };
        names.iter().find_map(|n| self.faces.get(&normalize(n)))
    }

    /// 欧文の代用。名前から等幅か、太字・斜体かも見る
    pub fn latin(&self, name: &str, serif: bool, bold: bool, italic: bool) -> Option<&Face> {
        let name = normalize(name);
        let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
        let names: &[&str] = if has(&["courier", "mono", "consolas", "typewriter"]) {
            &LATIN_MONO
        } else if serif {
            &LATIN_SERIF
        } else {
            &LATIN_SANS
        };
        let (bold, italic) = (bold || has(&["bold", "black", "heavy"]), italic || has(&["italic", "oblique"]));
        names.iter().find_map(|n| self.find(n, bold, italic))
    }
}

/// PDFの中のフォント名を文字列に（Shift_JIS のまま入っていることがある）
pub fn decode_name(raw: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(raw) {
        return s.to_string();
    }
    match encoding_rs::SHIFT_JIS.decode_without_bom_handling_and_without_replacement(raw) {
        Some(s) => s.into_owned(),
        None => raw.iter().map(|&b| b as char).collect(),
    }
}

fn is_font(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["ttf", "ttc", "otf", "otc"].contains(&e.to_ascii_lowercase().as_str()))
}

/// 名前を比べやすい形に: 全角→半角、小文字、空白・記号を除く
fn normalize(s: &str) -> String {
    s.nfkc().flat_map(char::to_lowercase).filter(|c| !" -_,.'\u{3000}".contains(*c)).collect()
}

fn strip_suffix(n: &str) -> &str {
    ["psmt", "mt", "ps"]
        .iter()
        .find_map(|suf| n.strip_suffix(suf).filter(|rest| rest.chars().count() > 2))
        .unwrap_or(n)
}

/// 要求された名前から、探す候補を順に作る
fn candidates(name: &str, bold: bool, italic: bool) -> Vec<String> {
    let name = match name.split_once('+') {
        Some((tag, rest)) if tag.chars().count() < 8 => rest,
        _ => name,
    };
    let base = normalize(name);
    let style = match (bold, italic) {
        (true, true) => "bolditalic",
        (true, false) => "bold",
        (false, true) => "italic",
        (false, false) => "",
    };
    // 「Arial,Bold」のような書き方 → 名前と太さに分ける
    let plain =
        STYLE_WORDS.iter().find_map(|w| base.strip_suffix(w).filter(|r| !r.is_empty())).unwrap_or(&base).to_string();
    let mut out = vec![format!("{base}{style}"), base.clone(), strip_suffix(&base).to_string()];
    if plain != base {
        out.push(format!("{plain}{style}"));
        out.push(plain);
    }
    out.retain(|c| !c.is_empty());
    out
}

/// 1つの書体の名前（name テーブルの番号別）
#[derive(Default)]
struct Names {
    family: Vec<String>,
    subfamily: Vec<String>,
    full: Vec<String>,
    postscript: Vec<String>,
}

impl Names {
    fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.full.iter().map(|n| normalize(n)).collect();
        for ps in &self.postscript {
            let n = normalize(ps);
            keys.push(strip_suffix(&n).to_string());
            keys.push(n);
        }
        for family in &self.family {
            for sub in &self.subfamily {
                let (family, sub) = (normalize(family), normalize(sub));
                let regular = ["regular", "normal", "roman", "標準", ""].contains(&sub.as_str());
                keys.push(if regular { family } else { family + &sub });
            }
        }
        keys.retain(|k| !k.is_empty());
        keys
    }
}

fn be16(d: &[u8], at: usize) -> Option<usize> {
    d.get(at..at + 2).map(|b| u16::from_be_bytes([b[0], b[1]]) as usize)
}

fn be32(d: &[u8], at: usize) -> Option<u32> {
    d.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_at(f: &mut File, at: u64, len: u64) -> io::Result<Vec<u8>> {
    f.seek(SeekFrom::Start(at))?;
    let mut buf = Vec::new();
    f.take(len).read_to_end(&mut buf)?;
    Ok(buf)
}

fn read_faces(path: &Path) -> io::Result<Vec<(u32, Names)>> {
    let mut f = File::open(path)?;
    let head = read_at(&mut f, 0, 12)?;
    let offsets: Vec<u32> = if head.starts_with(b"ttcf") {
        let n = be32(&head, 8).unwrap_or(0).min(MAX_FACES);
        let table = read_at(&mut f, 12, 4 * n as u64)?;
        (0..n as usize).map_while(|i| be32(&table, 4 * i)).collect()
    } else {
        vec![0]
    };
    let mut out = Vec::new();
    for (i, off) in offsets.into_iter().enumerate() {
        if let Some(names) = read_names(&mut f, off as u64)? {
            out.push((i as u32, names));
        }
    }
    Ok(out)
}

fn read_names(f: &mut File, offset: u64) -> io::Result<Option<Names>> {
    let head = read_at(f, offset, 12)?;
    let tables = be16(&head, 4).unwrap_or(0);
    let dir = read_at(f, offset + 12, 16 * tables as u64)?;
    let Some(rec) = dir.as_chunks::<16>().0.iter().find(|r| r.starts_with(b"name")) else { return Ok(None) };
    let (Some(at), Some(len)) = (be32(rec, 8), be32(rec, 12)) else { return Ok(None) };
    let data = read_at(f, at as u64, (len as u64).min(MAX_NAME_TABLE))?;
    Ok(parse_names(&data))
}

fn parse_names(data: &[u8]) -> Option<Names> {
    let (count, strings) = (be16(data, 2)?, be16(data, 4)?);
    let mut names = Names::default();
    for i in 0..count {
        let at = 6 + 12 * i;
        let Some(len_off) = be16(data, at + 8).zip(be16(data, at + 10)) else { break };
        let (platform, encoding, id) = (be16(data, at)?, be16(data, at + 2)?, be16(data, at + 6)?);
        let list = match id {
            1 | 16 => &mut names.family,
            2 | 17 => &mut names.subfamily,
            4 => &mut names.full,
            6 => &mut names.postscript,
            _ => continue,
        };
        let start = strings + len_off.1;
        let Some(raw) = data.get(start..start + len_off.0) else { continue };
        let text = match (platform, encoding) {
            (0 | 3, _) => {
                let units: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|b| u16::from_be_bytes(*b)).collect();
                String::from_utf16(&units).ok()
            }
            (1, 0) => Some(encoding_rs::MACINTOSH.decode_without_bom_handling(raw).0.into_owned()),
            _ => None,
        };
        list.extend(text);
    }
    Some(names)
}

/// フォルダを調べるのは、代わりのフォントが初めて必要になったとき
pub fn system() -> &'static FontIndex {
    static INDEX: OnceLock<FontIndex> = OnceLock::new();
    INDEX.get_or_init(FontIndex::system)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(names: &[&str]) -> FontIndex {
        let faces = names.iter().map(|n| (normalize(n), Face { path: PathBuf::from(n), index: 0 })).collect();
        FontIndex { faces }
    }

    fn found(ix: &FontIndex, name: &str, bold: bool, italic: bool) -> Option<String> {
        ix.find(name, bold, italic).map(|f| f.path.display().to_string())
    }

    #[test]
    fn decodes_shift_jis_names() {
        let raw = [0x82, 0x6c, 0x82, 0x72, 0x20, 0x96, 0xbe, 0x92, 0xa9];
        assert_eq!(decode_name(&raw), "ＭＳ 明朝");
        assert_eq!(decode_name("ＭＳ 明朝".as_bytes()), "ＭＳ 明朝");
    }

    #[test]
    fn finds_by_loose_name() {
        let ix = index(&["MS Mincho", "ＭＳ 明朝", "Arial", "Arial Bold"]);
        assert_eq!(found(&ix, "ABCDEF+MS-Mincho", false, false).as_deref(), Some("MS Mincho"));
        assert_eq!(found(&ix, "MS 明朝", false, false).as_deref(), Some("ＭＳ 明朝"));
        assert_eq!(found(&ix, "ArialMT", false, false).as_deref(), Some("Arial"));
        assert_eq!(found(&ix, "Arial,Bold", false, false).as_deref(), Some("Arial Bold"));
        assert_eq!(found(&ix, "Arial", true, false).as_deref(), Some("Arial Bold"));
        assert_eq!(found(&ix, "Arial,Italic", false, false).as_deref(), Some("Arial"));
        assert_eq!(found(&ix, "Helvetica", false, false), None);
    }

    #[test]
    fn fallback_follows_style() {
        let ix = index(&["MS Mincho", "Yu Mincho", "MS Gothic"]);
        assert_eq!(ix.fallback(true).unwrap().path, PathBuf::from("Yu Mincho"));
        assert_eq!(ix.fallback(false).unwrap().path, PathBuf::from("MS Gothic"));
        assert!(index(&[]).fallback(true).is_none());
    }

    #[test]
    fn latin_text_keeps_its_look() {
        let ix = index(&["Arial", "Arial Bold", "Arial Bold Italic", "Times New Roman", "Courier New", "BIZ UDGothic"]);
        let look = |name, serif, bold| ix.latin(name, serif, bold, false).map(|f| f.path.display().to_string()).unwrap();
        assert_eq!(look("Helvetica", false, false), "Arial");
        assert_eq!(look("Helvetica-Bold", false, false), "Arial Bold");
        assert_eq!(look("Helvetica-BoldOblique", false, false), "Arial Bold Italic");
        assert_eq!(look("Helvetica", false, true), "Arial Bold");
        assert_eq!(look("Times-Roman", true, false), "Times New Roman");
        assert_eq!(look("Courier", false, false), "Courier New");
        assert_eq!(look("ABCDEF+DejaVuSansMono", false, false), "Courier New");
        assert!(index(&["BIZ UDGothic"]).latin("Helvetica", false, false, false).is_none());
    }

    #[test]
    fn broken_name_table_does_not_panic() {
        assert!(parse_names(&[]).is_none());
        assert!(parse_names(&[0, 0, 0, 9, 0, 6]).unwrap().keys().is_empty());
        let mut d = vec![0, 0, 0, 1, 0, 18, 0, 3, 0, 1, 4, 9, 0, 4, 0xff, 0xff, 0, 0];
        assert!(parse_names(&d).unwrap().keys().is_empty());
        d[14..16].copy_from_slice(&[0, 2]);
        d.extend([0, b'A']);
        assert_eq!(parse_names(&d).unwrap().keys(), ["a"]);
    }
}
