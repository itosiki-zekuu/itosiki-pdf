//! ページの並べ替えと、シェルフ（抜き出したページの束）。
//!
//! 並べ替えた結果は、アプリ専用フォルダに作業用のPDFとして組み立てる。編集内容もその隣に
//! 置くので、元のPDFと、その隣の編集内容ファイルには書き込まない。

use crate::document::PageInfo;
use crate::edit::{Group, Shape, State};
use crate::engine::Engine;
use crate::merge::Item;
use crate::{search, workfile, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

const SHELF_FILE: &str = "shelf.json";
/// 閉じ忘れた作業用のPDFを捨てるまで
const WORK_EXPIRE: Duration = Duration::from_secs(14 * 24 * 3600);

/// ポータブル版のデータの置き場所。exeの隣にこのフォルダーがあれば、PCには何も残さない
fn portable_dir() -> Option<PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    let find = || Some(std::env::current_exe().ok()?.parent()?.join("データ")).filter(|dir| dir.is_dir());
    DIR.get_or_init(find).clone()
}

/// アプリ専用のフォルダ
pub fn app_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("ITOSIKI_HOME") {
        return Some(dir.into());
    }
    if let Some(dir) = portable_dir() {
        return Some(dir);
    }
    if cfg!(windows) {
        return std::env::var_os("LOCALAPPDATA").map(|d| Path::new(&d).join(crate::APP_DIR));
    }
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
    data.or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share"))).map(|d| d.join(crate::APP_DIR))
}

/// 重ならない名前
fn unique() -> String {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    format!("{now:x}-{:x}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed))
}

/// 並べる1ページ。同じページを2回入れても`id`で見分ける
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub id: u64,
    pub path: PathBuf,
    pub page: usize,
    /// 追加で回す角度（右回り、90の倍数）
    pub rotate: i32,
}

/// 1ページ分の編集内容（ページ番号は0）と、そのときの大きさ・向き
struct Leaf {
    edits: State,
    size: (f32, f32),
    rotate: i32,
}

/// 並べ替えの途中経過
pub struct Book {
    dir: PathBuf,
    /// 最初に開いたPDF。並びが元に戻ったら、これをそのまま使う
    origin: PathBuf,
    /// 今のPDFの並び
    cards: Vec<Card>,
    /// 外したページの分も、戻したときのために残しておく
    leaves: HashMap<u64, Leaf>,
}

impl Book {
    /// `dir`は組み立てたPDFを置く場所
    pub fn new(dir: PathBuf, origin: PathBuf, cards: Vec<Card>) -> Self {
        Self { dir, origin, cards, leaves: HashMap::new() }
    }

