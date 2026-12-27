//! 編集内容（消す範囲・文字・枠・矢印・画像・元の文字の書き換え）。
//! 座標はすべて見た目どおり（左上が原点・回転後）の pt。

use crate::curve::Drawn;
use crate::picture::Picture;
use crate::ruler::Line;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 保存ファイル（図面.pdf.erase.json）の中身
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct State {
    pub groups: Vec<Group>,
    pub regions: Vec<Region>,
    pub texts: Vec<Text>,
    pub boxes: Vec<Shape>,
    pub arrows: Vec<Shape>,
    pub edits: Vec<TextEdit>,
    pub images: Vec<Picture>,
    pub dims: Vec<Dim>,
    /// 書いていないページは1:1（紙の実寸）
    pub scales: Vec<Scale>,
}

impl State {
    /// 仕上がりに出る編集内容をページごとに分けたもの。何も無いページは入れない
    pub fn by_page(&self) -> BTreeMap<usize, State> {
        self.applied(None)
    }

    /// `groups_on`があれば、表示しているかによらず、そのグループの範囲だけを入れる
    pub(crate) fn applied(&self, groups_on: Option<&[String]>) -> BTreeMap<usize, State> {
        let is_on = |r: &&Region| match groups_on {
            Some(on) => r.group.as_ref().is_some_and(|g| on.contains(g)),
            // グループの無い範囲も入れる。ページごとに分けたものを、もう一度分けることがある
            None => self.groups.iter().find(|g| Some(&g.name) == r.group.as_ref()).is_none_or(|g| g.on),
        };
        let mut pages: BTreeMap<usize, State> = BTreeMap::new();
        for r in self.regions.iter().filter(is_on) {
            pages.entry(r.page).or_default().regions.push(Region { group: None, ..r.clone() });
        }
        self.texts.iter().for_each(|t| pages.entry(t.page).or_default().texts.push(t.clone()));
        self.boxes.iter().for_each(|s| pages.entry(s.page).or_default().boxes.push(s.clone()));
        self.arrows.iter().for_each(|s| pages.entry(s.page).or_default().arrows.push(s.clone()));
        self.edits.iter().for_each(|e| pages.entry(e.page).or_default().edits.push(e.clone()));
        self.images.iter().for_each(|i| pages.entry(i.page).or_default().images.push(i.clone()));
        self.dims.iter().for_each(|d| pages.entry(d.line.page).or_default().dims.push(d.clone()));
        // 縮尺で見た目が変わるのは、寸法の数字だけ
        for (page, edits) in &mut pages {
            if !edits.dims.is_empty() {
                edits.set_scale(*page, self.scale(*page));
            }
        }
        pages
    }

    /// ページの縮尺。紙の上の1mmが、実物の何mmか
    pub fn scale(&self, page: usize) -> f64 {
        self.scales.iter().find(|s| s.page == page).map_or(1., |s| s.by)
    }

    pub fn set_scale(&mut self, page: usize, by: f64) {
        self.scales.retain(|s| s.page != page);
        if by != 1. {
            self.scales.push(Scale { page, by });
        }
    }

