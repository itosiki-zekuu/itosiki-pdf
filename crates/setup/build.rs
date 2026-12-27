//! 入れる物の束とアイコンを、exeに入れる。
//! 束は cargo xtask dist が作り、場所を ITOSIKI_PAYLOAD で渡す。渡されないときはアンインストール専用になる。

use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=ITOSIKI_PAYLOAD");
    let out = std::env::var("OUT_DIR").unwrap();
    let payload = std::env::var("ITOSIKI_PAYLOAD").ok().filter(|path| !path.is_empty()).map(|path| {
        println!("cargo:rerun-if-changed={path}");
        std::fs::read(path).unwrap()
    });
    std::fs::write(Path::new(&out).join("payload.bin"), payload.unwrap_or_default()).unwrap();

    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        let rc = Path::new(&out).join("setup.rc");
        std::fs::write(&rc, resources()).unwrap();
        embed_resource::compile(&rc, embed_resource::NONE).manifest_required().unwrap();
    }
}

/// 名前に setup が付くと管理者の許可を求められることがあるので、要らないと書いておく
fn resources() -> String {
    let var = |name: &str| std::env::var(name).unwrap();
    // 定義の中では \ が特別な文字になる
    let icon = format!("{}/../app/app.ico", var("CARGO_MANIFEST_DIR")).replace('\\', "/");
    let version = var("CARGO_PKG_VERSION");
    let numbers =
        format!("{},{},{},0", var("CARGO_PKG_VERSION_MAJOR"), var("CARGO_PKG_VERSION_MINOR"), var("CARGO_PKG_VERSION_PATCH"));
    format!(
        r#"#pragma code_page(65001)
1 ICON "{icon}"
1 24
BEGIN
  "<assembly xmlns=""urn:schemas-microsoft-com:asm.v1"" manifestVersion=""1.0"">"
  "<trustInfo xmlns=""urn:schemas-microsoft-com:asm.v3""><security><requestedPrivileges>"
  "<requestedExecutionLevel level=""asInvoker"" uiAccess=""false""/>"
  "</requestedPrivileges></security></trustInfo>"
  "<application xmlns=""urn:schemas-microsoft-com:asm.v3""><windowsSettings>"
  "<dpiAware xmlns=""http://schemas.microsoft.com/SMI/2005/WindowsSettings"">true</dpiAware>"
  "</windowsSettings></application>"
  "</assembly>"
END
1 VERSIONINFO
FILEVERSION {numbers}
PRODUCTVERSION {numbers}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "Itosiki PDF セットアップ"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "ItosikiPDF-setup"
      VALUE "LegalCopyright", "Copyright (c) 2026 itosiki-zekuu"
      VALUE "OriginalFilename", "ItosikiPDF-setup.exe"
      VALUE "ProductName", "Itosiki PDF"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    )
}
