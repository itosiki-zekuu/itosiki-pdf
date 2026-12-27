//! PDFの書き出し。小さな部品はオブジェクトストリームにまとめて縮める（PDF 1.5以降の形）。

use crate::object::{Dict, Id, Object};
use crate::parallel::{self, threads};
use flate2::{Compress, Compression, FlushCompress, Status};
use std::borrow::Cow;
use std::collections::HashMap;

/// 1つのオブジェクトストリームに入れる数。多いほど縮むが、読む側は1つ見るにも全部を展開する
const PACK: usize = 200;
/// 大きなストリームは、この長さごとに別々のスレッドで縮めてつなぐ
const PIECE: usize = 512 << 10;
/// 縮める量がこれより少なければ、スレッドを増やさない（起こす手間の方が大きくなるため）
const FEW: usize = 256 << 10;

/// 書き出すPDF
#[derive(Clone, Default)]
pub struct Output<'a> {
    /// 番号は並び順＋1
    objects: Vec<Object<'a>>,
    /// 文書の情報（題名など）
    pub(crate) info: Option<Dict<'a>>,
}

impl<'a> Output<'a> {
    /// 番号だけを先に決める。中身は`set`で入れる
    pub fn reserve(&mut self) -> Id {
        self.add(Object::Null)
    }

    pub fn add(&mut self, object: Object<'a>) -> Id {
        self.objects.push(object);
        self.objects.len() as Id
    }

    pub fn set(&mut self, id: Id, object: Object<'a>) {
        self.objects[id as usize - 1] = object;
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (Id, &Object<'a>)> {
        (1..).zip(&self.objects)
    }

    pub(crate) fn get(&self, id: Id) -> &Object<'a> {
        &self.objects[id as usize - 1]
    }

