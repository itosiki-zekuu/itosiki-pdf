//! Windowsのexeにアイコンと版情報を入れる。番号1の絵は、窓のアイコンにも使われる。

/// itosiki-core の APP と同じ名前
const NAME: &str = "Itosiki PDF";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=app.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        let rc = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("app.rc");
        std::fs::write(&rc, resources()).unwrap();
        embed_resource::compile(&rc, embed_resource::NONE).manifest_required().unwrap();
    }
}

fn resources() -> String {
    let var = |name: &str| std::env::var(name).unwrap();
    // 定義の中では \ が特別な文字になる
    let icon = format!("{}/app.ico", var("CARGO_MANIFEST_DIR")).replace('\\', "/");
    let version = var("CARGO_PKG_VERSION");
    let numbers =
        format!("{},{},{},0", var("CARGO_PKG_VERSION_MAJOR"), var("CARGO_PKG_VERSION_MINOR"), var("CARGO_PKG_VERSION_PATCH"));
    format!(
        r#"#pragma code_page(65001)
1 ICON "{icon}"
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
      VALUE "FileDescription", "{NAME}"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "ItosikiPDF"
      VALUE "LegalCopyright", "Copyright (c) 2026 itosiki-zekuu"
      VALUE "OriginalFilename", "ItosikiPDF.exe"
      VALUE "ProductName", "{NAME}"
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