    /// 編集したと言えるもの。寸法が無ければ、縮尺は測るときの目盛りでしかない
    pub fn drawn(&self) -> State {
        let mut state = self.clone();
        if state.dims.is_empty() {
            state.scales.clear();
        }
        state
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Group {
    pub name: String,
    pub color: String,
    pub on: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// 範囲内に収まる線と、範囲内の文字を消す
    #[default]
    Erase,
    /// 範囲に触れた線も消す
    Touch,
    /// 白く塗る（下のデータは残る）
    White,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Region {
    #[serde(default)]
    pub page: usize,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    #[serde(default)]
    pub mode: Mode,
    #[serde(default)]
    pub group: Option<String>,
}

/// 書き足す文字。x, y は1行目の左上
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Text {
    #[serde(default)]
    pub page: usize,
    pub x: f32,
    pub y: f32,
    #[serde(default)]
    pub text: String,
    #[serde(default = "default_size")]
    pub size: f32,
    #[serde(default)]
    pub color: Option<String>,
    /// 下を白く塗る
    #[serde(default)]
    pub bg: bool,
}

/// これより細い図形は、つぶれているとみなす（pt）
pub const THIN: f32 = 4. / 1024.;

/// 枠・円・矢印・線（x0,y0 から x1,y1 へ）
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Shape {
    #[serde(default)]
    pub page: usize,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default = "default_width")]
    pub width: f32,
    /// 枠の中いっぱいの円・楕円。書いておらず知らない版では、四角になる
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub round: bool,
    /// 矢の先を付けない、ただの線。`rings`のある図形では、閉じていない線。知らない版では矢印になる
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plain: bool,
    /// 三角・自由な形・合成した図形の輪。枠の中での割合（0〜1）で持つ。知らない版では四角になる
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rings: Vec<Vec<[f32; 2]>>,
}

impl Shape {
    /// 始点から終点への線
    pub fn line(&self) -> Line {
        Line::new(self.x0, self.y0, self.x1, self.y1)
    }

    /// ページの上の輪から作る。色や太さは`self`のもの。面積が無いほどつぶれていれば`None`
    pub fn with_rings(&self, rings: &[Vec<[f32; 2]>]) -> Option<Self> {
        let ends = |k: usize| {
            let all = || rings.iter().flatten().map(|p| p[k]);
            (all().fold(f32::INFINITY, f32::min), all().fold(f32::NEG_INFINITY, f32::max))
        };
        let ((x0, x1), (y0, y1)) = (ends(0), ends(1));
        let part = |v: f32, lo: f32, hi: f32| (v - lo) / (hi - lo);
        let place = |&[x, y]: &[f32; 2]| [part(x, x0, x1), part(y, y0, y1)];
        let rings = rings.iter().map(|r| r.iter().map(place).collect()).collect();
        (x1 - x0 >= THIN && y1 - y0 >= THIN).then(|| Self { x0, y0, x1, y1, round: false, plain: false, rings, ..self.clone() })
    }

    /// 数で決めた形から
    pub fn drawn(&self, d: &Drawn) -> Option<Self> {
        self.with_rings(&d.rings).map(|s| Self { plain: !d.closed, ..s })
    }

    /// 三角形なら、3つの頂点
    pub fn triangle(&self) -> Option<[[f32; 2]; 3]> {
        if self.rings.len() == 1 && self.rings[0].len() == 3 && !self.plain { self.outline().remove(0).try_into().ok() } else { None }
    }

    /// 図形の輪の、ページの上での位置
    pub fn outline(&self) -> Vec<Vec<[f32; 2]>> {
        let place = |[x, y]: &[f32; 2]| [self.x0 + x * (self.x1 - self.x0), self.y0 + y * (self.y1 - self.y0)];
        self.rings.iter().map(|r| r.iter().map(place).collect()).collect()
    }
}

/// 寸法。数字は書かず、線の長さとページの縮尺から決める
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Dim {
    #[serde(flatten)]
    pub line: Shape,
    /// 数字の大きさ
    #[serde(default = "default_size")]
    pub size: f32,
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Scale {
    pub page: usize,
    pub by: f64,
}

/// 元からある文字の書き換え。x, y と old で対象の文字列を特定する
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct TextEdit {
    #[serde(default)]
    pub page: usize,
    pub x: f32,
    pub y: f32,
    pub old: String,
    /// 空なら消すだけ
    pub text: String,
    /// 指定がなければ元の文字と同じ
    #[serde(default)]
    pub size: Option<f32>,
    #[serde(default)]
    pub color: Option<String>,
}

fn default_size() -> f32 {
    10.0
}

fn default_width() -> f32 {
    1.0
}