    /// `object`が参照なら、その先
    pub(crate) fn resolve<'s>(&'s self, object: &'s Object<'a>) -> &'s Object<'a> {
        match object {
            Object::Ref(id) => self.get(*id),
            object => object,
        }
    }

    pub fn get_mut(&mut self, id: Id) -> &mut Object<'a> {
        &mut self.objects[id as usize - 1]
    }

    /// 別に作ったものを足し、その中での番号の順に並べた、ここでの参照を返す。`known`は、もう行き先の決まっている番号
    pub(crate) fn absorb(&mut self, part: Output<'a>, known: HashMap<Id, Object<'static>>) -> Vec<Object<'static>> {
        let ids: Vec<_> = (1..=part.objects.len() as Id)
            .map(|id| known.get(&id).cloned().unwrap_or_else(|| Object::Ref(self.reserve())))
            .collect();
        for (i, mut object) in part.objects.into_iter().enumerate() {
            if let (Object::Ref(id), false) = (&ids[i], known.contains_key(&(i as Id + 1))) {
                object.relink(&ids);
                self.set(*id, object);
            }
        }
        ids
    }

    /// `pages`を並べ、`catalog`を文書の情報にしたPDFにする。`pages`の辞書には`Parent`を足す
    pub fn finish(mut self, pages: &[Id], mut catalog: Dict<'a>) -> Vec<u8> {
        let tree = self.reserve();
        for &page in pages {
            if let Object::Dict(dict) = self.get_mut(page) {
                dict.set("Parent", Object::Ref(tree));
            }
        }
        self.set(
            tree,
            Object::Dict(Dict::new([
                ("Type", Object::name("Pages")),
                ("Count", Object::Int(pages.len() as i64)),
                ("Kids", Object::refs(pages.iter().copied())),
            ])),
        );
        catalog.set("Type", Object::name("Catalog"));
        catalog.set("Pages", Object::Ref(tree));
        let root = self.add(Object::Dict(catalog));
        let info = self.info.take().map(|info| self.add(Object::Dict(info)));
        self.write(root, info)
    }

    fn write(self, root: Id, info: Option<Id>) -> Vec<u8> {
        let (mut streams, mut small) = (Vec::new(), Vec::new());
        // 種類（0 無し・1 位置・2 まとめた中）、位置またはまとめた先の番号、中での順番
        let mut table = vec![(0u8, 0u64, 0u16); self.objects.len() + 1];
        for (i, object) in self.objects.into_iter().enumerate() {
            let id = i as Id + 1;
            match object {
                Object::Stream(dict, data) => streams.push((id, dict, data)),
                // 無いオブジェクトへの参照は null と同じ
                Object::Null => {}
                object => small.push((id, object)),
            }
        }
        let first = table.len();
        for (i, (id, _)) in small.iter().enumerate() {
            table[*id as usize] = (2, (first + i / PACK) as u64, (i % PACK) as u16);
        }

        let plain = streams.iter().filter(|(_, dict, _)| dict.get("Filter").is_none());
        let amount = plain.clone().map(|(_, _, data)| data.len()).sum::<usize>() + small.len() * 100;
        let jobs = plain.flat_map(|(_, _, data)| pieces(data)).map(Job::Piece).chain(small.chunks(PACK).map(Job::Pack)).collect();
        let threads = if amount < FEW { 1 } else { threads() };
        let mut done = parallel::map(jobs, threads, Deflate::default, Deflate::run).into_iter();

        let raw: usize = streams.iter().filter(|(_, dict, _)| dict.get("Filter").is_some()).map(|(_, _, data)| data.len()).sum();
        let packed: usize = done.as_slice().iter().map(|piece| piece.data.len()).sum();
        let mut out = Vec::with_capacity(raw + packed + streams.len() * 256 + table.len() * 16 + 1024);
        // 2行目は、文字だけのファイルではないと転送ソフトなどに伝える印
        out.extend(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n");
        for (id, mut dict, data) in streams {
            table[id as usize] = (1, out.len() as u64, 0);
            if dict.get("Filter").is_none() {
                dict.set("Filter", Object::name("FlateDecode"));
                let parts: Vec<_> = done.by_ref().take(pieces(&data).count()).collect();
                write_stream(id, dict, &join(&parts), &mut out);
            } else {
                write_stream(id, dict, &[&data], &mut out);
            }
        }
        for (pack, piece) in small.chunks(PACK).zip(done) {
            let id = table.len() as Id;
            let dict = Dict::new([
                ("Type", Object::name("ObjStm")),
                ("N", Object::Int(pack.len() as i64)),
                ("First", Object::Int(piece.first as i64)),
                ("Filter", Object::name("FlateDecode")),
            ]);
            table.push((1, out.len() as u64, 0));
            write_stream(id, dict, &join(&[piece]), &mut out);
        }
        write_table(table, root, info, &mut out);
        out
    }
}

fn write_table(mut table: Vec<(u8, u64, u16)>, root: Id, info: Option<Id>, out: &mut Vec<u8>) {
    let (id, start) = (table.len() as Id, out.len());
    table.push((1, start as u64, 0));
    // 位置の幅。hayroは5〜7バイトを読めず、読めないと全体を調べ直す遅い読み方に落ちる
    let wide = if u32::try_from(start).is_ok() { 4 } else { 8 };
    let columns = 1 + wide + 2;
    // 上の行との差にすると、よく縮む
    let (mut rows, mut above) = (Vec::with_capacity(table.len() * (columns + 1)), vec![0; columns]);
    for (kind, at, nth) in &table {
        let row = [&[*kind], &at.to_be_bytes()[8 - wide..], &nth.to_be_bytes()].concat();
        rows.push(2);
        rows.extend(row.iter().zip(&above).map(|(a, b)| a.wrapping_sub(*b)));
        above = row;
    }
    let mark = Object::Text(fingerprint(out));
    let mut dict = Dict::new([
        ("Type", Object::name("XRef")),
        ("Size", Object::Int(table.len() as i64)),
        ("W", Object::Array(vec![Object::Int(1), Object::Int(wide as i64), Object::Int(2)])),
        ("Root", Object::Ref(root)),
        ("ID", Object::Array(vec![mark.clone(), mark])),
        ("Filter", Object::name("FlateDecode")),
        ("DecodeParms", Object::Dict(Dict::new([("Predictor", Object::Int(12)), ("Columns", Object::Int(columns as i64))]))),
    ]);
    if let Some(info) = info {
        dict.set("Info", Object::Ref(info));
    }
    write_stream(id, dict, &[&deflate(&rows, 1)], out);
    out.extend(format!("startxref\n{start}\n%%EOF\n").bytes());
}

