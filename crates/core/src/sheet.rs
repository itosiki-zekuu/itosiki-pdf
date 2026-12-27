//! 表を、Excelに渡せる形にする。貼り付け用のHTMLとタブ区切り、保存用のxlsx。
//!
//! 図番の`001`や`1-2`が数や日付に化けないよう、元の見た目に戻せる数だけを数として渡し、ほかは文字と決めて渡す。

use crate::table::Cell;
use crate::Result;
use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};
use std::fmt::Write as _;
use std::io::Write as _;

/// Excelが正しく持てる桁数
const DIGITS: usize = 15;
/// Excelの行・列・1つのマスの文字数の上限
const ROWS: usize = 1_048_576;
const COLUMNS: usize = 16_384;
const LETTERS: usize = 32_767;
/// 列の幅の範囲（半角の文字数）
const WIDTH: (usize, usize) = (6, 60);

/// 数として渡せる文字。`1,200`のような桁区切りも数にする
struct Number {
    value: String,
    commas: bool,
    /// 小数点の下の桁数。`1.10`を`1.1`にしないため
    decimals: usize,
}

impl Number {
    fn parse(text: &str) -> Option<Self> {
        let (minus, body) = text.strip_prefix('-').map_or(("", text), |rest| ("-", rest));
        let (whole, part) = body.split_once('.').map_or((body, None), |(whole, part)| (whole, Some(part)));
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        let commas = whole.contains(',');
        let mut groups = whole.split(',');
        let first = groups.next()?;
        let grouped = !commas || (first.len() <= 3 && groups.all(|g| g.len() == 3 && digits(g)));
        let plain = whole.replace(',', "");
        let zeros = plain.len() > 1 && plain.starts_with('0');
        let decimals = part.map_or(0, str::len);
        let zero = minus == "-" && plain.bytes().chain(part.unwrap_or_default().bytes()).all(|b| b == b'0');
        if !digits(first) || !grouped || zeros || zero || !part.is_none_or(digits) || plain.len() + decimals > DIGITS {
            return None;
        }
        Some(Self { value: format!("{minus}{plain}{}", part.map(|p| format!(".{p}")).unwrap_or_default()), commas, decimals })
    }

    /// Excelの表示形式
    fn format(&self) -> String {
        let part = if self.decimals > 0 { format!(".{}", "0".repeat(self.decimals)) } else { String::new() };
        format!("{}{part}", if self.commas { "#,##0" } else { "0" })
    }
}

/// XMLとHTMLに書ける形にする。書けない制御文字は除く
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' | '\t' => out.push(c),
            '\0'..='\x1f' | '\u{fffe}' | '\u{ffff}' => {}
            _ => out.push(c),
        }
    }
    out
}

/// タブ区切り。合わせたマスは、左上にだけ文字を入れる
pub fn tabs(cells: &[Cell], (rows, columns): (usize, usize)) -> String {
    let mut grid = vec![vec![String::new(); columns]; rows];
    for cell in cells {
        let quoted = cell.text.contains(['\n', '\t', '"']);
        grid[cell.row][cell.column] = if quoted { format!("\"{}\"", cell.text.replace('"', "\"\"")) } else { cell.text.clone() };
    }
    grid.iter().map(|row| row.join("\t") + "\n").collect()
}

/// Excelに、文字か数かと、合わせたマスも伝える表
pub fn html(cells: &[Cell], (rows, _): (usize, usize)) -> String {
    let mut lines = vec![String::new(); rows];
    for cell in cells {
        let line = &mut lines[cell.row];
        let format = Number::parse(&cell.text).map_or("\\@".into(), |n| n.format().replace('.', "\\.").replace('#', "\\#").replace(',', "\\,"));
        let _ = write!(line, "<td style='mso-number-format:\"{format}\"'");
        if cell.rows > 1 {
            let _ = write!(line, " rowspan={}", cell.rows);
        }
        if cell.columns > 1 {
            let _ = write!(line, " colspan={}", cell.columns);
        }
        let _ = write!(line, ">{}</td>", escape(&cell.text).replace('\n', "<br style='mso-data-placement:same-cell'>"));
    }
    let body: String = lines.iter().map(|line| format!("<tr>{line}</tr>\n")).collect();
    format!("<table border=1>\n{body}</table>")
}

