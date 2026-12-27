//! 印刷。プリンターと用紙を調べ、ページを画像にしてそのまま送る。選ぶ画面は`print_dialog`にある。
//! ほかのPDFアプリは使わない。unsafeはこのファイルの`win`だけに置く
#![cfg_attr(not(windows), allow(dead_code))]

use itosiki_core::document::PageView;
use itosiki_core::Result;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

/// これより細かくは描かない。紙では見分けがつかず、送る量だけが増える
const MAX_DPI: f64 = 600.0;
/// 一度に送る画像の一辺
const TILE: usize = 512;

/// 印刷の大きさ
#[derive(Clone, Copy, PartialEq)]
pub enum Scaling {
    /// 印刷できる範囲いっぱいに合わせる
    Fit,
    /// 100%。用紙の真中に置く
    Actual,
}

/// 印刷するもの
#[derive(Clone)]
pub struct Job {
    pub pdf: PathBuf,
    /// プリンターの一覧に出る名前
    pub name: String,
    pub setup: Setup,
    /// 印刷するページ。この順に送る
    pub order: Vec<usize>,
    pub copies: usize,
    pub scaling: Scaling,
    /// 紙の代わりに書き出すファイル（PDFへの出力など）。無ければプリンターに任せる
    pub output: Option<PathBuf>,
}

/// 使うプリンターと、その用紙などの設定
#[derive(Clone)]
pub struct Setup {
    pub printer: String,
    pub sheet: Sheet,
    /// プリンター側で設定されている部数
    pub copies: usize,
    /// プリンターが自分で繰り返せる部数
    most: usize,
    /// Windowsの設定（DEVMODE）。後ろにドライバーの分が続く
    mode: Vec<u64>,
}

#[derive(Clone, PartialEq)]
pub enum Status {
    /// プリンターを準備している
    Preparing,
    /// 送ったページ数と、全部のページ数
    Sending(usize, usize),
    Sent(usize),
    Cancelled,
    Failed(String),
}

impl Status {
    pub fn is_over(&self) -> bool {
        matches!(self, Self::Sent(_) | Self::Cancelled | Self::Failed(_))
    }
}

static RUNNING: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

/// 別スレッドで印刷する。画面を止めないため、進み具合は返した値を見て知る
pub fn start(job: Job) -> Arc<Mutex<Status>> {
    let status = Arc::new(Mutex::new(Status::Preparing));
    let shared = status.clone();
    *RUNNING.0.lock().unwrap() += 1;
    std::thread::spawn(move || {
        let tell = |now| *shared.lock().unwrap() = now;
        // 途中で落ちても、終わるのを待っている所を止めたままにしない
        let run = std::panic::AssertUnwindSafe(|| send(&job, &tell));
        let result = std::panic::catch_unwind(run).unwrap_or_else(|_| Err("印刷が途中で止まりました".into()));
        tell(match result {
            Ok(Some(count)) => Status::Sent(count),
            Ok(None) => Status::Cancelled,
            Err(e) => Status::Failed(e.to_string()),
        });
        *RUNNING.0.lock().unwrap() -= 1;
        RUNNING.1.notify_all();
    });
    status
}

/// プリンターの設定画面の親にする窓
pub fn owner(window: &gpui::Window) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get(),
        _ => 0,
    }
}

/// 送っている途中の印刷が終わるまで待つ。アプリを終えるときに使う
pub fn wait() {
    let running = RUNNING.0.lock().unwrap();
    drop(RUNNING.1.wait_while(running, |n| *n > 0));
}

/// 使えるプリンターの名前と、Windowsで「通常使うプリンター」。遅いことがあるので、画面とは別の所で呼ぶ
#[cfg(windows)]
pub fn printers() -> Result<(Vec<String>, Option<String>)> {
    win::printers()
}

/// プリンターの、普段の設定
#[cfg(windows)]
pub fn setup(printer: &str) -> Result<Setup> {
    let mode = win::exchange(printer, None, None)?.ok_or("プリンターの設定を読めませんでした")?;
    win::setup(printer, mode)
}

/// プリンターの設定画面で、用紙や両面などを選んでもらう。取りやめたときは`None`
#[cfg(windows)]
pub fn change(setup: &Setup, owner: isize) -> Result<Option<Setup>> {
    let mode = win::exchange(&setup.printer, Some(&setup.mode), Some(owner))?;
    mode.map(|mode| win::setup(&setup.printer, mode)).transpose()
}

#[cfg(not(windows))]
const ONLY_WINDOWS: &str = "印刷できるのはWindowsだけです";

#[cfg(not(windows))]
pub fn printers() -> Result<(Vec<String>, Option<String>)> {
    Err(ONLY_WINDOWS.into())
}

