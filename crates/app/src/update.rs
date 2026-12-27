//! 新しい版の確かめと、入れ替え。インストール版だけが行い、ポータブル版は通信しない。
//!
//! 送るのは「版の情報をください」という要求だけ。通信はWindowsに付いている curl に任せる。

use crate::APP;
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use itosiki_core::{Result, book};

/// 版の情報（latest.json）とインストーラーの置き場所
const SOURCE: &str = "https://raw.githubusercontent.com/itosiki-zekuu/itosiki-pdf/main/";
const INFO: &str = "latest.json";
/// 起動の邪魔をしない
pub const DELAY: std::time::Duration = std::time::Duration::from_secs(4);
/// 自動の確かめを止める印
const OFF: &str = "no-update-check";
const TOO_BIG: u64 = 200 << 20;

/// 置いてある版。`cargo xtask dist`が書く
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Release {
    pub version: Version,
    /// インストーラーの名前
    file: String,
    sha256: String,
    /// 変わったこと
    #[serde(default)]
    pub notes: Vec<String>,
}

/// どこまで進んだか
pub enum Stage {
    /// 新しい版は無い・まだ確かめていない
    None,
    Found(Release),
    Getting(Release),
    /// インストーラーが手元にある
    Ready(Release, PathBuf),
}

/// 置き場所。インストーラーで入れたときだけある
pub fn source() -> Option<String> {
    if cfg!(windows) {
        let dir = std::env::current_exe().ok()?.parent()?.to_owned();
        return dir.join("uninstall.exe").exists().then(|| SOURCE.to_owned());
    }
    // 開発用: Linuxで画面を確かめるとき
    std::env::var("ITOSIKI_UPDATE_URL").ok()
}

pub fn current() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo.tomlの版は決まった形")
}

/// 起動したときに確かめるか
pub fn automatic() -> bool {
    !book::app_dir().is_some_and(|dir| dir.join(OFF).exists())
}

pub fn set_automatic(on: bool) -> Result<()> {
    let dir = book::app_dir().ok_or("設定の置き場所がありません")?;
    if on {
        return Ok(std::fs::remove_file(dir.join(OFF))?);
    }
    std::fs::create_dir_all(&dir)?;
    Ok(std::fs::write(dir.join(OFF), "")?)
}

fn curl(args: &[&str], url: &str) -> Result<Vec<u8>> {
    let program = if cfg!(windows) {
        PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into())).join(r"System32\curl.exe")
    } else {
        "curl".into()
    };
    let mut command = Command::new(program);
    command.args(["--fail", "--silent", "--location", "--connect-timeout", "15"]);
    if cfg!(windows) {
        command.args(["--proto", "=https"]);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let out = command.args(args).arg(url).stdin(Stdio::null()).output()?;
    if out.status.success() { Ok(out.stdout) } else { Err("更新の置き場所につながりませんでした".into()) }
}

/// 今より新しい版があれば返す
pub fn check(source: &str) -> Result<Option<Release>> {
    let info = curl(&["--max-time", "30", "--max-filesize", "100000"], &format!("{source}{INFO}"))?;
    newer(&info, &current())
}

fn newer(info: &[u8], current: &Version) -> Result<Option<Release>> {
    let release: Release = serde_json::from_slice(info).map_err(|_| "更新の情報を読めませんでした")?;
    let plain = |c: char| c.is_ascii_alphanumeric() || "-._".contains(c);
    if !release.file.ends_with(".exe") || !release.file.chars().all(plain) {
        return Err("更新の情報を読めませんでした".into());
    }
    Ok((release.version > *current).then_some(release))
}

/// インストーラーを手元に置く。中身が情報と違えば使わない
pub fn fetch(source: &str, release: &Release) -> Result<PathBuf> {
    let dir = std::env::temp_dir().join("itosiki_pdf_update");
    // 前に使った分
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(&release.file);
    let to = path.to_str().ok_or("一時フォルダーの名前を使えません")?;
    curl(&["--max-time", "1800", "--max-filesize", &TOO_BIG.to_string(), "--output", to], &format!("{source}{}", release.file))?;
    if !matches(&path, &release.sha256)? {
        let _ = std::fs::remove_file(&path);
        return Err("ダウンロードした物が壊れていたので、使いませんでした".into());
    }
    Ok(path)
}

fn matches(path: &Path, sha256: &str) -> Result<bool> {
    let sum: String = Sha256::digest(std::fs::read(path)?).iter().map(|b| format!("{b:02x}")).collect();
    Ok(sum.eq_ignore_ascii_case(sha256))
}

/// 窓を全部閉じたら動かす物
static NEXT: Mutex<Option<(PathBuf, Vec<PathBuf>)>> = Mutex::new(None);

/// 閉じた後に入れ替えて、`pdfs`を開き直す。閉じるのをやめたら`None`に戻す
pub fn after_close(next: Option<(PathBuf, Vec<PathBuf>)>) {
    *NEXT.lock().unwrap_or_else(|e| e.into_inner()) = next;
}

/// 窓を全部閉じたときに呼ぶ
pub fn closed() -> std::result::Result<(), String> {
    let Some((setup, pdfs)) = NEXT.lock().unwrap_or_else(|e| e.into_inner()).take() else { return Ok(()) };
    let args = std::iter::once(OsString::from("--update")).chain(pdfs.into_iter().map(Into::into));
    Command::new(setup).args(args).spawn().map(drop).map_err(|e| format!("{APP}を更新できませんでした。今の版はそのまま使えます。\n{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn info(version: &str, file: &str) -> Vec<u8> {
        format!(r#"{{"version":"{version}","file":"{file}","sha256":"00","notes":["a"]}}"#).into_bytes()
    }

    #[test]
    fn only_newer_versions_are_offered() {
        let now = Version::parse("1.0.0-beta.12").unwrap();
        let found = |v: &str| newer(&info(v, "a-setup.exe"), &now).unwrap().is_some();
        assert!(found("1.0.0-beta.13") && found("1.0.0-beta.100") && found("1.0.0"));
        assert!(!found("1.0.0-beta.12") && !found("1.0.0-beta.9") && !found("0.9.0"));
    }

    #[test]
    fn strange_information_is_refused() {
        let now = Version::parse("1.0.0").unwrap();
        for file in ["../a.exe", "a/b.exe", "https://x/a.exe", "a.bat", "a b.exe", ""] {
            assert!(newer(&info("2.0.0", file), &now).is_err(), "{file}");
        }
        assert!(newer(b"<html>", &now).is_err());
    }

    #[test]
    fn contents_are_compared() {
        let path = std::env::temp_dir().join(format!("itosiki-update-{}", std::process::id()));
        std::fs::write(&path, "abc").unwrap();
        assert!(matches(&path, "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD").unwrap());
        assert!(!matches(&path, "00").unwrap());
        std::fs::remove_file(path).unwrap();
    }
}
