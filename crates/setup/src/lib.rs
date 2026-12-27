//! 入れる物の束。`cargo xtask dist`が作り、インストーラーが開く。

use flate2::{Compression, Crc, read::DeflateDecoder, write::DeflateEncoder};
use std::io::{self, Read, Write};

pub type File = (String, Vec<u8>);

/// 検査の値の後に、名前と中身を縮めて並べる
pub fn pack(files: &[File]) -> io::Result<Vec<u8>> {
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::best());
    let mut crc = Crc::new();
    for (name, data) in files {
        for part in [name.as_bytes(), data] {
            let size = (part.len() as u64).to_le_bytes();
            for bytes in [&size[..], part] {
                crc.update(bytes);
                encoder.write_all(bytes)?;
            }
        }
    }
    Ok([&crc.sum().to_le_bytes()[..], &encoder.finish()?].concat())
}

/// 途中が欠けたり変わったりしていれば、エラーにする
pub fn unpack(data: &[u8]) -> io::Result<Vec<File>> {
    let broken = || io::Error::new(io::ErrorKind::InvalidData, "インストーラーの中身が壊れています。もう一度ダウンロードしてください");
    let (sum, packed) = data.split_first_chunk::<4>().ok_or_else(broken)?;
    let mut all = Vec::new();
    DeflateDecoder::new(packed).read_to_end(&mut all).map_err(|_| broken())?;
    let mut crc = Crc::new();
    crc.update(&all);
    if crc.sum() != u32::from_le_bytes(*sum) {
        return Err(broken());
    }
    let mut rest = &all[..];
    let mut next = || {
        let (size, after) = rest.split_first_chunk::<8>()?;
        let (part, after) = after.split_at_checked(usize::try_from(u64::from_le_bytes(*size)).ok()?)?;
        rest = after;
        Some(part.to_vec())
    };
    let mut files = Vec::new();
    while let Some(name) = next() {
        files.push((String::from_utf8(name).map_err(|_| broken())?, next().ok_or_else(broken)?));
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_files_come_back() {
        let files = vec![("使い方.txt".to_owned(), "説明".into()), ("空".to_owned(), Vec::new()), ("a.exe".to_owned(), vec![7; 9000])];
        assert_eq!(unpack(&pack(&files).unwrap()).unwrap(), files);
    }

    #[test]
    fn damage_is_noticed() {
        let mut data = pack(&[("a".to_owned(), vec![1; 50])]).unwrap();
        assert!(unpack(&data[..data.len() - 3]).is_err());
        data[0] ^= 1;
        assert!(unpack(&data).is_err());
        assert!(unpack(&[]).is_err());
    }
}