/// Windowsのクリップボードの「HTML Format」。中身の場所を、先頭にバイト数で書く
pub fn clipboard_html(table: &str) -> String {
    let (before, after) = ("<html><head><meta charset=\"utf-8\"></head><body>\n<!--StartFragment-->", "<!--EndFragment-->\n</body></html>");
    let head = |at: [usize; 4]| {
        let [start, end, from, to] = at;
        format!("Version:0.9\r\nStartHTML:{start:010}\r\nEndHTML:{end:010}\r\nStartFragment:{from:010}\r\nEndFragment:{to:010}\r\n")
    };
    let start = head([0; 4]).len();
    let from = start + before.len();
    let to = from + table.len();
    format!("{}{before}{table}{after}", head([start, to + after.len(), from, to]))
}

/// 1枚のシートだけのxlsx
pub fn xlsx(name: &str, cells: &[Cell], (rows, columns): (usize, usize)) -> Result<Vec<u8>> {
    if rows > ROWS || columns > COLUMNS {
        return Err("表が大きすぎて、Excelに入りません".into());
    }
    // 0は使わず、1は文字、2からは数の表示形式
    let mut formats: Vec<String> = Vec::new();
    let mut widths = vec![WIDTH.0; columns];
    let mut lines = vec![String::new(); rows];
    let mut merged = Vec::new();
    let mut order: Vec<&Cell> = cells.iter().collect();
    order.sort_by_key(|c| (c.row, c.column));
    for cell in order {
        let at = place(cell.row, cell.column);
        if cell.rows * cell.columns > 1 {
            merged.push(format!("<mergeCell ref=\"{at}:{}\"/>", place(cell.row + cell.rows - 1, cell.column + cell.columns - 1)));
        }
        if cell.columns == 1 {
            let long = cell.text.lines().map(|l| l.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum::<usize>() + 2).max().unwrap_or(0);
            widths[cell.column] = widths[cell.column].max(long).min(WIDTH.1);
        }
        let line = &mut lines[cell.row];
        if let Some(number) = Number::parse(&cell.text) {
            let format = number.format();
            let style = formats.iter().position(|f| *f == format).unwrap_or_else(|| {
                formats.push(format);
                formats.len() - 1
            });
            let _ = write!(line, "<c r=\"{at}\" s=\"{}\"><v>{}</v></c>", style + 2, number.value);
        } else if !cell.text.is_empty() {
            let text: String = cell.text.chars().take(LETTERS).collect();
            let _ = write!(line, "<c r=\"{at}\" s=\"1\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>", escape(&text));
        }
    }

    const HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";
    const MAIN: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    const OFFICE: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006";
    const KIND: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml";
    let columns: String = widths.iter().enumerate().map(|(i, w)| format!("<col min=\"{0}\" max=\"{0}\" width=\"{w}\" customWidth=\"1\"/>", i + 1)).collect();
    let body: String = lines.iter().enumerate().map(|(i, line)| format!("<row r=\"{}\">{line}</row>", i + 1)).collect();
    let merged = if merged.is_empty() { String::new() } else { format!("<mergeCells count=\"{}\">{}</mergeCells>", merged.len(), merged.concat()) };
    let kinds: String = formats.iter().enumerate().map(|(i, f)| format!("<numFmt numFmtId=\"{}\" formatCode=\"{}\"/>", 164 + i, escape(f))).collect();
    let kinds = if formats.is_empty() { kinds } else { format!("<numFmts count=\"{}\">{kinds}</numFmts>", formats.len()) };
    let align = "<alignment vertical=\"center\" wrapText=\"1\"/>";
    let styles: String = (0..formats.len())
        .map(|i| format!("<xf numFmtId=\"{}\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\" applyAlignment=\"1\">{align}</xf>", 164 + i))
        .collect();
    let files = [
        (
            "[Content_Types].xml",
            format!(
                "{HEAD}<Types xmlns=\"{PACKAGE}/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
                 <Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/xl/workbook.xml\" ContentType=\"{KIND}.sheet.main+xml\"/>\
                 <Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"{KIND}.worksheet+xml\"/>\
                 <Override PartName=\"/xl/styles.xml\" ContentType=\"{KIND}.styles+xml\"/></Types>"
            ),
        ),
        (
            "_rels/.rels",
            format!("{HEAD}<Relationships xmlns=\"{PACKAGE}/relationships\"><Relationship Id=\"rId1\" Type=\"{OFFICE}/officeDocument\" Target=\"xl/workbook.xml\"/></Relationships>"),
        ),
        (
            "xl/workbook.xml",
            format!(
                "{HEAD}<workbook xmlns=\"{MAIN}\" xmlns:r=\"{OFFICE}\"><sheets><sheet name=\"{}\" sheetId=\"1\" r:id=\"rId1\"/></sheets></workbook>",
                escape(&sheet_name(name))
            ),
        ),
        (
            "xl/_rels/workbook.xml.rels",
            format!(
                "{HEAD}<Relationships xmlns=\"{PACKAGE}/relationships\"><Relationship Id=\"rId1\" Type=\"{OFFICE}/worksheet\" Target=\"worksheets/sheet1.xml\"/>\
                 <Relationship Id=\"rId2\" Type=\"{OFFICE}/styles\" Target=\"styles.xml\"/></Relationships>"
            ),
        ),
        (
            "xl/styles.xml",
            format!(
                "{HEAD}<styleSheet xmlns=\"{MAIN}\">{kinds}<fonts count=\"1\"><font><sz val=\"11\"/><name val=\"Yu Gothic\"/></font></fonts>\
                 <fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill></fills>\
                 <borders count=\"1\"><border/></borders><cellStyleXfs count=\"1\"><xf/></cellStyleXfs><cellXfs count=\"{}\"><xf xfId=\"0\"/>\
                 <xf numFmtId=\"49\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\" applyAlignment=\"1\">{align}</xf>{styles}</cellXfs></styleSheet>",
                formats.len() + 2
            ),
        ),
        ("xl/worksheets/sheet1.xml", format!("{HEAD}<worksheet xmlns=\"{MAIN}\"><cols>{columns}</cols><sheetData>{body}</sheetData>{merged}</worksheet>")),
    ];
    zip(&files)
}