fn write_stream(id: Id, mut dict: Dict, data: &[impl AsRef<[u8]>], out: &mut Vec<u8>) {
    let length: usize = data.iter().map(|part| part.as_ref().len()).sum();
    dict.set("Length", Object::Int(length as i64));
    out.extend(format!("{id} 0 obj\n").bytes());
    Object::Dict(dict).write(out);
    out.extend(b"\nstream\n");
    for part in data {
        out.extend(part.as_ref());
    }
    out.extend(b"\nendstream\nendobj\n");
}

/// `data`を縮めて、`FlateDecode`で読める形にする
pub(crate) fn deflate(data: &[u8], threads: usize) -> Vec<u8> {
    let parts = parallel::map(pieces(data).collect(), threads, Deflate::default, Deflate::piece);
    join(&parts).concat()
}

enum Job<'j, 'a> {
    /// ストリームの一部と、それが最後かどうか
    Piece((&'j [u8], bool)),
    /// オブジェクトストリームにまとめるもの
    Pack(&'j [(Id, Object<'a>)]),
}

/// 縮めた一部。順につなぐと、全体を縮めたものになる
struct Piece {
    data: Vec<u8>,
    /// 元の長さと、照合用の値
    length: usize,
    sum: [u32; 2],
    /// オブジェクトストリームで、1つ目のオブジェクトが始まる位置
    first: usize,
}

fn pieces(data: &[u8]) -> impl Iterator<Item = (&[u8], bool)> {
    let count = data.len().div_ceil(PIECE).max(1);
    (0..count).map(move |i| (&data[i * PIECE..data.len().min((i + 1) * PIECE)], i + 1 == count))
}

fn join(parts: &[Piece]) -> Vec<Cow<'_, [u8]>> {
    let mut sum = [1, 0];
    let mut all: Vec<Cow<[u8]>> = vec![b"\x78\x9C".into()];
    for part in parts {
        sum = join_sums(sum, part.sum, part.length);
        all.push(part.data.as_slice().into());
    }
    all.push((sum[1] << 16 | sum[0]).to_be_bytes().to_vec().into());
    all
}

/// 圧縮の作業場所（数百KB）を、小さなストリームのたびに作り直さず使い回す
struct Deflate(Compress);

impl Default for Deflate {
    fn default() -> Self {
        Self(Compress::new(Compression::default(), false))
    }
}

impl Deflate {
    fn run(&mut self, job: Job) -> Piece {
        match job {
            Job::Piece(piece) => self.piece(piece),
            Job::Pack(pack) => {
                let (mut head, mut body) = (Vec::new(), Vec::new());
                for (id, object) in pack {
                    head.extend(format!("{id} {} ", body.len()).bytes());
                    object.write(&mut body);
                    body.push(b'\n');
                }
                let first = head.len();
                head.append(&mut body);
                Piece { first, ..self.piece((&head, true)) }
            }
        }
    }

    fn piece(&mut self, (data, is_last): (&[u8], bool)) -> Piece {
        self.0.reset();
        // `Sync`は、後ろに別の一部をつなげるように、バイトの切れ目で終える
        let flush = if is_last { FlushCompress::Finish } else { FlushCompress::Sync };
        let mut out = Vec::with_capacity(data.len() / 2 + 64);
        while let Ok(Status::Ok | Status::BufError) = self.0.compress_vec(&data[self.0.total_in() as usize..], &mut out, flush) {
            if !is_last && self.0.total_in() as usize == data.len() && out.len() < out.capacity() {
                break;
            }
            out.reserve(data.len() / 4 + 64);
        }
        Piece { data: out, length: data.len(), sum: checksum(data), first: 0 }
    }
}