#[cfg(not(windows))]
pub fn setup(_: &str) -> Result<Setup> {
    Err(ONLY_WINDOWS.into())
}

#[cfg(not(windows))]
pub fn change(_: &Setup, _: isize) -> Result<Option<Setup>> {
    Err(ONLY_WINDOWS.into())
}

/// 送ったページ数を返す。取りやめたときは`None`
#[cfg(windows)]
fn send(job: &Job, tell: &dyn Fn(Status)) -> Result<Option<usize>> {
    use itosiki_core::engine;
    let pdf = job.pdf.clone();
    let pages = engine::run(move |e| e.pages(&pdf))?;
    if job.order.is_empty() || job.order.iter().any(|&page| page >= pages.len()) {
        return Err("印刷するページがありません".into());
    }
    // 部数を任せられないプリンターには、こちらで繰り返し送る
    let (copies, repeat) = if job.copies <= job.setup.most { (job.copies, 1) } else { (1, job.copies) };
    let printer = win::Printer::open(&job.setup, copies)?;
    let sheet = printer.sheet()?;
    if !printer.begin(&job.name, job.output.as_deref())? {
        return Ok(None);
    }
    let total = job.order.len() * repeat;
    for (done, &page) in job.order.iter().cycle().take(total).enumerate() {
        tell(Status::Sending(done, total));
        let pdf = job.pdf.clone();
        let view = engine::run(move |e| e.view(&pdf, page))?;
        let place = Place::new((pages[page].width.into(), pages[page].height.into()), &sheet, job.scaling);
        if !printer.page(|| draw(&view, &place, &sheet, |tile| printer.paint(tile)))? {
            return Ok(None);
        }
    }
    printer.end()?;
    Ok(Some(total))
}

#[cfg(not(windows))]
fn send(_: &Job, _: &dyn Fn(Status)) -> Result<Option<usize>> {
    Err(ONLY_WINDOWS.into())
}

/// 用紙。長さはプリンターの画素数
#[derive(Clone, Copy)]
pub struct Sheet {
    dpi: [f64; 2],
    /// 印刷できる範囲。原点はここの左上
    area: [f64; 2],
    paper: [f64; 2],
    /// 用紙の端から、印刷できる範囲まで
    margin: [f64; 2],
}

/// 紙に載った様子。画面で見せるため、ページの上を上に向ける。長さはpt
pub struct Layout {
    pub paper: [f64; 2],
    /// 印刷できる範囲と、ページの範囲（左、上、右、下）
    pub area: [f64; 4],
    pub page: [f64; 4],
    /// ページの大きさの何倍で印刷するか
    pub zoom: f64,
}

impl Layout {
    /// 印刷されない部分があるか。1pt未満は丸めによるずれとみなす
    pub fn overflows(&self) -> bool {
        let (a, p) = (&self.area, &self.page);
        p[0] < a[0] - 1.0 || p[1] < a[1] - 1.0 || p[2] > a[2] + 1.0 || p[3] > a[3] + 1.0
    }
}

impl Sheet {
    /// 印刷するときと同じ計算で、`page`（pt）の載り方を求める
    pub fn layout(&self, page: (f64, f64), scaling: Scaling) -> Layout {
        let place = Place::new(page, self, scaling);
        let pt = |i: usize, dots: f64| dots / self.dpi[i] * 72.0;
        let paper = [0, 1].map(|i| pt(i, self.paper[i]));
        let place_on = |[x, y]: [Range<f64>; 2]| {
            let edge = |i: usize, dots: f64| pt(i, dots + self.margin[i]);
            let [left, top, right, bottom] = [edge(0, x.start), edge(1, y.start), edge(0, x.end), edge(1, y.end)];
            // 倒して印刷するページは、紙の方を回して見せる
            if place.turn { [paper[1] - bottom, left, paper[1] - top, right] } else { [left, top, right, bottom] }
        };
        let area = place_on(self.area.map(|long| 0.0..long));
        let on = place_on(place.target(0..place.width, 0..place.height).map(|r| r.start.into()..r.end.into()));
        let paper = if place.turn { [paper[1], paper[0]] } else { paper };
        Layout { paper, area, page: on, zoom: (on[2] - on[0]) / page.0 }
    }

    /// 用紙の名前と大きさ
    pub fn describe(&self) -> String {
        let mm = [0, 1].map(|i| (self.paper[i] / self.dpi[i] * 25.4).round() as i32);
        let (short, long) = (mm[0].min(mm[1]), mm[0].max(mm[1]));
        let known = [("A3", 297, 420), ("A4", 210, 297), ("A5", 148, 210), ("B4", 257, 364), ("B5", 182, 257)];
        let name = known.iter().find(|(_, w, h)| short.abs_diff(*w) <= 1 && long.abs_diff(*h) <= 1);
        let size = format!("{short} × {long} mm");
        name.map_or(size.clone(), |(name, ..)| format!("{name}（{size}）"))
    }
}

