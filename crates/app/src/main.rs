//! Itosiki PDFの画面（GPUI）。PDFの中身の処理は core（itosiki-core）が行う。
//!
//! 使い方:
//!   ItosikiPDF.exe                       PDFを選ぶ画面
//!   ItosikiPDF.exe 図面.pdf              閲覧
//!   ItosikiPDF.exe a.pdf b.pdf ...       つなげてページ編集（--merge で1ファイルでもページ編集）
//!   ItosikiPDF.exe --tabs a.pdf b.pdf    つなげずに、1つずつタブで開く
//!   ItosikiPDF.exe 図面.pdf --apply [--groups レイヤー1,レイヤー2] [--out 出力.pdf]
//!   ItosikiPDF.exe --selftest

#![windows_subsystem = "windows"]

mod canvas;
mod clipboard;
mod dialog;
mod editor;
mod grid;
mod history;
mod icons;
mod macros;
mod memory;
mod menu;
mod outline;
mod pace;
mod pages;
mod placement;
mod print_dialog;
mod reshape;
mod printing;
mod shell;
mod tab;
mod text_input;
mod theme;
mod toolbar;
mod tryout;
mod update;
mod viewer;

use gpui::{prelude::*, *};
use itosiki_core::{APP, Result, book, engine, picture, workfile};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[global_allocator]
static MEMORY: memory::Reuse = memory::Reuse::new();

/// 印刷用に作ったPDFを残しておく時間
const PRINT_KEEP: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Default)]
struct Args {
    pdfs: Vec<PathBuf>,
    merge: bool,
    /// つなげずに、1つずつタブで開く
    tabs: bool,
    apply: bool,
    selftest: bool,
    groups: Option<Vec<String>>,
    out: Option<PathBuf>,
}

fn parse_args() -> Args {
    let mut args = Args::default();
    let mut rest = std::env::args_os().skip(1);
    while let Some(arg) = rest.next() {
        match arg.to_str() {
            Some("--merge") => args.merge = true,
            Some("--tabs") => args.tabs = true,
            Some("--apply") => args.apply = true,
            Some("--selftest") => args.selftest = true,
            Some("--groups") => {
                args.groups = rest.next().map(|g| g.to_string_lossy().split(',').map(|s| s.trim().to_owned()).collect())
            }
            Some("--out") => args.out = rest.next().map(Into::into),
            _ => args.pdfs.push(std::path::absolute(&arg).unwrap_or(arg.into())),
        }
    }
    args
}

fn main() {
    let args = parse_args();
    if args.selftest || args.apply {
        if let Err(e) = command(args) {
            eprintln!("エラー: {e}");
            std::process::exit(1);
        }
        return;
    }
    report_panics();
    gpui_platform::application().with_assets(icons::Assets).run(move |cx: &mut App| {
        cx.bind_keys(text_input::bindings());
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                if let Err(e) = update::closed() {
                    show_failure(&e);
                }
                cx.quit();
            }
        })
        .detach();
        let clean = async {
            clean_print_dir();
            book::clean_work();
        };
        cx.background_executor().spawn(clean).detach();
        open_window(cx, move |window, cx| {
            let mut shell = shell::Shell::new(args.pdfs, args.merge, args.tabs, window, cx);
            shell.look_for_update(false, cx);
            shell
        }).detach();
        cx.activate(true);
    });
    printing::wait();
}

/// 画面を出さずに行う処理
fn command(args: Args) -> Result<()> {
    if args.selftest {
        let font = engine::selftest()?;
        println!("selftest ok (rust {}, font: {font})", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let pdf = args.pdfs.into_iter().next().ok_or("PDFを指定してください")?;
    let state = workfile::load_file(&pdf);
    let name = args.out.unwrap_or_else(|| format!("{}_編集済.pdf", workfile::stem(&pdf)).into());
    let out = pdf.parent().unwrap_or(Path::new(".")).join(name);
    let to = out.clone();
    engine::run(move |e| e.export(&pdf, &state, args.groups.as_deref(), &to, false))?;
    println!("保存: {}", out.display());
    Ok(())
}

fn is_pdf(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

/// 開けるファイルか。画像は1ページのPDFにして開く
fn can_open(path: &Path) -> bool {
    is_pdf(path) || picture::is_image(path)
}

/// 開くPDFの場所を返す。画像なら、PDFにして`dir`に置く。`engine::run`の中で使う
fn as_pdf(path: PathBuf, dir: &Path) -> Result<PathBuf> {
    if picture::is_image(&path) { picture::to_pdf(&path, dir) } else { Ok(path) }
}

/// 画面が開くと終わる。途中で捨てると開かないので、待たないときは`detach`する
fn open_window<V: Render>(
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
) -> Task<()> {
    let (display_id, bounds) = placement::choose(cx);
    // Windowsで最大化して開くときは、元の大きさの窓が一瞬見えないように、隠して作ってから出す
    let hidden = cfg!(windows) && matches!(bounds, WindowBounds::Maximized(_));
    let options = WindowOptions {
        window_bounds: Some(bounds),
        display_id,
        show: !hidden,
        window_min_size: Some(placement::SMALLEST),
        titlebar: Some(TitlebarOptions {
            title: Some(APP.into()),
            appears_transparent: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    let window = cx.open_window(options, move |window, cx| {
        if hidden {
            window.activate_window();
        }
        cx.new(|cx| build(window, cx))
    });
    cx.spawn(async move |cx| {
        if let Err(e) = window.await {
            show_failure(&format!("画面を開けませんでした: {e:#}"));
            if cx.update(|cx| cx.windows().is_empty()) {
                std::process::exit(1);
            }
        }
    })
}

/// GPUを使えないときなど、GPUIは画面が出る前に異常終了する。何も言わずに消えないよう知らせる
fn report_panics() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default(info);
        if std::thread::current().name() == Some("main") {
            show_failure(&format!("エラーが起きたため終了します: {info}"));
        }
    }));
}

/// 画面を出せないときの知らせ
fn show_failure(message: &str) {
    eprintln!("{message}");
    #[cfg(windows)]
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title(APP)
        .set_description(message)
        .show();
}

fn print_dir() -> PathBuf {
    std::env::temp_dir().join("itosiki_pdf_print")
}

/// 古い印刷用PDFと、マクロを試したときの残りを消す。開かれていて消せない物は、次の機会に消す
fn clean_print_dir() {
    for entry in std::fs::read_dir(print_dir()).into_iter().flatten().flatten() {
        let age = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
        if !age.is_some_and(|age| age > PRINT_KEEP) {
            continue;
        }
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) && entry.file_name().to_string_lossy().starts_with("try-") {
            let _ = std::fs::remove_dir_all(path);
        } else if is_pdf(&path) {
            let _ = std::fs::remove_file(path);
        }
    }
}
