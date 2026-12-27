/// 「。」だけを持つTrueTypeのフォント（1000単位）。字形1は左下の、字形2は右上の四角。
/// 縦書きで2に替える指示は、GSUBの表に書くか、縦書き用の文字（U+FE12）として持つ
pub fn full_stop(gsub: bool) -> Vec<u8> {
    let square = |x: i16, y: i16| {
        let mut out = words(&[1, x, y, x + 400, y + 400, 3, 0]);
        out.extend([1; 4]);
        out.extend(words(&[x, 0, 400, 0, y, 400, 0, -400]));
        out
    };
    let (one, two) = (square(0, 0), square(600, 600));
    let ends = [0, 0, one.len(), one.len() + two.len()].map(|at| (at / 2) as i16);

    let map: &[(u32, u32)] = if gsub { &[(0x3002, 1)] } else { &[(0x3002, 1), (0xFE12, 2)] };
    let mut cmap = words(&[0, 1, 3, 10, 0, 12, 12, 0]);
    cmap.extend(longs(&[16 + 12 * map.len() as u32, 0, map.len() as u32]));
    map.iter().for_each(|&(c, glyph)| cmap.extend(longs(&[c, c, glyph])));

    let mut tables = vec![
        (b"cmap", cmap),
        (b"glyf", [one, two].concat()),
        (b"head", [longs(&[0x10000, 0, 0, 0x5F0F_3CF5]), words(&[0, 1000]), vec![0; 16], words(&[0, 0, 1000, 1000, 0, 8, 2, 0, 0])].concat()),
        (b"hhea", [longs(&[0x10000]), words(&[880, -120, 0, 1000]), vec![0; 22], words(&[1])].concat()),
        (b"hmtx", words(&[1000, 0, 0, 600])),
        (b"loca", words(&ends)),
        (b"maxp", [longs(&[0x10000]), words(&[3, 4, 1]), vec![0; 22]].concat()),
    ];
    if gsub {
        let table = words(&[
            1, 0, 10, 12, 26, // 見出し: 文字体系・機能・置き換えの位置
            0, // 文字体系は無し
            1, i16::from_be_bytes(*b"ve"), i16::from_be_bytes(*b"rt"), 8, 0, 1, 0, // 機能 vert は置き換え0番
            1, 4, 1, 0, 1, 8, // 置き換え0番は1文字ずつ
            1, 6, 1, 1, 1, 1, // 字形1の番号に1を足す
        ]);
        tables.insert(0, (b"GSUB", table));
    }

    let mut out = [longs(&[0x10000]), words(&[tables.len() as i16, 0, 0, 0])].concat();
    let mut at = out.len() + tables.len() * 16;
    for (tag, data) in &tables {
        out.extend(*tag);
        out.extend(longs(&[0, at as u32, data.len() as u32]));
        at += data.len().next_multiple_of(4);
    }
    for (_, data) in tables {
        out.extend(&data);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    out
}

fn words(values: &[i16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

fn longs(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}