    /// 作業用のフォルダ。使うときに作る
    pub fn work_dir() -> PathBuf {
        app_dir().unwrap_or_else(std::env::temp_dir).join("work").join(unique())
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// `cards`の並びのPDFを用意して、その場所を返す。編集内容はページと一緒に動く。
    /// `current`と`state`は、今の並びのPDFと編集内容
    pub fn arrange(&mut self, engine: &mut Engine, current: &Path, state: &State, cards: Vec<Card>) -> Result<PathBuf> {
        for (page, card) in self.cards.iter().enumerate() {
            let size = size(engine.page_info(current, page)?);
            self.leaves.insert(card.id, Leaf { edits: take_page(state, page), size, rotate: card.rotate });
        }
        let mut sources: HashMap<&Path, State> = HashMap::new();
        let mut arranged = State { groups: state.groups.clone(), ..Default::default() };
        for (page, card) in cards.iter().enumerate() {
            if let Entry::Vacant(leaf) = self.leaves.entry(card.id) {
                let source = sources.entry(&card.path).or_insert_with(|| workfile::load(&card.path));
                let mut edits = take_page(source, card.page);
                edits.groups = source.groups.clone();
                let size = size(engine.page_info(&card.path, card.page)?);
                leaf.insert(Leaf { edits, size, rotate: 0 });
            }
            let leaf = &self.leaves[&card.id];
            let mut edits = leaf.edits.clone();
            turn(&mut edits, leaf.size, card.rotate - leaf.rotate);
            put_page(&mut arranged, edits, page);
        }
        let untouched = cards.iter().enumerate().all(|(i, c)| c.path == self.origin && c.page == i && c.rotate % 360 == 0)
            && engine.pages(&self.origin).is_ok_and(|p| p.len() == cards.len());
        let out = if untouched { self.origin.clone() } else { self.dir.join(format!("{}.pdf", unique())) };
        if !untouched {
            let items: Vec<_> =
                cards.iter().map(|c| Item { path: c.path.clone(), page: c.page, rotate: c.rotate }).collect();
            std::fs::create_dir_all(&self.dir)?;
            engine.assemble(&items, &out)?;
        }
        workfile::save(&out, &arranged)?;
        self.cards = cards;
        Ok(out)
    }
}

/// 抜き出すページ。PDFとその編集内容、ページ番号
#[derive(Clone)]
pub struct Part {
    pub path: PathBuf,
    pub state: State,
    pub pages: Vec<usize>,
}

/// 抜き出したページを順につなげたPDFを`dir`に作る。元のPDFには触らない
pub fn combine(engine: &mut Engine, parts: &[Part], dir: &Path) -> Result<PathBuf> {
    let mut state = State { groups: parts.first().map_or_else(Vec::new, |p| p.state.groups.clone()), ..Default::default() };
    let mut items = Vec::new();
    for part in parts {
        for &page in &part.pages {
            let mut edits = take_page(&part.state, page);
            edits.groups = part.state.groups.clone();
            put_page(&mut state, edits, items.len());
            items.push(Item { path: part.path.clone(), page, rotate: 0 });
        }
    }
    std::fs::create_dir_all(dir)?;
    let out = dir.join(format!("{}.pdf", unique()));
    engine.assemble(&items, &out)?;
    workfile::save(&out, &state)?;
    Ok(out)
}

/// 作業用のフォルダを片付ける。シェルフに残したものには使わない
pub fn discard(dir: &Path) {
    let ours = app_dir().unwrap_or_else(std::env::temp_dir).join("work");
    if dir.parent() == Some(&ours) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

pub fn clean_work() {
    if let Some(dir) = app_dir() {
        search::remove_old(&dir.join("work"), WORK_EXPIRE);
    }
}

fn size(info: PageInfo) -> (f32, f32) {
    (info.width, info.height)
}

fn pick<T: Clone>(from: &[T], page: usize, at: impl Fn(&mut T) -> &mut usize) -> Vec<T> {
    let mut all = from.to_vec();
    all.retain_mut(|t| std::mem::replace(at(t), 0) == page);
    all
}

/// 1ページ分の編集内容（ページ番号は0）を、`degrees`回したときの座標で。`size`は回す前の大きさ
pub fn turned_page(state: &State, page: usize, size: (f32, f32), degrees: i32) -> State {
    let mut edits = take_page(state, page);
    turn(&mut edits, size, degrees);
    edits
}

/// 1ページ分の編集内容。レイヤーの一覧は含めない
fn take_page(state: &State, page: usize) -> State {
    State {
        groups: Vec::new(),
        regions: pick(&state.regions, page, |r| &mut r.page),
        texts: pick(&state.texts, page, |t| &mut t.page),
        boxes: pick(&state.boxes, page, |s| &mut s.page),
        arrows: pick(&state.arrows, page, |s| &mut s.page),
        edits: pick(&state.edits, page, |e| &mut e.page),
        images: pick(&state.images, page, |i| &mut i.page),
        dims: pick(&state.dims, page, |d| &mut d.line.page),
        scales: pick(&state.scales, page, |s| &mut s.page),
    }
}

fn put_page(to: &mut State, mut from: State, page: usize) {
    for region in &mut from.regions {
        let Some(name) = region.group.clone() else { continue };
        let source = from.groups.iter().find(|g| g.name == name);
        // 同じ名前でも表示の有無が違えば、消える範囲が変わらないように分ける
        let fits = |g: &Group| source.is_none_or(|s| s.on == g.on);
        let names = std::iter::once(name.clone()).chain((2..).map(|n| format!("{name} ({n})")));
        for name in names {
            match to.groups.iter().find(|g| g.name == name) {
                Some(g) if !fits(g) => continue,
                Some(_) => {}
                None => {
                    let color = source.map_or_else(|| "#2f6fed".into(), |s| s.color.clone());
                    to.groups.push(Group { name: name.clone(), color, on: source.is_none_or(|s| s.on) });
                }
            }
            region.group = Some(name);
            break;
        }
    }
    from.regions.iter_mut().for_each(|r| r.page = page);
    from.texts.iter_mut().for_each(|t| t.page = page);
    from.boxes.iter_mut().chain(&mut from.arrows).for_each(|s| s.page = page);
    from.edits.iter_mut().for_each(|e| e.page = page);
    from.images.iter_mut().for_each(|i| i.page = page);
    from.dims.iter_mut().for_each(|d| d.line.page = page);
    from.scales.iter_mut().for_each(|s| s.page = page);
    to.regions.append(&mut from.regions);
    to.texts.append(&mut from.texts);
    to.boxes.append(&mut from.boxes);
    to.arrows.append(&mut from.arrows);
    to.edits.append(&mut from.edits);
    to.images.append(&mut from.images);
    to.dims.append(&mut from.dims);
    to.scales.append(&mut from.scales);
}

/// ページを右回りに回したときの座標にする。`size`は回す前の大きさ
fn turn(state: &mut State, (w, h): (f32, f32), degrees: i32) {
    let degrees = degrees.rem_euclid(360);
    if degrees == 0 {
        return;
    }
    let point = |x: f32, y: f32| match degrees {
        90 => (h - y, x),
        180 => (w - x, h - y),
        _ => (y, w - x),
    };
    let shape = |s: &mut Shape| {
        (s.x0, s.y0) = point(s.x0, s.y0);
        (s.x1, s.y1) = point(s.x1, s.y1);
    };
    let area = |x0, y0, x1, y1| {
        let (a, b) = (point(x0, y0), point(x1, y1));
        (a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1))
    };
    for r in &mut state.regions {
        (r.x0, r.y0, r.x1, r.y1) = area(r.x0, r.y0, r.x1, r.y1);
    }
    for i in &mut state.images {
        (i.x0, i.y0, i.x1, i.y1) = area(i.x0, i.y0, i.x1, i.y1);
        i.rotate = (i.rotate + degrees).rem_euclid(360);
    }
    state.arrows.iter_mut().chain(state.dims.iter_mut().map(|d| &mut d.line)).for_each(shape);
    for s in &mut state.boxes {
        (s.x0, s.y0, s.x1, s.y1) = area(s.x0, s.y0, s.x1, s.y1);
        for [x, y] in s.rings.iter_mut().flatten() {
            [*x, *y] = match degrees {
                90 => [1. - *y, *x],
                180 => [1. - *x, 1. - *y],
                _ => [*y, 1. - *x],
            };
        }
    }
    for e in &mut state.edits {
        (e.x, e.y) = point(e.x, e.y);
    }
    // 書き足した文字は横書きのままにして、中心の位置だけ合わせる
    for t in &mut state.texts {
        let chars = |line: &str| line.chars().map(|c| if c.is_ascii() || ('｡'..='ﾟ').contains(&c) { 0.5 } else { 1. }).sum();
        let (tw, th) = (
            t.text.split('\n').map(chars).fold(0f32, f32::max) * t.size,
            t.text.split('\n').count() as f32 * t.size * 1.25,
        );
        let (x, y) = point(t.x + tw / 2., t.y + th / 2.);
        (t.x, t.y) = ((x - tw / 2.).max(0.), (y - th / 2.).max(0.));
    }
}

#[derive(Deserialize, Serialize)]
struct ShelfFile {
    name: String,
    pdf: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    from: Option<PathBuf>,
}

/// 残してあるシェルフ
#[derive(Clone, Debug, PartialEq)]
pub struct Shelf {
    pub dir: PathBuf,
    pub name: String,
    /// まだページが無ければ空
    pub pdf: PathBuf,
    /// 加工中のまま残したときの、元のPDF。保存先と名前を決めるのに使う
    pub from: Option<PathBuf>,
}

impl Shelf {
    /// ページの無いシェルフを作る
    pub fn create(name: String) -> Result<Self> {
        Self::create_in(Self::new_dir()?, name)
    }