/// Adler-32の素数
const PRIME: u32 = 65_521;

/// 1から始めた、Adler-32の2つの和
fn checksum(data: &[u8]) -> [u32; 2] {
    let [mut a, mut b] = [1u32, 0];
    // この長さまでは、途中で割らなくても32ビットからあふれない
    for block in data.chunks(5552) {
        for &byte in block {
            a += u32::from(byte);
            b += a;
        }
        (a, b) = (a % PRIME, b % PRIME);
    }
    [a, b]
}

/// 前の部分の和と、それに続く長さ`length`の部分の和から、つないだときの和を求める
fn join_sums([a1, b1]: [u32; 2], [a2, b2]: [u32; 2], length: usize) -> [u32; 2] {
    let before = (a1 + PRIME - 1) % PRIME;
    let shifted = (length as u64 % u64::from(PRIME) * u64::from(before) % u64::from(PRIME)) as u32;
    [(before + a2) % PRIME, (b1 + b2 + shifted) % PRIME]
}

/// 文書を見分ける16バイト。中身が同じなら同じになる。暗号には使わないので、速さを優先する
fn fingerprint(data: &[u8]) -> Vec<u8> {
    let threads = if data.len() < FEW * 16 { 1 } else { threads() };
    let marks = parallel::map(data.chunks(PIECE).collect(), threads, || (), |(), data| mix(data));
    mix(&marks.concat()).into()
}

fn mix(data: &[u8]) -> [u8; 16] {
    let (mut a, mut b) = (0u64, data.len() as u64);
    let (words, rest) = data.as_chunks::<8>();
    let mut last = [0; 8];
    last[..rest.len()].copy_from_slice(rest);
    for word in words.iter().chain([&last]) {
        let word = u64::from_le_bytes(*word);
        a = (a.rotate_left(5) ^ word).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        b = (b.rotate_left(23) ^ word).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    }
    let mut mark = [0; 16];
    mark[..8].copy_from_slice(&a.to_be_bytes());
    mark[8..].copy_from_slice(&b.to_be_bytes());
    mark
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::ZlibDecoder;
    use std::io::Read;

    /// 照合用の値が違うと、展開でエラーになる
    #[test]
    fn pieces_join_into_one_stream() {
        for length in [0, 1, PIECE - 1, PIECE, PIECE + 1, PIECE * 3 + 7] {
            let data: Vec<u8> = (0..length as u32).map(|i| (i.wrapping_mul(2_654_435_761) >> (i / 9000 % 32)) as u8).collect();
            let mut back = Vec::new();
            ZlibDecoder::new(deflate(&data, 4).as_slice()).read_to_end(&mut back).unwrap();
            assert!(back == data, "{length}");
        }
    }

    /// 表が読めないと、読む側は「番号 0 obj」を端から探し直し、ストリームの中の偽物を拾ってしまう
    #[test]
    fn the_table_is_read() {
        let mut out = Output::default();
        let page = out.reserve();
        // `Filter`があるものは中身をそのまま書く
        let fake = b"q\nendstream\nendobj\n1 0 obj\n<</Type /Font>>\nendobj\n";
        let raw = Dict::new([("Filter", Object::Array(vec![]))]);
        let content = out.add(Object::Stream(raw, fake.as_slice().into()));
        out.set(
            page,
            Object::Dict(Dict::new([
                ("Type", Object::name("Page")),
                ("MediaBox", Object::numbers([0., 0., 200., 100.])),
                ("Contents", Object::Ref(content)),
            ])),
        );
        let pdf = hayro::hayro_syntax::Pdf::new(out.finish(&[page], Dict::default())).unwrap();
        assert_eq!(pdf.pages().len(), 1);
        assert_eq!(pdf.pages()[0].page_stream(), Some(fake.as_slice()));
    }
}
