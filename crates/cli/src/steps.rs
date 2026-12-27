//! 画面で組み立てるマクロの手順と、マクロの文章（Rhai）との行き来。
//!
//! 手順は、文章の最後の`//= `の行に持つ。読み戻した手順からもう一度文章を作り、全文が同じときだけ
//! 手順として直せる。手で書き換えた物は、文章のまま扱う。

use serde::{Deserialize, Serialize};
use itosiki_core::Result;
use itosiki_core::merge::parse_pages;

const MARK: &str = "//= ";
/// ページ番号の書き方を確かめるときの、仮のページ数
const MANY: usize = 100_000;
/// 1mmのpt
pub const MM: f32 = 72. / 25.4;

/// 文字の中に入れると、動かしたときの値に変わる物
pub const SLOTS: [&str; 5] = ["{日付}", "{年月日}", "{名前}", "{ページ}", "{全ページ}"];
/// 文字を置く位置。左上から右へ
pub const PLACES: [&str; 9] = ["左上", "上", "右上", "左", "中央", "右", "左下", "下", "右下"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Keep,
    Delete,
    Rotate,
    Replace,
    Erase,
    /// 隅や中央に文字
    Text,
    /// 決めた場所に文字
    Put,
    /// 範囲の中を消す
    Blank,
    Cover,
    Box,
    Ellipse,
    Line,
    Arrow,
    /// 三角や合成した図形
    Path,
}

/// 画面から足せる手順と、その名前。ほかは記録で作る
pub const KINDS: [(Kind, &str); 6] = [
    (Kind::Delete, "ページを外す"),
    (Kind::Keep, "ページを残す・並べる"),
    (Kind::Rotate, "ページを回す"),
    (Kind::Replace, "文字を置き換える"),
    (Kind::Erase, "文字を消す"),
    (Kind::Text, "文字を入れる（日付・ページ番号も）"),
];

/// 1つの手順。使う欄は種類で決まる。数の欄は、打ったままの文字で持つ
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Step {
    pub kind: Kind,
    /// 空なら全部
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pages: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub find: String,
    /// 置き換えた後か、書き足す文字
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub at: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub angle: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub size: String,
    /// 紙の端からの余白（mm）
    #[serde(skip_serializing_if = "String::is_empty")]
    pub margin: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// 記録した場所 [左, 上, 右, 下]。線は始点と終点、文字は左上だけを使う
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area: Option<[f32; 4]>,
    /// 線の太さ
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<f32>,
    /// 文字の下を白く塗る
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub white: bool,
    /// 範囲に触れた線も消す
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub touch: bool,
    /// 図形のパス
    #[serde(skip_serializing_if = "String::is_empty")]
    pub d: String,
}

fn is_zero(v: &i32) -> bool {
    *v == 0
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub steps: Vec<Step>,
    /// 全部のPDFを1つにつないでから行う
    pub join: bool,
    /// 保存する名前
    pub name: String,
}

impl Default for Recipe {
    fn default() -> Self {
        Self { steps: Vec::new(), join: false, name: "{名前}_処理済".into() }
    }
}

impl Step {
    pub fn new(kind: Kind) -> Self {
        let mut step = Self { kind, ..Self::default() };
        match kind {
            Kind::Delete | Kind::Keep => step.pages = "1".into(),
            Kind::Rotate => step.angle = 90,
            Kind::Text => (step.at, step.text) = ("右下".into(), "{日付}".into()),
            _ => {}
        }
        step
    }

    fn pages_named(&self) -> String {
        match self.pages.trim() {
            "" => "全部のページ".into(),
            pages => format!("{pages}ページ"),
        }
    }

