//! 入れる・入れ替える・消す。使っている途中のexeは消せないが、名前は変えられるので、よけてから置く。

use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use itosiki_setup::File;

/// 入れた物の名前。消すときは、ここにある物だけを消す
const LIST: &str = "files.txt";
/// よけた前の版の印
const OLD: &str = ".old-";

pub fn install(dir: &Path, files: &[File]) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    sweep(dir);
    // 途中で失敗しても前の版が残るよう、全部書いてから入れ替える
    let fresh = |name: &str| dir.join(format!("{name}.new"));
    for (name, data) in files {
        std::fs::write(fresh(name), data)?;
    }
    let mut moved = Vec::new();
    let mut swap = || {
        for (name, _) in files {
            let to = dir.join(name);
            if to.exists() {
                let old = aside(dir, name);
                std::fs::rename(&to, &old)?;
                moved.push((to.clone(), old));
            }
            std::fs::rename(fresh(name), to)?;
        }
        Ok(())
    };
    let done: io::Result<()> = swap();
    if let Err(e) = done {
        for (to, old) in moved.into_iter().rev() {
            let _ = std::fs::remove_file(&to);
            let _ = std::fs::rename(old, to);
        }
        for (name, _) in files {
            let _ = std::fs::remove_file(fresh(name));
        }
        return Err(e);
    }
    // 前の版にだけあった物
    for name in listed(dir).iter().filter(|name| !files.iter().any(|(new, _)| new == *name)) {
        let _ = std::fs::remove_file(dir.join(name));
    }
    let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    std::fs::write(dir.join(LIST), names.join("\n"))?;
    sweep(dir);
    Ok(())
}

/// 入れた物だけを消す。`me`は動いている自分で、消せないので`temp`へよける。
/// 使っている途中の物があれば、何も消さずにエラーにする
pub fn uninstall(dir: &Path, me: &str, temp: &Path) -> io::Result<()> {
    let names = listed(dir);
    for name in names.iter().filter(|name| *name != me) {
        let path = dir.join(name);
        if path.exists() {
            std::fs::OpenOptions::new().write(true).open(path)?;
        }
    }
    for name in names.iter().filter(|name| *name != me) {
        remove(&dir.join(name))?;
    }
    remove(&dir.join(LIST))?;
    let gone = temp.join(format!("ItosikiPDF-{me}"));
    let _ = std::fs::remove_file(&gone);
    // よけられなければ、このexeだけが残る
    let _ = std::fs::rename(dir.join(me), gone);
    sweep(dir);
    // 自分で入れたファイルがあれば、フォルダーごと残す
    let _ = std::fs::remove_dir(dir);
    Ok(())
}

fn remove(path: &Path) -> io::Result<()> {
    std::fs::remove_file(path).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
}

/// 別の場所を指す名前は使わない
fn listed(dir: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(dir.join(LIST)).unwrap_or_default();
    text.lines().filter(|name| !name.is_empty() && !name.contains(['/', '\\', ':']) && *name != "..").map(Into::into).collect()
}

fn aside(dir: &Path, name: &str) -> std::path::PathBuf {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    dir.join(format!("{name}{OLD}{now:x}"))
}

/// よけてあった前の版を消す。まだ使っている物は、次の機会に消す
fn sweep(dir: &Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().contains(OLD) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    fn file(name: &str, data: &str) -> File {
        (name.to_owned(), data.into())
    }

    #[test]
    fn install_update_uninstall() {
        let base = std::env::temp_dir().join(format!("itosiki-setup-{}", std::process::id()));
        let dir = base.join("app");
        install(&dir, &[file("a.exe", "1"), file("uninstall.exe", "u"), file("前だけ.txt", "x")]).unwrap();
        install(&dir, &[file("a.exe", "2"), file("uninstall.exe", "u")]).unwrap();
        assert_eq!(names(&dir), ["a.exe", "files.txt", "uninstall.exe"]);
        assert_eq!(std::fs::read(dir.join("a.exe")).unwrap(), b"2");

        // 本人が置いた物は残す
        std::fs::write(dir.join("メモ.txt"), "").unwrap();
        uninstall(&dir, "uninstall.exe", &base).unwrap();
        assert_eq!(names(&dir), ["メモ.txt"]);
        std::fs::remove_dir_all(base).unwrap();
    }

    /// 入れ替えの途中で失敗したら、前の版に戻す
    #[test]
    fn failed_update_keeps_the_old_version() {
        let dir = std::env::temp_dir().join(format!("itosiki-setup-fail-{}", std::process::id()));
        install(&dir, &[file("a.exe", "1"), file("b.exe", "1")]).unwrap();
        // 同じ名前が2つあると、2つ目の置き換えに失敗する
        assert!(install(&dir, &[file("a.exe", "2"), file("b.exe", "2"), file("b.exe", "2")]).is_err());
        assert_eq!(std::fs::read(dir.join("a.exe")).unwrap(), b"1");
        assert_eq!(std::fs::read(dir.join("b.exe")).unwrap(), b"1");
        assert_eq!(names(&dir), ["a.exe", "b.exe", "files.txt"]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