    fn create_in(dir: PathBuf, name: String) -> Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let shelf = Self { dir, name, pdf: PathBuf::new(), from: None };
        shelf.save()?;
        Ok(shelf)
    }

    /// 加工中のまま残すときの名前
    pub fn working_name(from: &Path) -> String {
        format!("{}（加工中）", workfile::stem(from))
    }

    /// 保存するときの、最初の場所と名前。名前を変えたシェルフは、その名前にする
    pub fn save_as(&self) -> (Option<PathBuf>, String) {
        let from = self.from.as_deref();
        let dir = from.and_then(Path::parent).filter(|d| d.is_dir()).map(Path::to_owned);
        let name = from.filter(|f| self.name.starts_with(&Self::working_name(f)));
        (dir, name.map_or_else(|| self.name.clone(), |f| format!("{}_編集済", workfile::stem(f))))
    }

    pub fn is_empty(&self) -> bool {
        self.pdf.as_os_str().is_empty()
    }

    pub fn new_dir() -> Result<PathBuf> {
        Ok(app_dir().ok_or("アプリ専用のフォルダが分かりません")?.join("shelves").join(unique()))
    }

    /// 名前と、今使っているPDFを記録する
    pub fn save(&self) -> Result<()> {
        let pdf = self.pdf.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let text = serde_json::to_string_pretty(&ShelfFile { name: self.name.clone(), pdf, from: self.from.clone() })?;
        let to = self.dir.join(SHELF_FILE);
        let tmp = to.with_extension("tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &to)?;
        Ok(())
    }

    fn load(dir: PathBuf) -> Option<Self> {
        let text = std::fs::read_to_string(dir.join(SHELF_FILE)).ok()?;
        let file: ShelfFile = serde_json::from_str(&text).ok()?;
        if file.pdf.is_empty() {
            return Some(Self { dir, name: file.name, pdf: PathBuf::new(), from: file.from });
        }
        let pdf = dir.join(Path::new(&file.pdf).file_name()?);
        pdf.exists().then_some(Self { dir, name: file.name, pdf, from: file.from })
    }

    /// 新しいものから順に
    pub fn list() -> Vec<Self> {
        let Some(dir) = app_dir() else { return Vec::new() };
        let entries = std::fs::read_dir(dir.join("shelves")).into_iter().flatten().flatten();
        let mut all: Vec<_> = entries.filter_map(|e| Self::load(e.path())).collect();
        all.sort_by(|a, b| b.dir.cmp(&a.dir));
        all
    }

    /// 並べ替える前の古いPDFを捨てる。開くときに呼ぶ
    pub fn tidy(&self) {
        let keep = [self.pdf.clone(), workfile::sidecar(&self.pdf), self.dir.join(SHELF_FILE)];
        for entry in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            if !keep.contains(&entry.path()) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    pub fn delete(&self) -> Result<()> {
        if self.dir.join(SHELF_FILE).exists() {
            std::fs::remove_dir_all(&self.dir)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::Region;

    #[test]
    fn combined_shapes_turn_with_the_page() {
        let rings = vec![vec![[0., 0.], [1., 0.25], [0.5, 1.]]];
        let shape = Shape { page: 0, x0: 10., y0: 20., x1: 50., y1: 100., color: None, width: 1., round: false, plain: false, rings };
        let corners = shape.outline().concat();
        for (degrees, place) in [(90, (|[x, y]| [400. - y, x]) as fn([f32; 2]) -> [f32; 2]), (180, |[x, y]| [300. - x, 400. - y]), (270, |[x, y]| [y, 300. - x])] {
            let mut state = State { boxes: vec![shape.clone()], ..Default::default() };
            turn(&mut state, (300., 400.), degrees);
            assert_eq!(state.boxes[0].outline().concat(), corners.iter().copied().map(place).collect::<Vec<_>>(), "{degrees}");
        }
    }

    /// 元のPDFのどのページかを、画像の色で見分ける
    fn page(dir: &Path, name: &str, color: [u8; 3]) -> PathBuf {
        let path = dir.join(name).with_extension("png");
        image::RgbImage::from_pixel(400, 400, image::Rgb(color)).save(&path).unwrap();
        crate::picture::to_pdf(&path, dir).unwrap()
    }

    /// 真ん中の色（BGR）と、ページの幅
    fn look(engine: &mut Engine, path: &Path, page: usize) -> ([u8; 3], f32) {
        let width = engine.pages(path).unwrap()[page].width;
        let image = engine.render(path, page, 72.).unwrap();
        let at = (image.height / 2 * image.width + image.width / 2) as usize * 4;
        (image.bgra[at..at + 3].try_into().unwrap(), width)
    }

    /// 作ったばかりのシェルフは空で、読み直しても空のまま。中身のPDFが消えたものとは区別する
    #[test]
    fn a_new_shelf_is_empty() {
        let dir = std::env::temp_dir().join(format!("itosiki_empty_shelf_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let shelf = Shelf::create_in(dir.clone(), "取説".into()).unwrap();
        assert!(shelf.is_empty());
        assert_eq!(Shelf::load(dir.clone()), Some(shelf.clone()));
        let filled = Shelf { pdf: dir.join("a.pdf"), ..shelf };
        filled.save().unwrap();
        assert_eq!(Shelf::load(dir.clone()), None);
        std::fs::write(&filled.pdf, "").unwrap();
        assert_eq!(Shelf::load(dir.clone()), Some(filled));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 加工中のまま残したシェルフは、元のPDFの隣に「_編集済」で保存する。名前を変えたら、その名前にする
    #[test]
    fn a_kept_shelf_saves_beside_its_pdf() {
        let dir = std::env::temp_dir().join(format!("itosiki_kept_shelf_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let from = dir.join("図面.pdf");
        let mut shelf = Shelf::create_in(dir.clone(), Shelf::working_name(&from)).unwrap();
        assert_eq!(shelf.save_as(), (None, "図面（加工中）".to_owned()));
        shelf.from = Some(from);
        shelf.save().unwrap();
        let mut shelf = Shelf::load(dir.clone()).unwrap();
        assert_eq!(shelf.save_as(), (Some(dir.clone()), "図面_編集済".to_owned()));
        shelf.name = "客先用".into();
        assert_eq!(shelf.save_as(), (Some(dir.clone()), "客先用".to_owned()));
        // 前の版が作ったシェルフも読める
        std::fs::write(dir.join(SHELF_FILE), r#"{"name":"取説","pdf":""}"#).unwrap();
        assert_eq!(Shelf::load(dir.clone()).unwrap().save_as(), (None, "取説".to_owned()));
        // 元のフォルダが無くなっていたら、場所は決めない
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(shelf.save_as().0, None);
    }

    /// 別々のPDFのページを混ぜて回せ、範囲が付いてきて、元のファイルは変わらない
    #[test]
    fn mixes_pages_of_several_files() {
        crate::engine::run(|engine| {
            let dir = std::env::temp_dir().join(format!("itosiki_mix_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let (red, blue) = (page(&dir, "赤", [255, 0, 0]), page(&dir, "青", [0, 0, 255]));
            let mut state = workfile::default_state();
            state.regions.push(Region { page: 0, x0: 10., y0: 20., x1: 60., y1: 40., ..Default::default() });
            workfile::save(&blue, &state).unwrap();
            let files = || [&red, &blue].map(|p| std::fs::read(p).unwrap());
            let before = files();
            let card = |id, path: &Path, rotate| Card { id, path: path.into(), page: 0, rotate };

            let mut book = Book::new(dir.join("shelf"), PathBuf::new(), Vec::new());
            let cards = vec![card(1, &red, 0), card(2, &blue, 90), card(3, &red, 180)];
            let first = book.arrange(engine, Path::new(""), &workfile::default_state(), cards).unwrap();
            assert_eq!([0, 1, 2].map(|p| look(engine, &first, p)), [([0, 0, 255], 595.), ([255, 0, 0], 842.), ([0, 0, 255], 595.)]);
            let state = workfile::load(&first);
            let r = &state.regions[0];
            assert_eq!((r.page, r.x0, r.y0, r.x1, r.y1), (1, 802., 10., 822., 60.));

            // 2枚を外す。残りは続けて並べ替えられる
            let second = book.arrange(engine, &first, &state, vec![card(2, &blue, 0)]).unwrap();
            assert_eq!(engine.pages(&second).unwrap().len(), 1);
            assert_eq!(look(engine, &second, 0), ([255, 0, 0], 595.));
            assert_eq!(workfile::load(&second).regions[0].x0, 10.);
            assert!(files() == before, "元のファイルが変わった");
            std::fs::remove_dir_all(&dir).unwrap();
            Ok(())
        })
        .unwrap();
    }
}

/// 編集内容を焼き込んで確かめる試験
#[cfg(test)]
mod edited_tests {
    use super::*;
    use crate::edit::{Region, Text, TextEdit};

    /// ページ番号を書いた300x400のPDFと、2ページ目の編集内容
    fn manual(dir: &Path) -> PathBuf {
        let contents = [1, 2, 3].map(|i| format!("10 10 50 50 re S BT /F 20 Tf 50 300 Td (P{i}) Tj ET"));
        let path = dir.join("取説.pdf");
        std::fs::write(&path, crate::pdf::plain("/MediaBox[0 0 300 400]", &contents.each_ref().map(|c| c.as_str()))).unwrap();
        let mut state = workfile::default_state();
        state.groups[0].on = false;
        state.regions.push(Region { page: 1, x0: 10., y0: 20., x1: 60., y1: 40., group: Some("レイヤー1".into()), ..Default::default() });
        state.edits.push(TextEdit { page: 1, x: 50., y: 100., old: "P2".into(), text: "Q2".into(), size: None, color: None });
        state.texts.push(Text { page: 1, x: 100., y: 100., text: "注意".into(), size: 10., color: None, bg: false });
        workfile::save(&path, &state).unwrap();
        path
    }

    fn texts(engine: &mut Engine, pdf: &Path, state: &State, out: &Path) -> Vec<String> {
        engine.export(pdf, state, None, out, false).unwrap();
        let pages = engine.pages(out).unwrap().len();
        (0..pages)
            .map(|p| engine.text_runs(out, p, &[]).unwrap().iter().map(|r| r.text.clone()).collect::<Vec<_>>().join(" "))
            .collect()
    }

    /// 抜き出して回しても編集内容が付いてきて、元のファイルは変わらない
    #[test]
    fn edits_follow_pages_and_the_source_stays_untouched() {
        crate::engine::run(|engine| {
            let dir = std::env::temp_dir().join(format!("itosiki_book_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let source = manual(&dir);
            let kept = |path: &Path| (std::fs::read(path).unwrap(), std::fs::metadata(path).unwrap().modified().unwrap());
            let files = || kept(&source);
            let before = files();
            let card = |id, page, rotate| Card { id, path: source.clone(), page, rotate };

            let mut book = Book::new(dir.join("shelf"), PathBuf::new(), Vec::new());
            let first = book.arrange(engine, Path::new(""), &workfile::default_state(), vec![card(1, 2, 0), card(2, 1, 90)]).unwrap();
            let state = workfile::load(&first);
            assert_eq!(engine.pages(&first).unwrap()[1].width, 400.);
            let r = &state.regions[0];
            assert_eq!((r.page, r.x0, r.y0, r.x1, r.y1), (1, 360., 10., 380., 60.));
            // 隠してあるレイヤーの範囲は、混ぜても消えない
            assert_eq!(r.group.as_deref(), Some("レイヤー1 (2)"));
            assert!(!state.groups.iter().find(|g| g.name == "レイヤー1 (2)").unwrap().on);
            assert_eq!(texts(engine, &first, &state, &dir.join("a.pdf")), ["P3", "Q2 注意"]);

            // 2ページ目を外してから戻すと、編集内容も戻る
            let second = book.arrange(engine, &first, &state, vec![card(1, 2, 0)]).unwrap();
            let state = workfile::load(&second);
            assert_eq!((state.regions.len(), state.edits.len()), (0, 0));
            let third = book.arrange(engine, &second, &state, vec![card(2, 1, 0), card(1, 2, 0)]).unwrap();
            let state = workfile::load(&third);
            let r = &state.regions[0];
            assert_eq!((r.page, r.x0, r.y0, r.x1, r.y1), (0, 10., 20., 60., 40.));
            assert_eq!((state.texts[0].x, state.texts[0].y), (100., 100.));
            assert_eq!(texts(engine, &third, &state, &dir.join("b.pdf")), ["Q2 注意", "P3"]);

            // 続けて別のページを足しても、それぞれの編集内容が付いてくる
            let part = |path: &Path, pages| Part { path: path.into(), state: workfile::load(path), pages };
            let more = combine(engine, &[part(&third, vec![0, 1]), part(&source, vec![1, 0])], &dir.join("shelf")).unwrap();
            let state = workfile::load(&more);
            assert_eq!(texts(engine, &more, &state, &dir.join("c.pdf")), ["Q2 注意", "P3", "Q2 注意", "P1"]);
            assert!(state.by_page()[&2].regions.is_empty(), "隠してある範囲は仕上がりに出ない");

            assert!(files() == before, "元のファイルが変わった");
            std::fs::remove_dir_all(&dir).unwrap();
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn returns_to_the_original_when_nothing_changed() {
        crate::engine::run(|engine| {
            let dir = std::env::temp_dir().join(format!("itosiki_book2_{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let source = manual(&dir);
            let cards: Vec<_> = (0..3).map(|p| Card { id: p as u64, path: source.clone(), page: p, rotate: 0 }).collect();
            let mut book = Book::new(dir.join("work"), source.clone(), cards.clone());
            let mut swapped = cards.clone();
            swapped.swap(0, 1);
            let state = workfile::load(&source);
            let work = book.arrange(engine, &source, &state, swapped).unwrap();
            assert_ne!(work, source);
            let state = workfile::load(&work);
            assert_eq!(state.edits[0].page, 0);
            assert_eq!(book.arrange(engine, &work, &state, cards).unwrap(), source);
            assert_eq!(workfile::load(&source).edits[0].page, 1);
            std::fs::remove_dir_all(&dir).unwrap();
            Ok(())
        })
        .unwrap();
    }
}