    /// 人が読む説明
    pub fn told(&self) -> String {
        let (pages, text) = (self.pages_named(), self.text.replace('\n', " "));
        let on = if self.pages.trim().is_empty() { String::new() } else { format!("{pages}の") };
        let here = if self.area.is_some() { "（記録した場所だけ）" } else { "" };
        match self.kind {
            Kind::Keep => format!("{pages}だけを、この順に残す"),
            Kind::Delete => format!("{pages}を外す"),
            Kind::Rotate => format!("{pages}を{}回す", turn_name(self.angle)),
            Kind::Replace => format!("{on}「{}」を「{text}」に置き換える{here}", self.find),
            Kind::Erase => format!("{on}「{}」を消す{here}", self.find),
            Kind::Text => format!("{pages}の{}に「{text}」と入れる", self.at),
            Kind::Put => format!("{pages}の記録した場所に「{text}」と入れる"),
            Kind::Blank => format!("{pages}の記録した範囲を消す"),
            Kind::Cover => format!("{pages}の記録した範囲を白く塗る"),
            Kind::Box => format!("{pages}に四角を描く"),
            Kind::Ellipse => format!("{pages}に円・楕円を描く"),
            Kind::Line => format!("{pages}に線を引く"),
            Kind::Arrow => format!("{pages}に矢印を引く"),
            Kind::Path => format!("{pages}に図形を描く"),
        }
    }

    /// 1行分のRhai
    fn code(&self) -> Result<String> {
        let pages = self.pages.trim();
        if pages.is_empty() && matches!(self.kind, Kind::Keep | Kind::Delete) {
            return Err("ページ番号が空です".into());
        }
        if !pages.is_empty() {
            parse_pages(pages, MANY)?;
        }
        let all = if pages.is_empty() { quote("全部") } else { quote(pages) };
        let size = positive(&self.size, "文字の大きさ")?;
        let mut more = Vec::new();
        let mut add = |key: &str, value: Option<String>| more.extend(value.map(|v| format!("{key}: {v}")));
        let color = self.color.as_deref().map(quote);
        let corners = || self.area.ok_or("場所が決まっていません。記録で作り直してください");
        let four = |[a, b, c, d]: [f32; 4]| format!("[{}, {}, {}, {}]", short(a), short(b), short(c), short(d));
        Ok(match self.kind {
            Kind::Keep => format!("pdf.keep({all});"),
            Kind::Delete => format!("pdf.delete({all});"),
            Kind::Rotate if self.angle.rem_euclid(360) % 90 == 0 && self.angle % 360 != 0 => format!("pdf.rotate({all}, {});", self.angle),
            Kind::Rotate => return Err("回す向きを選んでください".into()),
            Kind::Replace | Kind::Erase => {
                if self.find.trim().is_empty() {
                    return Err("探す文字が空です".into());
                }
                add("pages", (!pages.is_empty()).then(|| all.clone()));
                add("area", self.area.map(four));
                let find = quote(&self.find);
                let call = if self.kind == Kind::Erase {
                    format!("erase({find}{})", options(&more))
                } else {
                    add("size", size.map(short));
                    add("color", color);
                    format!("replace({find}, {}{})", phrase(&self.text, false)?, options(&more))
                };
                format!("if pdf.{call} == 0 {{ warn({}); }}", quote(&format!("「{}」が見つかりません", self.find)))
            }
            Kind::Text | Kind::Put => {
                if self.text.trim().is_empty() {
                    return Err("入れる文字が空です".into());
                }
                add("size", size.map(short));
                add("color", color);
                let place = if self.kind == Kind::Text {
                    let margin = self.margin.trim();
                    if !margin.is_empty() {
                        let mm = number(margin).filter(|v| *v >= 0.).ok_or_else(|| format!("余白は0以上の数にしてください: {margin}"))?;
                        add("margin", Some(format!("mm({})", short(mm))));
                    }
                    if !PLACES.contains(&self.at.as_str()) {
                        return Err("文字を入れる位置を選んでください".into());
                    }
                    quote(&self.at)
                } else {
                    add("white", self.white.then(|| "true".into()));
                    let [x, y, ..] = corners()?;
                    format!("{}, {}", short(x), short(y))
                };
                let op = if self.kind == Kind::Text { "text" } else { "text_at" };
                let (text, more) = (phrase(&self.text, true)?, options(&more));
                if self.text.contains("{ページ}") {
                    format!("for n in pdf.list({all}) {{ pdf.{op}(n, {place}, {text}{more}); }}")
                } else {
                    format!("pdf.{op}({all}, {place}, {text}{more});")
                }
            }
            Kind::Blank => {
                add("touch", self.touch.then(|| "true".into()));
                format!("pdf.erase_area({all}, {}{});", four(corners()?), options(&more))
            }
            Kind::Cover => format!("pdf.cover({all}, {});", four(corners()?)),
            Kind::Box | Kind::Ellipse | Kind::Line | Kind::Arrow | Kind::Path => {
                add("color", color);
                add("line_width", self.width.map(short));
                let (op, shape) = match self.kind {
                    Kind::Box => ("box", four(corners()?)),
                    Kind::Ellipse => ("ellipse", four(corners()?)),
                    Kind::Path => ("path", quote(&self.d)),
                    kind => {
                        let [x0, y0, x1, y1] = corners()?.map(short);
                        (if kind == Kind::Line { "line" } else { "arrow" }, format!("[{x0}, {y0}], [{x1}, {y1}]"))
                    }
                };
                format!("pdf.{op}({all}, {shape}{});", options(&more))
            }
        })
    }
}