/// ページを用紙のどこに、どの大きさで描くか
struct Place {
    /// 描くときの倍率と、その画素数
    scale: f32,
    width: usize,
    height: usize,
    /// ページの上を、用紙の左に向ける
    turn: bool,
    origin: [f64; 2],
    /// 描いた1画素の、用紙での大きさ
    step: [f64; 2],
}

impl Place {
    fn new((width, height): (f64, f64), sheet: &Sheet, scaling: Scaling) -> Self {
        let room = [0, 1].map(|i| sheet.area[i] / sheet.dpi[i] * 72.0);
        // 用紙とページの縦横が違うときは、横に倒して合わせる
        let turn = width != height && (width > height) != (room[0] > room[1]);
        let page = if turn { [height, width] } else { [width, height] };
        let zoom = match scaling {
            Scaling::Fit => (room[0] / page[0]).min(room[1] / page[1]),
            Scaling::Actual => 1.0,
        };
        let dpi = sheet.dpi[0].min(sheet.dpi[1]).min(MAX_DPI);
        let origin = [0, 1].map(|i| {
            let long = page[i] * zoom / 72.0 * sheet.dpi[i];
            let left = match scaling {
                Scaling::Fit => (sheet.area[i] - long) / 2.0,
                Scaling::Actual => (sheet.paper[i] - long) / 2.0 - sheet.margin[i],
            };
            left.round()
        });
        let scale = zoom * dpi / 72.0;
        let pixels = |long: f64| (long * scale).max(1.0) as usize;
        let (width, height) = (pixels(width), pixels(height));
        Self { scale: scale as f32, width, height, turn, origin, step: sheet.dpi.map(|d| d / dpi) }
    }

    /// 描いた画像の一部が、用紙で占める範囲。隣とは同じ端を使うので、すき間も重なりもできない
    fn target(&self, x: Range<usize>, y: Range<usize>) -> [Range<i32>; 2] {
        let spans = if self.turn { [y, self.width - x.end..self.width - x.start] } else { [x, y] };
        let mut axis = 0;
        spans.map(|span| {
            let edge = |at: usize| (self.origin[axis] + at as f64 * self.step[axis]).round() as i32;
            let range = edge(span.start)..edge(span.end);
            axis += 1;
            range
        })
    }
}

/// プリンターへ送る画像。行は下から並べ、4バイトに揃える（Windowsの画像の決まり）
struct Tile {
    to: [Range<i32>; 2],
    width: usize,
    height: usize,
    /// 1画素のバイト数。色が無ければ1、あれば3（BGR）
    depth: usize,
    data: Vec<u8>,
}

impl Tile {
    /// 帯状に描いた画像（BGRA）から切り出す。真っ白なら`None`
    fn cut(bgra: &[u8], stride: usize, x: Range<usize>, height: usize, turn: bool) -> Option<(usize, usize, usize, Vec<u8>)> {
        let pixels = bgra.as_chunks::<4>().0;
        let all = |test: fn(&[u8; 4]) -> bool| (0..height).all(|y| pixels[y * stride..][x.clone()].iter().all(test));
        if all(|p| p[..3] == [255; 3]) {
            return None;
        }
        let depth = if all(|p| p[0] == p[1] && p[1] == p[2]) { 1 } else { 3 };
        let (w, h) = if turn { (height, x.len()) } else { (x.len(), height) };
        let line = (w * depth).next_multiple_of(4);
        let mut data = vec![0; line * h];
        for (up, out) in data.chunks_exact_mut(line).enumerate() {
            let down = h - 1 - up;
            for (across, out) in out.chunks_exact_mut(depth).take(w).enumerate() {
                let (px, py) = if turn { (x.end - 1 - down, across) } else { (x.start + across, down) };
                out.copy_from_slice(&pixels[py * stride + px][..depth]);
            }
        }
        Some((w, h, depth, data))
    }
}

