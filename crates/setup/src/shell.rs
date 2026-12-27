//! Windowsへの登録。どれも今のユーザーの分だけ。

use std::path::{Path, PathBuf};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile,
};
use windows::Win32::UI::Shell::{IShellLinkW, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, ShellLink};
use windows::core::{HSTRING, Interface};
use windows_registry::CURRENT_USER;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub const NAME: &str = "Itosiki PDF";
/// フォルダーや登録に使う名前
pub const ID: &str = "ItosikiPDF";
const CLASS: &str = r"Software\Classes\ItosikiPDF.Document";
const APPLICATION: &str = r"Software\Classes\Applications\ItosikiPDF.exe";
const CAPABILITIES: &str = r"Software\ItosikiPDF\Capabilities";
const OPEN_WITH: &str = r"Software\Classes\.pdf\OpenWithProgids";
const APPLICATIONS: &str = r"Software\RegisteredApplications";
/// 「アプリと機能」に出す分
const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ItosikiPDF";

fn set(path: &str, values: &[(&str, &str)]) -> Result<()> {
    let key = CURRENT_USER.create(path)?;
    for (name, value) in values {
        key.set_string(name, value)?;
    }
    Ok(())
}

/// PDFを開くアプリの選択肢と「アプリと機能」に出す。既定にするかどうかは、Windowsの画面で本人が選ぶ
pub fn register(dir: &Path, size: u64) -> Result<()> {
    let folder = dir.to_string_lossy();
    let exe = format!(r"{folder}\ItosikiPDF.exe");
    let (icon, open) = (format!("{exe},0"), format!(r#""{exe}" "%1""#));
    set(CLASS, &[("", "PDF ドキュメント")])?;
    set(&format!(r"{CLASS}\Application"), &[("ApplicationName", NAME), ("ApplicationIcon", &icon)])?;
    set(&format!(r"{CLASS}\DefaultIcon"), &[("", &icon)])?;
    set(&format!(r"{CLASS}\shell\open\command"), &[("", &open)])?;
    set(APPLICATION, &[("FriendlyAppName", NAME)])?;
    set(&format!(r"{APPLICATION}\SupportedTypes"), &[(".pdf", "")])?;
    set(&format!(r"{APPLICATION}\shell\open\command"), &[("", &open)])?;
    set(OPEN_WITH, &[("ItosikiPDF.Document", "")])?;
    let about = [("ApplicationName", NAME), ("ApplicationDescription", "PDFの閲覧・編集・結合・印刷"), ("ApplicationIcon", &icon)];
    set(CAPABILITIES, &about)?;
    set(&format!(r"{CAPABILITIES}\FileAssociations"), &[(".pdf", "ItosikiPDF.Document")])?;
    set(APPLICATIONS, &[("ItosikiPDF", CAPABILITIES)])?;

    let remove = format!(r#""{folder}\uninstall.exe""#);
    set(UNINSTALL, &[
        ("DisplayName", NAME),
        ("DisplayVersion", env!("CARGO_PKG_VERSION")),
        ("DisplayIcon", &icon),
        ("InstallLocation", &folder),
        ("UninstallString", &remove),
        ("QuietUninstallString", &format!("{remove} --quiet")),
    ])?;
    let key = CURRENT_USER.create(UNINSTALL)?;
    key.set_u32("EstimatedSize", u32::try_from(size / 1024)?)?;
    key.set_u32("NoModify", 1)?;
    key.set_u32("NoRepair", 1)?;
    announce();
    Ok(())
}

pub fn unregister(id: &str) {
    for path in [CLASS, APPLICATION, r"Software\ItosikiPDF", UNINSTALL] {
        let _ = CURRENT_USER.remove_tree(path.replace(ID, id));
    }
    for (path, name) in [(OPEN_WITH, format!("{id}.Document")), (APPLICATIONS, id.to_owned())] {
        if let Ok(key) = CURRENT_USER.options().write().open(path) {
            let _ = key.remove_value(name);
        }
    }
    announce();
}

/// 登録が変わったことを、エクスプローラーに知らせる
fn announce() {
    // SAFETY: この知らせに、渡す物は無い
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) }
}

/// スタートメニューと、右クリックの「送る」
fn links(name: &str) -> Option<[PathBuf; 2]> {
    let windows = PathBuf::from(std::env::var_os("APPDATA")?).join(r"Microsoft\Windows");
    Some([r"Start Menu\Programs", "SendTo"].map(|folder| windows.join(folder).join(format!("{name}.lnk"))))
}

pub fn add_links(dir: &Path) -> Result<()> {
    for link in links(NAME).ok_or("APPDATAが分かりません")? {
        std::fs::create_dir_all(link.parent().ok_or("置き場所がありません")?)?;
        add_link(&link, dir)?;
    }
    Ok(())
}

fn add_link(link: &Path, dir: &Path) -> Result<()> {
    // SAFETY: 渡す文字列は呼び出しの間ずっと残り、受け取った物の後始末は型が行う
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        shell.SetPath(&HSTRING::from(dir.join("ItosikiPDF.exe").as_path()))?;
        shell.SetWorkingDirectory(&HSTRING::from(dir))?;
        shell.SetDescription(&HSTRING::from("Itosiki PDF（1つなら閲覧、複数なら並べ替え）"))?;
        shell.cast::<IPersistFile>()?.Save(&HSTRING::from(link), true)?;
    }
    Ok(())
}

pub fn remove_links(name: &str) {
    for link in links(name).into_iter().flatten() {
        let _ = std::fs::remove_file(link);
    }
}