/// 回す角度の呼び名
pub fn turn_name(angle: i32) -> &'static str {
    match angle.rem_euclid(360) {
        90 => "右に90度",
        180 => "180度",
        270 => "左に90度",
        _ => "（向きを選んでください）",
    }
}

impl Recipe {
    /// マクロの文章にする。足りない所があれば、何番目の手順かを付けて断る
    pub fn script(&self) -> Result<String> {
        if self.steps.is_empty() && !self.join {
            return Err("手順がありません。「手順を足す」か「記録する」で作ってください".into());
        }
        if self.name.trim().is_empty() {
            return Err("保存する名前が空です".into());
        }
        let mut told: Vec<_> = self.steps.iter().map(Step::told).collect();
        if self.join {
            told.insert(0, "全部のPDFを1つにつなぐ".into());
        }
        let mut text: String = told.iter().map(|t| format!("// {t}\n")).collect();
        let pad = if self.join { "    " } else { "" };
        text += if self.join { "\nfn main(files) {\n    let pdf = join(files);\n" } else { "\n" };
        for (i, step) in self.steps.iter().enumerate() {
            let code = step.code().map_err(|e| format!("{}番目の手順: {e}", i + 1))?;
            text += &format!("{pad}{code}\n");
        }
        let name = phrase(self.name.trim(), false).map_err(|e| format!("保存する名前: {e}"))?;
        text += &format!("{pad}pdf.save({name});\n{}", if self.join { "}\n" } else { "" });
        text += &format!("\n{MARK}{}\n", serde_json::to_string(self)?);
        Ok(text)
    }

    /// 文章から手順を読み戻す。手で書いたか、手で直した物なら`None`
    pub fn read(script: &str) -> Option<Self> {
        let script = script.replace("\r\n", "\n");
        let recipe: Self = serde_json::from_str(script.trim_end().lines().last()?.strip_prefix(MARK)?).ok()?;
        (recipe.script().ok()?.trim_end() == script.trim_end()).then_some(recipe)
    }
}

/// `, #{…}`の形に。無ければ空
fn options(more: &[String]) -> String {
    if more.is_empty() { String::new() } else { format!(", #{{{}}}", more.join(", ")) }
}

/// 小数を2桁までに
fn short(v: f32) -> String {
    let v = (f64::from(v) * 100.).round() / 100.;
    if v == 0. { "0".into() } else { v.to_string() }
}

fn number(text: &str) -> Option<f32> {
    itosiki_core::search::normalize(text).parse().ok().filter(|v: &f32| v.is_finite())
}

fn positive(text: &str, what: &str) -> Result<Option<f32>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let value = number(text).filter(|v| *v > 0.).ok_or_else(|| format!("{what}は0より大きい数にしてください: {text}"))?;
    Ok(Some(value))
}

/// Rhaiの文字列にする
fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out += "\\n",
            '\t' => out += "\\t",
            '\r' => {}
            c => out.push(c),
        }
    }
    out + "\""
}