/// ページを帯に分けて描き、さらに小さく切って`paint`に渡す。白い所と用紙の外は渡さない
fn draw(view: &PageView, place: &Place, sheet: &Sheet, mut paint: impl FnMut(&Tile) -> Result<()>) -> Result<()> {
    let hidden = |to: &[Range<i32>; 2]| (0..2).any(|i| to[i].is_empty() || to[i].end <= 0 || f64::from(to[i].start) >= sheet.area[i]);
    for top in (0..place.height).step_by(TILE) {
        let bottom = (top + TILE).min(place.height);
        if hidden(&place.target(0..place.width, top..bottom)) {
            continue;
        }
        let image = view.render_area(place.scale, 0, top as i32, place.width as i32, (bottom - top) as i32)?;
        let (width, height) = (image.width as usize, image.height as usize);
        for left in (0..width).step_by(TILE) {
            let x = left..(left + TILE).min(width);
            let to = place.target(x.clone(), top..top + height);
            if hidden(&to) {
                continue;
            }
            if let Some((width, height, depth, data)) = Tile::cut(&image.bgra, width, x, height, place.turn) {
                paint(&Tile { to, width, height, depth, data })?;
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
mod win {
    use super::{Result, Setup, Sheet, Tile};
    use std::cell::Cell;
    use std::path::Path;
    use windows::Win32::Foundation::{ERROR_CANCELLED, ERROR_PRINT_CANCELLED, GetLastError, HWND, WIN32_ERROR};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::Graphics::Printing::*;
    use windows::Win32::Storage::Xps::{AbortDoc, DC_COPIES, DOCINFOW, DeviceCapabilitiesW, EndDoc, EndPage, StartDocW, StartPage};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize};
    use windows::core::{HSTRING, PCWSTR, PWSTR};

    /// 選ばれたプリンター。印刷の途中で手放すと、その印刷を取り消す
    pub struct Printer {
        dc: HDC,
        open: Cell<bool>,
    }

    pub fn printers() -> Result<(Vec<String>, Option<String>)> {
        let kinds = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
        let (mut needed, mut count) = (0, 0);
        // SAFETY: bufferは名前を写し終えるまで生きている。PRINTER_INFO_4Wに合う並びで、長さは聞いた分だけある
        let names = unsafe {
            // 1度目は長さを聞くだけ
            let _ = EnumPrintersW(kinds, PCWSTR::null(), 4, None, &mut needed, &mut count);
            let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
            if needed > 0 {
                let bytes = std::slice::from_raw_parts_mut(buffer.as_mut_ptr().cast::<u8>(), buffer.len() * 8);
                EnumPrintersW(kinds, PCWSTR::null(), 4, Some(bytes), &mut needed, &mut count)
                    .map_err(|e| format!("プリンターの一覧を読めませんでした（{}）", e.message()))?;
            }
            let found = std::slice::from_raw_parts(buffer.as_ptr().cast::<PRINTER_INFO_4W>(), count as usize);
            found.iter().filter_map(|info| info.pPrinterName.to_string().ok()).collect()
        };
        let mut buffer = [0u16; 512];
        let mut len = buffer.len() as u32;
        // SAFETY: 長さを渡しているので、bufferの外には書かれない
        let usual = unsafe { GetDefaultPrinterW(Some(PWSTR(buffer.as_mut_ptr())), &mut len) }.as_bool();
        Ok((names, usual.then(|| String::from_utf16_lossy(&buffer[..(len as usize).saturating_sub(1)]))))
    }

    /// プリンターの設定を読む。`from`があれば、それを今の設定に合うよう整える。
    /// `owner`があれば設定画面を出し、取りやめたときは`None`
    pub fn exchange(printer: &str, from: Option<&[u64]>, owner: Option<isize>) -> Result<Option<Vec<u64>>> {
        let name = HSTRING::from(printer);
        let mut handle = PRINTER_HANDLE::default();
        let mut flags = DM_OUT_BUFFER.0;
        if from.is_some() {
            flags |= DM_IN_BUFFER.0;
        }
        if owner.is_some() {
            flags |= DM_IN_PROMPT.0;
        }
        // SAFETY: modeはドライバーが答えた長さだけある。handleは下で閉じる
        let (done, mode) = unsafe {
            OpenPrinterW(&name, &mut handle, None).map_err(|e| format!("「{printer}」につながりませんでした（{}）", e.message()))?;
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let size = DocumentPropertiesW(None, handle, &name, None, None, 0);
            let mut mode = vec![0u64; (size.max(0) as usize).div_ceil(8)];
            let done = if size as usize >= size_of::<DEVMODEW>() && size > 0 {
                let owner = owner.map(|w| HWND(w as *mut _));
                DocumentPropertiesW(owner, handle, &name, Some(mode.as_mut_ptr().cast()), from.map(|m| m.as_ptr().cast()), flags)
            } else {
                -1
            };
            if com.is_ok() {
                CoUninitialize();
            }
            let _ = ClosePrinter(handle);
            (done, mode)
        };
        match done {
            1 => Ok(Some(mode)),
            2 => Ok(None),
            _ => Err(format!("「{printer}」の設定を読めませんでした").into()),
        }
    }

    pub fn setup(printer: &str, mode: Vec<u64>) -> Result<Setup> {
        let name = HSTRING::from(printer);
        let raw = mode.as_ptr().cast::<DEVMODEW>();
        // SAFETY: modeはexchangeが作った、DEVMODEW以上の長さの物
        let (dc, most, copies) = unsafe {
            let most = DeviceCapabilitiesW(&name, PCWSTR::null(), DC_COPIES, None, Some(raw));
            let copies = if (*raw).dmFields.contains(DM_COPIES) { (*raw).Anonymous1.Anonymous1.dmCopies } else { 1 };
            (CreateICW(PCWSTR::null(), &name, PCWSTR::null(), Some(raw)), most, copies)
        };
        let sheet = Printer::new(dc, printer)?.sheet()?;
        Ok(Setup { printer: printer.into(), sheet, copies: copies.max(1) as usize, most: most.max(1) as usize, mode })
    }

    impl Printer {
        fn new(dc: HDC, name: &str) -> Result<Self> {
            if dc.is_invalid() {
                return Err(format!("「{name}」を使えませんでした").into());
            }
            Ok(Self { dc, open: Cell::new(false) })
        }

        pub fn open(setup: &Setup, copies: usize) -> Result<Self> {
            let mut mode = setup.mode.clone();
            let raw = mode.as_mut_ptr().cast::<DEVMODEW>();
            // SAFETY: modeはexchangeが作った、DEVMODEW以上の長さの物
            unsafe {
                (*raw).dmFields |= DM_COPIES | DM_COLLATE;
                (*raw).Anonymous1.Anonymous1.dmCopies = copies as i16;
                (*raw).dmCollate = DMCOLLATE_TRUE;
            }
            let mode = exchange(&setup.printer, Some(&mode), None)?.ok_or("プリンターの設定を読めませんでした")?;
            let name = HSTRING::from(&setup.printer);
            // SAFETY: nameとmodeは呼び出しの間生きている
            Self::new(unsafe { CreateDCW(PCWSTR::null(), &name, PCWSTR::null(), Some(mode.as_ptr().cast())) }, &setup.printer)
        }

        pub fn sheet(&self) -> Result<Sheet> {
            // SAFETY: dcは手放すまで有効
            let both = |x, y| [x, y].map(|cap| f64::from(unsafe { GetDeviceCaps(Some(self.dc), cap) }));
            let sheet = Sheet {
                dpi: both(LOGPIXELSX, LOGPIXELSY),
                area: both(HORZRES, VERTRES),
                paper: both(PHYSICALWIDTH, PHYSICALHEIGHT),
                margin: both(PHYSICALOFFSETX, PHYSICALOFFSETY),
            };
            if [sheet.dpi, sheet.area, sheet.paper].iter().flatten().any(|long| *long <= 0.0) {
                return Err("用紙の大きさを読めませんでした".into());
            }
            Ok(sheet)
        }

        /// 印刷を始める。保存先を聞くプリンター（PDFへの出力など）で取りやめたときは`false`
        pub fn begin(&self, name: &str, output: Option<&Path>) -> Result<bool> {
            let name = HSTRING::from(name);
            let output = output.map(HSTRING::from);
            let info = DOCINFOW {
                cbSize: size_of::<DOCINFOW>() as i32,
                lpszDocName: PCWSTR(name.as_ptr()),
                lpszOutput: output.as_ref().map_or(PCWSTR::null(), |o| PCWSTR(o.as_ptr())),
                ..Default::default()
            };
            // SAFETY: name、output、infoは呼び出しの間生きている
            let begun = check(unsafe { StartDocW(self.dc, &info) })?;
            self.open.set(begun);
            Ok(begun)
        }

        /// 1ページ送る。プリンター側で取り消されたときは`false`
        pub fn page(&self, draw: impl FnOnce() -> Result<()>) -> Result<bool> {
            // SAFETY: dcは手放すまで有効
            if !check(unsafe { StartPage(self.dc) })? {
                return Ok(false);
            }
            draw()?;
            // SAFETY: 同上
            check(unsafe { EndPage(self.dc) })
        }

        pub fn end(&self) -> Result<()> {
            self.open.set(false);
            // SAFETY: 同上
            check(unsafe { EndDoc(self.dc) }).map(|_| ())
        }

        pub fn paint(&self, tile: &Tile) -> Result<()> {
            paint(self.dc, tile)
        }
    }

    impl Drop for Printer {
        fn drop(&mut self) {
            // SAFETY: ここで手放した後は使わない
            unsafe {
                if self.open.get() {
                    AbortDoc(self.dc);
                }
                let _ = DeleteDC(self.dc);
            }
        }
    }

    /// 利用者が取り消したときは`false`
    fn check(result: i32) -> Result<bool> {
        if result > 0 {
            return Ok(true);
        }
        // SAFETY: 直前の失敗の理由を読むだけ
        let error = unsafe { GetLastError() };
        // -3は、印刷の一覧から取り消された印（SP_USERABORT）
        if result == -3 || [ERROR_CANCELLED, ERROR_PRINT_CANCELLED].contains(&error) {
            return Ok(false);
        }
        Err(reason(error).into())
    }

    fn reason(error: WIN32_ERROR) -> String {
        format!("プリンターに送れませんでした（{}）", error.to_hresult().message())
    }

    /// 白黒の濃淡の表が付いた、画像の説明
    #[repr(C)]
    struct Info {
        header: BITMAPINFOHEADER,
        grays: [RGBQUAD; 256],
    }

    pub fn paint(dc: HDC, tile: &Tile) -> Result<()> {
        let gray = |i: usize| RGBQUAD { rgbBlue: i as u8, rgbGreen: i as u8, rgbRed: i as u8, rgbReserved: 0 };
        let info = Info {
            header: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: tile.width as i32,
                biHeight: tile.height as i32,
                biPlanes: 1,
                biBitCount: tile.depth as u16 * 8,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            grays: std::array::from_fn(gray),
        };
        let [x, y] = &tile.to;
        let (width, height) = (tile.width as i32, tile.height as i32);
        let (data, info) = (tile.data.as_ptr().cast(), (&raw const info).cast());
        // SAFETY: dataはTileの決まりどおり、infoに書いた大きさの分ある。infoの後ろには256色の表が続く
        let lines = unsafe {
            SetStretchBltMode(dc, COLORONCOLOR);
            StretchDIBits(dc, x.start, y.start, x.end - x.start, y.end - y.start, 0, 0, width, height, Some(data), info, DIB_RGB_COLORS, SRCCOPY)
        };
        // SAFETY: 直前の失敗の理由を読むだけ
        if lines > 0 { Ok(()) } else { Err(reason(unsafe { GetLastError() }).into()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use itosiki_core::engine;

    /// 印刷できる範囲より周りが広い、A4の用紙
    fn a4(dpi: [f64; 2]) -> Sheet {
        let long = |mm: [f64; 2]| [0, 1].map(|i| (mm[i] / 25.4 * dpi[i]).round());
        Sheet { dpi, area: long([200.0, 287.0]), paper: long([210.0, 297.0]), margin: long([5.0, 5.0]) }
    }

    /// 左上に赤、右下に黒、真中に斜めの線があるPDFの1ページ目
    fn view(name: &str, width: u32, height: u32) -> Arc<PageView> {
        let (right, top) = (width - 60, height - 50);
        let ink = format!("1 0 0 rg 20 {top} 60 30 re f 0 g {right} 20 40 50 re f 3 w 0 0 m {width} {height} l S");
        let pdf = format!(
            "%PDF-1.4\n1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj\n2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj\n\
             3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 {width} {height}]/Contents 4 0 R>>endobj\n\
             4 0 obj<</Length {}>>stream\n{ink}\nendstream endobj\ntrailer<</Root 1 0 R>>\n",
            ink.len()
        );
        let path = std::env::temp_dir().join(format!("itosiki_print_{name}_{}.pdf", std::process::id()));
        std::fs::write(&path, pdf).unwrap();
        let from = path.clone();
        let view = engine::run(move |e| e.view(&from, 0)).unwrap();
        let _ = std::fs::remove_file(path);
        view
    }

    /// 用紙に送った結果。送られなかった所は白
    struct Paper {
        width: i32,
        height: i32,
        bgr: Vec<[u8; 3]>,
        hits: Vec<u8>,
    }

    impl Paper {
        fn new(sheet: &Sheet) -> Self {
            let [width, height] = sheet.area.map(|n| n as i32);
            let size = (width * height) as usize;
            Self { width, height, bgr: vec![[255; 3]; size], hits: vec![0; size] }
        }

        fn paint(&mut self, tile: &Tile) {
            let line = (tile.width * tile.depth).next_multiple_of(4);
            assert_eq!(tile.data.len(), line * tile.height);
            let [xs, ys] = &tile.to;
            for y in ys.start.max(0)..ys.end.min(self.height) {
                for x in xs.start.max(0)..xs.end.min(self.width) {
                    let part = |at: i32, span: &Range<i32>, n: usize| (at - span.start) as usize * n / (span.end - span.start) as usize;
                    let (px, py) = (part(x, xs, tile.width), tile.height - 1 - part(y, ys, tile.height));
                    let from = &tile.data[py * line + px * tile.depth..][..tile.depth];
                    let at = (y * self.width + x) as usize;
                    self.bgr[at] = if tile.depth == 1 { [from[0]; 3] } else { [from[0], from[1], from[2]] };
                    self.hits[at] += 1;
                }
            }
        }
    }

    /// 描いた1枚の画像から求めた、用紙のあるべき姿
    fn expected(view: &PageView, place: &Place, sheet: &Sheet) -> Vec<[u8; 3]> {
        let image = view.render_area(place.scale, 0, 0, place.width as i32, place.height as i32).unwrap();
        let mut paper = Paper::new(sheet);
        for y in 0..place.height {
            for x in 0..place.width {
                let [xs, ys] = place.target(x..x + 1, y..y + 1);
                let at = (y * image.width as usize + x) * 4;
                for ty in ys.start.max(0)..ys.end.min(paper.height) {
                    for tx in xs.start.max(0)..xs.end.min(paper.width) {
                        paper.bgr[(ty * paper.width + tx) as usize].copy_from_slice(&image.bgra[at..at + 3]);
                    }
                }
            }
        }
        paper.bgr
    }

    /// 帯に分けて描くと、斜めの線の縁の濃さがわずかに変わる。それより違えば、ずれや欠けとみなす
    fn same(a: &[[u8; 3]], b: &[[u8; 3]]) -> bool {
        a.len() == b.len() && a.iter().flatten().zip(b.iter().flatten()).all(|(a, b)| a.abs_diff(*b) <= 32)
    }

    #[test]
    fn tiles_join_into_the_page() {
        // 縦、横（倒す）、用紙より大きい実寸、縦横で細かさの違うプリンター
        for (name, (w, h), dpi, scaling) in [
            ("tall", (595, 842), [200.0; 2], Scaling::Fit),
            ("wide", (842, 595), [200.0; 2], Scaling::Fit),
            ("large", (1191, 842), [150.0; 2], Scaling::Actual),
            ("uneven", (595, 842), [300.0, 150.0], Scaling::Actual),
        ] {
            let (view, sheet) = (view(name, w, h), a4(dpi));
            let place = Place::new((w.into(), h.into()), &sheet, scaling);
            assert_eq!(place.turn, w > h);
            let mut paper = Paper::new(&sheet);
            let mut depths = Vec::new();
            draw(&view, &place, &sheet, |tile| {
                depths.push(tile.depth);
                paper.paint(tile);
                Ok(())
            })
            .unwrap();
            assert!(paper.hits.iter().all(|&n| n < 2), "{name}: 重なって送った");
            let page = expected(&view, &place, &sheet);
            assert!(same(&page, &paper.bgr), "{name}: 画素が違う");
            assert!(page.contains(&[0; 3]), "{name}: 何も描いていない");
            assert!(depths.contains(&1), "{name}: 白黒の所を小さく送っていない");
        }
    }

    #[test]
    fn pages_fit_or_keep_their_size() {
        let sheet = a4([600.0; 2]);
        // A3の横は、A4に倒して収める
        let fit = Place::new((1191.0, 842.0), &sheet, Scaling::Fit);
        let [x, y] = fit.target(0..fit.width, 0..fit.height);
        assert!(fit.turn && x.start >= 0 && y.start >= 0);
        assert!(f64::from(x.end) <= sheet.area[0] && f64::from(y.end) <= sheet.area[1]);
        assert!(f64::from(y.end - y.start) > sheet.area[1] * 0.97);
        // 実寸の100mm角は、紙の真中に100mmで出る
        let side = 100.0 / 25.4 * 72.0;
        let actual = Place::new((side, side), &sheet, Scaling::Actual);
        let [x, _] = actual.target(0..actual.width, 0..actual.height);
        let mm = |dots: f64| dots / 600.0 * 25.4;
        assert!((mm(f64::from(x.end - x.start)) - 100.0).abs() < 0.1);
        assert!((mm(f64::from(x.start) + sheet.margin[0]) - 55.0).abs() < 0.1);
        // 細かいプリンターでも、描くのは600dpiまで
        let fine = Place::new((595.0, 842.0), &a4([1200.0; 2]), Scaling::Actual);
        assert_eq!((fine.width, fine.step), (4958, [2.0; 2]));
    }

    #[test]
    fn preview_shows_where_the_page_lands() {
        let sheet = a4([600.0; 2]);
        let near = |a: f64, b: f64| assert!((a - b).abs() < 1.0, "{a} と {b}");
        // 縦のA4。余白の分だけ縮む
        let tall = sheet.layout((595.0, 842.0), Scaling::Fit);
        assert!(!tall.overflows() && tall.zoom < 1.0 && tall.zoom > 0.9);
        assert!(tall.paper[0] < tall.paper[1]);
        near(tall.page[0] - tall.area[0], tall.area[2] - tall.page[2]);
        // 横のA3は紙を横にして見せ、半分ほどに縮む
        let wide = sheet.layout((1191.0, 842.0), Scaling::Fit);
        assert!(!wide.overflows() && wide.paper[0] > wide.paper[1]);
        near((wide.page[2] - wide.page[0]) / (wide.page[3] - wide.page[1]) * 100.0, 1191.0 / 842.0 * 100.0);
        assert!((0.6..0.72).contains(&wide.zoom));
        // 実寸だと両側へ同じだけはみ出す
        let actual = sheet.layout((1191.0, 842.0), Scaling::Actual);
        assert!(actual.overflows() && (actual.zoom - 1.0).abs() < 0.01);
        near(-actual.page[0], actual.page[2] - actual.paper[0]);
        // 右と下の余白が左と上より広いプリンター。横に倒すと、右の余白は紙の下側に来る
        let mut uneven = a4([72.0; 2]);
        (uneven.paper, uneven.margin, uneven.area) = ([595.0, 842.0], [10.0, 20.0], [545.0, 762.0]);
        let turned = uneven.layout((842.0, 595.0), Scaling::Fit);
        turned.area.iter().zip([60.0, 10.0, 822.0, 555.0]).for_each(|(a, b)| near(*a, b));
        assert!(sheet.describe().starts_with("A4（210"));
    }

    /// 手で確かめる用。環境変数PRINT_PDFのPDFを、PRINTERのプリンター（無ければ通常使う物）で印刷する。
    /// PRINT_OUTがあれば、保存先を聞かずにそこへ書き出す
    #[cfg(windows)]
    #[test]
    #[ignore = "本当に印刷する"]
    fn prints_the_given_pdf() {
        let var = |name| std::env::var(name).ok();
        let (names, usual) = printers().unwrap();
        println!("プリンター: {names:?}（通常: {usual:?}）");
        let setup = setup(&var("PRINTER").or(usual).expect("プリンターがありません")).unwrap();
        println!("{} {} 部数は{}まで任せられる", setup.printer, setup.sheet.describe(), setup.most);
        let pdf = PathBuf::from(var("PRINT_PDF").expect("PRINT_PDFを指定してください"));
        let scaling = if var("PRINT_ACTUAL").is_some() { Scaling::Actual } else { Scaling::Fit };
        let copies = var("PRINT_COPIES").and_then(|n| n.parse().ok()).unwrap_or(1);
        let output = var("PRINT_OUT").map(Into::into);
        let status = start(Job { pdf, name: "印刷の試験".into(), setup, order: vec![0, 1], copies, scaling, output });
        wait();
        match &*status.lock().unwrap() {
            Status::Sent(count) => println!("{count}ページ送った"),
            Status::Cancelled => println!("取りやめた"),
            Status::Failed(reason) => panic!("{reason}"),
            _ => unreachable!(),
        }
    }

    /// Windowsの描画を通しても、同じ画素になる
    #[cfg(windows)]
    #[test]
    fn windows_paints_the_same_pixels() {
        use windows::Win32::Graphics::Gdi::*;
        for (name, w, h) in [("gdi_tall", 595, 842), ("gdi_wide", 842, 595)] {
            let (view, sheet) = (view(name, w, h), a4([200.0; 2]));
            let place = Place::new((w.into(), h.into()), &sheet, Scaling::Fit);
            let [width, height] = sheet.area.map(|n| n as i32);
            let header = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            };
            let info = BITMAPINFO { bmiHeader: header, ..Default::default() };
            let mut bits = std::ptr::null_mut();
            // SAFETY: bitsはbitmapを消すまで有効で、幅×高さ×4バイトある
            let got: Vec<[u8; 3]> = unsafe {
                let dc = CreateCompatibleDC(None);
                let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
                let old = SelectObject(dc, bitmap.into());
                let _ = PatBlt(dc, 0, 0, width, height, WHITENESS);
                draw(&view, &place, &sheet, |tile| win::paint(dc, tile)).unwrap();
                let _ = GdiFlush();
                let pixels = std::slice::from_raw_parts(bits.cast::<[u8; 4]>(), (width * height) as usize);
                let got = pixels.iter().map(|p| [p[0], p[1], p[2]]).collect();
                SelectObject(dc, old);
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(dc);
                got
            };
            assert!(same(&expected(&view, &place, &sheet), &got), "{name}: 画素が違う");
        }
    }
}
