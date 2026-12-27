//! 書き出すPDFの中身。読み込み側（hayro-syntax）の値は元のデータを指すだけで書き換えられないので、
//! 作り変えるための形を別に持つ。

use std::borrow::Cow;

/// 書き出すPDFの中でのオブジェクト番号（1から）
pub type Id = u32;

#[derive(Clone, Debug, PartialEq)]
pub enum Object<'a> {
    Null,
    Bool(bool),
    Int(i64),
    Real(f64),
    Text(Vec<u8>),
    Name(Vec<u8>),
    Array(Vec<Object<'a>>),
    Dict(Dict<'a>),
    /// 中身は大きいので、元のデータを指したまま持つ。`Length`は書き出すときに付ける
    Stream(Dict<'a>, Cow<'a, [u8]>),
    Ref(Id),
}

impl Object<'_> {
    pub fn name(name: &str) -> Self {
        Self::Name(name.into())
    }

    pub fn numbers(values: impl IntoIterator<Item = f64>) -> Self {
        Self::Array(values.into_iter().map(Object::Real).collect())
    }

    pub fn refs(ids: impl IntoIterator<Item = Id>) -> Self {
        Self::Array(ids.into_iter().map(Object::Ref).collect())
    }

    /// 元のデータを指さない形にする
    pub fn into_owned(self) -> Object<'static> {
        let owned = |dict: Dict| Dict(dict.0.into_iter().map(|(k, v)| (k, v.into_owned())).collect());
        match self {
            Self::Null => Object::Null,
            Self::Bool(v) => Object::Bool(v),
            Self::Int(v) => Object::Int(v),
            Self::Real(v) => Object::Real(v),
            Self::Text(text) => Object::Text(text),
            Self::Name(name) => Object::Name(name),
            Self::Array(items) => Object::Array(items.into_iter().map(Object::into_owned).collect()),
            Self::Dict(dict) => Object::Dict(owned(dict)),
            Self::Stream(dict, data) => Object::Stream(owned(dict), Cow::Owned(data.into_owned())),
            Self::Ref(id) => Object::Ref(id),
        }
    }

    /// 参照を付け替える。`ids`は、今の番号の順に並べた新しい参照
    pub(crate) fn relink(&mut self, ids: &[Object<'static>]) {
        match self {
            Self::Ref(id) => *self = ids[*id as usize - 1].clone(),
            Self::Array(items) => items.iter_mut().for_each(|item| item.relink(ids)),
            Self::Dict(dict) | Self::Stream(dict, _) => dict.0.iter_mut().for_each(|(_, value)| value.relink(ids)),
            _ => {}
        }
    }

    /// PDFの書き方で`out`に足す。ストリームの中身は含めない
    pub fn write(&self, out: &mut Vec<u8>) {
        match self {
            Self::Null => out.extend(b"null"),
            Self::Bool(v) => out.extend(if *v { b"true".as_slice() } else { b"false" }),
            Self::Int(v) => out.extend(v.to_string().bytes()),
            // PDFには指数の書き方が無い。Rustの`{}`は指数を使わない
            Self::Real(v) if v.is_finite() => out.extend(v.to_string().bytes()),
            Self::Real(_) => out.push(b'0'),
            Self::Text(text) => write_text(text, out),
            Self::Name(name) => write_name(name, out),
            Self::Array(items) => {
                out.push(b'[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(b' ');
                    }
                    item.write(out);
                }
                out.push(b']');
            }
            Self::Dict(dict) | Self::Stream(dict, _) => dict.write(out),
            Self::Ref(id) => out.extend(format!("{id} 0 R").bytes()),
        }
    }
}

/// 書かれている順を保つ辞書。項目は少ないので、端から探す
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dict<'a>(Vec<(Vec<u8>, Object<'a>)>);

impl<'a> Dict<'a> {
    pub fn new<const N: usize>(items: [(&str, Object<'a>); N]) -> Self {
        Self(items.into_iter().map(|(k, v)| (k.into(), v)).collect())
    }

    pub fn get(&self, key: &str) -> Option<&Object<'a>> {
        self.0.iter().find(|(k, _)| k == key.as_bytes()).map(|(_, v)| v)
    }

    pub(crate) fn get_mut(&mut self, key: &str) -> Option<&mut Object<'a>> {
        self.0.iter_mut().find(|(k, _)| k == key.as_bytes()).map(|(_, v)| v)
    }

    /// 同じ名前があれば置き換える
    pub fn set(&mut self, key: &str, value: Object<'a>) {
        match self.0.iter_mut().find(|(k, _)| k == key.as_bytes()) {
            Some((_, old)) => *old = value,
            None => self.push(key.into(), value),
        }
    }

    pub fn remove(&mut self, key: &str) {
        self.0.retain(|(k, _)| k != key.as_bytes());
    }

    /// 同じ名前が無いと分かっているときに足す
    pub fn push(&mut self, key: Vec<u8>, value: Object<'a>) {
        self.0.push((key, value));
    }

    fn write(&self, out: &mut Vec<u8>) {
        out.extend(b"<<");
        for (key, value) in &self.0 {
            write_name(key, out);
            out.push(b' ');
            value.write(out);
        }
        out.extend(b">>");
    }
}

fn write_name(name: &[u8], out: &mut Vec<u8>) {
    out.push(b'/');
    for &c in name {
        if c.is_ascii_graphic() && !b"()<>[]{}/%#".contains(&c) {
            out.push(c);
        } else {
            out.extend(format!("#{c:02X}").bytes());
        }
    }
}

fn write_text(text: &[u8], out: &mut Vec<u8>) {
    out.push(b'(');
    for &c in text {
        match c {
            b'(' | b')' | b'\\' => out.extend([b'\\', c]),
            // そのまま書くと、改行はどれも LF に読み替えられる
            b'\r' => out.extend(b"\\r"),
            _ => out.push(c),
        }
    }
    out.push(b')');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_every_kind() {
        let dict = Dict::new([
            ("A B#", Object::Array(vec![Object::Null, Object::Bool(true), Object::Int(-3)])),
            ("R", Object::numbers([0.000_000_1, 1e20, 2.5, f64::NAN])),
            ("T", Object::Text(b"a(b)\\\r\n\xff".to_vec())),
            ("L", Object::refs([7])),
        ]);
        let mut out = Vec::new();
        Object::Dict(dict).write(&mut out);
        let want = b"<</A#20B#23 [null true -3]/R [0.0000001 100000000000000000000 2.5 0]/T (a\\(b\\)\\\\\\r\n\xff)/L [7 0 R]>>";
        assert_eq!(String::from_utf8_lossy(&out), String::from_utf8_lossy(want));
    }
}