/// 差し込みのある文字を、つなぐ式にする
fn phrase(text: &str, page: bool) -> Result<String> {
    let (mut parts, mut plain, mut rest) = (Vec::new(), String::new(), text);
    while let Some(c) = rest.chars().next() {
        let Some(slot) = SLOTS.iter().find(|s| rest.starts_with(**s)) else {
            plain.push(c);
            rest = &rest[c.len_utf8()..];
            continue;
        };
        if !plain.is_empty() || parts.is_empty() {
            parts.push(quote(&std::mem::take(&mut plain)));
        }
        parts.push(match *slot {
            "{日付}" => "today()".into(),
            "{年月日}" => r#"today("%Y年%-m月%-d日")"#.into(),
            "{名前}" => "pdf.name".into(),
            "{全ページ}" => "pdf.pages".into(),
            _ if page => "n".into(),
            _ => return Err("{ページ} は「文字を入れる」でだけ使えます".into()),
        });
        rest = &rest[slot.len()..];
    }
    if !plain.is_empty() || parts.is_empty() {
        parts.push(quote(&plain));
    }
    Ok(parts.join(" + "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macros::{Runner, about, check};
    use crate::tools::tests::sample;

    fn every() -> Recipe {
        let area = Some([10., 10.5, 90., 90.]);
        let drawn = |kind| Step { kind, area, color: Some("#2f6fed".into()), width: Some(2.), ..Step::default() };
        Recipe {
            steps: vec![
                Step::new(Kind::Keep),
                Step::new(Kind::Rotate),
                Step { find: "ABC".into(), text: "X\"\\Y".into(), size: "１２".into(), ..Step::new(Kind::Replace) },
                Step { find: "無い".into(), area, pages: "1".into(), ..Step::new(Kind::Erase) },
                Step { text: "{ページ} / {全ページ}\n{年月日}".into(), margin: "5".into(), ..Step::new(Kind::Text) },
                Step { text: "確認 {名前}".into(), area, white: true, ..Step::new(Kind::Put) },
                Step { touch: true, ..drawn(Kind::Blank) },
                drawn(Kind::Cover),
                drawn(Kind::Box),
                drawn(Kind::Ellipse),
                drawn(Kind::Line),
                drawn(Kind::Arrow),
                Step { d: "M10 10L50 10L30 40Z".into(), ..drawn(Kind::Path) },
            ],
            join: false,
            name: "{名前}_後".into(),
        }
    }

    #[test]
    fn every_step_runs_and_reads_back() {
        let (_dir, pdf) = sample("steps");
        for join in [false, true] {
            let recipe = Recipe { join, ..every() };
            let script = recipe.script().unwrap();
            check(&script).unwrap();
            assert_eq!(Recipe::read(&script).as_ref(), Some(&recipe));
            assert_eq!(Recipe::read(&script.replace('\n', "\r\n")).as_ref(), Some(&recipe));
            assert_eq!(Recipe::read(&script.replace("rotate", "delete")), None);
            let done = Runner::new(&script).unwrap().run(&[pdf.clone(), pdf.clone()][..if join { 2 } else { 1 }]).unwrap();
            assert_eq!(done.error, None, "{script}");
            assert_eq!(done.warnings, ["「無い」が見つかりません"]);
            assert_eq!(done.saved[0].0, "元_後.pdf");
        }
        assert!(about(&every().script().unwrap()).starts_with("1ページだけを、この順に残す 全部のページを右に90度回す"));
        assert_eq!(Recipe::read("pdf.delete(1);"), None);
    }

    #[test]
    fn says_which_step_is_unfinished() {
        let fails = |step: Step| Recipe { steps: vec![Step::new(Kind::Rotate), step], ..Recipe::default() }.script().unwrap_err().to_string();
        assert_eq!(fails(Step::new(Kind::Replace)), "2番目の手順: 探す文字が空です");
        assert!(fails(Step { pages: "a".into(), ..Step::new(Kind::Delete) }).contains("ページ番号ではありません"));
        assert!(fails(Step { size: "0".into(), ..Step::new(Kind::Text) }).contains("0より大きい"));
        assert!(fails(Step::new(Kind::Box)).contains("記録で"));
        assert!(Recipe::default().script().is_err());
        assert!(Recipe { join: true, name: "{ページ}".into(), ..Recipe::default() }.script().is_err());
    }
}
