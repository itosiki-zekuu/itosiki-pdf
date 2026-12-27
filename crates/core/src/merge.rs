//! 集めて1つのPDFにするページ。

use crate::search;
use std::path::PathBuf;

pub struct Item {
    pub path: PathBuf,
    pub page: usize,
    /// 追加で回す角度（右回り、90の倍数）
    pub rotate: i32,
}

/// `3, 5-8` や `9-`（終わりまで）を0から始まるページ番号にする
pub fn parse_pages(text: &str, count: usize) -> Result<Vec<usize>, String> {
    let text = search::normalize(text).replace(['、', '，'], ",").replace(['~', '〜'], "-");
    let number = |s: &str| {
        let n = s.parse::<usize>().map_err(|_| format!("「{s}」はページ番号ではありません"))?;
        if (1..=count).contains(&n) { Ok(n - 1) } else { Err(format!("{n} ページはありません（全 {count} ページ）")) }
    };
    let mut pages = Vec::new();
    for part in text.split(',').filter(|p| !p.is_empty()) {
        match part.split_once('-') {
            None => pages.push(number(part)?),
            Some((from, to)) => {
                let (from, to) = (number(from)?, if to.is_empty() { count - 1 } else { number(to)? });
                if from <= to { pages.extend(from..=to) } else { pages.extend((to..=from).rev()) }
            }
        }
    }
    if pages.is_empty() { Err("ページ番号を入れてください".into()) } else { Ok(pages) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_numbers() {
        assert_eq!(parse_pages("3, 5-8", 10), Ok(vec![2, 4, 5, 6, 7]));
        assert_eq!(parse_pages("１、３〜２", 10), Ok(vec![0, 2, 1]));
        assert!(parse_pages("11", 10).is_err());
        assert!(parse_pages("0", 10).is_err());
        assert!(parse_pages("a", 10).is_err());
        assert!(parse_pages(" ", 10).is_err());
        assert_eq!(parse_pages("9-", 10), Ok(vec![8, 9]));
        assert!(parse_pages("-3", 10).is_err());
    }
}