/// `(0, 27)`を`AB1`にする
fn place(row: usize, column: usize) -> String {
    let mut letters = Vec::new();
    let mut n = column + 1;
    while n > 0 {
        letters.push(char::from(b'A' + ((n - 1) % 26) as u8));
        n = (n - 1) / 26;
    }
    letters.iter().rev().collect::<String>() + &(row + 1).to_string()
}

/// シートの名前に使えない文字を除き、31字までにする
fn sheet_name(name: &str) -> String {
    let kept: String = name.chars().filter(|c| !c.is_control() && !"[]:*?/\\'".contains(*c)).collect();
    let mut short = String::new();
    for c in kept.trim().chars() {
        if short.encode_utf16().count() + c.len_utf16() > 31 {
            break;
        }
        short.push(c);
    }
    if short.is_empty() { "表".into() } else { short }
}

fn zip(files: &[(&str, String)]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut list = Vec::new();
    for (name, text) in files {
        let mut crc = Crc::new();
        crc.update(text.as_bytes());
        let mut packer = DeflateEncoder::new(Vec::new(), Compression::default());
        packer.write_all(text.as_bytes())?;
        let packed = packer.finish()?;
        // 版・旗・圧縮の方法・時刻と日付（1980年1月1日）・CRC・大きさ・名前の長さ
        let mut about = Vec::new();
        [20u16, 0, 8, 0, 0x21].iter().for_each(|v| about.extend(v.to_le_bytes()));
        for v in [crc.sum(), u32::try_from(packed.len())?, u32::try_from(text.len())?] {
            about.extend(v.to_le_bytes());
        }
        about.extend((name.len() as u16).to_le_bytes());
        about.extend([0; 2]);
        let start = u32::try_from(out.len())?;
        out.extend(b"PK\x03\x04");
        out.extend(&about);
        out.extend(name.as_bytes());
        out.extend(packed);
        list.extend(b"PK\x01\x02\x14\x00");
        list.extend(&about);
        list.extend([0; 10]);
        list.extend(start.to_le_bytes());
        list.extend(name.as_bytes());
    }
    let (start, count) = (u32::try_from(out.len())?, files.len() as u16);
    out.extend(&list);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend(count.to_le_bytes());
    out.extend(count.to_le_bytes());
    out.extend(u32::try_from(list.len())?.to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend([0; 2]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(row: usize, column: usize, rows: usize, columns: usize, text: &str) -> Cell {
        Cell { row, column, rows, columns, text: text.into() }
    }

    #[test]
    fn 元の見た目に戻せる数だけを数にする() {
        let number = |s: &str| Number::parse(s).map(|n| (n.value.clone(), n.format()));
        let some = |v: &str, f: &str| Some((v.to_owned(), f.to_owned()));
        assert_eq!(number("12"), some("12", "0"));
        assert_eq!(number("0"), some("0", "0"));
        assert_eq!(number("-1.10"), some("-1.10", "0.00"));
        assert_eq!(number("1,234,567.5"), some("1234567.5", "#,##0.0"));
        for text in ["001", "1-2", "", "-", "-0", "1.", ".5", "1,23", ",123", "1,234,", "1e5", "12 3", "1234567890123456", "１２", "+5", "1.2.3", "=1+1", "3/4"] {
            assert_eq!(number(text), None, "{text}");
        }
    }

    #[test]
    fn 貼り付け用の形() {
        let cells = [cell(0, 0, 1, 2, "a<b"), cell(1, 0, 1, 1, "001"), cell(1, 1, 1, 1, "x\n\"y\"")];
        assert_eq!(tabs(&cells, (2, 2)), "a<b\t\n001\t\"x\n\"\"y\"\"\"\n");
        let table = html(&cells, (2, 2));
        assert!(table.contains("colspan=2>a&lt;b</td></tr>") && table.contains("mso-number-format:\"\\@\"'>001</td>"), "{table}");
        let whole = clipboard_html(&table);
        let at = |key: &str| whole.split_once(key).unwrap().1[..10].parse::<usize>().unwrap();
        assert_eq!(&whole[at("StartFragment:")..at("EndFragment:")], table);
        assert!(whole[at("StartHTML:")..].starts_with("<html>") && at("EndHTML:") == whole.len());
    }

    #[test]
    fn 番地とシート名() {
        assert_eq!([place(0, 0), place(9, 25), place(0, 26), place(0, 701), place(0, 702)], ["A1", "Z10", "AA1", "ZZ1", "AAA1"]);
        assert_eq!((sheet_name("a/b:[c]"), sheet_name("*"), sheet_name(&"あ".repeat(40)).chars().count()), ("abc".into(), "表".into(), 31));
    }

    #[test]
    fn xlsxを作る() {
        let made = xlsx("表", &[cell(0, 0, 1, 2, "a & b"), cell(1, 0, 1, 1, "1,200"), cell(1, 1, 1, 1, "001")], (2, 2)).unwrap();
        assert!(made.starts_with(b"PK\x03\x04") && made[made.len() - 22..].starts_with(b"PK\x05\x06"));
        // 目で確かめるとき用
        if let Some(path) = std::env::var_os("SHEET_OUT") {
            std::fs::write(path, made).unwrap();
        }
    }
}
