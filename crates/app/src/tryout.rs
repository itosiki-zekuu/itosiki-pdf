//! マクロでできるPDFの仕上がりを見せる。試したときは一時の場所に作り、閉じると消す。

use crate::icons::Icon;
use crate::pages::to_texture;
use crate::theme::{self, button, icon_button, tip};
use gpui::{prelude::*, *};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use itosiki_cli::batch::{self, Out};
use itosiki_core::{Result, engine};

/// 描く細かさの上限（1ptあたりの画素）
const FINEST: f32 = 4.;
/// ページの周りの余白
const EDGE: f32 = 14.;

/// 試して作ったPDFの置き場所
struct Made(PathBuf);

impl Made {
    fn new() -> Result<Self> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!("try-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let dir = crate::print_dir().join(name);
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for Made {
    fn drop(&mut self) {
        // 消せなかった物は、次に始めるときに消す
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Sheet {
    name: SharedString,
    pdf: PathBuf,
    page: usize,
    size: (f32, f32),
}

/// 見せるPDFの、全部のページ
pub struct Sheets {
    list: Vec<Sheet>,
    made: Option<Made>,
}

impl Sheets {
    /// 保存しないで、仕上がりだけを作る
    pub fn made(script: &str, files: &[PathBuf]) -> Result<Self> {
        let made = Made::new()?;
        let out = Out { dir: made.0.clone(), overwrite: true };
        let mut names = Vec::new();
        for report in batch::run(script, files, Some(&out), &|_, _| true)? {
            if let Some(e) = report.error {
                return Err(e.into());
            }
            // Excelの一覧はページにできない
            if !report.is_list() {
                names.extend(report.saved);
            }
        }
        Ok(Self { list: sheets(&made.0, &names)?, made: Some(made) })
    }

    /// もう保存してあるPDF
    pub fn saved(dir: &Path, names: &[String]) -> Result<Self> {
        Ok(Self { list: sheets(dir, names)?, made: None })
    }
}

fn sheets(dir: &Path, names: &[String]) -> Result<Vec<Sheet>> {
    let mut list = Vec::new();
    for name in names {
        let pdf = dir.join(name);
        let path = pdf.clone();
        let pages = engine::run(move |e| e.pages(&path))?;
        let name = SharedString::from(name.clone());
        list.extend(pages.iter().enumerate().map(|(page, p)| Sheet { name: name.clone(), pdf: pdf.clone(), page, size: (p.width.max(1.), p.height.max(1.)) }));
    }
    if list.is_empty() {
        return Err("できるPDFがありません".into());
    }
    Ok(list)
}

struct Drawn {
    at: usize,
    scale: f32,
    image: Arc<RenderImage>,
}

/// 「戻る」を押した
pub struct Back;

pub struct Tryout {
    sheets: Sheets,
    at: usize,
    large: bool,
    /// ページを置ける広さ
    room: Size<f32>,
    drawn: Option<Drawn>,
    drawing: bool,
    unreadable: Option<(usize, SharedString)>,
    scroll: ScrollHandle,
    _release: Subscription,
}

impl EventEmitter<Back> for Tryout {}

impl Tryout {
    pub fn new(sheets: Sheets, cx: &mut Context<Self>) -> Self {
        let release = cx.on_release(|this, cx| {
            if let Some(old) = this.drawn.take() {
                cx.drop_image(old.image, None);
            }
        });
        Self {
            sheets,
            at: 0,
            large: false,
            room: Size::default(),
            drawn: None,
            drawing: false,
            unreadable: None,
            scroll: ScrollHandle::new(),
            _release: release,
        }
    }

    pub fn turn(&mut self, by: isize, cx: &mut Context<Self>) {
        self.at = self.at.saturating_add_signed(by).min(self.sheets.list.len() - 1);
        self.scroll.set_offset(Point::default());
        cx.notify();
    }

    fn draw(&mut self, scale: f32, cx: &mut Context<Self>) {
        let at = self.at;
        let done = self.drawn.as_ref().is_some_and(|d| d.at == at && d.scale == scale);
        if done || self.drawing || self.unreadable.as_ref().is_some_and(|(i, _)| *i == at) {
            return;
        }
        self.drawing = true;
        let (pdf, page) = (self.sheets.list[at].pdf.clone(), self.sheets.list[at].page);
        let task = cx.background_executor().spawn(async move { to_texture(engine::run(move |e| e.view(&pdf, page))?.render(scale)?) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.drawing = false;
                match result {
                    Ok(image) => {
                        if let Some(old) = this.drawn.replace(Drawn { at, scale, image }) {
                            cx.drop_image(old.image, None);
                        }
                    }
                    Err(e) => this.unreadable = Some((at, e.to_string().into())),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn paper(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        let (width, height) = self.sheets.list[self.at].size;
        let (across, down) = ((self.room.width - EDGE * 2.) / width, (self.room.height - EDGE * 2.) / height);
        let whole = across.min(down).max(0.01);
        let zoom = if self.large { across.max(whole * 2.) } else { whole };
        self.draw((zoom * window.scale_factor()).clamp(0.05, FINEST), cx);
        let image = self.drawn.as_ref().filter(|d| d.at == self.at);
        let image = image.map(|d| img(ImageSource::Render(d.image.clone())).object_fit(ObjectFit::Fill).size_full());
        let trouble = self.unreadable.as_ref().filter(|(i, _)| *i == self.at);
        div()
            .flex_none()
            .ml(px(((self.room.width - width * zoom) / 2.).max(EDGE)))
            .mt(px(((self.room.height - height * zoom) / 2.).max(EDGE)))
            .mb(px(EDGE))
            .w(px(width * zoom))
            .h(px(height * zoom))
            .bg(white())
            .shadow_md()
            .children(image)
            .children(trouble.map(|(_, e)| div().p(px(10.)).text_color(rgb(theme::WARN)).child(e.clone())))
    }
}

impl Render for Tryout {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let edge = |b: Stateful<Div>| b.border_color(rgb(theme::LINE));
        let (count, name) = (self.sheets.list.len(), self.sheets.list[self.at].name.clone());
        let title = if self.sheets.made.is_some() { "仕上がり（まだ保存していません）" } else { "できたPDF" };
        let turn = |id, icon, by: isize, help| {
            let end = if by < 0 { self.at == 0 } else { self.at + 1 == count };
            icon_button(id, icon).tooltip(tip(help)).map(|b| theme::unusable(b, end)).on_click(cx.listener(move |this, _, _, cx| this.turn(by, cx)))
        };
        let large = |this: &mut Self, cx: &mut Context<Self>| {
            this.large = !this.large;
            this.scroll.set_offset(Point::default());
            cx.notify();
        };
        let head = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(edge(button("try-back", "← 手順に戻る")).tooltip(tip("Esc")).on_click(cx.listener(|_, _, _, cx| cx.emit(Back))))
            .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(rgb(theme::MUTED)).child(name))
            .child(turn("try-before", Icon::Left, -1, "前のページ (←)"))
            .child(format!("{} / {count}", self.at + 1))
            .child(turn("try-after", Icon::Right, 1, "次のページ (→)"))
            .child(edge(button("try-large", if self.large { "全体" } else { "拡大" })).on_click(cx.listener(move |this, _, _, cx| large(this, cx))));
        let this = cx.weak_entity();
        let measure = canvas(
            move |bounds, _, cx| {
                let room = bounds.size.map(f32::from);
                // 描いている途中では変えられないので、終わってから
                cx.defer(move |cx| {
                    let _ = this.update(cx, |this, cx| {
                        if this.room != room {
                            this.room = room;
                            cx.notify();
                        }
                    });
                });
            },
            |_, _, _, _| {},
        );
        let paper = (self.room.width > EDGE * 2.).then(|| self.paper(window, cx));
        let desk = div()
            .id("try-desk")
            .track_scroll(&self.scroll)
            .size_full()
            .overflow_scroll()
            .children(paper)
            .on_click(cx.listener(move |this, _, _, cx| large(this, cx)));
        div().flex_1().min_h_0().flex().flex_col().gap(px(8.)).px(px(18.)).py(px(12.)).child(head).child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .rounded(px(10.))
                .bg(rgb(theme::DESK))
                .child(measure.absolute().size_full())
                .child(desk),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Made, Sheets};

    #[test]
    fn trial_leaves_nothing_behind() {
        let from = Made::new().unwrap();
        let pdf = from.0.join("元.pdf");
        let text = "%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n\
            3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 100]>>endobj\ntrailer<</Root 1 0 R>>\n";
        std::fs::write(&pdf, text).unwrap();
        let sheets = Sheets::made("pdf.save(\"写し\"); pdf.save(\"もう1つ\"); pdf.row(\"一覧\", [\"数\"], [1]);", &[pdf]).unwrap();
        assert_eq!(sheets.list.iter().map(|s| (&*s.name, s.page, s.size)).collect::<Vec<_>>(), [("写し.pdf", 0, (200., 100.)), ("もう1つ.pdf", 0, (200., 100.))]);
        let dir = sheets.made.as_ref().unwrap().0.clone();
        assert!(dir.exists());
        drop(sheets);
        assert!(!dir.exists());
        assert_eq!(std::fs::read_dir(&from.0).unwrap().count(), 1);
    }
}
