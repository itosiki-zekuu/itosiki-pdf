//! 配布用のZipを書く。4GBを超える物は扱わない。

use crate::Result;
use flate2::{Compression, Crc, write::DeflateEncoder};
use std::io::Write;

/// 1980-01-01。中身が同じなら、いつ作っても同じZipになる
const DATE: u16 = 0x21;
const VERSION: u16 = 20;
/// 名前がUTF-8
const UTF8: u16 = 1 << 11;
const DEFLATE: u16 = 8;

pub fn pack(folder: &str, files: &[(String, Vec<u8>)]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut directory = Vec::new();
    for (name, data) in files {
        let name = format!("{folder}/{name}");
        let mut crc = Crc::new();
        crc.update(data);
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(data)?;
        let packed = encoder.finish()?;

        let mut entry = Vec::new();
        for v in [VERSION, UTF8, DEFLATE, 0, DATE] {
            entry.extend(v.to_le_bytes());
        }
        for v in [crc.sum(), u32::try_from(packed.len())?, u32::try_from(data.len())?] {
            entry.extend(v.to_le_bytes());
        }
        entry.extend(u16::try_from(name.len())?.to_le_bytes());
        entry.extend([0; 2]);

        directory.extend(b"PK\x01\x02");
        directory.extend(VERSION.to_le_bytes());
        directory.extend(&entry);
        directory.extend([0; 10]);
        directory.extend(u32::try_from(out.len())?.to_le_bytes());
        directory.extend(name.as_bytes());

        out.extend(b"PK\x03\x04");
        out.extend(entry);
        out.extend(name.as_bytes());
        out.extend(packed);
    }
    let start = u32::try_from(out.len())?;
    let count = u16::try_from(files.len())?.to_le_bytes();
    out.extend(&directory);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend([count, count].concat());
    out.extend(u32::try_from(directory.len())?.to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend([0; 2]);
    Ok(out)
}
